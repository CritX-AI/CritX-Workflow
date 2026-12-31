use crate::archive::Stamp;
use crate::{Archive, CHUNK_BYTES, CaptureRef, Error, Result, StatusCursor, Storage};
use sha2::{Digest, Sha256};

/// Evidence is constructible only by a completed whole-source streaming SHA256 check.
#[derive(Clone, Debug)]
pub struct WholeSourceEvidence {
    capture: CaptureRef,
    binding: String,
    checked_bytes: usize,
}
impl WholeSourceEvidence {
    pub fn capture(&self) -> &CaptureRef {
        &self.capture
    }
    pub fn binding_id(&self) -> &str {
        &self.binding
    }
    pub fn checked_bytes(&self) -> usize {
        self.checked_bytes
    }
}
#[derive(Clone, Debug)]
pub struct WholeArchiveEvidence {
    binding: String,
    captures: u64,
    checked_bytes: u64,
}
impl WholeArchiveEvidence {
    pub fn binding_id(&self) -> &str {
        &self.binding
    }
    pub fn captures(&self) -> u64 {
        self.captures
    }
    pub fn checked_bytes(&self) -> u64 {
        self.checked_bytes
    }
}
#[derive(Debug)]
pub struct VerificationProgress<T> {
    pub checked_bytes: u64,
    pub complete: Option<T>,
}

/// Opaque, process-local state. Reopen, import, capture/head change invalidate it.
#[derive(Debug)]
pub struct SourceVerification {
    stamp: Stamp,
    capture: CaptureRef,
    offset: usize,
    next_chunk: usize,
    hash: Sha256,
    failed: bool,
    completed: Option<WholeSourceEvidence>,
}
#[derive(Debug)]
pub struct ArchiveVerification {
    stamp: Stamp,
    cursor: Option<StatusCursor>,
    started: bool,
    source: Option<SourceVerification>,
    captures: u64,
    checked: u64,
    finished: bool,
    failed: bool,
}
impl<S: Storage> Archive<S> {
    pub fn begin_source_verification(&self, capture: &CaptureRef) -> Result<SourceVerification> {
        self.fresh()?;
        self.ensure_member(capture)?;
        Ok(SourceVerification {
            stamp: self.stamp.clone(),
            capture: capture.clone(),
            offset: 0,
            next_chunk: 0,
            hash: Sha256::new(),
            failed: false,
            completed: None,
        })
    }
    /// At most `max_chunks` authenticated physical chunks (256 KiB each), with no
    /// repeated read/hash of a physical chunk merely to advance logical byte pages.
    pub fn verify_source_step(
        &self,
        state: &mut SourceVerification,
        max_chunks: usize,
    ) -> Result<VerificationProgress<WholeSourceEvidence>> {
        self.check_stamp(&state.stamp)?;
        crate::check_limit("verify_step", "chunks", max_chunks, 1..=16)?;
        if state.failed {
            return Err(Error::Integrity);
        }
        let result = (|| {
            if let Some(evidence) = &state.completed {
                return Ok(VerificationProgress {
                    checked_bytes: state.offset as u64,
                    complete: Some(evidence.clone()),
                });
            }
            let manifest = self.manifest(&state.capture)?;
            for chunk in manifest
                .chunks
                .iter()
                .skip(state.next_chunk)
                .take(max_chunks)
            {
                let bytes = self.object(&chunk.id, "chunk", CHUNK_BYTES)?;
                if bytes.len() != chunk.bytes {
                    return Err(Error::Integrity);
                }
                state.hash.update(&bytes);
                state.offset += bytes.len();
                state.next_chunk += 1;
            }
            if state.next_chunk == manifest.chunks.len() {
                // Same SHA256 hexadecimal representation as the extracted verifier;
                // capture/object hashing and all canonical JSON go through critx-wire.
                if state.offset != state.capture.bytes
                    || format!("{:x}", state.hash.clone().finalize()) != state.capture.raw_sha256
                {
                    return Err(Error::Integrity);
                }
                state.completed = Some(WholeSourceEvidence {
                    capture: state.capture.clone(),
                    binding: self.binding.id()?,
                    checked_bytes: state.offset,
                });
            }
            Ok(VerificationProgress {
                checked_bytes: state.offset as u64,
                complete: state.completed.clone(),
            })
        })();
        if result.is_err() {
            state.failed = true;
        }
        result
    }
    pub fn begin_archive_verification(&self) -> Result<ArchiveVerification> {
        self.fresh()?;
        Ok(ArchiveVerification {
            stamp: self.stamp.clone(),
            cursor: None,
            started: false,
            source: None,
            captures: 0,
            checked: 0,
            finished: false,
            failed: false,
        })
    }
    /// At most `max_units` metadata/source units; each source unit reads one
    /// authenticated physical chunk of at most 256 KiB.
    pub fn verify_archive_step(
        &self,
        state: &mut ArchiveVerification,
        max_units: usize,
    ) -> Result<VerificationProgress<WholeArchiveEvidence>> {
        self.check_stamp(&state.stamp)?;
        crate::check_limit("verify_step", "units", max_units, 1..=16)?;
        if state.failed {
            return Err(Error::Integrity);
        }
        let result = (|| {
            for _ in 0..max_units {
                if state.finished {
                    break;
                }
                if let Some(source) = &mut state.source {
                    let before = source.offset;
                    let progress = self.verify_source_step(source, 1)?;
                    state.checked = state
                        .checked
                        .checked_add((source.offset - before) as u64)
                        .ok_or(Error::Limit)?;
                    if progress.complete.is_some() {
                        state.source = None;
                        state.captures += 1;
                    }
                } else if !state.started || state.cursor.is_some() {
                    let page = self.status(state.cursor.as_ref(), 1)?;
                    state.started = true;
                    state.cursor = page.next;
                    if let Some(capture) = page.captures.first() {
                        state.source = Some(self.begin_source_verification(capture)?);
                    } else {
                        state.finished = true;
                    }
                } else {
                    state.finished = true;
                }
            }
            if state.finished && state.captures != self.head.count {
                return Err(Error::Integrity);
            }
            let complete = if state.finished {
                Some(WholeArchiveEvidence {
                    binding: self.binding.id()?,
                    captures: state.captures,
                    checked_bytes: state.checked,
                })
            } else {
                None
            };
            Ok(VerificationProgress {
                checked_bytes: state.checked,
                complete,
            })
        })();
        if result.is_err() {
            state.failed = true;
        }
        result
    }
}
