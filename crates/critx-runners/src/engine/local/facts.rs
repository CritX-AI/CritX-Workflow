//! Native OCI observations and the host-selected report assessment boundary.
use crate::engine::environment::{artifacts, texts};
use critx_state::{
    records::{Result, StateError},
    runtime::{ActorObservation, ArtifactBinding, ExecutionState, ReconciliationState, id},
};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessObservation {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub stop_requested: bool,
    pub stop_observed: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCapture {
    pub check: String,
    pub activity: String,
    pub effect: String,
    pub delivery: u32,
    pub fence: u64,
    pub definition: ArtifactBinding,
    pub environment_requested: ArtifactBinding,
    pub environment_observed: Option<ArtifactBinding>,
    pub result: Option<ArtifactBinding>,
    pub result_schema: ArtifactBinding,
    pub process: ProcessObservation,
    pub outputs: Vec<ArtifactBinding>,
    pub logs: Vec<ArtifactBinding>,
    pub missing: Vec<String>,
    pub truncated: bool,
    pub execution: ExecutionState,
    pub reconciliation: ReconciliationState,
    pub atomic_deadline_ms: u64,
    pub limitations: Vec<String>,
    pub observer: Option<ActorObservation>,
}
impl ProcessCapture {
    pub fn validate(&self) -> Result<()> {
        id(&self.check)?;
        id(&self.activity)?;
        id(&self.effect)?;
        if let Some(observer) = &self.observer {
            id(&observer.principal)?;
            id(&observer.issuer)?;
        }
        if self.delivery > 128
            || (self.delivery == 0) != (self.fence == 0)
            || self.process.exit_code.is_some() && self.process.signal.is_some()
        {
            return Err(StateError::Invalid("observation delivery/fence/process"));
        }
        if self.delivery == 0
            && (!matches!(
                self.execution,
                ExecutionState::Reserved
                    | ExecutionState::Admitted
                    | ExecutionState::Skipped
                    | ExecutionState::Cancelled
            ) || self.process.exit_code.is_some()
                || self.process.signal.is_some()
                || self.result.is_some()
                || self.atomic_deadline_ms != 0)
        {
            return Err(StateError::Invalid(
                "unadmitted observation claims execution",
            ));
        }
        for reference in [
            &self.definition,
            &self.environment_requested,
            &self.result_schema,
        ] {
            reference.validate()?;
        }
        for reference in self.environment_observed.iter().chain(self.result.iter()) {
            reference.validate()?;
        }
        artifacts(&self.outputs)?;
        artifacts(&self.logs)?;
        texts(&self.missing)?;
        texts(&self.limitations)
    }
}

/// Installed reader for the selected catalog entry. The host supplies the implementation,
/// not the tool's output. Returning false is a failed check, not an incomplete capture.
pub trait ReportReader: std::fmt::Debug + Send + Sync {
    fn identity(&self) -> &critx_protocol::Reader;
    fn passed(
        &self,
        stage: &crate::engine::Stage,
        report: &[u8],
        outputs: &critx_wire::ArtifactSet<'_>,
    ) -> super::Result<bool>;
}
#[derive(Debug, Clone)]
pub struct Assessment {
    pub satisfied: bool,
    pub execution_observation: ExecutionState,
}
impl ProcessCapture {
    pub fn bytes(&self) -> super::Result<Vec<u8>> {
        self.validate()?;
        let b = critx_wire::canonical_json_bytes(self)?;
        if b.len() > critx_state::runtime::MAX_RECORD_BYTES {
            return Err(super::LocalError::Bound("process capture"));
        }
        Ok(b)
    }
}

impl ProcessCapture {
    /// Match the capture used to settle a stage. Raw diagnostics remain native
    /// references; only declared tool outputs participate in delivery matching.
    pub fn check_run_evidence<'a>(
        &self,
        r: &critx_protocol::Run,
        artifacts: impl Iterator<Item = &'a ArtifactBinding>,
    ) -> super::Result<()> {
        let state = match r.outcome {
            critx_protocol::Outcome::Completed => ExecutionState::Succeeded,
            critx_protocol::Outcome::Failed => ExecutionState::Failed,
            _ => {
                return Err(super::LocalError::Invalid(
                    "unsettled run needs native effect evidence",
                ));
            }
        };
        if self.execution != state
            || self.outputs.len() != r.outputs.len()
            || self
                .outputs
                .iter()
                .any(|a| !r.outputs.iter().any(|b| a.binds(b)))
        {
            return Err(super::LocalError::Invalid(
                "run differs from captured tool outputs",
            ));
        }
        for a in artifacts.filter(|a| !self.outputs.contains(a)) {
            if !r.native.iter().flatten().any(|b| {
                b.key.as_str() == a.id
                    && b.format == a.format
                    && b.byte_len == a.bytes
                    && b.sha256.to_artifact_digest() == a.digest
            }) {
                return Err(super::LocalError::Invalid(
                    "run is missing native capture evidence",
                ));
            }
        }
        Ok(())
    }
}
