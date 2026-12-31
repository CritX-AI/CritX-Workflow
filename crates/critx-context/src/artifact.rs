//! Stream producer output into immutable chunks before exposing any preview.
use crate::{
    Archive, BindingMode, CHUNK_BYTES, CaptureRef, Error, Result, Storage,
    archive::{Chunk, Manifest},
    bound, encode, hash,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const INLINE_BYTES: usize = 4096;
pub const MAX_OBSERVATION_BYTES: usize = 64 * 1024 * 1024;
pub const PREVIEW_BYTES: usize = 2048;
pub(crate) const OBSERVATION_SOURCE: &str = "critx.context.observation-source/1";
pub(crate) const PI_SOURCE: &str = "critx.context.pi-jsonl/1";
const EDGE: usize = 448;
const DIAGNOSTICS: usize = 896;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    HostVisibleOnly,
    Truncated,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReceipt {
    pub format: String,
    pub manifest: String,
    pub raw_sha256: String,
    pub bytes: usize,
    pub exit_code: Option<i32>,
    pub completeness: Completeness,
    pub preview: String,
}

#[derive(Debug, Default)]
struct Preview {
    head: Vec<u8>,
    tail: Vec<u8>,
    line: Vec<u8>,
    diagnostics: String,
}

fn prefix(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap_or_else(|e| {
        std::str::from_utf8(bytes.split_at(e.valid_up_to()).0).unwrap_or_default()
    })
}

impl Preview {
    fn end_line(&mut self) {
        let line = prefix(&self.line).trim();
        if [
            "error",
            "warning",
            "FAILED",
            "failures:",
            "panicked",
            "test result:",
            "fatal:",
            "Exception",
        ]
        .iter()
        .any(|needle| line.contains(needle))
            && self.diagnostics.len() < DIAGNOSTICS
        {
            let room = DIAGNOSTICS - self.diagnostics.len() - 1;
            self.diagnostics
                .push_str(line.split_at(line.floor_char_boundary(room)).0);
            self.diagnostics.push('\n');
        }
        self.line.clear();
    }
    fn observe(&mut self, bytes: &[u8]) {
        self.head.extend(bytes.iter().take(EDGE - self.head.len()));
        // Rotate only once per producer batch, including one-byte writes.
        if bytes.len() >= EDGE {
            self.tail.clear();
        } else {
            self.tail
                .drain(..(self.tail.len() + bytes.len()).saturating_sub(EDGE));
        }
        self.tail
            .extend_from_slice(bytes.split_at(bytes.len().saturating_sub(EDGE)).1);
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.diagnostics.len() == DIAGNOSTICS {
                break;
            }
            self.line.extend(part.iter().take(512 - self.line.len()));
            if part.last() == Some(&b'\n') {
                self.end_line();
            }
        }
    }
    fn render(mut self, bytes: usize, code: Option<i32>, completeness: Completeness) -> String {
        self.end_line();
        let head = prefix(&self.head);
        let mut tail = self.tail.as_slice();
        while tail.first().is_some_and(|b| b & 0xc0 == 0x80) {
            tail = tail.split_at(1).1;
        }
        let start = bytes - tail.len();
        let tail = prefix(tail);
        let disposition = code.map_or_else(|| "unknown".into(), |n| n.to_string());
        let mut text = format!(
            "exit={disposition} {completeness:?}\n{}head[0..{}] {head}\ntail[{start}..{}] {tail}",
            self.diagnostics,
            head.len(),
            start + tail.len()
        );
        text.truncate(text.floor_char_boundary(PREVIEW_BYTES));
        text
    }
}

/// A failed append poisons the writer. Dropping it leaves no journal entry.
#[derive(Debug)]
pub struct ObservationWriter<'a, S: Storage> {
    archive: &'a mut Archive<S>,
    pending: Vec<u8>,
    chunks: Vec<Chunk>,
    digest: Sha256,
    bytes: usize,
    preview: Preview,
    failed: bool,
}

/// Begin capturing any output, including an empty stream.
///
/// # Errors
/// Refuses a stale or recovery binding.
pub fn begin_observation<S: Storage>(archive: &mut Archive<S>) -> Result<ObservationWriter<'_, S>> {
    archive.fresh()?;
    if archive.binding.mode != BindingMode::Writable {
        return Err(Error::ReadOnly);
    }
    Ok(ObservationWriter {
        archive,
        pending: Vec::with_capacity(CHUNK_BYTES),
        chunks: Vec::new(),
        digest: Sha256::new(),
        bytes: 0,
        preview: Preview::default(),
        failed: false,
    })
}

impl<S: Storage> ObservationWriter<'_, S> {
    /// The producer should replace the inline payload with a receipt above 4 KiB.
    #[must_use]
    pub fn exceeds_inline_limit(&self) -> bool {
        self.bytes > INLINE_BYTES
    }

    fn flush(&mut self) -> Result<()> {
        if !self.pending.is_empty() {
            let id = hash(&self.pending);
            self.archive
                .store
                .put_immutable(&format!("{id}.chunk"), &self.pending)?;
            self.chunks.push(Chunk {
                id,
                bytes: self.pending.len(),
            });
            self.pending.clear();
        }
        Ok(())
    }

    /// # Errors
    /// Refuses failed writers, excess input and failed chunk publication.
    pub fn append(&mut self, mut bytes: &[u8]) -> Result<()> {
        if self.failed {
            return Err(Error::Integrity);
        }
        self.failed = true;
        self.bytes = self.bytes.saturating_add(bytes.len());
        bound("observation", "bytes", self.bytes, MAX_OBSERVATION_BYTES)?;
        self.digest.update(bytes);
        self.preview.observe(bytes);
        while !bytes.is_empty() {
            let (next, rest) = bytes.split_at(bytes.len().min(CHUNK_BYTES - self.pending.len()));
            self.pending.extend_from_slice(next);
            if self.pending.len() == CHUNK_BYTES {
                self.flush()?;
            }
            bytes = rest;
        }
        self.failed = false;
        Ok(())
    }

    pub(crate) fn stage(&mut self, format: &str) -> Result<CaptureRef> {
        if self.failed {
            return Err(Error::Integrity);
        }
        self.archive.fresh()?;
        self.flush()?;
        self.archive.stage_manifest(Manifest {
            format: format.into(),
            origin: self.archive.binding.scope.clone(),
            raw_sha256: format!("{:x}", self.digest.clone().finalize()),
            bytes: self.bytes,
            messages: 0,
            chunks: std::mem::take(&mut self.chunks),
        })
    }

    /// # Errors
    /// Returns no receipt unless the manifest, observation and head all publish.
    pub fn finish(
        mut self,
        exit_code: Option<i32>,
        completeness: Completeness,
    ) -> Result<ArtifactReceipt> {
        let preview = std::mem::take(&mut self.preview).render(self.bytes, exit_code, completeness);
        let capture = self.stage(OBSERVATION_SOURCE)?;
        let receipt = ArtifactReceipt {
            format: "critx.context.observation/1".into(),
            manifest: capture.manifest.clone(),
            raw_sha256: capture.raw_sha256.clone(),
            bytes: capture.bytes,
            exit_code,
            completeness,
            preview,
        };
        let encoded = encode(&receipt)?;
        self.archive
            .store
            .put_immutable(&format!("{}.observation", hash(&encoded)), &encoded)?;
        self.archive.append(capture)?;
        Ok(receipt)
    }

    pub fn abort(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, MemoryStorage, Scope, ScopeKind};
    #[derive(Debug, Default)]
    struct FaultStore(MemoryStorage, bool);
    impl Storage for FaultStore {
        fn read(&self, name: &str, maximum: usize) -> Result<Option<Vec<u8>>> {
            self.0.read(name, maximum)
        }
        fn put_immutable(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
            if self.1
                && std::path::Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext == "chunk")
            {
                return Err(Error::Busy);
            }
            self.0.put_immutable(name, bytes)
        }
        fn replace_head(&mut self, bytes: &[u8]) -> Result<()> {
            if self.1 {
                return Err(Error::Busy);
            }
            self.0.replace_head(bytes)
        }
        fn admit_creation(&self) -> Result<()> {
            self.0.admit_creation()
        }
        fn publish(&mut self) -> Result<()> {
            self.0.publish()
        }
    }

    fn archive() -> Result<Archive<FaultStore>> {
        Archive::create(
            FaultStore::default(),
            Binding::writable(
                Scope {
                    installation: "test".into(),
                    subject: ScopeKind::Session("session".into()),
                },
                "nonce".into(),
            )?,
        )
    }

    #[test]
    fn stream_is_independent_of_producer_boundaries() -> Result<()> {
        let mut archive = archive()?;
        let source = format!(
            "{}\nerror[E0101] at src/main.rs\ntest result: FAILED\n{}",
            "世".repeat(90_000),
            "🌎".repeat(1000)
        );
        let mut writer = begin_observation(&mut archive)?;
        for part in source.as_bytes().chunks(17) {
            writer.append(part)?;
        }
        assert!(writer.exceeds_inline_limit());
        let receipt = writer.finish(Some(1), Completeness::Truncated)?;
        assert!(receipt.preview.len() <= PREVIEW_BYTES);
        for term in ["exit=1", "E0101", "FAILED", "世", "🌎"] {
            assert!(receipt.preview.contains(term));
        }
        let capture = archive.resolve(&receipt.manifest)?;
        assert_eq!(capture.raw_sha256, hash(source.as_bytes()));
        assert_eq!(archive.manifest(&capture)?.chunks.len(), 2);
        let mut verification = archive.begin_source_verification(&capture)?;
        assert!(
            archive
                .verify_source_step(&mut verification, 2)?
                .complete
                .is_some()
        );
        let mut writer = begin_observation(&mut archive)?;
        writer.append(source.as_bytes())?;
        assert_eq!(writer.finish(Some(1), Completeness::Truncated)?, receipt);
        Ok(())
    }

    #[test]
    fn abort_failure_and_empty_output() -> Result<()> {
        let mut archive = archive()?;
        let mut writer = begin_observation(&mut archive)?;
        writer.append(&vec![0; CHUNK_BYTES])?;
        writer.abort();
        archive.store.1 = true;
        let mut writer = begin_observation(&mut archive)?;
        assert!(writer.append(&vec![1; CHUNK_BYTES]).is_err());
        assert!(writer.finish(None, Completeness::Complete).is_err());
        assert!(
            begin_observation(&mut archive)?
                .finish(None, Completeness::HostVisibleOnly)
                .is_err()
        );
        assert_eq!(archive.capture_count(), 0);
        archive.store.1 = false;
        let receipt = begin_observation(&mut archive)?.finish(Some(0), Completeness::Complete)?;
        assert_eq!(archive.resolve(&receipt.manifest)?.bytes, 0);
        let mut writer = begin_observation(&mut archive)?;
        writer.bytes = MAX_OBSERVATION_BYTES;
        assert!(
            matches!(writer.append(b"x"),Err(Error::Budget(crate::LimitDetails{observed,ceiling,..})) if observed==ceiling+1)
        );
        assert!(writer.finish(None, Completeness::Truncated).is_err());
        Ok(())
    }
}
