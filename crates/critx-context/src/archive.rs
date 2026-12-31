use crate::{
    CHUNK_BYTES, CanonicalCapture, CurationReceipt, Error, MAX_CAPTURE_BYTES, MAX_METADATA_BYTES,
    MAX_PAGE_ENTRIES, MAX_RANGE_BYTES, Projection, Result, Scope, Storage, decode, encode, hash,
    is_hash,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingMode {
    Writable,
    ReadOnlyRecovery,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub format: String,
    pub scope: Scope,
    /// Caller-generated fresh opaque ID. Import requires a different ID.
    pub nonce: String,
    pub mode: BindingMode,
    pub imported_from: Option<String>,
}
impl Binding {
    pub fn writable(scope: Scope, nonce: String) -> Result<Self> {
        let value = Self {
            format: "critx.context/1".into(),
            scope,
            nonce,
            mode: BindingMode::Writable,
            imported_from: None,
        };
        value.validate()?;
        Ok(value)
    }
    pub(crate) fn validate(&self) -> Result<()> {
        self.scope.validate()?;
        critx_wire::validate_identifier(&self.nonce, "binding nonce")?;
        if self.format != "critx.context/1"
            || self.imported_from.as_ref().is_some_and(|h| !is_hash(h))
            || ((self.mode == BindingMode::Writable) != self.imported_from.is_none())
        {
            return Err(Error::Binding);
        }
        Ok(())
    }
    pub fn id(&self) -> Result<String> {
        self.validate()?;
        Ok(hash(&encode(self)?))
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureRef {
    pub manifest: String,
    pub raw_sha256: String,
    pub bytes: usize,
    pub messages: usize,
}
impl CaptureRef {
    // Curation and logical transfer v1 describe normalized messages only.
    pub(crate) fn validate_messages(&self) -> Result<()> {
        self.validate()?;
        if self.messages == 0 {
            return Err(Error::Capture);
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if !is_hash(&self.manifest)
            || !is_hash(&self.raw_sha256)
            || (self.messages == 0 && self.bytes > crate::artifact::MAX_OBSERVATION_BYTES)
            || (self.messages != 0 && !(4..=MAX_CAPTURE_BYTES).contains(&self.bytes))
            || self.messages > 10_000
        {
            return Err(Error::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Chunk {
    pub id: String,
    pub bytes: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub format: String,
    pub origin: Scope,
    pub raw_sha256: String,
    pub bytes: usize,
    pub messages: usize,
    pub chunks: Vec<Chunk>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    pub latest: Option<String>,
    pub count: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub capture: CaptureRef,
    pub previous: Option<String>,
    pub ordinal: u64,
}

/// Published only for a link reached from an admitted journal, never from a
/// caller-supplied entry name (which could refer to an unpublished append).
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    binding: String,
    entry: String,
    ordinal: u64,
}

/// In-process cursor: not deserializable, not authority, invalid after head/binding change or reopen.
#[derive(Clone, Debug)]
pub struct StatusCursor {
    pub(crate) stamp: Stamp,
    pub(crate) next: Option<String>,
    pub(crate) remaining: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    instance: u64,
    binding: String,
    pub(crate) head: String,
}
#[derive(Debug)]
pub struct StatusPage {
    pub binding: Binding,
    pub captures: Vec<CaptureRef>,
    pub next: Option<StatusCursor>,
    /// Always false: status only authenticates entry metadata, not capture payloads.
    pub whole_archive_verified: bool,
    pub total_captures: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct RangeEvidence {
    pub manifest: String,
    pub offset: usize,
    pub bytes: usize,
    /// The raw digest declared by the authenticated manifest; not recomputed by this range read.
    pub declared_raw_sha256: String,
    pub authenticated_chunks: Vec<String>,
}
#[derive(Debug)]
pub struct RangePage {
    pub bytes: Vec<u8>,
    pub next_offset: Option<usize>,
    pub evidence: RangeEvidence,
}

#[derive(Debug)]
pub struct Archive<S: Storage> {
    pub(crate) store: S,
    pub(crate) binding: Binding,
    pub(crate) head: Head,
    pub(crate) stamp: Stamp,
    #[cfg(feature = "sqlite-index")]
    pub(crate) search_index: std::sync::Mutex<Option<rusqlite::Connection>>,
}
impl<S: Storage> Archive<S> {
    pub fn create(mut store: S, binding: Binding) -> Result<Self> {
        binding.validate()?;
        if binding.mode != BindingMode::Writable {
            return Err(Error::Binding);
        }
        store.admit_creation()?;
        store.put_immutable("binding.json", &encode(&binding)?)?;
        store.replace_head(&encode(&Head::default())?)?;
        store.publish()?;
        Self::open(store, &binding.scope)
    }
    pub fn open(store: S, expected: &Scope) -> Result<Self> {
        expected.validate()?;
        let binding_bytes = store
            .read("binding.json", MAX_METADATA_BYTES)?
            .ok_or(Error::Binding)?;
        let binding: Binding = decode(&binding_bytes, MAX_METADATA_BYTES)?;
        binding.validate()?;
        if encode(&binding)? != binding_bytes {
            return Err(Error::Binding);
        }
        if &binding.scope != expected {
            return Err(Error::Binding);
        }
        let bytes = store
            .read("head.json", MAX_METADATA_BYTES)?
            .ok_or(Error::Binding)?;
        let head: Head = decode(&bytes, MAX_METADATA_BYTES)?;
        if head.latest.as_ref().is_some_and(|id| !is_hash(id))
            || (head.count == 0) != head.latest.is_none()
        {
            return Err(Error::Integrity);
        }
        let stamp = Stamp {
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            binding: binding.id()?,
            head: hash(&bytes),
        };
        Ok(Self {
            store,
            binding,
            head,
            stamp,
            #[cfg(feature = "sqlite-index")]
            search_index: std::sync::Mutex::new(None),
        })
    }
    /// Attach only when the complete logical binding, including nonce/mode/provenance, matches.
    pub fn open_bound(store: S, expected: &Binding) -> Result<Self> {
        expected.validate()?;
        let archive = Self::open(store, &expected.scope)?;
        if &archive.binding != expected {
            return Err(Error::Binding);
        }
        Ok(archive)
    }
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
    pub fn into_storage(self) -> S {
        self.store
    }
    pub(crate) fn fresh(&self) -> Result<()> {
        let binding = self
            .store
            .read("binding.json", MAX_METADATA_BYTES)?
            .ok_or(Error::Binding)?;
        let head = self
            .store
            .read("head.json", MAX_METADATA_BYTES)?
            .ok_or(Error::Binding)?;
        if hash(&binding) != self.stamp.binding || hash(&head) != self.stamp.head {
            return Err(Error::Stale);
        }
        Ok(())
    }
    pub(crate) fn check_stamp(&self, stamp: &Stamp) -> Result<()> {
        self.fresh()?;
        if &self.stamp != stamp {
            return Err(Error::Stale);
        }
        Ok(())
    }
    pub(crate) fn object(&self, id: &str, suffix: &str, max: usize) -> Result<Vec<u8>> {
        if !is_hash(id) {
            return Err(Error::Integrity);
        }
        let bytes = self
            .store
            .read(&format!("{id}.{suffix}"), max)?
            .ok_or(Error::Missing)?;
        if hash(&bytes) != id {
            return Err(Error::Integrity);
        }
        Ok(bytes)
    }
    /// Number of entries at the attached head, for invalidating resident handles
    /// when a projection publishes one or more captures. Not a verification.
    #[must_use]
    pub fn capture_count(&self) -> u64 {
        self.head.count
    }

    /// Resolve a fold marker or saved manifest ID without scanning the journal.
    /// This authenticates metadata, not the source chunks or journal coverage.
    ///
    /// # Errors
    /// Rejects stale storage, malformed or missing manifests and foreign bindings.
    pub fn resolve(&self, id: &str) -> Result<CaptureRef> {
        self.fresh()?;
        let manifest = self.read_manifest(id)?;
        let capture = CaptureRef {
            manifest: id.to_owned(),
            raw_sha256: manifest.raw_sha256,
            bytes: manifest.bytes,
            messages: manifest.messages,
        };
        capture.validate()?;
        self.check_origin(&capture, &manifest.origin)?;
        Ok(capture)
    }
    fn read_manifest(&self, id: &str) -> Result<Manifest> {
        let manifest: Manifest = decode(
            &self.object(id, "manifest", MAX_METADATA_BYTES)?,
            MAX_METADATA_BYTES,
        )?;
        manifest.origin.validate()?;
        let valid = match manifest.format.as_str() {
            "critx.context.capture/1" => {
                manifest.messages > 0
                    && manifest.bytes <= MAX_CAPTURE_BYTES
                    && !manifest.chunks.is_empty()
                    && manifest.chunks.len() <= MAX_CAPTURE_BYTES.div_ceil(CHUNK_BYTES)
            }
            crate::artifact::OBSERVATION_SOURCE | crate::artifact::PI_SOURCE => {
                manifest.messages == 0
                    && manifest.bytes <= crate::artifact::MAX_OBSERVATION_BYTES
                    && manifest.chunks.len() == manifest.bytes.div_ceil(CHUNK_BYTES)
            }
            _ => false,
        };
        if !valid
            || manifest
                .chunks
                .iter()
                .any(|c| !is_hash(&c.id) || c.bytes == 0 || c.bytes > CHUNK_BYTES)
            || manifest
                .chunks
                .iter()
                .try_fold(0usize, |n, c| n.checked_add(c.bytes))
                != Some(manifest.bytes)
        {
            return Err(Error::Integrity);
        }
        Ok(manifest)
    }
    pub(crate) fn manifest(&self, capture: &CaptureRef) -> Result<Manifest> {
        capture.validate()?;
        let manifest = self.read_manifest(&capture.manifest)?;
        if manifest.raw_sha256 != capture.raw_sha256
            || manifest.bytes != capture.bytes
            || manifest.messages != capture.messages
        {
            return Err(Error::Integrity);
        }
        Ok(manifest)
    }
    /// Return the original capture manifest after verifying its binding and membership.
    ///
    /// # Errors
    /// Refuses stale archive state, invalid objects and foreign captures.
    pub fn authenticated_manifest(&self, capture: &CaptureRef) -> Result<Vec<u8>> {
        self.fresh()?;
        self.ensure_member(capture)?;
        self.object(&capture.manifest, "manifest", MAX_METADATA_BYTES)
    }

    pub(crate) fn ensure_member(&self, capture: &CaptureRef) -> Result<Manifest> {
        let manifest = self.manifest(capture)?;
        self.check_origin(capture, &manifest.origin)?;
        Ok(manifest)
    }
    fn check_origin(&self, capture: &CaptureRef, origin: &Scope) -> Result<()> {
        // Imported bindings authorize only roots explicitly listed in their transfer receipt.
        if let Some(import) = &self.binding.imported_from {
            let bytes = self.object(import, "transfer", MAX_METADATA_BYTES)?;
            let transfer: crate::TransferManifest = decode(&bytes, MAX_METADATA_BYTES)?;
            if !transfer.captures.contains(capture) {
                return Err(Error::Binding);
            }
        } else if origin != &self.binding.scope {
            return Err(Error::Binding);
        }
        Ok(())
    }
    pub fn capture(&mut self, capture: &CanonicalCapture) -> Result<CaptureRef> {
        self.fresh()?;
        if self.binding.mode != BindingMode::Writable {
            return Err(Error::ReadOnly);
        }
        let reference = self.stage_capture(capture)?;
        self.append(reference.clone())?;
        Ok(reference)
    }
    pub(crate) fn stage_capture(&mut self, capture: &CanonicalCapture) -> Result<CaptureRef> {
        let mut chunks = Vec::new();
        for bytes in capture.bytes().chunks(CHUNK_BYTES) {
            let id = hash(bytes);
            self.store.put_immutable(&format!("{id}.chunk"), bytes)?;
            chunks.push(Chunk {
                id,
                bytes: bytes.len(),
            });
        }
        let manifest = Manifest {
            format: "critx.context.capture/1".into(),
            origin: self.binding.scope.clone(),
            raw_sha256: capture.raw_sha256(),
            bytes: capture.bytes().len(),
            messages: capture.message_count(),
            chunks,
        };
        self.stage_manifest(manifest)
    }
    pub(crate) fn stage_manifest(&mut self, manifest: Manifest) -> Result<CaptureRef> {
        let bytes = encode(&manifest)?;
        let id = hash(&bytes);
        self.store
            .put_immutable(&format!("{id}.manifest"), &bytes)?;
        let reference = CaptureRef {
            manifest: id,
            raw_sha256: manifest.raw_sha256,
            bytes: manifest.bytes,
            messages: manifest.messages,
        };
        reference.validate()?;
        Ok(reference)
    }
    pub(crate) fn append(&mut self, capture: CaptureRef) -> Result<()> {
        self.append_batch([capture])
    }
    // Stage all links first. A failed pair must never expose only half a session.
    pub(crate) fn append_batch(
        &mut self,
        captures: impl IntoIterator<Item = CaptureRef>,
    ) -> Result<()> {
        let mut head = self.head.clone();
        for capture in captures {
            let count = head.count.checked_add(1).ok_or(Error::Limit)?;
            let entry = Entry {
                capture,
                previous: head.latest,
                ordinal: count,
            };
            let bytes = encode(&entry)?;
            let id = hash(&bytes);
            self.store.put_immutable(&format!("{id}.entry"), &bytes)?;
            head = Head {
                latest: Some(id),
                count,
            };
        }
        let bytes = encode(&head)?;
        self.store.replace_head(&bytes)?;
        self.head = head;
        self.stamp.head = hash(&bytes);
        Ok(())
    }
    pub fn status(&self, cursor: Option<&StatusCursor>, limit: usize) -> Result<StatusPage> {
        self.fresh()?;
        crate::check_limit("status", "entries", limit, 1..=MAX_PAGE_ENTRIES)?;
        let (mut next, mut remaining) = if let Some(cursor) = cursor {
            self.check_stamp(&cursor.stamp)?;
            (cursor.next.clone(), cursor.remaining)
        } else {
            (self.head.latest.clone(), self.head.count)
        };
        let mut captures = Vec::new();
        while captures.len() < limit {
            let Some(id) = next.take() else { break };
            let entry: Entry = decode(
                &self.object(&id, "entry", MAX_METADATA_BYTES)?,
                MAX_METADATA_BYTES,
            )?;
            entry.capture.validate()?;
            if entry.ordinal != remaining
                || remaining == 0
                || entry.previous.as_ref().is_some_and(|p| !is_hash(p))
            {
                return Err(Error::Integrity);
            }
            remaining -= 1;
            next = entry.previous;
            if (remaining == 0) != next.is_none() {
                return Err(Error::Integrity);
            }
            captures.push(entry.capture);
        }
        Ok(StatusPage {
            binding: self.binding.clone(),
            captures,
            next: next.map(|id| StatusCursor {
                stamp: self.stamp.clone(),
                next: Some(id),
                remaining,
            }),
            whole_archive_verified: false,
            total_captures: self.head.count,
        })
    }
    /// Page older metadata across restarts. Only this explicit operation saves
    /// an immutable continuation; it neither advances the head nor saves a job.
    /// Later appends do not change the suffix named by an existing checkpoint.
    ///
    /// # Errors
    /// Rejects read-only bindings, missing or foreign checkpoints, invalid page
    /// sizes, stale storage, corrupt journal links and failed publication.
    pub fn checkpoint(
        &mut self,
        resume: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<CaptureRef>, Option<String>)> {
        if self.binding.mode != BindingMode::Writable {
            return Err(Error::ReadOnly);
        }
        let start = if let Some(id) = resume {
            self.fresh()?;
            let saved: Checkpoint = decode(
                &self.object(id, "checkpoint", MAX_METADATA_BYTES)?,
                MAX_METADATA_BYTES,
            )?;
            if saved.binding != self.stamp.binding || saved.ordinal >= self.head.count {
                return Err(Error::Binding);
            }
            Some(StatusCursor {
                stamp: self.stamp.clone(),
                next: Some(saved.entry),
                remaining: saved.ordinal,
            })
        } else {
            None
        };
        let page = self.status(start.as_ref(), limit)?;
        let next = if let Some(cursor) = page.next {
            let bytes = encode(&Checkpoint {
                binding: self.stamp.binding.clone(),
                entry: cursor.next.ok_or(Error::Integrity)?,
                ordinal: cursor.remaining,
            })?;
            let id = hash(&bytes);
            self.store
                .put_immutable(&format!("{id}.checkpoint"), &bytes)?;
            Some(id)
        } else {
            None
        };
        Ok((page.captures, next))
    }

    /// Authenticates complete touched chunks and the manifest. Does not establish whole-source SHA256.
    pub fn read_range(
        &self,
        capture: &CaptureRef,
        offset: usize,
        limit: usize,
    ) -> Result<RangePage> {
        self.fresh()?;
        let manifest = self.ensure_member(capture)?;
        crate::check_limit("peek", "bytes", limit, 1..=MAX_RANGE_BYTES)?;
        crate::bound("peek", "offset", offset, capture.bytes)?;
        let end = offset.saturating_add(limit).min(capture.bytes);
        let mut output = Vec::with_capacity(end - offset);
        let mut authenticated_chunks = Vec::new();
        let mut position = 0;
        for chunk in manifest.chunks {
            let chunk_end = position + chunk.bytes;
            if position < end && chunk_end > offset {
                let bytes = self.object(&chunk.id, "chunk", CHUNK_BYTES)?;
                if bytes.len() != chunk.bytes {
                    return Err(Error::Integrity);
                }
                output.extend_from_slice(
                    &bytes[offset.saturating_sub(position)..end.min(chunk_end) - position],
                );
                authenticated_chunks.push(chunk.id);
            }
            position = chunk_end;
        }
        Ok(RangePage {
            bytes: output,
            next_offset: (end < capture.bytes).then_some(end),
            evidence: RangeEvidence {
                manifest: capture.manifest.clone(),
                offset,
                bytes: end - offset,
                declared_raw_sha256: capture.raw_sha256.clone(),
                authenticated_chunks,
            },
        })
    }
    /// Read whole UTF-8 characters and report the next byte offset.
    ///
    /// # Errors
    /// Refuses invalid ranges, corrupt chunks and starts inside a character.
    pub fn read_text(
        &self,
        capture: &CaptureRef,
        offset: usize,
        limit: usize,
    ) -> Result<(String, Option<usize>)> {
        let page = crate::search::peek_text(self, capture, offset, limit)?;
        Ok((page.text, page.next_offset))
    }

    /// Read all bounded source chunks and check their aggregate digest.
    /// # Errors
    /// Refuses stale storage, missing capture membership or corrupt chunks.
    pub fn authenticated_bytes(&self, capture: &CaptureRef) -> Result<Vec<u8>> {
        self.fresh()?;
        let manifest = self.ensure_member(capture)?;
        let mut bytes = Vec::with_capacity(capture.bytes);
        for chunk in manifest.chunks {
            let payload = self.object(&chunk.id, "chunk", CHUNK_BYTES)?;
            if payload.len() != chunk.bytes {
                return Err(Error::Integrity);
            }
            bytes.extend_from_slice(&payload);
        }
        if hash(&bytes) != capture.raw_sha256 {
            return Err(Error::Integrity);
        }
        Ok(bytes)
    }
    /// Project a canonical message source with optional recorded exclusions.
    ///
    /// # Errors
    /// Refuses raw streams, unauthenticated messages and unbound curation receipts.
    pub fn project(
        &self,
        capture: &CaptureRef,
        receipt: Option<&CurationReceipt>,
    ) -> Result<Projection> {
        capture.validate_messages()?;
        let bytes = self.authenticated_bytes(capture)?;
        let mut messages = crate::capture::decode_messages(&bytes)?;
        if messages.len() != capture.messages {
            return Err(Error::Integrity);
        }
        let receipt_id = if let Some(receipt) = receipt {
            receipt.validate()?;
            if !self.receipt_scope_allowed(receipt)? || &receipt.capture != capture {
                return Err(Error::Binding);
            }
            let id = receipt.id()?;
            if &self.curation(&id)? != receipt {
                return Err(Error::Binding);
            }
            for index in receipt.excluded_messages.iter().rev() {
                messages.remove(*index);
            }
            Some(id)
        } else {
            None
        };
        Ok(Projection {
            capture: capture.clone(),
            receipt_id,
            messages,
        })
    }
    pub fn record_curation(&mut self, receipt: &CurationReceipt) -> Result<String> {
        self.fresh()?;
        if self.binding.mode != BindingMode::Writable {
            return Err(Error::ReadOnly);
        }
        receipt.validate()?;
        self.ensure_member(&receipt.capture)?;
        if receipt.scope != self.binding.scope {
            return Err(Error::Binding);
        }
        let id = receipt.id()?;
        self.store
            .put_immutable(&format!("{id}.curation"), &encode(receipt)?)?;
        Ok(id)
    }
    fn receipt_scope_allowed(&self, receipt: &CurationReceipt) -> Result<bool> {
        Ok(receipt.scope == self.binding.scope
            || (self.binding.imported_from.is_some()
                && receipt.scope == self.manifest(&receipt.capture)?.origin))
    }
    pub fn curation(&self, id: &str) -> Result<CurationReceipt> {
        self.fresh()?;
        let receipt: CurationReceipt = decode(
            &self.object(id, "curation", MAX_METADATA_BYTES)?,
            MAX_METADATA_BYTES,
        )?;
        receipt.validate()?;
        self.ensure_member(&receipt.capture)?;
        if !self.receipt_scope_allowed(&receipt)? {
            return Err(Error::Binding);
        }
        Ok(receipt)
    }
}

#[cfg(test)]
#[test]
fn checkpoint_rejects_a_foreign_binding_even_when_metadata_is_copied() -> Result<()> {
    use crate::{MemoryStorage, ScopeKind};
    let scope = Scope {
        installation: "test".into(),
        subject: ScopeKind::Session("session".into()),
    };
    let make = |nonce: &str| {
        Archive::create(
            MemoryStorage::new(),
            Binding::writable(scope.clone(), nonce.into())?,
        )
    };
    let mut a = make("one")?;
    let mut b = make("two")?;
    let source = CanonicalCapture::from_canonical_json(b"[{}]".to_vec())?;
    for _ in 0..2 {
        a.capture(&source)?;
        b.capture(&source)?;
    }
    let (_, next) = a.checkpoint(None, 1)?;
    let id = next.ok_or(Error::Missing)?;
    let name = format!("{id}.checkpoint");
    let bytes = a
        .store
        .read(&name, MAX_METADATA_BYTES)?
        .ok_or(Error::Missing)?;
    b.store.put_immutable(&name, &bytes)?;
    assert!(matches!(b.checkpoint(Some(&id), 1), Err(Error::Binding)));
    Ok(())
}
