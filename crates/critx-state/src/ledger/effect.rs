//! Bounded native source attestations, never effect grants or physical proofs.
//!
//! Native handlers and reconcilers attest original-effect facts through closed
//! evidence kinds. Their registered capability, authenticated observer, original
//! plan/attempt/activity/effect, admitted/current fence and bounded observation
//! time must match the native transaction. The record authenticates no adapter:
//! process and native-task observations remain trusted source attestations, not
//! independent OS, exactly-once or physical-effect validation.
//!
//! NoEffect requires a capability-bound absence justification. A PureRecompute
//! handler may attest its own absent pure task; other retry strategies require
//! the exact registered reconciliation capability. The engine's separate named
//! admission-hold mechanism attests that its registered handler was never invoked
//! on the live original admission, never on a recovered uncertain effect.
//! Requesting or acknowledging cancellation does not attest original-effect stop.
//!
//! Every source is retained by exact digest, length and body in the same native
//! evidence closure. Parsing, schema validation and constructors mint no grant;
//! only the existing native admission/transaction path can change ledger state.
use super::{ActivityRecord, OperationRecord};
use crate::{
    records::{self as state, Record, StateError},
    runtime::{self as checks, ActorObservation, ArtifactBinding, ExecutionState},
};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "critx-effect-observation/2";
pub const MAX_SOURCES: usize = 32;
pub const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObserverMechanism {
    Handler { capability: ArtifactBinding },
    Reconciler { capability: ArtifactBinding },
    EngineAdmissionHold,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectAdapter {
    Process { process_id: u32 },
    NativeTask { task: String },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    HandlerFailed,
    EffectRejected,
    ResultRejected,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UncertaintyKind {
    AcknowledgementLost,
    NativeStateUnavailable,
    DeadlineElapsed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopStatus {
    CancellationRequested,
    CancellationAcknowledged,
    OriginalEffectTerminated,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoEffectJustification {
    OriginalTaskNeverStarted,
    NativeEffectAbsent,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionHoldMechanism {
    RegisteredHandlerNeverInvoked,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectEvidence {
    Failed {
        adapter: EffectAdapter,
        failure: FailureKind,
    },
    Unknown {
        adapter: EffectAdapter,
        reason: UncertaintyKind,
    },
    Stopped {
        adapter: EffectAdapter,
        status: StopStatus,
    },
    NoEffect {
        adapter: EffectAdapter,
        justification: NoEffectJustification,
    },
    AdmissionHold {
        mechanism: AdmissionHoldMechanism,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectObservation {
    pub format: String,
    pub plan: ArtifactBinding,
    pub attempt: String,
    pub check: String,
    pub activity: String,
    pub effect: String,
    pub definition: ArtifactBinding,
    pub capability: ArtifactBinding,
    pub delivery: u32,
    pub admitted_fence: u64,
    pub current_fence: u64,
    pub atomic_deadline_ms: u64,
    pub observer: ActorObservation,
    pub observed_at_ms: u64,
    pub mechanism: ObserverMechanism,
    pub evidence: EffectEvidence,
    pub sources: Vec<ArtifactBinding>,
}
fn checked(result: checks::Result<()>) -> state::Result<()> {
    result.map_err(|_| StateError::Invalid("effect observation contract"))
}
impl Record for EffectObservation {
    fn validate(&self) -> state::Result<()> {
        if self.format != FORMAT
            || self.delivery == 0
            || self.delivery > 128
            || self.admitted_fence == 0
            || self.current_fence < self.admitted_fence
            || self.atomic_deadline_ms == 0
            || self.observed_at_ms == 0
            || self.sources.is_empty()
            || self.sources.len() > MAX_SOURCES
        {
            return Err(StateError::Invalid("effect observation header/bounds"));
        }
        for value in [
            &self.attempt,
            &self.activity,
            &self.effect,
            &self.observer.principal,
            &self.observer.issuer,
        ] {
            checked(checks::id(value))?;
        }
        checked(checks::id(&self.check))?;
        for reference in [&self.plan, &self.definition, &self.capability] {
            checked(reference.validate())?;
        }
        let mut bytes = 0u64;
        let mut digests = std::collections::BTreeSet::new();
        for source in self.sources() {
            checked(source.validate())?;
            bytes = bytes
                .checked_add(source.bytes)
                .ok_or(StateError::Invalid("effect source overflow"))?;
            if source.bytes == 0 || bytes > MAX_SOURCE_BYTES || !digests.insert(&source.digest) {
                return Err(StateError::Invalid("effect source bounds/duplicate"));
            }
        }
        match &self.mechanism {
            ObserverMechanism::Handler { capability }
            | ObserverMechanism::Reconciler { capability } => checked(capability.validate())?,
            ObserverMechanism::EngineAdmissionHold => (),
        }
        let adapter = match &self.evidence {
            EffectEvidence::Failed { adapter, .. }
            | EffectEvidence::Unknown { adapter, .. }
            | EffectEvidence::NoEffect { adapter, .. } => Some(adapter),
            EffectEvidence::Stopped { adapter, status } => {
                if *status != StopStatus::OriginalEffectTerminated {
                    return Err(StateError::Invalid(
                        "cancellation request/ack is not observed stop",
                    ));
                }
                Some(adapter)
            }
            EffectEvidence::AdmissionHold { .. } => None,
        };
        match adapter {
            Some(EffectAdapter::Process { process_id }) if *process_id == 0 => {
                return Err(StateError::Invalid("process identity"));
            }
            Some(EffectAdapter::NativeTask { task }) => checked(checks::id(task))?,
            _ => (),
        }
        if matches!(self.mechanism, ObserverMechanism::EngineAdmissionHold)
            != matches!(self.evidence, EffectEvidence::AdmissionHold { .. })
            || matches!(self.evidence, EffectEvidence::NoEffect { .. })
                && !matches!(
                    self.mechanism,
                    ObserverMechanism::Handler { .. } | ObserverMechanism::Reconciler { .. }
                )
        {
            return Err(StateError::Invalid("effect evidence mechanism"));
        }
        Ok(())
    }
}
impl EffectObservation {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        operation: &OperationRecord,
        activity: &ActivityRecord,
        observer: ActorObservation,
        observed_at_ms: u64,
        mechanism: ObserverMechanism,
        evidence: EffectEvidence,
        sources: Vec<ArtifactBinding>,
    ) -> Self {
        Self {
            format: FORMAT.into(),
            plan: operation.plan.clone(),
            attempt: operation.attempt.clone(),
            check: activity.check.clone(),
            activity: activity.activity.clone(),
            effect: activity.effect.clone(),
            definition: activity.definition.clone(),
            capability: activity.capability.clone(),
            delivery: activity.delivery,
            admitted_fence: activity.admitted_fence,
            current_fence: activity.fence,
            atomic_deadline_ms: activity.atomic_deadline_ms.unwrap_or(0),
            observer,
            observed_at_ms,
            mechanism,
            evidence,
            sources,
        }
    }
    pub fn admission_hold(
        operation: &OperationRecord,
        activity: &ActivityRecord,
        observer: ActorObservation,
        now: u64,
        sources: Vec<ArtifactBinding>,
    ) -> Self {
        Self::new(
            operation,
            activity,
            observer,
            now,
            ObserverMechanism::EngineAdmissionHold,
            EffectEvidence::AdmissionHold {
                mechanism: AdmissionHoldMechanism::RegisteredHandlerNeverInvoked,
            },
            sources,
        )
    }
    pub fn sources(&self) -> std::slice::Iter<'_, ArtifactBinding> {
        self.sources.iter()
    }
    pub fn is_no_effect(&self) -> bool {
        matches!(
            self.evidence,
            EffectEvidence::NoEffect { .. } | EffectEvidence::AdmissionHold { .. }
        )
    }
    /// Nominal disposition. NoEffect is mapped to Reserved or Cancelled by retry policy.
    pub fn execution(&self) -> ExecutionState {
        match self.evidence {
            EffectEvidence::Failed { .. } => ExecutionState::Failed,
            EffectEvidence::Unknown { .. } => ExecutionState::Unknown,
            EffectEvidence::Stopped { .. } => ExecutionState::Cancelled,
            EffectEvidence::NoEffect { .. } | EffectEvidence::AdmissionHold { .. } => {
                ExecutionState::Reserved
            }
        }
    }
    pub fn stop_observed(&self) -> bool {
        matches!(
            self.evidence,
            EffectEvidence::Stopped {
                status: StopStatus::OriginalEffectTerminated,
                ..
            }
        )
    }
    /// Checks supplied source attestation against native transaction identity/time.
    /// This authenticates no adapter and independently proves no OS/physical event.
    pub fn validate_binding(
        &self,
        operation: &OperationRecord,
        activity: &ActivityRecord,
        observer: &ActorObservation,
        now: u64,
    ) -> state::Result<()> {
        self.validate()?;
        if self.plan != operation.plan
            || self.attempt != operation.attempt
            || self.check != activity.check
            || self.activity != activity.activity
            || self.effect != activity.effect
            || self.definition != activity.definition
            || self.capability != activity.capability
            || self.delivery != activity.delivery
            || self.admitted_fence != activity.admitted_fence
            || self.current_fence != activity.fence
            || Some(self.atomic_deadline_ms) != activity.atomic_deadline_ms
            || &self.observer != observer
            || self.observer.issuer != operation.authority.issuer
            || self.observed_at_ms > now
            || activity
                .started_at_ms
                .is_none_or(|start| self.observed_at_ms < start)
        {
            return Err(StateError::Invalid("foreign/stale effect observation"));
        }
        match &self.mechanism {
            ObserverMechanism::Handler { capability }
                if capability == &activity.capability
                    && (!self.is_no_effect()
                        || activity.retry.strategy == checks::RetryStrategy::PureRecompute) => {}
            ObserverMechanism::Reconciler { capability }
                if activity.retry.reconciliation_capability.as_ref() == Some(capability) => {}
            ObserverMechanism::EngineAdmissionHold
                if activity.fence == activity.admitted_fence
                    && matches!(
                        activity.state,
                        ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
                    ) => {}
            _ => return Err(StateError::Invalid("unregistered observer mechanism")),
        }
        Ok(())
    }
}
pub fn decode(bytes: &[u8]) -> state::Result<EffectObservation> {
    if bytes.len() > checks::MAX_RECORD_BYTES {
        return Err(StateError::Invalid("effect observation byte bound"));
    }
    state::validate_state_payload(state::StateRecordKind::EffectObservation, bytes)?;
    state::decode(bytes)
}
pub fn encode(observation: &EffectObservation) -> state::Result<Vec<u8>> {
    let bytes = state::encode(observation)?;
    if bytes.len() > checks::MAX_RECORD_BYTES {
        return Err(StateError::Invalid("effect observation byte bound"));
    }
    state::validate_state_payload(state::StateRecordKind::EffectObservation, &bytes)?;
    Ok(bytes)
}
