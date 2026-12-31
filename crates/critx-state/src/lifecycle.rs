//! Retain original lifecycle bytes and capture digest-bound, read-only views. Implements: DD-06.
use crate::{Result, store::FileStore};
use critx_protocol::{BindingViews, Code, Record, Refusal, ViewId, validate};
use critx_wire::{ArtifactSet, Key, Limits, RecordRef, SealedArtifact};
use std::collections::BTreeMap;

/// Original bytes and decoded record obtained in one validation. Private fields
/// prevent a caller from constructing checked execution input from a decoded shape.
#[derive(Debug)]
pub struct ValidatedRecord {
    reference: RecordRef,
    record: Record,
    view: ViewId,
    catalog: Option<critx_wire::Bytes>,
    bytes: Box<[u8]>,
}
impl ValidatedRecord {
    pub fn read(
        expected: &str,
        view: ViewId,
        key: &Key,
        views: &BindingViews<'_>,
        limits: &Limits,
    ) -> critx_protocol::P<Self> {
        match expected {
            critx_protocol::Plan::FORMAT if view != ViewId::Baseline(key.clone()) => {
                return Err(Refusal::new(
                    Code::InvalidRelationship,
                    Some(key.clone()),
                    "/view",
                ));
            }
            critx_protocol::Run::FORMAT if view != ViewId::Attempt(key.clone()) => {
                return Err(Refusal::new(
                    Code::InvalidRelationship,
                    Some(key.clone()),
                    "/view",
                ));
            }
            critx_protocol::Decision::FORMAT | critx_protocol::ReleaseAuthorization::FORMAT
                if view != ViewId::Delivery =>
            {
                return Err(Refusal::new(
                    Code::InvalidRelationship,
                    Some(key.clone()),
                    "/view",
                ));
            }
            _ => {}
        }
        let checked = validate(expected, (view.clone(), key), views, limits)?;
        let bytes = views
            .sets
            .get(&view)
            .ok_or_else(|| Refusal::new(Code::MissingArtifact, Some(key.clone()), ""))?
            .get(key)?;
        let reference = RecordRef {
            key: key.clone(),
            format: checked.record.format().into(),
            byte_len: bytes.len() as u64,
            sha256: checked.raw_sha256,
        };
        let catalog = if let Record::Run(run) = &checked.record
            && let Some(s) = &run.selection
        {
            let inputs = views
                .sets
                .get(&ViewId::AttemptInputs(key.clone()))
                .or_else(|| views.sets.get(&ViewId::Attempt(key.clone())))
                .ok_or_else(|| Refusal::new(Code::MissingArtifact, Some(key.clone()), "/inputs"))?;
            let inventory = critx_wire::read_bound_inventory(&run.inputs, inputs, limits)?;
            let index = inventory
                .binary_search_by(|row| row.key.cmp(&s.catalog_entry))
                .map_err(|_| {
                    Refusal::new(
                        Code::MissingArtifact,
                        Some(s.catalog_entry.clone()),
                        "/selection/catalog_entry",
                    )
                })?;
            let selected = &inventory[index];
            inputs.bind_bytes(selected)?;
            Some(selected.clone())
        } else {
            None
        };
        Ok(Self {
            reference,
            view,
            record: checked.record,
            catalog,
            bytes: bytes.into(),
        })
    }
    pub fn view(&self) -> &ViewId {
        &self.view
    }
    pub fn reference(&self) -> &RecordRef {
        &self.reference
    }
    pub fn catalog(&self) -> Option<&critx_wire::Bytes> {
        self.catalog.as_ref()
    }
    pub fn record(&self) -> &Record {
        &self.record
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}
impl FileStore {
    /// Validate against the caller's exact views before retaining the entry in blob storage.
    /// The work directory and its append-only logical names belong to the caller.
    pub fn retain_record(
        &self,
        expected: &str,
        view: ViewId,
        key: &Key,
        views: &BindingViews<'_>,
        limits: &Limits,
    ) -> Result<RecordRef> {
        let checked = ValidatedRecord::read(expected, view, key, views, limits)?;
        self.put_immutable_bounded(
            &format!("lifecycle/{}.json", checked.reference.sha256),
            checked.bytes(),
            checked.bytes().len(),
        )?;
        Ok(checked.reference)
    }
}

/// One caller-selected publication. No worker, permit, ledger write or later re-read.
#[derive(Debug)]
pub struct RecordSnapshot(BTreeMap<Key, (RecordRef, Vec<u8>)>);
impl RecordSnapshot {
    pub fn capture(root: &std::path::Path, listed: &[RecordRef], limits: &Limits) -> Result<Self> {
        #[cfg(windows)]
        let root = &crate::store::windows::capture_root(root)?;
        let meta = std::fs::symlink_metadata(root)?;
        if !meta.is_dir() {
            return Err(crate::Error::Invalid(
                "lifecycle root must be an existing directory",
            ));
        }
        let limit = |key: Option<Key>, name| Refusal::new(Code::Limit, key, name);
        if listed.len() > limits.artifacts.max_files {
            return Err(limit(None, "/limits/max_files").into());
        }
        let names: Vec<_> = listed
            .iter()
            .map(|r| SealedArtifact {
                key: r.key.as_str(),
                bytes: &[],
            })
            .collect();
        ArtifactSet::new(&names, limits.artifacts).map_err(Refusal::from)?;
        let mut rows = BTreeMap::new();
        let mut total = 0_u64;
        for r in listed {
            if r.byte_len > limits.artifacts.max_file_bytes {
                return Err(limit(Some(r.key.clone()), "/limits/max_file_bytes").into());
            }
            total = total
                .checked_add(r.byte_len)
                .filter(|n| *n <= limits.artifacts.max_total_bytes)
                .ok_or_else(|| limit(Some(r.key.clone()), "/limits/max_total_bytes"))?;
            let raw = crate::store::read_object(
                root,
                &format!("lifecycle/{}.json", r.sha256),
                usize::try_from(r.byte_len).map_err(|_| limit(Some(r.key.clone()), "/byte_len"))?,
            )
            .map_err(|e| match e {
                crate::Error::Io(ref io) if io.kind() == std::io::ErrorKind::NotFound => {
                    crate::Error::Refusal(Refusal::new(
                        Code::MissingArtifact,
                        Some(r.key.clone()),
                        "",
                    ))
                }
                crate::Error::Invalid("stored object bound") => crate::Error::Refusal(
                    Refusal::new(Code::BindingMismatch, Some(r.key.clone()), "/byte_len"),
                ),
                other => other,
            })?;
            if raw.len() as u64 != r.byte_len || critx_wire::sha256_hex(&raw) != r.sha256 {
                return Err(Refusal::new(Code::BindingMismatch, Some(r.key.clone()), "").into());
            }
            rows.insert(r.key.clone(), (r.clone(), raw));
        }
        Ok(Self(rows))
    }
    pub fn references(&self) -> impl ExactSizeIterator<Item = &RecordRef> {
        self.0.values().map(|(r, _)| r)
    }
    pub fn bytes(&self, key: &Key) -> critx_protocol::P<&[u8]> {
        self.0
            .get(key)
            .map(|(_, b)| b.as_slice())
            .ok_or_else(|| Refusal::new(Code::MissingArtifact, Some(key.clone()), ""))
    }
    /// Fixed reader chosen by the caller, never by an artifact declaration.
    pub fn record(&self, expected: &str, key: &Key, limits: &Limits) -> critx_protocol::P<Record> {
        let (r, bytes) = self
            .0
            .get(key)
            .ok_or_else(|| Refusal::new(Code::MissingArtifact, Some(key.clone()), ""))?;
        if r.format != expected {
            return Err(Refusal::new(
                Code::BindingMismatch,
                Some(key.clone()),
                "/format",
            ));
        }
        critx_protocol::decode(expected, bytes, limits).map_err(|mut e| {
            e.key = Some(key.clone());
            e
        })
    }
}
