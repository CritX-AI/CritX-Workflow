use super::{Assessment, ProcessCapture};
use super::{
    LocalRegistration, LocalSources, OwnedRoots, Result, RetainedArtifact, custody, podman, result,
};
use crate::engine::CompiledPlan;
use critx_state::runtime::ExecutionState;
use critx_wire::Digest;
use critx_wire::{ArtifactSet, SealedArtifact};
use std::{ffi::OsString, fs, path::PathBuf, sync::Arc, time::Instant};

pub(crate) struct Preparation {
    pub registration: Arc<LocalRegistration>,
    pub plan: Arc<CompiledPlan>,
    pub activity: String,
    pub roots: OwnedRoots,
    pub sources: LocalSources,
    pub name: String,
    pub retention: crate::engine::EvidenceLimits,
    pub agreement: crate::engine::EvidenceRequirements,
}
pub(crate) struct Prepared {
    pub roots: OwnedRoots,
    pub evidence: PathBuf,
    pub argv: Vec<OsString>,
    pub artifacts: Vec<RetainedArtifact>,
    pub output_budget: u64,
}
impl Preparation {
    /// All filesystem access and bulk hashing run on the blocking pool. Owned
    /// shared source bodies cross that boundary without copying payload bytes.
    pub fn run(self) -> Result<Prepared> {
        if rustix::process::geteuid().as_raw() == 0 {
            return Err(super::LocalError::Unsupported(
                "reference OCI profile requires a rootless native owner",
            ));
        }
        self.registration
            .validate(&self.plan, &self.activity, super::unix_time_ms()?)?;
        let definition = self.plan.check(&self.activity)?.definition();
        self.roots.recheck(
            definition.limits.output_bytes,
            definition.limits.scratch_bytes,
        )?;
        let supplied: Vec<_> = self
            .sources
            .iter()
            .map(|held| SealedArtifact {
                key: &held.binding.id,
                bytes: &held.bytes,
            })
            .collect();
        let sources = ArtifactSet::new(&supplied, self.retention.artifact_limits())?;
        let input_bytes = self.sources.iter().try_fold(0_u64, |total, held| {
            total
                .checked_add(held.binding.bytes)
                .ok_or(super::LocalError::Bound("original body closure"))
        })?;
        let computed = super::local_evidence_requirements(
            &definition.limits,
            input_bytes,
            self.sources
                .iter()
                .map(|held| held.binding.bytes)
                .max()
                .unwrap_or(0),
            self.sources.len(),
            &self.registration.outputs,
        )?;
        self.retention.admit(self.agreement)?;
        self.agreement.covers(computed)?;
        let output_budget = super::enrolled_output_ceiling(&self.registration.outputs)?;
        let argv = podman::arguments(&self.registration, &self.activity, &self.plan, &sources)?;
        for file in std::iter::once(&self.registration.runtime)
            .chain(std::iter::once(&self.registration.tool))
            .chain(&self.registration.runtime_dependencies)
        {
            podman::verify(file)?;
        }
        self.registration.mapping_helpers.validate()?;
        self.roots.seal(&self.name)?;
        self.roots
            .stage(self.plan.check(&self.activity)?.inputs().iter(), &sources)?;
        custody::copy_tool(
            &self.registration.tool.path,
            &self.roots.work.join("tool"),
            &self.registration.tool.binding,
        )?;
        let evidence = result::evidence_directory(&self.roots.work)?;
        let environment = result::environment(
            &self.registration,
            fs::read_to_string("/proc/sys/kernel/osrelease")?,
            &evidence,
        )?;
        Ok(Prepared {
            roots: self.roots,
            evidence,
            argv,
            artifacts: vec![environment],
            output_budget,
        })
    }
}
pub(crate) struct Completion {
    pub registration: Arc<LocalRegistration>,
    pub plan: Arc<CompiledPlan>,
    pub activity: String,
    pub roots: OwnedRoots,
    pub evidence: PathBuf,
    pub key: Digest,
    pub observation: ProcessCapture,
    pub artifacts: Vec<RetainedArtifact>,
    pub diagnostic: Option<String>,
    pub stopped: bool,
    pub deadline: Instant,
    pub output_budget: u64,
}
pub(crate) struct Completed {
    pub observation: ProcessCapture,
    pub artifacts: Vec<RetainedArtifact>,
    pub assessment: Option<Assessment>,
    pub diagnostic: Option<String>,
    pub observation_artifact: usize,
    pub evidence: PathBuf,
    pub completed_at_ms: Option<u64>,
}
impl Completion {
    pub fn run(mut self) -> Result<Completed> {
        if self.stopped {
            if let Err(error) = result::collect(
                &self.registration,
                &self.roots.output,
                &self.evidence,
                &mut self.observation,
                &mut self.artifacts,
                self.output_budget,
            ) {
                self.observation.truncated = true;
                self.observation
                    .missing
                    .push("complete-output-inventory".into());
                self.diagnostic = Some(error.to_string());
            }
        } else {
            self.observation
                .missing
                .push("descendant-stop-not-observed".into());
        }
        if self.registration.mapping_helpers.validate().is_err() {
            self.observation
                .missing
                .push("mapping-helper-custody-mutated".into());
            if self.observation.execution != ExecutionState::Unknown {
                self.observation.execution = ExecutionState::Failed;
            }
        }
        for file in std::iter::once(&self.registration.runtime)
            .chain(std::iter::once(&self.registration.tool))
            .chain(&self.registration.runtime_dependencies)
        {
            if podman::verify(file).is_err() {
                self.observation
                    .missing
                    .push("native-custody-mutated".into());
                if self.observation.execution != ExecutionState::Unknown {
                    self.observation.execution = ExecutionState::Failed;
                }
            }
        }
        for reference in self.plan.check(&self.activity)?.inputs() {
            if !custody::read_binding(
                &self
                    .roots
                    .work
                    .join("inputs")
                    .join(&reference.digest.as_str()[7..]),
                reference.bytes,
            )
            .is_ok_and(|actual| actual == (reference.digest.clone(), reference.bytes))
            {
                self.observation
                    .missing
                    .push("input-custody-mutated".into());
            }
        }
        self.observation.logs = self
            .artifacts
            .iter()
            .filter(|held| held.binding.format == "critx-local-log/1")
            .map(|held| held.binding.clone())
            .collect();
        if Instant::now() >= self.deadline
            || super::unix_time_ms()? >= self.observation.atomic_deadline_ms
        {
            self.observation
                .missing
                .push("original-atomic-deadline-elapsed-before-result-publication".into());
            if self.observation.execution != ExecutionState::Unknown {
                self.observation.execution = ExecutionState::Failed;
            }
        }
        let mut assessment = match result::assess(
            &self.plan,
            &self.activity,
            &mut self.observation,
            &self.artifacts,
            self.registration.reader.as_ref(),
        ) {
            Ok(assessment) => Some(assessment),
            Err(error) => {
                if !matches!(
                    self.observation.execution,
                    ExecutionState::Unknown | ExecutionState::Cancelled
                ) {
                    self.observation.execution = ExecutionState::Failed;
                }
                self.diagnostic = Some(error.to_string());
                None
            }
        };
        let completed_at = super::unix_time_ms()?;
        if Instant::now() >= self.deadline || completed_at >= self.observation.atomic_deadline_ms {
            assessment = None;
            self.diagnostic =
                Some("original atomic deadline elapsed during domain assessment".into());
            self.observation
                .missing
                .push("original-atomic-deadline-elapsed-during-assessment".into());
            if self.observation.execution != ExecutionState::Unknown {
                self.observation.execution = ExecutionState::Failed;
            }
        }
        let completed_at_ms = matches!(
            self.observation.execution,
            ExecutionState::Succeeded | ExecutionState::Failed | ExecutionState::Cancelled
        )
        .then_some(completed_at);
        let observation_artifact = self.artifacts.len();
        let bytes = self.observation.bytes()?;
        self.artifacts.push(result::retain(
            &self.evidence,
            &format!("observation:{}", &self.key.as_str()[7..]),
            "application/json",
            bytes,
        )?);
        Ok(Completed {
            observation: self.observation,
            artifacts: self.artifacts,
            assessment,
            diagnostic: self.diagnostic,
            observation_artifact,
            evidence: self.evidence,
            completed_at_ms,
        })
    }
}
