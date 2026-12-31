//! Native execution data, without product configuration or authority assertions.
use super::CompiledPlan;
use critx_state::runtime::{
    self as checks, ArtifactBinding, ControlAction, ControlReceipt, ExecutionState,
    ProviderIdentity, ReconciliationState,
};
use critx_wire::Digest;

#[derive(Debug)]
pub struct OwnedArtifact {
    pub binding: ArtifactBinding,
    pub bytes: Box<[u8]>,
}
#[derive(Debug)]
pub struct PreparedPlan {
    pub plan: CompiledPlan,
    pub artifacts: Vec<OwnedArtifact>,
}
#[derive(Debug)]
pub struct TerminalResult {
    pub receipt: ArtifactBinding,
    pub artifacts: Vec<OwnedArtifact>,
}
#[derive(Debug)]
pub struct JobObservation {
    pub attempt: String,
    pub request: String,
    pub operation_id: String,
    pub plan: ArtifactBinding,
    pub provider: ProviderIdentity,
    pub ledger: String,
    pub execution: ExecutionState,
    pub reconciliation: ReconciliationState,
    pub state_sha256: Digest,
}
#[derive(Debug)]
pub struct Submission {
    pub admission: checks::AdmissionDisposition,
    pub observation: JobObservation,
    pub terminal: Option<TerminalResult>,
}
#[derive(Debug)]
pub enum JobOutcome {
    Status(JobObservation),
    Result {
        observation: JobObservation,
        terminal: Option<TerminalResult>,
    },
    Control {
        observation: JobObservation,
        receipt: ControlReceipt,
    },
}
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum ProviderError {
    #[error("native permission denied")]
    Denied,
    #[error("original execution identity or state conflicts")]
    Conflict,
    #[error("acknowledgement unresolved; reconcile the original identity")]
    Unresolved,
    #[error("selected native capability unavailable")]
    Unavailable,
    #[error("native request or retained evidence invalid")]
    Invalid,
    #[error("original execution ledger unavailable")]
    Storage,
    #[error("bounded native operation did not finish")]
    Bound,
}
/// Remote coordinates remain private to the native host. Shared data pins only its
/// originally selected enrollment, never a URL, command, or portable service record.
#[derive(Debug)]
pub struct ProviderBinding {
    id: String,
    enrollment: Option<critx_wire::Bytes>,
}
impl ProviderBinding {
    pub fn local(id: String) -> Result<Self, ProviderError> {
        checks::id(&id).map_err(|_| ProviderError::Invalid)?;
        Ok(Self {
            id,
            enrollment: None,
        })
    }
    pub fn remote(
        id: String,
        enrollment: critx_wire::Bytes,
        originals: &critx_wire::ArtifactSet<'_>,
    ) -> Result<Self, ProviderError> {
        checks::id(&id).map_err(|_| ProviderError::Invalid)?;
        originals
            .bind_bytes(&enrollment)
            .map_err(|_| ProviderError::Invalid)?;
        Ok(Self {
            id,
            enrollment: Some(enrollment),
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn kind(&self) -> &'static str {
        if self.enrollment.is_some() {
            "remote"
        } else {
            "local"
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub enum Delivery {
    Wait,
    SubmitOnly,
}
#[derive(Debug)]
pub struct SubmitRequest<'a> {
    pub prepared: &'a PreparedPlan,
    /// Lookup label only; installed native capabilities decide admission.
    pub authority_binding: &'a str,
    pub delivery: Delivery,
}
#[derive(Debug)]
pub struct JobRequest<'a> {
    pub id: &'a str,
    pub result: bool,
    pub control: Option<JobControl<'a>>,
}
#[derive(Debug)]
pub struct JobControl<'a> {
    pub action: ControlAction,
    pub request_id: &'a str,
    pub expected_state_sha256: Digest,
    pub authority_binding: &'a str,
}
