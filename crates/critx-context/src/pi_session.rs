//! Preserve Pi JSONL bytes and project a branch or the entire entry tree.
use crate::{
    Archive, CanonicalCapture, CaptureRef, Error, MAX_CAPTURE_BYTES, Result, Storage,
    artifact::PI_SOURCE, begin_observation, bound,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PiCaptureMode {
    ActiveLeaf { leaf_id: Option<String> },
    FullTree,
}

/// One-based line number and zero-based original byte range, excluding LF or CRLF.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiProvenance {
    pub line_number: usize,
    pub raw_byte_offset: usize,
    pub raw_byte_len: usize,
    /// SHA-256 through this line, excluding its terminator. Appending later
    /// entries never changes this identity, even after an unterminated line.
    pub raw_prefix_sha256: String,
    pub entry_id: String,
    pub parent_id: Option<String>,
    pub entry_type: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PiItem {
    pub provenance: PiProvenance,
    pub edit: Option<PiProvenance>,
    pub value: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PiCaptureReceipt {
    pub session: String,
    pub mode: PiCaptureMode,
    pub raw: CaptureRef,
    /// Absent for an empty tree or a branch with no visible messages.
    pub capture: Option<CaptureRef>,
    pub entries: Vec<PiProvenance>,
    pub projected: Vec<PiItem>,
}

struct Entry {
    source: PiProvenance,
    value: Value,
    parent: Option<usize>,
}

fn invalid(line: usize, reason: &'static str) -> Error {
    Error::PiSession { line, reason }
}
fn field<'a>(value: &'a Value, key: &'static str, line: usize) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0'))
        .ok_or_else(|| invalid(line, key))
}
fn header(value: &Value) -> Result<(String, u64)> {
    if value["type"] != "session" {
        return Err(invalid(1, "session header"));
    }
    let version = value["version"]
        .as_u64()
        .filter(|v| (1..=3).contains(v))
        .ok_or_else(|| invalid(1, "version"))?;
    let timestamp = field(value, "timestamp", 1)?;
    if critx_wire::parse_utc_micros(timestamp, "timestamp").is_err()
        || value.get("parentSession").is_some_and(|s| !s.is_string())
    {
        return Err(invalid(1, "header timestamp or parentSession"));
    }
    field(value, "cwd", 1)?;
    Ok((field(value, "id", 1)?.to_owned(), version))
}

fn content(value: &Value) -> bool {
    value.is_string()
        || value
            .as_array()
            .is_some_and(|blocks| blocks.iter().all(Value::is_object))
}

fn validate(entry: &Entry) -> Result<()> {
    let v = &entry.value;
    let line = entry.source.line_number;
    let valid = match entry.source.entry_type.as_str() {
        "message" => {
            let message = &v["message"];
            match field(message, "role", line)? {
                "user" | "assistant" | "toolResult" | "system" | "custom" => {
                    content(&message["content"])
                }
                "bashExecution" => message["command"].is_string() && message["output"].is_string(),
                "branchSummary" | "compactionSummary" => message["summary"].is_string(),
                _ => true, // AgentMessage permits host-defined roles.
            }
        }
        "compaction" => {
            field(v, "firstKeptEntryId", line)?;
            v["summary"].is_string()
                && v.get("systemMessage")
                    .is_none_or(|m| m["role"] == "system" && content(&m["content"]))
        }
        "context_edit" => {
            field(v, "targetId", line)?;
            v.get("replacement")
                .is_some_and(|r| r.is_null() || content(r))
        }
        "branch_summary" => {
            field(v, "fromId", line)?;
            v["summary"].is_string()
        }
        "custom_message" => {
            field(v, "customType", line)?;
            content(&v["content"])
        }
        "model_change" => v["provider"].is_string() && v["modelId"].is_string(),
        "thinking_level_change" => v["thinkingLevel"].is_string(),
        "usage" => v["kind"].is_string() && v["usage"].is_object(),
        "custom" => v["customType"].is_string(),
        "label" => v["targetId"].is_string(),
        "session_info" => v["name"].is_string(),
        _ => false,
    };
    if !valid {
        return Err(invalid(line, "entry type or fields"));
    }
    Ok(())
}

fn parse_line(text: &str, remaining: &mut usize) -> Result<Value> {
    // Charge all entries to one node budget. The wire reader bounds recursion
    // and rejects duplicate object keys before the tree enters the archive.
    fn nodes(value: &Value) -> usize {
        1 + match value {
            Value::Array(values) => values.iter().map(nodes).sum::<usize>(),
            Value::Object(object) => object.values().map(nodes).sum::<usize>(),
            _ => 0,
        }
    }
    let value = critx_wire::parse_bounded_json(
        text.as_bytes(),
        critx_wire::JsonLimits {
            max_bytes: MAX_CAPTURE_BYTES,
            max_depth: 32,
            max_nodes: *remaining,
            max_string_bytes: MAX_CAPTURE_BYTES,
            max_container_entries: 10_000,
        },
    )?;
    *remaining = remaining.checked_sub(nodes(&value)).ok_or(Error::Limit)?;
    Ok(value)
}

fn parse(bytes: &[u8]) -> Result<(String, Vec<Entry>)> {
    bound("pi session", "bytes", bytes.len(), MAX_CAPTURE_BYTES)?;
    let input = std::str::from_utf8(bytes).map_err(|_encoding| invalid(1, "UTF-8"))?;
    let mut lines = input.split_inclusive('\n');
    let first = lines.next().ok_or_else(|| invalid(1, "session header"))?;
    let mut remaining = 100_000;
    let (session, version) = header(&parse_line(first, &mut remaining)?)?;
    let mut prefix = Sha256::new_with_prefix(first.as_bytes());
    let mut offset = first.len();
    let mut entries: Vec<Entry> = Vec::new();
    let mut indices = BTreeMap::new();
    for raw in lines {
        let line = entries.len() + 2;
        bound("pi session", "entries", line - 1, 10_000)?;
        let text = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        prefix.update(text.as_bytes());
        let raw_prefix_sha256 = format!("{:x}", prefix.clone().finalize());
        prefix.update(raw.as_bytes().split_at(text.len()).1);
        let mut v = parse_line(text, &mut remaining)?;
        let entry_type = field(&v, "type", line)?.to_owned();
        let entry_id = if version < 3 && v.get("id").is_none() {
            format!("legacy-{}", line - 1)
        } else {
            field(&v, "id", line)?.to_owned()
        };
        let parent_id = match v.get("parentId") {
            Some(Value::Null) => None,
            None if version < 3 => entries.last().map(|e| e.source.entry_id.clone()),
            _ => Some(field(&v, "parentId", line)?.to_owned()),
        };
        // A persisted link must point backwards. This excludes every parent cycle,
        // including cycles and dangling branches outside the requested path.
        let parent = parent_id
            .as_ref()
            .map(|id| {
                indices
                    .get(id)
                    .copied()
                    .ok_or_else(|| invalid(line, "missing or cyclic parent"))
            })
            .transpose()?;
        if indices.insert(entry_id.clone(), entries.len()).is_some() {
            return Err(invalid(line, "duplicate id"));
        }
        if version < 3 {
            if let Some(role) = v.pointer_mut("/message/role")
                && role == "hookMessage"
            {
                *role = "custom".into();
            }
            if entry_type == "compaction" && v.get("firstKeptEntryId").is_none() {
                let index = v
                    .get("firstKeptEntryIndex")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| invalid(line, "firstKeptEntryIndex"))?;
                let id = if index == entries.len() {
                    &entry_id
                } else {
                    &entries
                        .get(index)
                        .ok_or_else(|| invalid(line, "legacy compaction"))?
                        .source
                        .entry_id
                };
                v.as_object_mut()
                    .ok_or(Error::Integrity)?
                    .insert("firstKeptEntryId".into(), id.clone().into());
            }
        }
        let entry = Entry {
            value: v,
            parent,
            source: PiProvenance {
                line_number: line,
                raw_byte_offset: offset,
                raw_byte_len: text.len(),
                raw_prefix_sha256,
                entry_id,
                parent_id,
                entry_type,
            },
        };
        validate(&entry)?;
        entries.push(entry);
        offset += raw.len();
    }
    validate_links(&entries, &indices)?;
    Ok((session, entries))
}

// Iterative preorder intervals make branch membership linear even on long chains.
fn validate_links(entries: &[Entry], indices: &BTreeMap<String, usize>) -> Result<()> {
    let mut children = vec![Vec::new(); entries.len() + 1];
    let root = entries.len();
    for (i, e) in entries.iter().enumerate() {
        children
            .get_mut(e.parent.unwrap_or(root))
            .ok_or(Error::Integrity)?
            .push(i);
    }
    let mut span = vec![0..0; entries.len() + 1];
    let mut stack = vec![(root, false)];
    let mut clock = 0;
    while let Some((i, done)) = stack.pop() {
        let interval = span.get_mut(i).ok_or(Error::Integrity)?;
        if done {
            interval.end = clock;
        } else {
            interval.start = clock;
            clock += 1;
            stack.push((i, true));
            stack.extend(
                children
                    .get(i)
                    .ok_or(Error::Integrity)?
                    .iter()
                    .map(|&child| (child, false)),
            );
        }
    }
    for (i, e) in entries.iter().enumerate() {
        let key = match e.source.entry_type.as_str() {
            "compaction" => "firstKeptEntryId",
            "context_edit" => "targetId",
            _ => continue,
        };
        let line = e.source.line_number;
        let &j = indices
            .get(field(&e.value, key, line)?)
            .ok_or_else(|| invalid(line, key))?;
        let target = entries.get(j).ok_or(Error::Integrity)?;
        let editable = target.source.entry_type == "custom_message"
            || (target.source.entry_type == "message"
                && matches!(
                    target
                        .value
                        .pointer("/message/role")
                        .and_then(Value::as_str),
                    Some("user" | "assistant" | "toolResult" | "custom")
                ));
        if !span
            .get(j)
            .ok_or(Error::Integrity)?
            .contains(&span.get(i).ok_or(Error::Integrity)?.start)
            || (key == "targetId" && !editable)
        {
            return Err(invalid(line, "cross-branch or invalid target"));
        }
    }
    Ok(())
}

fn item(entry: &Entry, value: Value, edit: Option<&Entry>) -> PiItem {
    PiItem {
        provenance: entry.source.clone(),
        edit: edit.map(|e| e.source.clone()),
        value,
    }
}

fn project(entries: &[Entry], mode: &PiCaptureMode) -> Result<Vec<PiItem>> {
    let PiCaptureMode::ActiveLeaf { leaf_id } = mode else {
        return Ok(entries
            .iter()
            .map(|e| item(e, e.value.clone(), None))
            .collect());
    };
    let mut cursor = match leaf_id {
        Some(id) => Some(
            entries
                .iter()
                .position(|e| &e.source.entry_id == id)
                .ok_or_else(|| invalid(1, "unknown leaf"))?,
        ),
        None => entries.len().checked_sub(1),
    };
    let mut path = Vec::new();
    while let Some(i) = cursor {
        let e = entries.get(i).ok_or(Error::Integrity)?;
        path.push(e);
        cursor = e.parent;
    }
    path.reverse();
    let mut edits = BTreeMap::new();
    for &e in &path {
        if e.source.entry_type == "context_edit" {
            edits.insert(field(&e.value, "targetId", e.source.line_number)?, e);
        }
    }
    let mut projected = Vec::new();
    let compact = path
        .iter()
        .rposition(|e| e.source.entry_type == "compaction");
    let mut start = 0;
    if let Some(i) = compact {
        let e = *path.get(i).ok_or(Error::Integrity)?;
        if let Some(system) = e.value.get("systemMessage") {
            projected.push(item(e, system.clone(), None));
        }
        let mut summary = json!({"role":"compactionSummary","summary":e.value.get("summary")});
        if let Some(tokens) = e.value.get("tokensBefore") {
            summary
                .as_object_mut()
                .ok_or(Error::Integrity)?
                .insert("tokensBefore".into(), tokens.clone());
        }
        projected.push(item(e, summary, None));
        let kept = field(&e.value, "firstKeptEntryId", e.source.line_number)?;
        start = path
            .iter()
            .position(|target| kept == target.source.entry_id)
            .ok_or(Error::Integrity)?;
    }
    for (i, &e) in path.iter().enumerate().skip(start) {
        let v = &e.value;
        let mut message = match e.source.entry_type.as_str() {
            "message"
                if compact.is_some_and(|c| i < c)
                    && v.pointer("/message/role").and_then(Value::as_str) == Some("system") =>
            {
                continue;
            }
            "message" => v["message"].clone(),
            "custom_message" => {
                let mut m = v.clone();
                m.as_object_mut()
                    .ok_or(Error::Integrity)?
                    .insert("role".into(), "custom".into());
                m
            }
            "branch_summary" => {
                json!({"role":"branchSummary","fromId":v["fromId"],"summary":v["summary"]})
            }
            _ => continue,
        };
        let edit = edits.get(e.source.entry_id.as_str()).copied();
        if let Some(change) = edit {
            let replacement = change.value.get("replacement").ok_or(Error::Integrity)?;
            if replacement.is_null() {
                continue;
            }
            let new_content = if replacement.is_string()
                && matches!(
                    message.get("role").and_then(Value::as_str),
                    Some("assistant" | "toolResult")
                ) {
                json!([{"type":"text","text":replacement}])
            } else {
                replacement.clone()
            };
            message
                .as_object_mut()
                .ok_or(Error::Integrity)?
                .insert("content".into(), new_content);
        }
        projected.push(item(e, message, edit));
    }
    Ok(projected)
}

/// Entry ordinals exclude the header. Each span excludes its line ending.
pub(crate) fn raw_ranges(bytes: &[u8]) -> Result<(String, Vec<std::ops::Range<usize>>)> {
    let (session, entries) = parse(bytes)?;
    Ok((
        session,
        entries
            .into_iter()
            .map(|e| {
                let start = e.source.raw_byte_offset;
                start..start + e.source.raw_byte_len
            })
            .collect(),
    ))
}

/// Capture exact JSONL and its deterministic view with one atomic head change.
///
/// # Errors
/// Refuses malformed trees, unknown leaves, oversized projections and storage failures.
pub fn capture_pi_jsonl<S: Storage>(
    archive: &mut Archive<S>,
    jsonl_bytes: &[u8],
    mode: PiCaptureMode,
) -> Result<PiCaptureReceipt> {
    if let PiCaptureMode::ActiveLeaf { leaf_id: Some(id) } = &mode {
        bound("pi leaf", "bytes", id.len(), 4096)?;
    }
    let (session, entries) = parse(jsonl_bytes)?;
    let projected = project(&entries, &mode)?;
    let canonical = if projected.is_empty() {
        None
    } else {
        // The receipt binds this view to the complete file. Embedding the
        // full-file digest in each message would invalidate every prior fold
        // on a pure append. Bind each item to its immutable source prefix.
        let messages = projected
            .iter()
            .map(|item| {
                let mut value = item.value.clone();
                let provenance = json!({"provenance":item.provenance,"edit":item.edit});
                if value
                    .as_object_mut()
                    .ok_or(Error::Integrity)?
                    .insert("critxSource".into(), provenance)
                    .is_some()
                {
                    return Err(invalid(
                        item.provenance.line_number,
                        "reserved provenance field",
                    ));
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        Some(CanonicalCapture::from_messages(&messages)?)
    };
    let mut writer = begin_observation(archive)?;
    writer.append(jsonl_bytes)?;
    let raw = writer.stage(PI_SOURCE)?;
    let capture = canonical
        .as_ref()
        .map(|view| archive.stage_capture(view))
        .transpose()?;
    archive.append_batch(std::iter::once(raw.clone()).chain(capture.clone()))?;
    Ok(PiCaptureReceipt {
        session,
        mode,
        raw,
        capture,
        entries: entries.into_iter().map(|e| e.source).collect(),
        projected,
    })
}
