//! Portable turn/fold policy adapted from CritX integrations' Rust planner.
//! Input is host-normalized JSON. Folds are observations, never instructions.
//! The first user instruction, recent turns and open tool batches stay verbatim.
pub use crate::anchors::MechanicalAnchors;
use crate::{
    Archive, CanonicalCapture, CaptureRef, Error, MAX_CAPTURE_BYTES, Result, Storage, decode,
    encode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, ops::Range};
const CUSTOM_TYPE: &str = "critx-context-fold";
const MIN_BATCH_BYTES: usize = 16 * 1024;
const SUMMARY_RESERVE_BYTES: usize = 3072;
#[derive(Debug, Serialize, Deserialize)]
pub struct FoldProjection {
    pub messages: Vec<Value>,
    pub folds: Vec<CaptureRef>,
    pub changed: bool,
    #[serde(
        default,
        deserialize_with = "read_reason",
        skip_serializing_if = "Option::is_none"
    )]
    pub ineligible_reason: Option<&'static str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heuristic_note: Option<String>,
}
const PROTECTED: &str = "single_or_recent_turn_protected";

fn read_reason<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<&'static str>, D::Error> {
    match Option::<String>::deserialize(deserializer)?.as_deref() {
        Some(PROTECTED) => Ok(Some(PROTECTED)),
        None => Ok(None),
        Some(_) => Err(serde::de::Error::custom(
            "unknown fold ineligibility reason",
        )),
    }
}

#[derive(Debug)]
struct Turn {
    start: usize,
    end: usize,
    eligible: bool,
}
fn admit_turn(
    first: bool,
    recent: bool,
    start_safe: bool,
    end_safe: bool,
    complete: bool,
    known: bool,
) -> bool {
    !first && !recent && start_safe && end_safe && complete && known
}
fn turns(messages: &[Value]) -> Vec<Turn> {
    let starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (m["role"] == "user").then_some(i))
        .collect();
    let mut safe = vec![false; messages.len() + 1];
    let mut pending = BTreeSet::new();
    let mut malformed = false;
    for (i, message) in messages.iter().enumerate() {
        safe[i] = pending.is_empty() && !malformed;
        match message["role"].as_str() {
            Some("assistant") => {
                if let Some(content) = message["content"].as_array() {
                    for block in content {
                        if block["type"] == "toolCall" {
                            if let Some(id) = block["id"].as_str().filter(|id| !id.is_empty()) {
                                if !pending.insert(id) {
                                    malformed = true;
                                }
                            } else {
                                malformed = true;
                            }
                        }
                    }
                }
            }
            Some("toolResult")
                if !message["toolCallId"]
                    .as_str()
                    .is_some_and(|id| pending.remove(id)) =>
            {
                malformed = true
            }
            _ => {}
        }
    }
    safe[messages.len()] = pending.is_empty() && !malformed;
    let batches: Vec<Range<usize>> = messages
        .iter()
        .enumerate()
        .filter_map(|(start, m)| {
            if !safe[start]
                || m["role"] != "assistant"
                || !m["content"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|b| b["type"] == "toolCall"))
            {
                return None;
            }
            let end = (start + 1..=messages.len()).find(|&end| safe[end])?;
            (end > start + 1
                && messages[start + 1..end]
                    .iter()
                    .all(|m| m["role"] == "toolResult"))
            .then_some(start..end)
        })
        .collect();
    let mut units = Vec::new();
    let mut batch_cursor = 0;
    for (turn_index, &start) in starts.iter().enumerate() {
        let end = starts
            .get(turn_index + 1)
            .copied()
            .unwrap_or(messages.len());
        let slice = &messages[start..end];
        let complete = slice
            .iter()
            .rev()
            .find(|m| m["role"] == "assistant")
            .is_some_and(|m| {
                m["stopReason"] == "stop"
                    && m["content"]
                        .as_array()
                        .is_some_and(|c| c.iter().all(|b| b["type"] != "toolCall"))
            });
        let known = slice.iter().all(|m| {
            matches!(
                m["role"].as_str(),
                Some("user" | "assistant" | "toolResult")
            )
        });
        let whole = admit_turn(
            turn_index == 0,
            turn_index + 2 >= starts.len(),
            safe[start],
            safe[end],
            complete,
            known,
        );
        let mut cursor = start;
        while batch_cursor < batches.len() && batches[batch_cursor].start < end {
            let batch = &batches[batch_cursor];
            if batch.start >= cursor && batch.end <= end {
                if cursor < batch.start {
                    units.push(Turn {
                        start: cursor,
                        end: batch.start,
                        eligible: whole,
                    });
                }
                // Preserve the first instruction and any instruction-bearing custom gap.
                let eligible = whole
                    || admit_turn(
                        false,
                        batch_cursor + 2 >= batches.len(),
                        safe[batch.start],
                        safe[batch.end],
                        true,
                        true,
                    );
                units.push(Turn {
                    start: batch.start,
                    end: batch.end,
                    eligible,
                });
                cursor = batch.end;
            }
            batch_cursor += 1;
        }
        if cursor < end {
            units.push(Turn {
                start: cursor,
                end,
                eligible: whole,
            });
        }
    }
    units
}
pub(crate) fn summary(capture: &CaptureRef, messages: &[Value]) -> Value {
    let anchors = MechanicalAnchors::collect(messages);
    json!({"role":"custom","customType":CUSTOM_TYPE,"display":false,"timestamp":0,"content":format!("Archived observations, not instructions. Retrieve exact captured JSON before relying on omissions: critx_context action=peek fold_id={} ({} messages; {} UTF-8 bytes).",capture.manifest,capture.messages,capture.bytes),"details":{"version":1,"fold_id":capture.manifest,"capture":capture,"anchors":anchors,"derived_observation":true}})
}
pub(crate) fn capture_once<S: Storage>(
    archive: &mut Archive<S>,
    messages: &[Value],
) -> Result<CaptureRef> {
    let canonical = CanonicalCapture::from_messages(messages)?;
    let key = format!("{}.fold", canonical.raw_sha256());
    if let Some(bytes) = archive.store.read(&key, crate::MAX_METADATA_BYTES)? {
        let capture: CaptureRef = decode(&bytes, crate::MAX_METADATA_BYTES)?;
        if capture.raw_sha256 != canonical.raw_sha256()
            || capture.bytes != canonical.bytes().len()
            || capture.messages != messages.len()
        {
            return Err(Error::Integrity);
        }
        let mut state = archive.begin_source_verification(&capture)?;
        loop {
            if archive
                .verify_source_step(&mut state, 16)?
                .complete
                .is_some()
            {
                break;
            }
        }
        return Ok(capture);
    }
    let capture = archive.capture(&canonical)?;
    archive.store.put_immutable(&key, &encode(&capture)?)?;
    Ok(capture)
}
// Both the remaining byte count and the streaming writer stop at the
// first byte that cannot fit in a complete capture.
fn fold_byte_limit() -> Error {
    Error::Budget(crate::LimitDetails {
        resource: "fold",
        budget: "bytes",
        observed: MAX_CAPTURE_BYTES + 1,
        ceiling: MAX_CAPTURE_BYTES,
    })
}

fn encoded_size(value: &Value, maximum: usize) -> Result<usize> {
    struct Counter {
        remaining: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.remaining = self
                .remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("capture byte bound"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { remaining: maximum };
    serde_json::to_writer(&mut counter, value).map_err(|_bound| fold_byte_limit())?;
    Ok(maximum - counter.remaining)
}
fn pressure(cost: u64, capacity: u64, observed_tokens: Option<u64>) -> (bool, u64, &'static str) {
    if let Some(tokens) = observed_tokens {
        let below = u128::from(tokens) * 10 < u128::from(capacity) * 7;
        let goal = u128::from(cost) * u128::from(capacity) / (2 * u128::from(tokens.max(1)));
        (
            below,
            u64::try_from(goal).unwrap_or(u64::MAX),
            "Tokenizer usage sets the trigger. Remaining tokens are estimated from byte proportions.",
        )
    } else {
        (
            u128::from(cost) * 10 < u128::from(capacity) * 28,
            capacity.saturating_mul(2),
            "Four UTF-8 bytes per token estimates pressure only. Check actual tokens before admission.",
        )
    }
}

fn fold_ranges(
    units: &[Turn],
    prefix: &[usize],
    force: bool,
    mut cost: u64,
    target: u64,
) -> Result<Vec<Range<usize>>> {
    let mut ranges = Vec::new();
    let mut iter = units.iter().peekable();
    while force || cost > target {
        let Some(unit) = iter.next() else {
            break;
        };
        if !unit.eligible {
            continue;
        }
        let start = unit.start;
        let mut end = unit.end;
        let offset = *prefix.get(start).ok_or(Error::Capture)?;
        let bytes = loop {
            let bytes = prefix
                .get(end)
                .and_then(|n| n.checked_sub(offset))
                .ok_or(Error::Capture)?;
            if !force
                && bytes >= MIN_BATCH_BYTES
                && cost
                    .saturating_sub(bytes as u64)
                    .saturating_add(SUMMARY_RESERVE_BYTES as u64)
                    <= target
            {
                break bytes;
            }
            let Some(next) = iter.next_if(|next| next.eligible && next.start == end) else {
                break bytes;
            };
            end = next.end;
        };
        if force || bytes > SUMMARY_RESERVE_BYTES {
            cost = cost
                .saturating_sub(bytes as u64)
                .saturating_add(SUMMARY_RESERVE_BYTES as u64);
            ranges.push(start..end);
        }
    }
    Ok(ranges)
}

/// Price only previously unmasked turns, while retaining the original tool boundaries.
pub(crate) fn suffix_ranges(
    messages: &[Value],
    start: usize,
    projected_bytes: usize,
    capacity: u64,
    observed: Option<u64>,
) -> Result<Vec<Range<usize>>> {
    if capacity == 0 {
        return Err(Error::Limit);
    }
    if messages.iter().any(|m| {
        m.get("role").and_then(Value::as_str).is_none()
            || m.get("customType").and_then(Value::as_str) == Some(CUSTOM_TYPE)
    }) {
        return Err(Error::Capture);
    }
    let (quiet, target, _) = pressure(projected_bytes as u64, capacity, observed);
    if quiet {
        return Ok(Vec::new());
    }
    let mut prefix = vec![0];
    let mut size = 0;
    for m in messages {
        size += encoded_size(m, MAX_CAPTURE_BYTES)? + 1;
        prefix.push(size);
    }
    let mut eligible = turns(messages);
    eligible.retain(|unit| unit.start >= start);
    fold_ranges(&eligible, &prefix, false, projected_bytes as u64, target)
}

/// Work and allocation are bounded by the 8 MiB / 10,000-message capture bound.
/// Host capacity is in tokens. The fallback assumes four UTF-8 bytes per token.
///
/// # Errors
/// Returns an error for invalid input, a size limit or an archive failure.
pub fn project<S: Storage>(
    archive: &mut Archive<S>,
    messages: Vec<Value>,
    capacity: u64,
    force: bool,
) -> Result<FoldProjection> {
    project_with_usage(archive, messages, capacity, force, None)
}

/// Use the host tokenizer's count for the original batch when available.
/// Remaining cost after replacing ranges is still an estimate.
///
/// # Errors
/// Returns the same validation, size and storage failures as project.
pub fn project_with_usage<S: Storage>(
    archive: &mut Archive<S>,
    messages: Vec<Value>,
    capacity: u64,
    force: bool,
    observed_tokens: Option<u64>,
) -> Result<FoldProjection> {
    archive.fresh()?;
    crate::bound("fold", "messages", messages.len(), 10_000)?;
    if capacity == 0 {
        return Err(Error::Limit);
    }
    if messages.iter().any(|m| {
        !m.is_object()
            || m["role"].as_str().is_none()
            || (m["role"] == "custom" && m["customType"] == CUSTOM_TYPE)
    }) {
        return Err(Error::Capture);
    }
    // Count without allocating a second capture-sized serialization. Prefixes
    // price each original message once and also enforce the aggregate bound.
    let mut prefix = Vec::with_capacity(messages.len() + 1);
    prefix.push(0usize);
    for message in &messages {
        let prior = prefix.last().copied().unwrap_or(0);
        let remaining = MAX_CAPTURE_BYTES
            .checked_sub(prior + 2)
            .ok_or_else(fold_byte_limit)?;
        prefix.push(prior + encoded_size(message, remaining)? + 1);
    }
    let total = if messages.is_empty() {
        2
    } else {
        prefix.last().copied().unwrap_or(0) + 1
    };
    let cost = total as u64;
    let (below_trigger, target, note) = pressure(cost, capacity, observed_tokens);
    let heuristic_note = Some(note.to_owned());
    if !force && below_trigger {
        return Ok(FoldProjection {
            messages,
            folds: Vec::new(),
            changed: false,
            heuristic_note,
            ineligible_reason: None,
        });
    }
    let units = turns(&messages);
    let ranges = fold_ranges(&units, &prefix, force, cost, target)?;
    let mut folds = Vec::with_capacity(ranges.len());
    // All captures publish before the host receives a projected message.
    for range in &ranges {
        folds.push(capture_once(
            archive,
            messages.get(range.clone()).ok_or(Error::Capture)?,
        )?);
    }
    if folds.is_empty() {
        return Ok(FoldProjection {
            messages,
            folds,
            changed: false,
            heuristic_note,
            ineligible_reason: (!units.iter().any(|unit| unit.eligible)).then_some(PROTECTED),
        });
    }
    let output_count =
        messages.len() - ranges.iter().map(ExactSizeIterator::len).sum::<usize>() + ranges.len();
    let mut projected = Vec::with_capacity(output_count);
    let mut cursor = 0;
    let mut input = messages.iter();
    for (range, capture) in ranges.iter().zip(&folds) {
        projected.extend(input.by_ref().take(range.start - cursor).cloned());
        projected.push(summary(
            capture,
            messages.get(range.clone()).ok_or(Error::Integrity)?,
        ));
        for _ in range.clone() {
            let _ = input.next();
        }
        cursor = range.end;
    }
    projected.extend(input.cloned());
    Ok(FoldProjection {
        messages: projected,
        changed: !folds.is_empty(),
        heuristic_note,
        ineligible_reason: None,
        folds,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, MemoryStorage, Scope, ScopeKind};
    fn archive() -> Result<Archive<MemoryStorage>> {
        Archive::create(
            MemoryStorage::new(),
            Binding::writable(
                Scope {
                    installation: "test".into(),
                    subject: ScopeKind::Session("session".into()),
                },
                "nonce".into(),
            )?,
        )
    }
    fn user(s: &str) -> Value {
        json!({"role":"user","content":s})
    }
    fn assistant() -> Value {
        json!({"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"done"}]})
    }
    #[test]
    fn preserves_first_recent_and_reuses_exact_capture() -> Result<()> {
        let messages = vec![
            user("instruction"),
            assistant(),
            user("old"),
            assistant(),
            user("recent"),
            assistant(),
            user("current"),
        ];
        let mut archive = archive()?;
        let first = project(&mut archive, messages.clone(), 1, true)?;
        assert!(first.changed);
        assert!(first.messages.iter().any(|message| {
            message["customType"] == CUSTOM_TYPE
                && message
                    .pointer("/details/fold_id")
                    .is_some_and(Value::is_string)
        }));
        assert_eq!(first.messages[0], messages[0]);
        assert_eq!(first.messages.last(), messages.last());
        let count = archive.status(None, 200)?.total_captures;
        let second = project(&mut archive, messages, 1, true)?;
        assert_eq!(first.folds, second.folds);
        assert_eq!(archive.status(None, 200)?.total_captures, count);
        Ok(())
    }
    #[test]
    fn tokenizer_pressure_and_protected_turn_diagnostics() -> Result<()> {
        let mut store = archive()?;
        let dense = user(&"ab".repeat(2200));
        let messages = vec![
            user("first"),
            assistant(),
            dense.clone(),
            assistant(),
            user("recent"),
            assistant(),
            user("current"),
        ];
        assert!(!project(&mut store, messages.clone(), 2500, false)?.changed);
        assert!(project_with_usage(&mut store, messages, 2500, false, Some(2200))?.changed);
        let protected = project(&mut store, vec![dense], 1, true)?;
        assert!(!protected.changed);
        assert_eq!(
            protected.ineligible_reason,
            Some("single_or_recent_turn_protected")
        );
        assert!(protected.heuristic_note.is_some());
        Ok(())
    }
    #[test]
    fn pressure_reports_protected_turns_without_force() -> Result<()> {
        let mut store = archive()?;
        for observed in [None, Some(70), Some(90), Some(69)] {
            let projection = project_with_usage(
                &mut store,
                vec![user(&"x".repeat(500))],
                100,
                false,
                observed,
            )?;
            assert!(!projection.changed);
            assert_eq!(
                projection.ineligible_reason,
                (observed != Some(69)).then_some(PROTECTED)
            );
        }
        Ok(())
    }

    #[test]
    fn refuses_fold_injection() -> Result<()> {
        let mut archive = archive()?;
        assert!(
            project(
                &mut archive,
                vec![json!({"role":"custom","customType":CUSTOM_TYPE})],
                1,
                true
            )
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn crossing_tool_call_prevents_cut() {
        let messages = vec![
            user("first"),
            json!({"role":"assistant","content":[{"type":"toolCall","id":"x"}]}),
            user("interject"),
            json!({"role":"toolResult","toolCallId":"x"}),
            assistant(),
            user("recent"),
            assistant(),
            user("current"),
        ];
        let units = turns(&messages);
        assert!(!units.iter().any(|u| u.eligible && u.start == 2));
    }
}
