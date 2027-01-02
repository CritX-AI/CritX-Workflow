use crate::{Error, Result};
use crate::{records::Head, runtime::ProviderIdentity};
use critx_wire::{Digest, JsonLimits, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
#[cfg(target_os = "linux")]
use std::{
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Component,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    format: String,
    store: String,
    mission: String,
    provider: ProviderIdentity,
    head: Head,
}
/// Independently selected native continuity root, never a Git-provided locator.
#[derive(Debug)]
pub struct FileAnchor {
    root: PathBuf,
    store: String,
    mission: String,
    provider: ProviderIdentity,
}
impl FileAnchor {
    pub fn open(
        root: impl AsRef<Path>,
        store: &str,
        mission: &str,
        provider: &ProviderIdentity,
    ) -> Result<Self> {
        crate::records::id(store)?;
        crate::records::id(mission)?;
        provider
            .validate()
            .map_err(|_| Error::Invalid("anchor provider"))?;
        let root = private_root(root.as_ref())?;
        Ok(Self {
            root,
            store: store.into(),
            mission: mission.into(),
            provider: provider.clone(),
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub(crate) fn matches(&self, store: &str, mission: &str, provider: &ProviderIdentity) -> bool {
        self.store == store && self.mission == mission && &self.provider == provider
    }
    pub fn load(&self) -> Result<Option<Head>> {
        let path = self.root.join("anchor.json");
        let bytes = match private_read(&path, 4096) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let value = parse_bounded_json(
            &bytes,
            JsonLimits {
                max_bytes: 4096,
                max_depth: 8,
                max_nodes: 128,
                max_string_bytes: 128,
                max_container_entries: 32,
            },
        )?;
        let pin: Pin =
            serde_json::from_value(value).map_err(|_| Error::Invalid("anchor record"))?;
        if pin.format != "critx-execution-anchor/1"
            || pin.store != self.store
            || pin.mission != self.mission
            || pin.provider != self.provider
            || pin.head.revision == 0
        {
            return Err(Error::Invalid("anchor identity"));
        }
        Ok(Some(pin.head))
    }
    pub(crate) fn advance(&self, expected: Option<&Head>, head: &Head) -> Result<()> {
        let _guard = WriterGuard::acquire(&self.root, ".anchor.lock")?;
        let current = self.load()?;
        if current.as_ref() != expected {
            return Err(Error::StaleHead);
        }
        if expected.is_some_and(|prior| {
            head.revision < prior.revision || head.revision == prior.revision && head != prior
        }) || head.revision == 0
        {
            return Err(Error::Invalid("anchor regression/conflict"));
        }
        if current.as_ref() == Some(head) {
            return Ok(());
        }
        let bytes = canonical_json_bytes(&Pin {
            format: "critx-execution-anchor/1".into(),
            store: self.store.clone(),
            mission: self.mission.clone(),
            provider: self.provider.clone(),
            head: head.clone(),
        })?;
        let pending = self.root.join(format!(
            ".pending-{}",
            &Digest::from_bytes(&bytes).as_str()[7..]
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&pending) {
            Ok(mut file) => {
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if private_read(&pending, 4096)? != bytes {
                    return Err(Error::Invalid("anchor pending collision"));
                }
            }
            Err(error) => return Err(error.into()),
        }
        fs::rename(&pending, self.root.join("anchor.json"))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}

/// No stale-lock stealing. Abrupt termination requires explicit host recovery.
#[derive(Debug)]
pub(crate) struct WriterGuard {
    path: PathBuf,
}
impl WriterGuard {
    pub(crate) fn acquire(root: &Path, name: &str) -> Result<Self> {
        let path = root.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                Error::WriterBusy(path.clone())
            } else {
                error.into()
            }
        })?;
        file.write_all(b"native cooperating writer; explicit recovery after crash\n")?;
        file.sync_all()?;
        Ok(Self { path })
    }
}
impl Drop for WriterGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn private_read(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let before = fs::symlink_metadata(path)?;
    if !before.is_file()
        || before.file_type().is_symlink()
        || before.uid() != rustix::process::geteuid().as_raw()
        || before.mode() & 0o777 != 0o600
        || before.nlink() != 1
    {
        return Err(Error::Invalid("private execution file"));
    }
    let file = File::open(path)?;
    {
        let after = file.metadata()?;
        if after.dev() != before.dev() || after.ino() != before.ino() {
            return Err(Error::Invalid("execution file replacement"));
        }
    }
    if before.len() > maximum as u64 {
        return Err(Error::Invalid("execution file bound"));
    }
    let mut bytes = Vec::with_capacity(before.len() as usize);
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(Error::Invalid("execution file grew"));
    }
    Ok(bytes)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn private_read(_: &Path, _: usize) -> Result<Vec<u8>> {
    Err(Error::Invalid("unqualified execution filesystem target"))
}

pub(crate) fn private_root(path: &Path) -> Result<PathBuf> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        return Err(Error::Invalid("unqualified execution filesystem target"));
    }
    #[cfg(target_os = "linux")]
    {
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(Error::Invalid("execution root path"));
        }
        let uid = rustix::process::geteuid().as_raw();
        for parent in path
            .parent()
            .ok_or(Error::Invalid("execution root parent"))?
            .ancestors()
        {
            let metadata = fs::symlink_metadata(parent)?;
            let sticky_root = metadata.uid() == 0 && metadata.mode() & 0o1000 != 0;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || metadata.uid() != 0 && metadata.uid() != uid
                || metadata.mode() & 0o022 != 0 && !sticky_root
            {
                return Err(Error::Invalid("unsafe execution root ancestor"));
            }
        }
        if !path.exists() {
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || metadata.uid() != uid
            || metadata.mode() & 0o777 != 0o700
        {
            return Err(Error::Invalid(
                "execution root must be owned private directory",
            ));
        }
        Ok(fs::canonicalize(path)?)
    }
}
