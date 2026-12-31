//! Latch verified fold boundaries across append-only conversation turns.
use crate::{
    Archive, BindingMode, CaptureRef, Error, MAX_CAPTURE_BYTES, Result, Storage, bound, decode,
    encode,
    fold::{self, FoldProjection},
    hash,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FORMAT: &str = "critx.context.projection/1";
const POLICY: u32 = 1;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefixTelemetry {
    pub input_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    /// First changed byte within the old canonical array, excluding its closing bracket.
    pub first_mutated_prefix_offset: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoldRange {
    pub start: usize,
    pub end: usize,
    pub capture: CaptureRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionReceipt {
    pub format: String,
    pub original: CaptureRef,
    pub parent: Option<String>,
    pub ranges: Vec<FoldRange>,
    pub policy_version: u32,
    pub projected_sha256: String,
    pub telemetry: PrefixTelemetry,
    /// Original byte count at the last new fold. Quiet turns accumulate growth.
    pub folded_at_bytes: usize,
}

#[derive(Debug)]
pub struct LatchedProjection {
    pub receipt: ProjectionReceipt,
    pub projection: FoldProjection,
}

impl ProjectionReceipt {
    /// # Errors
    /// Returns any canonical encoding error.
    pub fn id(&self) -> Result<String> {
        Ok(hash(&encode(self)?))
    }

    /// # Errors
    /// Refuses a missing, corrupt or incompatible projection object.
    pub fn load<S: Storage>(archive: &Archive<S>, id: &str) -> Result<Self> {
        archive.fresh()?;
        let bytes = archive.object(id, "projection", MAX_CAPTURE_BYTES)?;
        let receipt: Self = decode(&bytes, MAX_CAPTURE_BYTES)?;
        if receipt.format != FORMAT || receipt.policy_version != POLICY || receipt.id()? != id {
            return Err(Error::Integrity);
        }
        Ok(receipt)
    }
}

fn render<S: Storage>(
    archive: &Archive<S>,
    messages: &[Value],
    ranges: &[FoldRange],
) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    let mut cursor = 0;
    for range in ranges {
        result.extend_from_slice(messages.get(cursor..range.start).ok_or(Error::Integrity)?);
        let source = messages
            .get(range.start..range.end)
            .ok_or(Error::Integrity)?;
        if source.is_empty()
            || source.len() != range.capture.messages
            || hash(&encode(&source)?) != range.capture.raw_sha256
        {
            return Err(Error::Integrity);
        }
        let mut job = archive.begin_source_verification(&range.capture)?;
        while archive.verify_source_step(&mut job, 16)?.complete.is_none() {}
        result.push(fold::summary(&range.capture, source));
        cursor = range.end;
    }
    result.extend_from_slice(messages.get(cursor..).ok_or(Error::Integrity)?);
    Ok(result)
}

fn check_parent<S: Storage>(
    archive: &Archive<S>,
    messages: &[Value],
    parent: &ProjectionReceipt,
) -> Result<(String, Vec<u8>)> {
    let id = parent.id()?;
    if &ProjectionReceipt::load(archive, &id)? != parent {
        return Err(Error::Integrity);
    }
    let old = archive.project(&parent.original, None)?.messages;
    if !messages.starts_with(&old) {
        return Err(Error::Stale);
    }
    let mut bytes = encode(&render(archive, &old, &parent.ranges)?)?;
    if hash(&bytes) != parent.projected_sha256 {
        return Err(Error::Integrity);
    }
    bytes.pop(); // The closing bracket moves even on a pure append.
    Ok((id, bytes))
}

/// Keep earlier fold markers and price only unmasked, complete suffix turns.
/// Growth must exceed the byte floor and projected pressure must reach 70%.
///
/// # Errors
/// Refuses edited history, corrupt receipts, invalid messages or publication failures.
pub fn project_latched<S: Storage>(
    archive: &mut Archive<S>,
    original: &CaptureRef,
    parent: Option<&ProjectionReceipt>,
    capacity: u64,
    min_increment_bytes: usize,
    mut telemetry: PrefixTelemetry,
) -> Result<LatchedProjection> {
    if archive.binding.mode != BindingMode::Writable {
        return Err(Error::ReadOnly);
    }
    let source = archive.project(original, None)?.messages;
    let previous = parent
        .map(|p| check_parent(archive, &source, p))
        .transpose()?;
    let mut ranges = parent.map_or_else(Vec::new, |p| p.ranges.clone());
    let mut folded_at_bytes = parent.map_or(0, |p| p.folded_at_bytes);
    let current = render(archive, &source, &ranges)?;
    let size = encode(&current)?.len();
    let planned = fold::suffix_ranges(
        &source,
        ranges.last().map_or(0, |r| r.end),
        size,
        capacity,
        telemetry.input_tokens,
    )?;
    let growth = original
        .bytes
        .checked_sub(folded_at_bytes)
        .ok_or(Error::Integrity)?;
    let messages = if growth > min_increment_bytes && !planned.is_empty() {
        for range in planned {
            let capture =
                fold::capture_once(archive, source.get(range.clone()).ok_or(Error::Integrity)?)?;
            ranges.push(FoldRange {
                start: range.start,
                end: range.end,
                capture,
            });
        }
        folded_at_bytes = original.bytes;
        render(archive, &source, &ranges)?
    } else {
        current
    };
    let bytes = encode(&messages)?;
    bound("projection", "bytes", bytes.len(), MAX_CAPTURE_BYTES)?;
    telemetry.first_mutated_prefix_offset = previous.as_ref().and_then(|(_, old)| {
        let common = old.iter().zip(&bytes).take_while(|(a, b)| a == b).count();
        (common < old.len()).then_some(common)
    });
    let receipt = ProjectionReceipt {
        format: FORMAT.into(),
        original: original.clone(),
        parent: previous.map(|(id, _)| id),
        policy_version: POLICY,
        projected_sha256: hash(&bytes),
        ranges,
        telemetry,
        folded_at_bytes,
    };
    let encoded = encode(&receipt)?;
    bound(
        "projection receipt",
        "bytes",
        encoded.len(),
        MAX_CAPTURE_BYTES,
    )?;
    archive
        .store
        .put_immutable(&format!("{}.projection", hash(&encoded)), &encoded)?;
    let projection = FoldProjection {
        messages,
        folds: receipt.ranges.iter().map(|r| r.capture.clone()).collect(),
        changed: !receipt.ranges.is_empty(),
        heuristic_note: None,
        ineligible_reason: None,
    };
    Ok(LatchedProjection {
        receipt,
        projection,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, CanonicalCapture, MemoryStorage, Scope, ScopeKind};
    use serde_json::json;

    fn turn(messages: &mut Vec<Value>, content: &str) {
        messages.push(json!({"role":"user","content":content}));
        messages.push(json!({"role":"assistant","content":[],"stopReason":"stop"}));
    }

    #[test]
    fn folds_only_new_ranges_after_quiet_growth_and_refuses_rewrites() -> Result<()> {
        let mut archive = Archive::create(
            MemoryStorage::new(),
            Binding::writable(
                Scope {
                    installation: "test".into(),
                    subject: ScopeKind::Session("s".into()),
                },
                "nonce".into(),
            )?,
        )?;
        let mut messages = Vec::new();
        let large = "d".repeat(8192);
        for content in ["first", &large, &large, "latest"] {
            turn(&mut messages, content);
        }
        let capture = |archive: &mut Archive<MemoryStorage>,
                       messages: &[Value],
                       parent: Option<&ProjectionReceipt>,
                       floor| {
            let reference = archive.capture(&CanonicalCapture::from_messages(messages)?)?;
            project_latched(
                archive,
                &reference,
                parent,
                1000,
                floor,
                PrefixTelemetry {
                    cached_tokens: Some(70),
                    ..PrefixTelemetry::default()
                },
            )
        };
        let first = capture(&mut archive, &messages, None, 0)?;
        assert_eq!(first.receipt.ranges.len(), 1);
        turn(&mut messages, "short");
        let quiet = capture(&mut archive, &messages, Some(&first.receipt), 1024)?;
        assert!(
            quiet
                .projection
                .messages
                .starts_with(&first.projection.messages)
        );
        assert_eq!(quiet.receipt.telemetry.first_mutated_prefix_offset, None);
        assert_eq!(quiet.receipt.parent, Some(first.receipt.id()?));
        turn(&mut messages, &large);
        let next = capture(&mut archive, &messages, Some(&quiet.receipt), 1024)?;
        assert!(next.receipt.ranges.starts_with(&first.receipt.ranges));
        assert!(next.receipt.ranges.len() > 1);
        assert!(next.receipt.telemetry.first_mutated_prefix_offset.is_some());
        assert_eq!(
            ProjectionReceipt::load(&archive, &next.receipt.id()?)?,
            next.receipt
        );
        let mut fake = next.receipt.clone();
        fake.ranges.clear();
        assert!(capture(&mut archive, &messages, Some(&fake), 0).is_err());
        messages.remove(0);
        assert!(matches!(
            capture(&mut archive, &messages, Some(&next.receipt), 0),
            Err(Error::Stale)
        ));
        Ok(())
    }
}
