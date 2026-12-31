//! Byte custody for a Workflow-supplied pure review model. No ReGen dependency.
//! This snapshot is not a gate decision or a replacement for ReviewStore declarations.
use crate::records::{self as state, Record};
use crate::{Error, Result};
use critx_wire::{Digest, JsonLimits, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "critx-native-review-model/1";
pub const SCHEMA: &[u8] = state::REVIEW_MODEL_SCHEMA;
/// Explicit carrier aggregate, including the host's base64 payload and receipts.
/// Ordinary native records keep their existing, smaller bound.
pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub parent: Option<Digest>,
    pub payload: serde_json::Value,
}
impl Record for Snapshot {
    fn validate(&self) -> state::Result<()> {
        state::id(&self.id)?;
        if self.format != FORMAT
            || self.revision == 0
            || !self.payload.is_object()
            || (self.revision == 1) != self.parent.is_none()
        {
            return Err(state::StateError::Invalid("review model snapshot"));
        }
        Ok(())
    }
}
pub fn decode(bytes: &[u8]) -> Result<Snapshot> {
    let value = parse_bounded_json(
        bytes,
        JsonLimits {
            max_bytes: MAX_SNAPSHOT_BYTES,
            max_depth: 64,
            max_nodes: 1_000_000,
            max_string_bytes: MAX_SNAPSHOT_BYTES,
            max_container_entries: 100_000,
        },
    )?;
    let snapshot: Snapshot = serde_json::from_value(value)
        .map_err(|_| Error::Invalid("review model snapshot schema"))?;
    snapshot.validate()?;
    Ok(snapshot)
}
pub fn encode(snapshot: &Snapshot) -> Result<Vec<u8>> {
    snapshot.validate()?;
    let bytes = canonical_json_bytes(snapshot)?;
    decode(&bytes)?;
    Ok(bytes)
}
