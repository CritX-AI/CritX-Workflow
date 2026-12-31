//! Raw context operations on an already admitted memory session. Neither
//! requests nor retrieved messages select storage, grants or an active project.
use super::{MemoryRequest, MemoryService, Result, decode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[cfg(feature = "cli")]
mod command;
#[cfg(feature = "cli")]
pub use command::run;

/// The context-only subset of the resident. IDs are authenticated manifest
/// hashes, never filenames. Verification starts a bounded, process-local job.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status {
        cursor: Option<String>,
        limit: usize,
    },
    Checkpoint {
        resume: Option<String>,
        limit: usize,
    },
    Capture {
        messages: Vec<Value>,
    },
    Search {
        query: String,
        session: Option<String>,
        limit: Option<usize>,
    },
    Expand {
        chunk: String,
        offset: Option<usize>,
        before: Option<usize>,
        after: Option<usize>,
        max_bytes: Option<usize>,
    },
    PeekText {
        fold_id: String,
        offset: usize,
        limit: usize,
        to_file: Option<PathBuf>,
    },
    CapturePi {
        path: Option<PathBuf>,
        jsonl: Option<String>,
        mode: Option<String>,
        leaf_id: Option<String>,
    },
    SummaryDag {
        operation: String,
        dag_id: Option<String>,
        node_id: Option<String>,
        node: Option<Box<critx_context::SummaryNode>>,
    },
    Fold {
        fold_id: String,
        capacity: u64,
        #[serde(default)]
        observed_tokens: Option<u64>,
        #[serde(default)]
        force: bool,
    },
    Peek {
        fold_id: String,
        offset: usize,
        limit: usize,
    },
    Verify {
        fold_id: String,
    },
    VerifyArchive {},
    VerifyStep {
        handle: String,
        units: usize,
    },
    Cancel {
        handle: String,
    },
}

impl MemoryService {
    /// Execute one context operation without access to curated knowledge.
    ///
    /// # Errors
    /// Rejects invalid requests, stale handles and inaccessible or corrupt data.
    pub fn context(&mut self, request: Request) -> Result<Value> {
        let operation = self.context_operation(request)?;
        self.dispatch(operation)
    }

    /// Decode original request bytes, retaining duplicate-key and size checks.
    ///
    /// # Errors
    /// Rejects malformed JSON and returns the same failures as [`Self::context`].
    pub fn context_bytes(&mut self, bytes: &[u8]) -> Result<Value> {
        self.context(decode(bytes)?)
    }

    // A resident is rooted at startup. The one-shot CLI takes its file
    // arguments directly from the operator after session admission.
    pub(super) fn context_path(&self, path: PathBuf) -> Result<PathBuf> {
        let Some(root) = &self.context_root else {
            return Ok(path);
        };
        let relative = path.strip_prefix(root).unwrap_or(&path);
        crate::RepositoryRoot::open_absolute(root)?
            .resolve(relative)
            .map_err(|_path| critx_context::Error::UnsafePath.into())
    }

    pub(super) fn capture_pi(
        &mut self,
        path: Option<PathBuf>,
        jsonl: Option<String>,
        mode: Option<&str>,
        leaf_id: Option<String>,
    ) -> Result<Value> {
        use critx_context::{Error, MAX_CAPTURE_BYTES, PiCaptureMode};
        use std::io::Read;
        let mode = match mode.unwrap_or("active-leaf") {
            "active-leaf" => PiCaptureMode::ActiveLeaf { leaf_id },
            "full-tree" if leaf_id.is_none() => PiCaptureMode::FullTree,
            _ => return Err(Error::Capture.into()),
        };
        let bytes = match (path, jsonl) {
            (Some(p), None) => {
                let path = self.context_path(p)?;
                if !std::fs::symlink_metadata(&path)?.is_file() {
                    return Err(Error::UnsafePath.into());
                }
                let mut bytes = Vec::new();
                std::fs::File::open(path)?
                    .take(MAX_CAPTURE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                bytes
            }
            (None, Some(text)) => text.into_bytes(),
            _ => return Err(Error::Capture.into()),
        };
        let receipt = critx_context::capture_pi_jsonl(&mut self.archive, &bytes, mode)?;
        self.invalidate();
        Ok(
            json!({"session":receipt.session,"mode":receipt.mode,"raw":receipt.raw,
            "capture":receipt.capture,"entries":receipt.entries.len(),"projected":receipt.projected.len()}),
        )
    }

    pub(super) fn summary(
        &mut self,
        operation: &str,
        dag_id: Option<&str>,
        node_id: Option<&str>,
        node: Option<critx_context::SummaryNode>,
    ) -> Result<Value> {
        use critx_context::{Error, SummaryDag, verify_and_expand_summary};
        let mut dag = dag_id
            .map(|id| SummaryDag::load(&self.archive, id))
            .transpose()?
            .unwrap_or_default();
        match (operation, dag_id, node_id, node) {
            ("record", _, None, Some(node)) => {
                let id = dag.insert(node)?;
                let graph = dag.save(&mut self.archive)?;
                Ok(json!({"dag_id":graph,"node_id":id,"derived_observation":true}))
            }
            ("verify", Some(id), None, None) => {
                dag.verify_sources(&self.archive)?;
                Ok(json!({"dag_id":id,"nodes":dag.nodes.len(),"verified":true}))
            }
            ("expand" | "verify", Some(id), Some(key), None) => {
                let spans = verify_and_expand_summary(&self.archive, &dag, key)?;
                let mut result =
                    json!({"dag_id":id,"node_id":key,"verified":true,"derived_observation":true});
                if operation == "expand" {
                    super::bounded_json(&spans, "response", super::MAX_RESPONSE_BYTES)?;
                    result
                        .as_object_mut()
                        .ok_or(Error::Integrity)?
                        .insert("spans".into(), serde_json::to_value(spans)?);
                }
                Ok(result)
            }
            _ => Err(Error::Capture.into()),
        }
    }

    fn context_operation(&self, request: Request) -> Result<MemoryRequest> {
        Ok(match request {
            Request::Status { cursor, limit } => MemoryRequest::Status { cursor, limit },
            Request::Checkpoint { resume, limit } => MemoryRequest::Checkpoint { resume, limit },
            Request::Capture { messages } => MemoryRequest::Capture { messages },
            Request::Search {
                query,
                session,
                limit,
            } => MemoryRequest::ContextSearch {
                query,
                session,
                limit,
            },
            Request::Expand {
                chunk,
                offset,
                before,
                after,
                max_bytes,
            } => MemoryRequest::Expand {
                chunk,
                offset,
                before,
                after,
                max_bytes,
            },
            Request::PeekText {
                fold_id,
                offset,
                limit,
                to_file,
            } => MemoryRequest::PeekText {
                fold_id,
                offset,
                limit,
                to_file,
            },
            Request::CapturePi {
                path,
                jsonl,
                mode,
                leaf_id,
            } => MemoryRequest::CapturePi {
                path,
                jsonl,
                mode,
                leaf_id,
            },
            Request::SummaryDag {
                operation,
                dag_id,
                node_id,
                node,
            } => MemoryRequest::SummaryDag {
                operation,
                dag_id,
                node_id,
                node,
            },
            Request::Fold {
                fold_id,
                capacity,
                observed_tokens,
                force,
            } => {
                if capacity == 0 {
                    return Err(super::fail("positive fold capacity required"));
                }
                let capture = self.archive.resolve(&fold_id)?;
                // Authenticate and decode the entire original before projecting.
                // The input remains addressable even if fold publication fails.
                let original = self.archive.project(&capture, None)?;
                MemoryRequest::Project {
                    messages: original.messages,
                    capacity,
                    observed_tokens,
                    force,
                }
            }
            Request::Peek {
                fold_id,
                offset,
                limit,
            } => MemoryRequest::Range {
                capture: self.archive.resolve(&fold_id)?,
                offset,
                limit,
            },
            Request::Verify { fold_id } => MemoryRequest::VerifySource {
                capture: self.archive.resolve(&fold_id)?,
            },
            Request::VerifyArchive {} => MemoryRequest::VerifyArchive,
            Request::VerifyStep { handle, units } => MemoryRequest::VerifyStep { handle, units },
            Request::Cancel { handle } => MemoryRequest::Cancel { handle },
        })
    }
}

#[cfg(any(feature = "cli", feature = "mcp"))]
pub(crate) fn unavailable() -> Value {
    crate::lifecycle::refused(
        "context",
        json!("context_unavailable"),
        "No admitted context session is available".into(),
        json!("session"),
        json!(
            "Check native admission and reopen the exact memory registration; keep protected sessions off."
        ),
    )
}

#[cfg(any(feature = "cli", feature = "mcp"))]
pub(crate) fn record(result: Result<Value>) -> Value {
    use critx_context::Error;
    let error = match result {
        Ok(value) => {
            return Value::Object(serde_json::Map::from_iter([
                ("ok".into(), Value::Bool(true)),
                ("value".into(), value),
            ]));
        }
        Err(error) => error,
    };
    // Never echo a rejected message, request, or storage path into a diagnostic.
    if let Some(record) = crate::portable_context::limit_record(
        error.as_ref(),
        "Keep the named resource within its ceiling. Use nonempty captures, positive page sizes and verification units. Cancel unused handles.",
    ) {
        return record;
    }
    let (code, message, at, next) = match error.downcast_ref::<Error>() {
        Some(
            Error::Missing | Error::Integrity | Error::Binding | Error::UnsafePath | Error::Io(_),
        ) => (
            "context_integrity",
            "Could not authenticate or access the requested archive data",
            "archive",
            "Check the checkpoint or manifest ID and binding. Preserve the originals and recover missing or corrupt bytes.",
        ),
        Some(Error::AmbiguousChunk) => (
            "ambiguous_chunk",
            "The chunk occurs at more than one position",
            "chunk",
            "Use the search hit’s manifest as chunk and raw_byte_offset as offset.",
        ),
        Some(Error::SearchIndex) => (
            "search_index_unavailable",
            "The disposable context search index is unavailable or corrupt",
            "search",
            "Close the session, remove only the disposable search index and repeat the search to rebuild it from the authenticated archive.",
        ),
        Some(Error::Busy) => (
            "busy",
            "Another process holds the context session",
            "session",
            "Close the other resident or wait for it to finish before reopening the session.",
        ),
        _ => (
            "context_request_failed",
            "Invalid context request or unavailable operation",
            "request",
            "Check the request, positive fold capacity and original normalized messages. Restart stale traversals in the same resident.",
        ),
    };
    crate::lifecycle::refused(
        "context",
        json!(code),
        message.into(),
        json!(at),
        json!(next),
    )
}

/// Export only originals reached by authenticated leaves. Publish the entire directory together.
#[cfg(feature = "cli")]
fn export(service: &MemoryService, id: &str, node: &str, dest: &std::path::Path) -> Result<Value> {
    use crate::add_loop::capture::{MAX_TOTAL, Manifest};
    use critx_protocol::span::{MAX_RANGE_BYTES, MAX_RANGE_WORK, SessionSpanRef};
    use critx_wire::{Bytes, Key, sha256_hex};
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        num::NonZeroU64,
    };
    if dest.try_exists()? {
        return Err("export destination exists".into());
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let stage = tempfile::tempdir_in(parent)?;
    let archive = &service.archive;
    let dag = critx_context::SummaryDag::load(archive, id)?;
    let spans = critx_context::verify_and_expand_summary(archive, &dag, node)?;
    let mut originals = BTreeMap::new();
    let mut citations = BTreeSet::new();
    let mut raw_budget = MAX_TOTAL;
    let mut budget = MAX_RANGE_WORK;
    let mut remaining = critx_wire::Limits::default().artifacts.max_total_bytes;
    let mut captures = BTreeMap::new();
    for span in spans {
        let capture = &span.span.capture;
        let prefix = format!("captures/{}", capture.manifest);
        let source_key = Key::parse(&format!("{prefix}/raw"))?;
        if !captures.contains_key(&capture.manifest) {
            let mut job = archive.begin_source_verification(capture)?;
            while archive.verify_source_step(&mut job, 16)?.complete.is_none() {}
            let manifest = archive.authenticated_manifest(capture)?;
            let doc = Manifest::decode(&manifest, &capture.manifest, |bytes| {
                Ok(critx_wire::parse_bounded_json(
                    bytes,
                    critx_wire::Limits::default().json,
                )?)
            })?;
            raw_budget = raw_budget
                .checked_sub(doc.bytes)
                .ok_or("capture total exceeds 64 MiB")?;
            let raw = archive.authenticated_bytes(capture)?;
            let mut save = |key: Key, bytes: &[u8]| -> Result<()> {
                let pin = Bytes::of(key.clone(), bytes);
                if let Some(previous) = originals.get(&key) {
                    if previous != &pin {
                        return Err("conflicting capture originals".into());
                    }
                    return Ok(());
                }
                remaining = remaining
                    .checked_sub(pin.byte_len)
                    .ok_or("capture inventory too large")?;
                let path = stage.path().join(key.as_str());
                fs::create_dir_all(path.parent().ok_or("invalid capture path")?)?;
                fs::write(path, bytes)?;
                originals.insert(key, pin);
                Ok(())
            };
            save(Key::parse(&format!("{prefix}/manifest"))?, &manifest)?;
            save(source_key.clone(), &raw)?;
            doc.visit(&raw, |id, chunk| {
                save(Key::parse(&format!("{prefix}/chunks/{id}"))?, chunk)
            })?;
            captures.insert(capture.manifest.clone(), raw);
        }
        let raw = captures.get(&capture.manifest).ok_or("missing capture")?;
        let mut offset = u64::try_from(span.span.raw_byte_offsets.start)?;
        for part in span.bytes.chunks(usize::try_from(MAX_RANGE_BYTES)?) {
            let len = u64::try_from(part.len())?;
            budget = budget.checked_sub(len).ok_or("citation work limit")?;
            let citation = SessionSpanRef {
                source_key: source_key.clone(),
                byte_offset: offset,
                byte_len: NonZeroU64::new(len).ok_or("empty citation")?,
                sha256: sha256_hex(part),
            };
            citation.verify_bytes(raw)?;
            if !citations.insert(citation) {
                return Err("duplicate capture citation".into());
            }
            offset = offset.checked_add(len).ok_or("offset overflow")?;
        }
    }
    let inventory = json!({"dag_id":id,"node_id":node,"derived_observation":true,"citations":citations,"evidence":originals.into_values().collect::<Vec<_>>()});
    let bytes = critx_wire::canonical_json_bytes(&inventory)?;
    fs::write(stage.path().join("citations.json"), &bytes)?;
    fs::rename(stage.path(), dest)?;
    Ok(
        json!({"derived_observation":true,"citations":citations.len(),"captures":captures.len(),"inventory_sha256":sha256_hex(&bytes)}),
    )
}
