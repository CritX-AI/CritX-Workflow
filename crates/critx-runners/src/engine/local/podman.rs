use super::{
    Argument, HostFile, LiveControl, LocalError, LocalRegistration, LocalSources, MappingHelpers,
    NativeExecutionObserver, OwnedRoots, Result,
};
use super::{Assessment, EnvironmentVariable, ProcessCapture, ProcessObservation, ReportReader};
use super::{
    custody,
    observer::LiveObserver,
    phases::{Completed, Completion, Preparation},
    process::{self, Captured, LogBudget, Uncontrolled},
    result::{self, RetainedArtifact},
};
use crate::engine::TypedValue;
use crate::engine::{AdmissionContext, CompiledPlan};
use critx_state::{
    execution::{ExecutionStore, Settlement, StepPermit},
    governance::{Capability, Governance},
    store::Publication,
};
use critx_state::{
    ledger::{OperationRecord, Permission},
    runtime::{self as checks, ExecutionLimits, ExecutionState, ReconciliationState},
};
use critx_wire::{ArtifactSet, SealedArtifact};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug)]
pub struct LocalRunner {
    registration: Arc<LocalRegistration>,
    activity: String,
    retention: crate::engine::EvidenceLimits,
    agreement: crate::engine::EvidenceRequirements,
}
struct ContainerGuard {
    command: Option<Command>,
    registration: Arc<LocalRegistration>,
    deadline: Instant,
    runtime: tokio::runtime::Handle,
}
impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let Some(mut command) = self.command.take() else {
            return;
        };
        let deadline = self.deadline;
        let self_registration = self.registration.clone();
        // An abandoned activity makes no stop claim. Submit only a bounded stop
        // of the original ID, never a replacement delivery or another start.
        self.runtime.spawn(async move {
            if self_registration
                .mapping_helpers
                .apply(&mut command)
                .is_err()
            {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Ok(mut budget) = LogBudget::new(0) {
                let _ = process::capture(
                    &mut command,
                    &mut budget,
                    remaining.saturating_sub(Duration::from_millis(25)),
                    Duration::from_millis(25),
                    &mut Uncontrolled,
                )
                .await;
            }
        });
    }
}
#[derive(Debug)]
pub struct LocalFailure {
    permit: StepPermit,
    pub error: LocalError,
    /// Preserve/reconcile the original identity. This never authorizes respawn.
    pub may_have_started: bool,
}
impl LocalFailure {
    pub fn permit(&self) -> &StepPermit {
        &self.permit
    }
}
#[derive(Debug)]
pub struct LocalRun {
    permit: StepPermit,
    pub observation: ProcessCapture,
    pub artifacts: Vec<RetainedArtifact>,
    pub assessment: Option<Assessment>,
    reader: Arc<dyn ReportReader>,
    pub diagnostic: Option<String>,
    pub(crate) observation_artifact: usize,
    evidence: PathBuf,
    projection_sealed: bool,
    completed_at_ms: Option<u64>,
    retention: crate::engine::EvidenceLimits,
    agreement: crate::engine::EvidenceRequirements,
}
impl LocalRun {
    pub fn permit(&self) -> &StepPermit {
        &self.permit
    }
    /// Native completion observation, not a renewed deadline or provider guess.
    pub fn completed_at_ms(&self) -> Option<u64> {
        self.completed_at_ms
    }
    pub fn retained_observation(&self) -> Result<&RetainedArtifact> {
        self.artifacts
            .get(self.observation_artifact)
            .ok_or(LocalError::Invalid("native observation custody missing"))
    }
    /// Blocking, bounded final-observer projection. At most one new immutable
    /// projection is admitted; its initial capture remains linked as provenance.
    /// A failed/uncertain sealed publication must be reconciled, never relabeled.
    pub fn finalize_observer(
        &mut self,
        plan: &CompiledPlan,
        governance: &Governance,
        observe: &Capability,
    ) -> Result<()> {
        if &plan.binding().digest != self.permit.plan() {
            return Err(LocalError::Invalid(
                "projection plan differs from admitted plan",
            ));
        }
        let now = unix_time_ms()?;
        plan.validate_authority(governance, observe, Permission::Observe, now)?;
        let actor = observe.observation(&plan.plan().authority.issuer)?;
        let late = self.observation.execution == ExecutionState::Succeeded
            && self
                .completed_at_ms
                .is_none_or(|completed| completed >= self.permit.deadline_ms());
        if self.observation.observer.as_ref() == Some(&actor) && !late {
            return Ok(());
        }
        if self.projection_sealed {
            return Err(LocalError::Invalid(
                "final projection sealed; reconcile exact original publication",
            ));
        }
        let initial = self
            .artifacts
            .get(self.observation_artifact)
            .ok_or(LocalError::Invalid("initial native observation missing"))?;
        // Transactional metadata copy only; no input/output/log payload copies.
        let mut candidate = self.observation.clone();
        candidate.observer = Some(actor);
        candidate.logs.push(initial.binding.clone());
        if late {
            candidate.execution = ExecutionState::Failed;
            candidate
                .missing
                .push("missing-original-in-deadline-completion-proof".into());
        }
        let assessment = Some(result::assess(
            plan,
            self.permit.activity(),
            &mut candidate,
            &self.artifacts,
            self.reader.as_ref(),
        )?);
        let id = format!("{}:final", initial.binding.id);
        let bytes = candidate.bytes()?;
        self.agreement.check(
            self.artifacts
                .iter()
                .map(|held| held.bytes.as_slice())
                .chain([bytes.as_slice()]),
        )?;
        plan.validate_authority(governance, observe, Permission::Observe, unix_time_ms()?)?;
        let held = result::retain(&self.evidence, &id, "application/json", bytes)?;
        self.projection_sealed = true;
        self.observation_artifact = self.artifacts.len();
        self.artifacts.push(held);
        self.observation = candidate;
        self.assessment = assessment;
        Ok(())
    }
    /// Blocking file-store convenience. Call from a native blocking activity,
    /// not a Tokio worker. Immutable staging creates no effect/observation right.
    pub fn stage_files(
        &self,
        store: &ExecutionStore,
        governance: &Governance,
        observe: &Capability,
        now_ms: u64,
    ) -> Result<()> {
        let supplied: Vec<_> = self
            .artifacts
            .iter()
            .map(|held| SealedArtifact {
                key: &held.binding.id,
                bytes: &held.bytes,
            })
            .collect();
        let sources = ArtifactSet::new(&supplied, self.retention.artifact_limits())?;
        let references: Vec<_> = self
            .artifacts
            .iter()
            .map(|held| held.binding.clone())
            .collect();
        Ok(store.stage_artifacts(
            self.permit.plan(),
            &references,
            &sources,
            governance,
            observe,
            now_ms,
        )?)
    }
    /// Blocking file CAS convenience; generic provider hosts stage/settle against
    /// their actual provider with permit(), observation and the exact raw bodies.
    pub fn settle_files(
        &self,
        store: &mut ExecutionStore,
        expected: &critx_state::records::Head,
        run: &critx_state::lifecycle::ValidatedRecord,
        request: &str,
        governance: &Governance,
        observe: &Capability,
        now_ms: u64,
    ) -> Result<Publication> {
        let critx_protocol::Record::Run(r) = run.record() else {
            return Err(LocalError::Invalid("expected a validated run"));
        };
        self.observation
            .check_run_evidence(r, self.artifacts.iter().map(|a| &a.binding))?;
        self.stage_files(store, governance, observe, now_ms)?;
        let settlement = Settlement::Run(run);
        Ok(store.settle(
            expected,
            &self.permit,
            request,
            settlement,
            governance,
            observe,
            now_ms,
        )?)
    }
}
pub fn unix_time_ms() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| LocalError::Invalid("host clock before epoch"))?
            .as_millis(),
    )
    .map_err(|_| LocalError::Bound("host time"))
}
/// The original admitted atomic step may finish after natural grant expiry;
/// revocation, cancellation, fence/owner/lease loss and its deadline still stop it.
pub fn continuation_control(
    plan: &CompiledPlan,
    permit: &StepPermit,
    operation: &OperationRecord,
    governance: &Governance,
    execute: &Capability,
    now_ms: u64,
) -> Result<LiveControl> {
    if &operation.dispatch != plan.admission().intent()
        || permit.plan() != &plan.binding().digest
        || permit.attempt() != plan.plan().attempt
        || operation.plan != *plan.binding()
        || operation.attempt != permit.attempt()
    {
        return Err(LocalError::Invalid("permit/plan/operation mismatch"));
    }
    governance.recheck_continuation(execute, &plan.required_scope(Permission::Execute))?;
    let activity = operation
        .activities
        .get(permit.activity())
        .ok_or(LocalError::Invalid("missing admitted activity"))?;
    if activity.fence != permit.fence()
        || activity.owner.as_deref() != Some(permit.owner())
        || activity.effect != permit.effect()
        || activity.atomic_deadline_ms != Some(permit.deadline_ms())
        || activity.authority_binding.as_ref() != Some(execute.binding())
        || !matches!(
            activity.state,
            ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
        )
        || activity
            .lease_expires_at_ms
            .is_none_or(|deadline| now_ms >= deadline)
        || now_ms >= permit.deadline_ms()
    {
        return Err(LocalError::Invalid(
            "stale delivery, lease or original atomic deadline",
        ));
    }
    Ok(if operation.cancellation_latched {
        LiveControl::Cancel
    } else if operation.pause_latched {
        LiveControl::Pause
    } else {
        LiveControl::Continue
    })
}
/// Aggregate cgroup CPU-time envelope, including boundary/stop slack. Not a
/// per-process CPU limit or an RLIMIT_NPROC descendant-isolation claim.
pub fn cpu_quota(limits: &ExecutionLimits) -> Result<u64> {
    limits.validate()?;
    if !limits.wall_ms.is_multiple_of(1000)
        || limits.wall_ms < 1000
        || limits.log_bytes < 4096
        || limits.cancel_grace_ms < 100
    {
        return Err(LocalError::Unsupported(
            "OCI profile needs whole-second wall, 4KiB logs and at least 100ms stop grace",
        ));
    }
    let periods = limits
        .wall_ms
        .checked_add(limits.cancel_grace_ms)
        .ok_or(LocalError::Bound("CPU envelope"))?
        .div_ceil(100)
        + 2;
    let quota = limits
        .cpu_ms
        .checked_mul(1000)
        .ok_or(LocalError::Bound("CPU envelope"))?
        / periods;
    if quota < 1000 {
        return Err(LocalError::Unsupported(
            "CPU budget below enforceable runtime bandwidth quantum",
        ));
    }
    Ok(quota)
}
pub(crate) fn verify(file: &HostFile) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let uid = rustix::process::geteuid().as_raw();
    let metadata = fs::symlink_metadata(&file.path)?;
    if ![0, uid].contains(&metadata.uid()) || metadata.mode() & 0o022 != 0 {
        return Err(LocalError::Unsupported(
            "native files require root/current-owner non-writable custody",
        ));
    }
    for ancestor in file
        .path
        .parent()
        .ok_or(LocalError::Invalid("native file parent"))?
        .ancestors()
    {
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir()
            || ![0, uid].contains(&metadata.uid())
            || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
        {
            return Err(LocalError::Unsupported(
                "untrusted writable native file ancestry",
            ));
        }
    }
    if fs::canonicalize(&file.path)? != file.path {
        return Err(LocalError::Invalid("native file path changed or symlinked"));
    }
    if custody::read_binding(&file.path, file.binding.bytes)?
        != (file.binding.digest.clone(), file.binding.bytes)
    {
        return Err(LocalError::Invalid("installed native file digest mismatch"));
    }
    Ok(())
}
fn typed(value: &TypedValue) -> Result<String> {
    value.validate()?;
    let value = match value {
        TypedValue::Boolean(v) => v.to_string(),
        TypedValue::Integer(v)
        | TypedValue::Decimal(v)
        | TypedValue::String(v)
        | TypedValue::Binding(v) => v.clone(),
        TypedValue::Artifact(_) => {
            return Err(LocalError::Invalid(
                "artifact parameter requires bound /input resolution",
            ));
        }
    };
    if value.contains('\0') {
        return Err(LocalError::Invalid("NUL in native argv/environment"));
    }
    Ok(value)
}
pub(crate) fn arguments(
    registration: &LocalRegistration,
    activity: &str,
    plan: &CompiledPlan,
    sources: &ArtifactSet<'_>,
) -> Result<Vec<OsString>> {
    let check = plan.check(activity)?;
    let mut arguments = Vec::with_capacity(registration.arguments.len());
    for argument in &registration.arguments {
        let value = match argument {
            Argument::Literal(value) => {
                if value.len() > 16 * 1024 || value.contains('\0') {
                    return Err(LocalError::Bound("literal argv"));
                }
                value.clone()
            }
            Argument::Artifact(reference) => {
                if !check.inputs().iter().any(|allowed| allowed == reference) {
                    return Err(LocalError::Invalid(
                        "argv artifact outside admitted closure",
                    ));
                }
                format!("/input/{}", &reference.digest.as_str()[7..])
            }
            Argument::Parameter(name) => {
                let parameter = check
                    .parameters()
                    .iter()
                    .find(|p| &p.name == name)
                    .ok_or(LocalError::Invalid("unregistered argv parameter"))?;
                if let TypedValue::Artifact(id) = &parameter.value {
                    let reference = check
                        .inputs()
                        .iter()
                        .find(|r| &r.id == id)
                        .ok_or(LocalError::Invalid("artifact argv body absent"))?;
                    reference.bound(sources)?;
                    format!("/input/{}", &reference.digest.as_str()[7..])
                } else {
                    typed(&parameter.value)?
                }
            }
        };
        arguments.push(value.into());
    }
    Ok(arguments)
}
impl LocalRunner {
    /// Inert planning: no native probe, filesystem installation or process.
    pub fn prepare(
        registration: LocalRegistration,
        plan: &CompiledPlan,
        activity: &str,
        now_ms: u64,
        retention: crate::engine::EvidenceLimits,
        evidence: crate::engine::EvidenceRequirements,
    ) -> Result<Self> {
        if rustix::process::geteuid().as_raw() == 0 {
            return Err(LocalError::Unsupported(
                "reference OCI profile requires a rootless native owner",
            ));
        }
        registration.validate(plan, activity, now_ms)?;
        retention.admit(evidence)?;
        cpu_quota(&plan.check(activity)?.definition().limits)?;
        custody::leaf(&registration.result_file)?;
        checks::id(&registration.result_id)?;
        let mut names = std::collections::BTreeSet::from([registration.result_file.as_str()]);
        let mut ids = std::collections::BTreeSet::from([registration.result_id.as_str()]);
        for output in &registration.outputs {
            custody::leaf(&output.name)?;
            checks::id(&output.id)?;
            checks::id(&output.format)?;
            if !names.insert(&output.name)
                || !ids.insert(&output.id)
                || output.maximum_bytes == 0
                || output.maximum_bytes > plan.check(activity)?.definition().limits.output_bytes
            {
                return Err(LocalError::Invalid(
                    "duplicate or oversized native output registration",
                ));
            }
        }
        if super::enrolled_output_ceiling(&registration.outputs)?
            > plan.check(activity)?.definition().limits.output_bytes
        {
            return Err(LocalError::Unsupported(
                "enrolled output ceilings exceed admitted output capacity",
            ));
        }
        Ok(Self {
            registration: Arc::new(registration),
            activity: activity.into(),
            retention,
            agreement: evidence,
        })
    }
    fn command(&self, work: &Path) -> Result<Command> {
        super::validate_runtime_environment(&self.registration.runtime_environment)?;
        let mut command = Command::new(&self.registration.runtime.path);
        command
            .current_dir(work)
            .env_clear()
            .envs(&self.registration.runtime_environment)
            .arg("--remote=false");
        for (key, value) in &self.registration.runtime_arguments {
            command.arg(format!("{key}={value}"));
        }
        self.registration.mapping_helpers.apply(&mut command)?;
        Ok(command)
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn execute(
        self,
        permit: StepPermit,
        plan: Arc<CompiledPlan>,
        observer: &dyn NativeExecutionObserver,
        roots: OwnedRoots,
        sources: LocalSources,
        execute: &Capability,
        read: &Capability,
        observe: &Capability,
        context: &AdmissionContext<'_>,
    ) -> std::result::Result<LocalRun, LocalFailure> {
        let mut may_have_started = false;
        match self
            .execute_inner(
                &permit,
                plan,
                observer,
                roots,
                sources,
                execute,
                read,
                observe,
                context,
                &mut may_have_started,
            )
            .await
        {
            Ok(completed) => Ok(LocalRun {
                permit,
                observation: completed.observation,
                artifacts: completed.artifacts,
                assessment: completed.assessment,
                reader: self.registration.reader.clone(),
                diagnostic: completed.diagnostic,
                observation_artifact: completed.observation_artifact,
                evidence: completed.evidence,
                projection_sealed: false,
                completed_at_ms: completed.completed_at_ms,
                retention: self.retention,
                agreement: self.agreement,
            }),
            Err(error) => Err(LocalFailure {
                permit,
                error,
                may_have_started,
            }),
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn execute_inner(
        &self,
        permit: &StepPermit,
        plan: Arc<CompiledPlan>,
        observer: &dyn NativeExecutionObserver,
        roots: OwnedRoots,
        sources: LocalSources,
        execute: &Capability,
        read: &Capability,
        observe: &Capability,
        context: &AdmissionContext<'_>,
        may_have_started: &mut bool,
    ) -> Result<Completed> {
        tokio::runtime::Handle::try_current().map_err(|_| {
            LocalError::Unsupported("native execution needs an enrolled Tokio time-enabled runtime")
        })?;
        let started = Instant::now();
        let now = unix_time_ms()?;
        plan.recheck(
            context.registry,
            context.runtime,
            context.semantic_preferences,
            context.governance,
            now,
        )?;
        plan.validate_authority(context.governance, execute, Permission::Execute, now)?;
        plan.validate_authority(context.governance, observe, Permission::Observe, now)?;
        plan.validate_gates(context.registry, context.gates, context.governance, now)?;
        if read.scope().action != Permission::Read.action() {
            return Err(LocalError::Invalid(
                "native observer requires Read authority",
            ));
        }
        context.governance.recheck(read, read.scope(), now)?;
        if permit.activity() != self.activity {
            return Err(LocalError::Invalid("foreign activity permit"));
        }
        let definition = plan.check(&self.activity)?.definition();
        let limits = &definition.limits;
        let remaining = permit.deadline_ms().saturating_sub(now).min(limits.wall_ms);
        if remaining < 1000 {
            return Err(LocalError::Unsupported(
                "insufficient original atomic deadline remaining",
            ));
        }
        let deadline = started + Duration::from_millis(remaining);
        let grace = Duration::from_millis(limits.cancel_grace_ms);
        let poll_timeout = Duration::from_millis((limits.cancel_grace_ms / 4).clamp(1, 250));
        let operation = tokio::time::timeout(
            poll_timeout.min(deadline.saturating_duration_since(Instant::now())),
            observer.observe(permit, context.governance, read, now),
        )
        .await
        .map_err(|_| LocalError::Invalid("native provider observation exceeded its bound"))??;
        let now = unix_time_ms()?;
        context.governance.recheck(read, read.scope(), now)?;
        if Instant::now() >= deadline
            || continuation_control(&plan, permit, &operation, context.governance, execute, now)?
                == LiveControl::Cancel
        {
            return Err(LocalError::Invalid(
                "no current original delivery window before preparation",
            ));
        }
        let delivery = operation.activities[permit.activity()].delivery;
        let definition_binding = operation.activities[permit.activity()].definition.clone();
        let key = critx_wire::Digest::from_bytes(
            &critx_wire::canonical_json_bytes(&(
                plan.binding(),
                permit.attempt(),
                permit.activity(),
                permit.effect(),
                permit.fence(),
                &roots.work,
            ))
            .map_err(|_| LocalError::Invalid("delivery identity encoding"))?,
        );
        let name = format!("critx-{}", &key.as_str()[7..]);
        let preparation = Preparation {
            registration: self.registration.clone(),
            plan: plan.clone(),
            activity: self.activity.clone(),
            roots,
            sources: sources.clone(),
            name: name.clone(),
            retention: self.retention,
            agreement: self.agreement,
        };
        let prepared = tokio::task::spawn_blocking(move || preparation.run())
            .await
            .map_err(|_| LocalError::Invalid("native custody task unavailable"))??;
        let mut artifacts = prepared.artifacts;
        let env_binding = artifacts
            .first()
            .ok_or(LocalError::Invalid("observed environment missing"))?
            .binding
            .clone();
        let roots = prepared.roots;
        let evidence = prepared.evidence;
        let mut control_logs = LogBudget::new((limits.log_bytes / 4).min(256 * 1024))?;
        let mut workload_logs =
            LogBudget::new(limits.log_bytes - (limits.log_bytes / 4).min(256 * 1024))?;
        let mut live = LiveObserver {
            observer,
            plan: &plan,
            permit,
            governance: context.governance,
            execute,
            read,
            deadline,
            poll_timeout,
            last_poll: None,
            stop_started: None,
            cancelled: false,
            authority_lost: false,
        };
        *may_have_started = true;
        let version = process::capture(
            self.command(&roots.work)?.arg("--version"),
            &mut control_logs,
            deadline
                .saturating_duration_since(Instant::now())
                .min(grace),
            grace,
            &mut live,
        )
        .await?;
        let version_ok = version.exit == Some(0)
            && !version.interrupted
            && !version.overflow
            && version.stdout == self.registration.runtime_version_stdout;
        artifacts.extend(retain_capture(evidence.clone(), "runtime-version", version).await?);
        if !version_ok {
            return Err(LocalError::Invalid(
                "actual runtime version observation mismatched or incomplete",
            ));
        }
        let create_remaining = u64::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .map_err(|_| LocalError::Bound("remaining deadline"))?;
        if create_remaining < 1000 {
            return Err(LocalError::Invalid(
                "original window exhausted before create",
            ));
        }
        live.last_poll = None;
        let created = process::capture(
            &mut self.create_command(&plan, &roots, &name, &prepared.argv, create_remaining)?,
            &mut control_logs,
            deadline
                .saturating_duration_since(Instant::now())
                .min(grace),
            grace,
            &mut live,
        )
        .await?;
        let id_text = std::str::from_utf8(&created.stdout)
            .ok()
            .map(str::trim)
            .unwrap_or_default();
        let container_id = if id_text.len() == 64
            && id_text
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            Some(id_text.to_owned())
        } else {
            None
        };
        let created_ok = created.exit == Some(0) && !created.interrupted && !created.overflow;
        artifacts.extend(retain_capture(evidence.clone(), "runtime-create", created).await?);
        let container_id = container_id.ok_or(LocalError::Invalid(
            "uncertain container creation; reconcile retained name, never recreate",
        ))?;
        let mut guard = ContainerGuard {
            command: Some({
                let mut command = self.command(&roots.work)?;
                command.args(["kill", "--signal", "KILL", &container_id]);
                command
            }),
            registration: self.registration.clone(),
            deadline: deadline + grace,
            runtime: tokio::runtime::Handle::current(),
        };
        if !created_ok {
            return Err(LocalError::Invalid(
                "creation failed or uncertain; reconcile original ID",
            ));
        }
        observer.container_created(permit, &container_id)?;
        live.last_poll = None;
        // At most one start invocation for the consumed permit. Uncertainty or
        // replay cannot authorize another one; no branch retries the effect.
        let run = process::capture(
            self.command(&roots.work)?
                .args(["start", "--attach", &container_id]),
            &mut workload_logs,
            deadline.saturating_duration_since(Instant::now()),
            Duration::from_millis(25),
            &mut live,
        )
        .await;
        let cancelled = live.cancelled;
        let authority_lost = live.authority_lost;
        let stop_started = live.stop_started;
        let mut diagnostic = None;
        let mut process_observation = ProcessObservation {
            exit_code: None,
            signal: None,
            timed_out: Instant::now() >= deadline,
            stop_requested: cancelled || authority_lost,
            stop_observed: false,
        };
        let mut truncated = false;
        let mut pending = Vec::with_capacity(4);
        let run_clean = match run {
            Ok(run) => {
                truncated = run.overflow;
                let clean = !run.interrupted && run.reaped;
                pending.push(("workload", run));
                clean
            }
            Err(error) => {
                diagnostic = Some(error.to_string());
                false
            }
        };
        let stop_required =
            !run_clean || cancelled || authority_lost || process_observation.timed_out;
        process_observation.stop_requested = stop_required;
        let reserve = Duration::from_millis(50);
        let stop_deadline = (stop_started.unwrap_or_else(Instant::now)
            + grace.saturating_sub(reserve))
        .min(deadline + grace);
        guard.deadline = stop_deadline;
        let mut kill_acknowledged = false;
        if stop_required {
            let killed = process::capture(
                self.command(&roots.work)?
                    .args(["kill", "--signal", "KILL", &container_id]),
                &mut control_logs,
                stop_deadline
                    .saturating_duration_since(Instant::now())
                    .saturating_sub(Duration::from_millis(25)),
                Duration::from_millis(25),
                &mut Uncontrolled,
            )
            .await;
            if let Ok(killed) = killed {
                kill_acknowledged =
                    killed.exit == Some(0) && !killed.interrupted && !killed.overflow;
                pending.push(("runtime-kill", killed));
            }
        }
        let inspected = process::capture(
            self.command(&roots.work)?.args([
                "inspect",
                "--format",
                "{{json .State}}",
                &container_id,
            ]),
            &mut control_logs,
            stop_deadline
                .saturating_duration_since(Instant::now())
                .saturating_sub(Duration::from_millis(25)),
            Duration::from_millis(25),
            &mut Uncontrolled,
        )
        .await;
        let mut stopped = false;
        let mut container_exit = None;
        if let Ok(inspected) = inspected {
            if inspected.exit == Some(0)
                && !inspected.interrupted
                && !inspected.overflow
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&inspected.stdout)
            {
                stopped = value.get("Running").and_then(|v| v.as_bool()) == Some(false)
                    && value.get("Pid").and_then(|v| v.as_u64()) == Some(0);
                container_exit = value
                    .get("ExitCode")
                    .and_then(|v| v.as_i64())
                    .and_then(|v| i32::try_from(v).ok());
                if stopped {
                    process_observation.exit_code = container_exit;
                    if value.get("OOMKilled").and_then(|v| v.as_bool()) == Some(true) {
                        diagnostic = Some("runtime observed memory bound termination".into());
                    }
                }
            }
            pending.push(("runtime-inspect", inspected));
        }
        if stopped {
            guard.command = None;
        }
        process_observation.stop_observed = observed_stop(
            process_observation.stop_requested,
            kill_acknowledged,
            stopped,
            container_exit,
        );
        let observed_cancel = cancelled && process_observation.stop_observed;
        let mut observation = ProcessCapture {
            check: definition.stage_id.clone(), activity: permit.activity().into(), effect: permit.effect().into(), delivery,
            fence: permit.fence(), definition: definition_binding, environment_requested: plan.check(&self.activity)?.registered().descriptor().environment.clone(),
            environment_observed: Some(env_binding), result: None, result_schema: plan.check(&self.activity)?.registered().descriptor().result_schema.clone(),
            process: process_observation, outputs: Vec::new(), logs: Vec::new(), missing: Vec::new(), truncated,
            execution: if !stopped { ExecutionState::Unknown } else if observed_cancel { ExecutionState::Cancelled }
                else if !run_clean || cancelled || authority_lost || container_exit != Some(0) { ExecutionState::Failed } else { ExecutionState::Succeeded },
            reconciliation: if stopped { ReconciliationState::Resolved } else { ReconciliationState::Required },
            atomic_deadline_ms: permit.deadline_ms(), limitations: vec![
                "Pinned OCI control plane is trusted and separately qualified; workload quotas do not bound trusted host runtime memory/storage overhead.".into(),
                "Native runtime exit/inspect are observations, not domain acceptance or external-action authority.".into()],
            observer: Some(observe.observation(&plan.plan().authority.issuer)?),
        };
        if stopped && Instant::now() < deadline {
            let removed = process::capture(
                self.command(&roots.work)?.args(["rm", &container_id]),
                &mut control_logs,
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(grace),
                Duration::from_millis(25),
                &mut Uncontrolled,
            )
            .await;
            match removed {
                Ok(removed) => {
                    if removed.exit != Some(0) || removed.interrupted {
                        observation.limitations.push(
                            "container metadata remains; original ID retained in create evidence"
                                .into(),
                        );
                    }
                    pending.push(("runtime-remove", removed));
                }
                Err(_) => observation
                    .limitations
                    .push("metadata removal unavailable; reconcile original retained ID".into()),
            }
        }
        // Native stop/inspect always precede potentially slow evidence fsync or
        // hashing. Bounded buffers own these bytes without copying payloads.
        for (label, captured) in pending {
            artifacts.extend(retain_capture(evidence.clone(), label, captured).await?);
        }
        let completion = Completion {
            registration: self.registration.clone(),
            plan,
            activity: self.activity.clone(),
            roots,
            evidence,
            key,
            observation,
            artifacts,
            diagnostic,
            stopped,
            deadline,
            output_budget: prepared.output_budget,
        };
        let completed = tokio::task::spawn_blocking(move || completion.run())
            .await
            .map_err(|_| LocalError::Invalid("native output custody task unavailable"))??;
        self.agreement
            .check(completed.artifacts.iter().map(|held| held.bytes.as_slice()))?;
        Ok(completed)
    }
    fn create_command(
        &self,
        plan: &CompiledPlan,
        roots: &OwnedRoots,
        name: &str,
        argv: &[OsString],
        remaining_ms: u64,
    ) -> Result<Command> {
        OciInvocation {
            runtime: &self.registration.runtime,
            mapping_helpers: &self.registration.mapping_helpers,
            runtime_arguments: &self.registration.runtime_arguments,
            runtime_environment: &self.registration.runtime_environment,
            image: &self.registration.image,
            variables: &self.registration.observed_environment.variables,
        }
        .create_command(
            &plan.check(&self.activity)?.definition().limits,
            roots,
            name,
            argv,
            remaining_ms,
        )
    }
}

/// Source-owned native bootstrap seam for disposable qualification probes.
/// This does not attest controls or mint an engine permit. Installed workloads
/// must still enter through `LocalRunner::execute`; a bootstrap uses this exact
/// command construction before it can truthfully enroll RuntimeQualification.
/// No serialized registration or qualification is accepted by this interface.
#[derive(Debug)]
pub struct OciInvocation<'a> {
    pub runtime: &'a HostFile,
    pub mapping_helpers: &'a MappingHelpers,
    pub runtime_arguments: &'a std::collections::BTreeMap<String, String>,
    pub runtime_environment: &'a std::collections::BTreeMap<String, String>,
    pub image: &'a str,
    pub variables: &'a [EnvironmentVariable],
}
impl OciInvocation<'_> {
    pub fn create_command(
        &self,
        limits: &ExecutionLimits,
        roots: &OwnedRoots,
        name: &str,
        argv: &[OsString],
        remaining_ms: u64,
    ) -> Result<Command> {
        let quota = cpu_quota(limits)?;
        super::validate_runtime_environment(self.runtime_environment)?;
        super::validate_tool_variables(self.variables)?;
        let mut command = Command::new(&self.runtime.path);
        command
            .current_dir(&roots.work)
            .env_clear()
            .envs(self.runtime_environment);
        self.mapping_helpers.apply(&mut command)?;
        for (key, value) in self.runtime_arguments {
            command.args([key, value]);
        }
        command.args([
            "create",
            "--name",
            name,
            "--replace=false",
            "--restart=no",
            "--init=false",
            "--no-healthcheck",
            "--pull=never",
            "--network=none",
            "--dns=none",
            "--no-hosts",
            "--http-proxy=false",
            "--read-only",
            "--read-only-tmpfs=false",
            "--image-volume=ignore",
            "--log-driver=none",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--pid=private",
            "--ipc=none",
            "--uts=private",
            "--cgroupns=private",
            "--userns=keep-id",
            "--unsetenv-all",
            "--entrypoint=/critx/tool",
            "--workdir=/output",
            "--stop-timeout=0",
        ]);
        command.arg("--cgroup-conf=cpu.max.burst=0");
        command.arg(format!(
            "--user={}:{}",
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw()
        ));
        command.arg(format!(
            "--timeout={}",
            (remaining_ms / 1000).min(limits.wall_ms / 1000)
        ));
        command
            .arg(format!("--memory={}", limits.memory_bytes))
            .arg(format!("--memory-swap={}", limits.memory_bytes));
        command
            .arg(format!("--pids-limit={}", limits.processes))
            .arg("--cpu-period=100000")
            .arg(format!("--cpu-quota={quota}"));
        for (source, target, read_only) in [
            (roots.work.join("inputs"), "/input", true),
            (roots.work.join("tool"), "/critx/tool", true),
            (roots.output.clone(), "/output", false),
            (roots.scratch.clone(), "/scratch", false),
        ] {
            let source = source
                .to_str()
                .ok_or(LocalError::Invalid("non-UTF8 mount root"))?;
            if source.contains([',', '\n', '\0']) {
                return Err(LocalError::Invalid("mount syntax in native root"));
            }
            command.args([
                "--mount",
                &format!(
                    "type=bind,source={source},destination={target},{}",
                    if read_only { "ro" } else { "rw" }
                ),
            ]);
        }
        for variable in self.variables {
            command.args([
                "--env",
                &format!("{}={}", variable.name, typed(&variable.value)?),
            ]);
        }
        command.arg(self.image).args(argv);
        Ok(command)
    }
}
async fn retain_capture(
    evidence: PathBuf,
    label: &'static str,
    captured: Captured,
) -> Result<Vec<RetainedArtifact>> {
    tokio::task::spawn_blocking(move || {
        let status = critx_wire::canonical_json_bytes(&serde_json::json!({
            "format": "critx-local-process/1", "phase": label, "exit_code": captured.exit, "signal": captured.signal,
            "interrupted": captured.interrupted, "overflow": captured.overflow, "reaped": captured.reaped,
        })).map_err(|_| LocalError::Invalid("native process observation encoding"))?;
        Ok(vec![result::retain(&evidence, &format!("{label}:stdout"), "critx-local-log/1", captured.stdout)?,
            result::retain(&evidence, &format!("{label}:stderr"), "critx-local-log/1", captured.stderr)?,
            result::retain(&evidence, &format!("{label}:status"), "critx-local-process/1", status)?])
    }).await.map_err(|_| LocalError::Invalid("native process evidence task unavailable"))?
}
/// Runtime's encoded kill result plus acknowledged request and stopped population;
/// never infer an independently measured tool signal from the client exit/signal.
pub fn observed_stop(
    requested: bool,
    kill_acknowledged: bool,
    stopped: bool,
    exit_code: Option<i32>,
) -> bool {
    requested && kill_acknowledged && stopped && exit_code == Some(128 + 9)
}

#[cfg(test)]
mod qualification_command_tests {
    use super::*;
    #[test]
    fn qualification_and_runner_share_the_closed_native_oci_mechanism() -> Result<()> {
        let fixture = super::super::mapping_helpers::tests::Fixture::new();
        let runtime = &fixture.helpers.uidmap;
        let arguments =
            std::collections::BTreeMap::from([("--runtime".into(), "/explicit/crun".into())]);
        let environment = std::collections::BTreeMap::from([(
            "CONTAINERS_CONF".into(),
            "/explicit/containers.conf".into(),
        )]);
        // These are lexical, never claimed or executed: no mount/qualification
        // is inferred by inspecting a std::process::Command.
        let roots = OwnedRoots {
            work: PathBuf::from("/private/work"),
            output: PathBuf::from("/private/output"),
            scratch: PathBuf::from("/private/scratch"),
        };
        let invocation = OciInvocation {
            runtime,
            mapping_helpers: &fixture.helpers,
            runtime_arguments: &arguments,
            runtime_environment: &environment,
            image: "sha256:unexecuted",
            variables: &[],
        };
        let limits = ExecutionLimits::reference();
        let command = invocation.create_command(
            &limits,
            &roots,
            "unexecuted",
            &[OsString::from("probe")],
            limits.wall_ms,
        )?;
        assert_eq!(command.get_program(), runtime.path.as_os_str());
        assert_eq!(command.get_current_dir(), Some(Path::new("/private/work")));
        let argv = command
            .get_args()
            .map(|v| v.to_string_lossy())
            .collect::<Vec<_>>();
        for flag in [
            "--pull=never",
            "--network=none",
            "--read-only",
            "--read-only-tmpfs=false",
            "--image-volume=ignore",
            "--unsetenv-all",
            "--replace=false",
            "--restart=no",
            "--init=false",
            "--no-healthcheck",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--userns=keep-id",
        ] {
            assert!(argv.iter().any(|value| value == flag));
        }
        assert_eq!(argv.last().map(|v| v.as_ref()), Some("probe"));
        assert_eq!(command.get_envs().count(), 2);
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == "PATH")
                .and_then(|(_, value)| value),
            Some(fixture.helpers.directory.as_os_str())
        );
        assert!(!argv.iter().any(|value| value.starts_with("PATH=")));
        assert!(!argv.iter().any(|value| value == "--env"));
        // A subsequent command must recheck the actual scope, not trust the
        // earlier command or the inert metadata that constructed the invocation.
        fs::remove_file(fixture.helpers.directory.join("newgidmap"))?;
        assert!(
            invocation
                .create_command(&limits, &roots, "unexecuted", &[], limits.wall_ms)
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn caller_path_and_payload_path_cannot_enter_the_native_invocation() -> Result<()> {
        let fixture = super::super::mapping_helpers::tests::Fixture::new();
        let runtime = &fixture.helpers.uidmap;
        let arguments = std::collections::BTreeMap::new();
        let mut environment = std::collections::BTreeMap::from([(
            "PATH".into(),
            "/arbitrary/helper-directory".into(),
        )]);
        let roots = OwnedRoots {
            work: fixture.root.join("work"),
            output: fixture.root.join("output"),
            scratch: fixture.root.join("scratch"),
        };
        let limits = ExecutionLimits::reference();
        let invocation = OciInvocation {
            runtime,
            mapping_helpers: &fixture.helpers,
            runtime_arguments: &arguments,
            runtime_environment: &environment,
            image: "sha256:unexecuted",
            variables: &[],
        };
        assert!(
            invocation
                .create_command(&limits, &roots, "unexecuted", &[], limits.wall_ms)
                .is_err()
        );
        environment.clear();
        let variables = [EnvironmentVariable {
            name: "PATH".into(),
            value: TypedValue::String("/payload/helper-directory".into()),
        }];
        let invocation = OciInvocation {
            runtime,
            mapping_helpers: &fixture.helpers,
            runtime_arguments: &arguments,
            runtime_environment: &environment,
            image: "sha256:unexecuted",
            variables: &variables,
        };
        assert!(
            invocation
                .create_command(&limits, &roots, "unexecuted", &[], limits.wall_ms)
                .is_err()
        );
        Ok(())
    }
}
