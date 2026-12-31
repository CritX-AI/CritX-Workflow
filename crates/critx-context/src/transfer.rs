use crate::{
    Archive, Binding, BindingMode, CHUNK_BYTES, CaptureRef, CurationReceipt, Error,
    MAX_METADATA_BYTES, MAX_TRANSFER_BYTES, MAX_TRANSFER_OBJECTS, Result, Scope, Storage, decode,
    encode, hash, is_hash,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingDisposition {
    Reject,
    RecordMissing,
}
#[derive(Clone, Debug)]
pub struct TransferSelection {
    pub captures: Vec<CaptureRef>,
    pub curation_receipts: Vec<String>,
    pub missing: MissingDisposition,
}
/// Host-supplied authorization decision, not established by memory or manifest content.
#[derive(Clone, Debug)]
pub struct ExportGrant {
    pub source_binding: String,
    pub authorized_scope: Scope,
    pub exporter: String,
    pub max_bytes: usize,
    pub max_objects: usize,
}
/// Exact trust pin supplied by the receiving host after its authorization decision.
#[derive(Clone, Debug)]
pub struct ImportGrant {
    pub trusted_manifest_sha256: String,
    pub expected_source_binding: String,
    pub expected_exporter: String,
    pub target_scope: Scope,
    pub new_binding_nonce: String,
    pub allow_recorded_missing: bool,
    pub max_bytes: usize,
    pub max_objects: usize,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectIdentity {
    pub sha256: String,
    pub kind: ObjectKind,
    pub bytes: usize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Manifest,
    Chunk,
    Curation,
}
impl ObjectKind {
    pub(crate) fn suffix(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Chunk => "chunk",
            Self::Curation => "curation",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferManifest {
    pub format: String,
    pub source: Binding,
    pub source_binding_sha256: String,
    pub exporter: String,
    pub captures: Vec<CaptureRef>,
    pub curation_receipts: Vec<String>,
    pub missing_captures: Vec<CaptureRef>,
    pub missing_receipts: Vec<String>,
    pub missing_disposition: MissingDisposition,
    pub objects: Vec<ObjectIdentity>,
}
#[derive(Clone, Debug)]
pub struct TransferObject {
    pub identity: ObjectIdentity,
    pub bytes: Vec<u8>,
}
/// Logical object bundle, never a filesystem tree, catalog or live database copy.
#[derive(Clone, Debug)]
pub struct TransferBundle {
    pub manifest_bytes: Vec<u8>,
    pub objects: Vec<TransferObject>,
}
impl TransferBundle {
    pub fn manifest_sha256(&self) -> String {
        hash(&self.manifest_bytes)
    }
    pub fn manifest(&self) -> Result<TransferManifest> {
        decode(&self.manifest_bytes, MAX_METADATA_BYTES)
    }
}
fn limits(bytes: usize, objects: usize) -> Result<()> {
    if bytes == 0 || bytes > MAX_TRANSFER_BYTES || objects == 0 || objects > MAX_TRANSFER_OBJECTS {
        return Err(Error::Limit);
    }
    Ok(())
}
fn insert_object(
    objects: &mut BTreeMap<(ObjectKind, String), TransferObject>,
    kind: ObjectKind,
    id: &str,
    bytes: Vec<u8>,
) -> Result<()> {
    if !is_hash(id) || hash(&bytes) != id {
        return Err(Error::Integrity);
    }
    let key = (kind, id.to_owned());
    if let Some(existing) = objects.get(&key) {
        if existing.bytes != bytes {
            return Err(Error::Integrity);
        }
    } else {
        if objects.len() >= MAX_TRANSFER_OBJECTS {
            return Err(Error::Limit);
        }
        objects.insert(
            key,
            TransferObject {
                identity: ObjectIdentity {
                    sha256: id.into(),
                    kind,
                    bytes: bytes.len(),
                },
                bytes,
            },
        );
    }
    Ok(())
}
impl<S: Storage> Archive<S> {
    pub fn export(
        &self,
        selection: &TransferSelection,
        grant: &ExportGrant,
    ) -> Result<TransferBundle> {
        self.fresh()?;
        limits(grant.max_bytes, grant.max_objects)?;
        grant.authorized_scope.validate()?;
        critx_wire::validate_identifier(&grant.exporter, "exporter")?;
        if grant.source_binding != self.binding.id()?
            || grant.authorized_scope != self.binding.scope
        {
            return Err(Error::Unauthorized);
        }
        if selection.captures.is_empty()
            || selection.captures.len() + selection.curation_receipts.len() > MAX_TRANSFER_OBJECTS
        {
            return Err(Error::Limit);
        }
        let mut objects = BTreeMap::new();
        let mut captures = Vec::new();
        let mut missing_captures = Vec::new();
        let mut seen = BTreeSet::new();
        for capture in &selection.captures {
            capture.validate_messages()?;
            if !seen.insert(capture.manifest.clone()) {
                return Err(Error::Integrity);
            }
            let result = (|| {
                let manifest = self.ensure_member(capture)?;
                // Verify complete capture identity and canonical capture semantics before export.
                self.project(capture, None)?;
                let mut selected = Vec::new();
                selected.push((
                    ObjectKind::Manifest,
                    capture.manifest.clone(),
                    self.object(&capture.manifest, "manifest", MAX_METADATA_BYTES)?,
                ));
                for chunk in manifest.chunks {
                    let bytes = self.object(&chunk.id, "chunk", CHUNK_BYTES)?;
                    if bytes.len() != chunk.bytes {
                        return Err(Error::Integrity);
                    }
                    selected.push((ObjectKind::Chunk, chunk.id, bytes));
                }
                Ok(selected)
            })();
            match result {
                Ok(selected) => {
                    for (kind, id, bytes) in selected {
                        insert_object(&mut objects, kind, &id, bytes)?;
                    }
                    captures.push(capture.clone());
                }
                Err(Error::Missing) if selection.missing == MissingDisposition::RecordMissing => {
                    missing_captures.push(capture.clone())
                }
                Err(error) => return Err(error),
            }
            check_total(&objects, grant.max_bytes, grant.max_objects)?;
        }
        let mut receipts = Vec::new();
        let mut missing_receipts = Vec::new();
        let mut seen_receipts = BTreeSet::new();
        for id in &selection.curation_receipts {
            if !is_hash(id) || !seen_receipts.insert(id.clone()) {
                return Err(Error::Integrity);
            }
            match self.curation(id) {
                Ok(receipt) => {
                    if !captures.contains(&receipt.capture) {
                        return Err(Error::Binding);
                    }
                    insert_object(&mut objects, ObjectKind::Curation, id, encode(&receipt)?)?;
                    receipts.push(id.clone());
                }
                Err(Error::Missing) if selection.missing == MissingDisposition::RecordMissing => {
                    missing_receipts.push(id.clone())
                }
                Err(error) => return Err(error),
            }
            check_total(&objects, grant.max_bytes, grant.max_objects)?;
        }
        let objects: Vec<_> = objects.into_values().collect();
        let manifest = TransferManifest {
            format: "critx.context.transfer/1".into(),
            source: self.binding.clone(),
            source_binding_sha256: self.binding.id()?,
            exporter: grant.exporter.clone(),
            captures,
            curation_receipts: receipts,
            missing_captures,
            missing_receipts,
            missing_disposition: selection.missing,
            objects: objects
                .iter()
                .map(|object| object.identity.clone())
                .collect(),
        };
        let manifest_bytes = encode(&manifest)?;
        if manifest_bytes.len() > MAX_METADATA_BYTES
            || objects
                .iter()
                .map(|o| o.bytes.len())
                .sum::<usize>()
                .checked_add(manifest_bytes.len())
                .is_none_or(|total| total > grant.max_bytes)
        {
            return Err(Error::Limit);
        }
        Ok(TransferBundle {
            manifest_bytes,
            objects,
        })
    }
    /// Destination MUST be an empty private staging capability. Native publication
    /// is a complete atomic no-replace directory binding. Every import is recovery-only.
    pub fn import(
        mut destination: S,
        bundle: &TransferBundle,
        grant: &ImportGrant,
    ) -> Result<Self> {
        limits(grant.max_bytes, grant.max_objects)?;
        // Bound owned caller input before hashing, decoding or staging any bytes.
        if bundle.manifest_bytes.len() > MAX_METADATA_BYTES
            || bundle.objects.len() > grant.max_objects
            || bundle
                .objects
                .iter()
                .any(|object| object.bytes.len() > CHUNK_BYTES)
            || bundle
                .objects
                .iter()
                .try_fold(bundle.manifest_bytes.len(), |total, object| {
                    total.checked_add(object.bytes.len())
                })
                .is_none_or(|total| total > grant.max_bytes)
        {
            return Err(Error::Limit);
        }
        grant.target_scope.validate()?;
        critx_wire::validate_identifier(&grant.new_binding_nonce, "new binding nonce")?;
        critx_wire::validate_identifier(&grant.expected_exporter, "exporter")?;
        if !is_hash(&grant.trusted_manifest_sha256)
            || !is_hash(&grant.expected_source_binding)
            || bundle.manifest_sha256() != grant.trusted_manifest_sha256
        {
            return Err(Error::Unauthorized);
        }
        destination.admit_creation()?;
        let manifest = bundle.manifest()?;
        manifest.source.validate()?;
        if manifest.format != "critx.context.transfer/1"
            || manifest.source_binding_sha256 != manifest.source.id()?
            || manifest.source_binding_sha256 != grant.expected_source_binding
            || manifest.exporter != grant.expected_exporter
            || manifest.source.nonce == grant.new_binding_nonce
        {
            return Err(Error::Unauthorized);
        }
        if (!manifest.missing_captures.is_empty() || !manifest.missing_receipts.is_empty())
            && (!grant.allow_recorded_missing
                || manifest.missing_disposition != MissingDisposition::RecordMissing)
        {
            return Err(Error::Missing);
        }
        if bundle.objects.len() > grant.max_objects
            || bundle.objects.len() != manifest.objects.len()
            || manifest.captures.len()
                + manifest.missing_captures.len()
                + manifest.curation_receipts.len()
                + manifest.missing_receipts.len()
                > MAX_TRANSFER_OBJECTS
        {
            return Err(Error::Limit);
        }
        let mut total = bundle.manifest_bytes.len();
        let mut objects = BTreeMap::new();
        for (object, expected) in bundle.objects.iter().zip(&manifest.objects) {
            total = total.checked_add(object.bytes.len()).ok_or(Error::Limit)?;
            if total > grant.max_bytes
                || &object.identity != expected
                || expected.bytes != object.bytes.len()
                || !is_hash(&expected.sha256)
                || hash(&object.bytes) != expected.sha256
            {
                return Err(Error::Integrity);
            }
            let maximum = if expected.kind == ObjectKind::Chunk {
                CHUNK_BYTES
            } else {
                MAX_METADATA_BYTES
            };
            if expected.bytes == 0 || expected.bytes > maximum {
                return Err(Error::Limit);
            }
            if objects
                .insert((expected.kind, expected.sha256.clone()), object)
                .is_some()
            {
                return Err(Error::Integrity);
            }
        }
        let mut required = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for capture in &manifest.captures {
            capture.validate_messages()?;
            if !roots.insert(capture.manifest.clone()) {
                return Err(Error::Integrity);
            }
            required.insert((ObjectKind::Manifest, capture.manifest.clone()));
            let object = objects
                .get(&(ObjectKind::Manifest, capture.manifest.clone()))
                .ok_or(Error::Missing)?;
            let source: crate::archive::Manifest = decode(&object.bytes, MAX_METADATA_BYTES)?;
            // Validate source scopes. Re-exports retain original capture provenance;
            // explicit trusted transfer identity, not an inferred host identity, admits it.
            source.origin.validate()?;
            if manifest.source.mode == BindingMode::Writable
                && source.origin != manifest.source.scope
            {
                return Err(Error::Binding);
            }
            for chunk in source.chunks {
                required.insert((ObjectKind::Chunk, chunk.id));
            }
        }
        for capture in &manifest.missing_captures {
            capture.validate_messages()?;
            if !roots.insert(capture.manifest.clone()) {
                return Err(Error::Integrity);
            }
        }
        let mut receipts = BTreeSet::new();
        for id in &manifest.curation_receipts {
            if !is_hash(id) || !receipts.insert(id.clone()) {
                return Err(Error::Integrity);
            }
            required.insert((ObjectKind::Curation, id.clone()));
            let object = objects
                .get(&(ObjectKind::Curation, id.clone()))
                .ok_or(Error::Missing)?;
            let receipt: CurationReceipt = decode(&object.bytes, MAX_METADATA_BYTES)?;
            receipt.validate()?;
            if !manifest.captures.contains(&receipt.capture) {
                return Err(Error::Binding);
            }
            let captured = objects
                .get(&(ObjectKind::Manifest, receipt.capture.manifest.clone()))
                .ok_or(Error::Missing)?;
            let captured: crate::archive::Manifest = decode(&captured.bytes, MAX_METADATA_BYTES)?;
            if receipt.scope != manifest.source.scope && receipt.scope != captured.origin {
                return Err(Error::Binding);
            }
        }
        for id in &manifest.missing_receipts {
            if !is_hash(id) || !receipts.insert(id.clone()) {
                return Err(Error::Integrity);
            }
        }
        if required.len() != objects.len() || required.iter().any(|key| !objects.contains_key(key))
        {
            return Err(Error::Integrity);
        }
        // Only immutable, verified, allowlisted logical object names are materialized.
        // No imported path, archive link, DB file, cursor or verification checkpoint is accepted.
        for object in &bundle.objects {
            destination.put_immutable(
                &format!(
                    "{}.{}",
                    object.identity.sha256,
                    object.identity.kind.suffix()
                ),
                &object.bytes,
            )?;
        }
        let transfer_id = bundle.manifest_sha256();
        destination.put_immutable(&format!("{transfer_id}.transfer"), &bundle.manifest_bytes)?;
        let binding = Binding {
            format: "critx.context/1".into(),
            scope: grant.target_scope.clone(),
            nonce: grant.new_binding_nonce.clone(),
            mode: BindingMode::ReadOnlyRecovery,
            imported_from: Some(transfer_id),
        };
        binding.validate()?;
        destination.put_immutable("binding.json", &encode(&binding)?)?;
        destination.replace_head(&encode(&crate::archive::Head::default())?)?;
        let mut archive = Self::open(destination, &grant.target_scope)?;
        for capture in &manifest.captures {
            // Validate all manifests, chunks, whole-source digest and canonical bytes
            // while still private. A failure cannot expose a partial import binding.
            archive.project(capture, None)?;
            archive.append(capture.clone())?;
        }
        archive.store.publish()?;
        Ok(archive)
    }
}
fn check_total(
    objects: &BTreeMap<(ObjectKind, String), TransferObject>,
    bytes: usize,
    count: usize,
) -> Result<()> {
    if objects.len() > count
        || objects
            .values()
            .try_fold(0usize, |total, object| {
                total.checked_add(object.bytes.len())
            })
            .is_none_or(|n| n > bytes)
    {
        return Err(Error::Limit);
    }
    Ok(())
}
