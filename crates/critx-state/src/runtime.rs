//! Fields persisted by native execution ledgers; none confer execution authority.
pub use crate::records::Result;
use crate::records::StateError;
use critx_wire::{Digest, JsonLimits};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_ARTIFACTS: usize = 1024;
pub const MAX_CHECKS: usize = 256;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub fn limits() -> JsonLimits {
    JsonLimits {
        max_bytes: MAX_RECORD_BYTES,
        max_depth: 32,
        max_nodes: 100_000,
        max_string_bytes: MAX_TEXT_BYTES,
        max_container_entries: 10_000,
    }
}
pub fn id(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        return Err(StateError::Invalid("identifier"));
    }
    Ok(())
}
pub fn check_id(value: &str) -> Result<()> {
    let suffix = value
        .strip_prefix("check:")
        .ok_or(StateError::Invalid("check identifier"))?;
    if suffix.is_empty()
        || suffix.len() > 122
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(StateError::Invalid("check identifier"));
    }
    Ok(())
}
pub(crate) fn unique<'a>(values: impl IntoIterator<Item = &'a str>, maximum: usize) -> Result<()> {
    let mut seen = BTreeSet::new();
    for value in values {
        id(value)?;
        if !seen.insert(value) || seen.len() > maximum {
            return Err(StateError::Invalid(
                "duplicate or excessive identity population",
            ));
        }
    }
    Ok(())
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactBinding {
    pub id: String,
    pub format: String,
    pub digest: Digest,
    pub bytes: u64,
}
impl ArtifactBinding {
    pub fn validate(&self) -> Result<()> {
        id(&self.id)?;
        id(&self.format)?;
        if self.bytes > 512 * 1024 * 1024 {
            return Err(StateError::Invalid("artifact size"));
        }
        Ok(())
    }
    pub fn matches(&self, bytes: &[u8]) -> bool {
        self.bytes == bytes.len() as u64 && self.digest == Digest::from_bytes(bytes)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectClass {
    Pure,
    OwnedWorkspace,
    External,
    Physical,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionLimits {
    pub wall_ms: u64,
    pub cpu_ms: u64,
    pub memory_bytes: u64,
    pub processes: u32,
    pub scratch_bytes: u64,
    pub output_bytes: u64,
    pub log_bytes: u64,
    pub cancel_grace_ms: u64,
}
impl ExecutionLimits {
    pub fn reference() -> Self {
        Self {
            wall_ms: 600_000,
            cpu_ms: 600_000,
            memory_bytes: 2 * 1024 * 1024 * 1024,
            processes: 64,
            scratch_bytes: 4 * 1024 * 1024 * 1024,
            output_bytes: 512 * 1024 * 1024,
            log_bytes: 32 * 1024 * 1024,
            cancel_grace_ms: 5_000,
        }
    }
    pub fn within(&self, ceiling: &Self) -> bool {
        self.wall_ms > 0
            && self.cpu_ms > 0
            && self.memory_bytes > 0
            && self.processes > 0
            && self.scratch_bytes > 0
            && self.output_bytes > 0
            && self.log_bytes > 0
            && self.cancel_grace_ms > 0
            && self.wall_ms <= ceiling.wall_ms
            && self.cpu_ms <= ceiling.cpu_ms
            && self.memory_bytes <= ceiling.memory_bytes
            && self.processes <= ceiling.processes
            && self.scratch_bytes <= ceiling.scratch_bytes
            && self.output_bytes <= ceiling.output_bytes
            && self.log_bytes <= ceiling.log_bytes
            && self.cancel_grace_ms <= ceiling.cancel_grace_ms
    }
    pub fn validate(&self) -> Result<()> {
        if !self.within(&Self::reference()) {
            return Err(StateError::Invalid("execution limits"));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    pub maximum_deliveries: u32,
    pub strategy: RetryStrategy,
    pub reconciliation_capability: Option<ArtifactBinding>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryStrategy {
    Never,
    PureRecompute,
    Idempotent,
    ReconcileFirst,
}
impl RetryPolicy {
    pub fn validate(&self, effect: EffectClass) -> Result<()> {
        if self.maximum_deliveries == 0
            || self.maximum_deliveries > 128
            || self.strategy == RetryStrategy::Never && self.maximum_deliveries != 1
        {
            return Err(StateError::Invalid("retry bounds"));
        }
        if effect != EffectClass::Pure && self.strategy == RetryStrategy::PureRecompute {
            return Err(StateError::Invalid("effect cannot be pure retry"));
        }
        if matches!(
            self.strategy,
            RetryStrategy::Idempotent | RetryStrategy::ReconcileFirst
        ) && self.reconciliation_capability.is_none()
        {
            return Err(StateError::Invalid("reconciliation capability missing"));
        }
        if let Some(reference) = &self.reconciliation_capability {
            reference.validate()?;
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderIdentity {
    pub implementation: String,
    pub version: String,
    pub namespace: String,
    pub binding: Digest,
}
impl ProviderIdentity {
    pub fn validate(&self) -> Result<()> {
        id(&self.implementation)?;
        id(&self.version)?;
        id(&self.namespace)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityRequirements {
    pub mission: String,
    pub principal: String,
    pub delegates: Vec<String>,
    pub issuer: String,
    pub scope: Digest,
    pub policy: ArtifactBinding,
    pub gates: Vec<ArtifactBinding>,
    pub expires_at_ms: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionDisposition {
    NotRequested,
    Rejected,
    Conflict,
    Admitted,
    AlreadyKnown,
    Unresolved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    Reserved,
    Admitted,
    Running,
    PauseRequested,
    Paused,
    CancelRequested,
    Settling,
    Succeeded,
    Failed,
    Cancelled,
    Skipped,
    Unknown,
}
impl ExecutionState {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Skipped
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationState {
    NotRequired,
    Required,
    InProgress,
    Resolved,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    Pause,
    Resume,
    Cancel,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlReceipt {
    pub request: String,
    pub action: ControlAction,
    pub binding: Digest,
    pub requested: bool,
    pub applied: bool,
    pub reconciled: bool,
    pub observed_stop: bool,
    pub time_ms: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActorObservation {
    pub principal: String,
    pub issuer: String,
    pub authentication_binding: Digest,
    pub authority_binding: Digest,
    pub policy_generation: u64,
}

impl ArtifactBinding {
    /// The native ledger uses prefixed digests. The lifecycle reader binds the same original octets.
    pub fn record(r: &critx_wire::RecordRef) -> Self {
        Self {
            id: r.key.as_str().into(),
            format: r.format.clone(),
            bytes: r.byte_len,
            digest: r.sha256.to_artifact_digest(),
        }
    }
    pub fn catalog(b: &critx_wire::Bytes) -> Self {
        Self {
            id: b.key.as_str().into(),
            format: "application/toml".into(),
            bytes: b.byte_len,
            digest: b.sha256.to_artifact_digest(),
        }
    }
    pub fn raw_bytes(b: &critx_wire::Bytes) -> Self {
        Self {
            id: b.key.as_str().into(),
            format: "application/octet-stream".into(),
            bytes: b.byte_len,
            digest: b.sha256.to_artifact_digest(),
        }
    }
    pub fn bound<'a>(
        &self,
        sources: &critx_wire::ArtifactSet<'a>,
    ) -> std::result::Result<&'a [u8], critx_wire::WireError> {
        sources.bind_bytes(&critx_wire::Bytes {
            key: critx_wire::Key::parse(&self.id)?,
            byte_len: self.bytes,
            sha256: critx_wire::Sha256Hex::parse(&self.digest.as_str()[7..])?,
        })
    }
    pub fn binds(&self, b: &critx_wire::Bytes) -> bool {
        self.id == b.key.as_str()
            && self.bytes == b.byte_len
            && self.digest == b.sha256.to_artifact_digest()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Analyze,
    Validate,
    Verify,
    Test,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityClass {
    StaticAnalysis,
    Tests,
    Coverage,
    ModelValidation,
    FormalProof,
    Simulation,
    Physical,
    Normalization,
    Comparison,
    Agent,
}
