use crate::{Error, Result};
use crate::{
    records::Head,
    store::{FileStore, PreparedCommit, Publication, StateStore},
};
use critx_wire::{Digest, JsonLimits, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    prior: Option<Head>,
    next: Head,
    request: String,
    binding: Digest,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    format: String,
    store: String,
    mission: String,
    committed: Option<Head>,
    pending: Option<Pending>,
}
#[derive(Debug)]
pub(super) struct Custody {
    root: PathBuf,
    store: String,
    mission: String,
}
struct Lock {
    path: PathBuf,
    _file: File,
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
static STAGE: AtomicU64 = AtomicU64::new(0);
impl Custody {
    pub(super) fn open(root: &Path, store: &str, mission: &str, existing: bool) -> Result<Self> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, store, mission, existing);
            return Err(Error::Invalid("native receiver continuity requires Linux"));
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
            if !root.is_absolute() {
                return Err(Error::Invalid(
                    "absolute independent continuity root required",
                ));
            }
            if !root.exists() {
                if existing {
                    return Err(Error::Invalid(
                        "native continuity anchor missing; reviewed recovery required",
                    ));
                }
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(root)?;
                File::open(root.parent().ok_or(Error::Invalid("continuity parent"))?)?
                    .sync_all()?;
            }
            let _verified = super::SourceRoot::open(root)?;
            let metadata = fs::symlink_metadata(root)?;
            if !metadata.is_dir()
                || metadata.uid() != rustix::process::geteuid().as_raw()
                || metadata.permissions().mode() & 0o077 != 0
            {
                return Err(Error::Invalid("continuity root must be owner-private"));
            }
            let this = Self {
                root: root.to_path_buf(),
                store: store.into(),
                mission: mission.into(),
            };
            let _guard = this.lock()?;
            if this.root.join("pin.json").exists() {
                this.read()?;
            } else {
                if existing {
                    return Err(Error::Invalid(
                        "native continuity anchor missing; reviewed recovery required",
                    ));
                }
                this.save(&Pin {
                    format: "critx-progress-continuity/1".into(),
                    store: store.into(),
                    mission: mission.into(),
                    committed: None,
                    pending: None,
                })?;
            }
            Ok(this)
        }
    }
    fn lock(&self) -> Result<Lock> {
        let path = self.root.join("writer.lock");
        let file = private_create(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                Error::WriterBusy(path.clone())
            } else {
                error.into()
            }
        })?;
        Ok(Lock { path, _file: file })
    }
    fn read(&self) -> Result<Pin> {
        let bytes = super::SourceRoot::open(&self.root)?.read("pin.json", 16 * 1024)?;
        let value = parse_bounded_json(
            &bytes,
            JsonLimits {
                max_bytes: 16 * 1024,
                max_depth: 8,
                max_nodes: 128,
                max_string_bytes: 1024,
                max_container_entries: 32,
            },
        )?;
        let pin: Pin =
            serde_json::from_value(value).map_err(|_| Error::Invalid("native continuity pin"))?;
        if pin.format != "critx-progress-continuity/1"
            || pin.store != self.store
            || pin.mission != self.mission
        {
            return Err(Error::Invalid("foreign native continuity pin"));
        }
        Ok(pin)
    }
    fn save(&self, pin: &Pin) -> Result<()> {
        let bytes = canonical_json_bytes(pin)?;
        let stage = self.root.join(format!(
            "stage-{}-{}",
            std::process::id(),
            STAGE.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = private_create(&stage)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&stage, self.root.join("pin.json"))?;
            File::open(&self.root)?.sync_all()?;
            Ok(())
        })();
        if stage.exists() {
            let _ = fs::remove_file(stage);
        }
        result
    }
    fn resolve(&self, store: &FileStore, mut pin: Pin) -> Result<Pin> {
        let head = store.head()?;
        if let Some(pending) = &pin.pending {
            let receipt = store.request_receipt(&pending.request)?;
            if head.as_ref() == Some(&pending.next)
                && receipt.as_ref().is_some_and(|receipt| {
                    receipt.head == pending.next && receipt.binding == pending.binding
                })
            {
                pin.committed = Some(pending.next.clone());
                pin.pending = None;
                self.save(&pin)?;
            } else if head == pending.prior {
                // An older receipt may use this request ID. The unchanged prior
                // head proves that this exact pending publication did not happen.
                pin.pending = None;
                self.save(&pin)?;
            } else {
                return Err(Error::Invalid(
                    "native receiver publication unresolved or rolled back",
                ));
            }
        }
        if head != pin.committed {
            return Err(Error::Invalid(
                "receiver state differs from independent continuity anchor",
            ));
        }
        Ok(pin)
    }
    pub(super) fn head(&self, store: &FileStore) -> Result<Option<Head>> {
        let _guard = self.lock()?;
        Ok(self.resolve(store, self.read()?)?.committed)
    }
    pub(super) fn publish(
        &self,
        store: &mut FileStore,
        prepared: &PreparedCommit,
        governance: &crate::governance::Governance,
        now: u64,
    ) -> Result<Publication> {
        let _guard = self.lock()?;
        let mut pin = self.resolve(store, self.read()?)?;
        let request = prepared.request(governance, now);
        if request.expected != pin.committed.as_ref() {
            return Err(Error::StaleHead);
        }
        let next = Head {
            revision: pin.committed.as_ref().map_or(Ok(1), |h| {
                h.revision
                    .checked_add(1)
                    .ok_or(Error::Capacity("receiver revision"))
            })?,
            digest: Digest::from_bytes(request.bytes),
        };
        let binding = crate::store::request_binding(
            &self.store,
            crate::store::StoreKind::Progress,
            &request,
        )?;
        pin.pending = Some(Pending {
            prior: pin.committed.clone(),
            next,
            request: request.request.into(),
            binding,
        });
        self.save(&pin)?;
        let publication = store.commit(request);
        // If either publication is uncertain, retain the exact pending identity.
        // A later head() reconciles native receipt/head bytes, never a new effect.
        match publication {
            Ok(Publication::Published(receipt)) => {
                if self.resolve(store, pin).is_err() {
                    return Ok(Publication::Uncertain {
                        request: receipt.request,
                        binding: receipt.binding,
                    });
                }
                Ok(Publication::Published(receipt))
            }
            other => other,
        }
    }
}
fn private_create(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
