//! Pure, bounded producer intake and native receiver evidence contracts.
//! Parsing, a persisted receipt, or `eligible` never grants execution authority.
#[cfg(feature = "files-receiver-state")]
mod custody;
pub mod producer;
#[cfg(feature = "files-receiver-state")]
mod receiver;
mod schema;
#[cfg(feature = "files-receiver-state")]
mod source;
#[cfg(feature = "files-receiver-state")]
pub use receiver::*;

use crate::{
    records::{self as state, Record},
    runtime::ArtifactBinding,
};
use critx_wire::{Digest, JsonLimits, WireError, canonical_json_bytes, parse_bounded_json};
pub use producer::{NonAuthority, NotRecorded};
pub use producer::{decode_pointer, decode_progress};
pub use schema::{ProgressRecordKind, validate_progress_record};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_CHECKS: usize = 256;
pub const STORE_FORMAT: &str = "critx-progress-store/1";
#[derive(Debug, thiserror::Error)]
pub enum ProgressError {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("progress decoding: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("progress payload shape at {0}")]
    Schema(String),
    #[error("invalid progress: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    State(#[from] state::StateError),
}
pub type Result<T, E = ProgressError> = std::result::Result<T, E>;
pub fn limits() -> JsonLimits {
    JsonLimits {
        max_bytes: MAX_RECORD_BYTES,
        max_depth: 32,
        max_nodes: 65_536,
        max_string_bytes: 4 * 16_384,
        max_container_entries: 4096,
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProducerAnchor {
    pub stream_id: String,
    pub sequence: u64,
    pub record_sha256: Digest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacketBinding {
    pub packet: String,
    pub revision: u64,
    pub gate_configuration: Digest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub boot_id: String,
    pub process_generation: String,
    pub monotonic_ns: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOutcome {
    Eligible,
    Waiting,
    Blocked,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateCheck {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}
/// The complete producer offer, not a projection keyed only by component ID.
pub type OfferBinding = producer::FinalizedBuild;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReceipt {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub packet: PacketBinding,
    #[serde(deserialize_with = "producer::required_option")]
    pub producer: Option<ProducerAnchor>,
    #[serde(deserialize_with = "producer::required_option")]
    pub offer: Option<OfferBinding>,
    #[serde(deserialize_with = "producer::required_option")]
    pub observation: Option<Observation>,
    pub checks: Vec<GateCheck>,
    pub outcome: GateOutcome,
    pub continuity_gap_not_verified: bool,
    #[serde(deserialize_with = "producer::required_option")]
    pub prior_anchor: Option<ProducerAnchor>,
    pub authority: NonAuthority,
    pub implementation_acceptance: NotRecorded,
    pub domain_acceptance: NotRecorded,
}
impl GateReceipt {
    pub const FORMAT: &'static str = "critx-progress-gate-receipt/1";
    pub fn validate(&self) -> Result<()> {
        schema::validate_constructed_native(ProgressRecordKind::GateReceipt, self)?;
        self.validate_semantics()
    }
    pub(crate) fn validate_semantics(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for check in &self.checks {
            if !ids.insert(&check.id) {
                return Err(ProgressError::Invalid("duplicate gate check identity"));
            }
        }
        // A receipt's larger outer budget must not widen the producer offer's
        // independent byte/node/depth/schema ceilings.
        if let Some(offer) = &self.offer {
            offer.validate()?;
        }
        if self.offer.is_some() && self.producer.is_none() {
            return Err(ProgressError::Invalid(
                "offer requires original producer anchor",
            ));
        }
        if self.outcome == GateOutcome::Eligible
            && (self.producer.is_none()
                || self.offer.is_none()
                || self.observation.is_none()
                || self.checks.is_empty()
                || self.checks.iter().any(|check| !check.passed))
        {
            return Err(ProgressError::Invalid(
                "eligible receipt requires anchor/offer/observation and passed checks",
            ));
        }
        Ok(())
    }
}
impl Record for GateReceipt {
    fn validate(&self) -> state::Result<()> {
        GateReceipt::validate(self).map_err(|_| state::StateError::Invalid("progress gate receipt"))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiverState {
    pub format: String,
    pub store: String,
    pub mission: String,
    pub revision: u64,
    #[serde(deserialize_with = "producer::required_option")]
    pub parent: Option<Digest>,
    pub owners: BTreeSet<String>,
    pub policy_generation: u64,
    pub policy_binding: Digest,
    #[serde(deserialize_with = "producer::required_option")]
    pub anchor: Option<ProducerAnchor>,
    #[serde(deserialize_with = "producer::required_option")]
    pub last_gate: Option<ArtifactBinding>,
    pub continuity_gap_not_verified: bool,
}
impl ReceiverState {
    pub const FORMAT: &'static str = "critx-progress-state/1";
    pub fn validate(&self) -> Result<()> {
        schema::validate_constructed_native(ProgressRecordKind::ReceiverState, self)?;
        self.validate_semantics()
    }
    pub(crate) fn validate_semantics(&self) -> Result<()> {
        if (self.revision == 1) != self.parent.is_none() {
            return Err(ProgressError::Invalid("receiver parent/revision binding"));
        }
        if self.anchor.is_some() && self.last_gate.is_none() {
            return Err(ProgressError::Invalid(
                "accepted anchor requires atomically bound gate receipt",
            ));
        }
        if let Some(binding) = &self.last_gate {
            binding
                .validate()
                .map_err(|_| ProgressError::Invalid("last gate artifact binding"))?;
            if binding.format != GateReceipt::FORMAT {
                return Err(ProgressError::Invalid("last gate receipt format"));
            }
        }
        Ok(())
    }
}
impl Record for ReceiverState {
    fn validate(&self) -> state::Result<()> {
        ReceiverState::validate(self)
            .map_err(|_| state::StateError::Invalid("progress receiver state"))
    }
}
/// StoreManifest's data vocabulary is reused without a second store convention.
/// Its progress format/pinned-schema dispatch is owned by state::Record.
pub type StoreManifest = state::StoreManifest;

trait Payload: Serialize + serde::de::DeserializeOwned {
    fn semantic_validation(&self) -> Result<()>;
}
impl Payload for GateReceipt {
    fn semantic_validation(&self) -> Result<()> {
        self.validate_semantics()
    }
}
impl Payload for ReceiverState {
    fn semantic_validation(&self) -> Result<()> {
        self.validate_semantics()
    }
}
impl Payload for StoreManifest {
    fn semantic_validation(&self) -> Result<()> {
        Record::validate(self)?;
        Ok(())
    }
}
fn decode_native<T: Payload>(kind: ProgressRecordKind, raw: &[u8]) -> Result<T> {
    let value = parse_bounded_json(raw, limits())?;
    kind.validate_shape(&value)?;
    let record: T = serde_json::from_value(value)?;
    record.semantic_validation()?;
    Ok(record)
}
fn encode_native<T: Payload>(kind: ProgressRecordKind, record: &T) -> Result<Vec<u8>> {
    let bytes = canonical_json_bytes(record)?;
    let value = parse_bounded_json(&bytes, limits())?;
    kind.validate_shape(&value)?;
    record.semantic_validation()?;
    Ok(bytes)
}
pub fn decode_gate_receipt(raw: &[u8]) -> Result<GateReceipt> {
    decode_native(ProgressRecordKind::GateReceipt, raw)
}
pub fn encode_gate_receipt(record: &GateReceipt) -> Result<Vec<u8>> {
    encode_native(ProgressRecordKind::GateReceipt, record)
}
pub fn decode_receiver_state(raw: &[u8]) -> Result<ReceiverState> {
    decode_native(ProgressRecordKind::ReceiverState, raw)
}
pub fn encode_receiver_state(record: &ReceiverState) -> Result<Vec<u8>> {
    encode_native(ProgressRecordKind::ReceiverState, record)
}
pub fn decode_store_manifest(raw: &[u8]) -> Result<StoreManifest> {
    decode_native(ProgressRecordKind::Store, raw)
}
pub fn encode_store_manifest(record: &StoreManifest) -> Result<Vec<u8>> {
    encode_native(ProgressRecordKind::Store, record)
}
