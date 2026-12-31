use super::*;
use critx_runners::engine::{
    AdmissionContext,
    local::{
        LocalRunner, LocalSource, NativeExecutionObserver, OwnedRoots, local_evidence_requirements,
    },
};
use critx_state::execution::{Reconciliation, StepAdmission, StepPermit};
use critx_state::ledger::effect;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, sync::Arc};

/// Actual native lifecycle observations, never deserialized authority or a
/// scheduler. A source-owned operator may deliberately stop at these boundaries
/// for disposable process-crash qualification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeCheckpoint {
    BeforeAdmission,
    AfterAdmission,
    BeforeEffect,
    ContainerCreated,
    AfterResult,
    BeforeProjection,
    AfterProjection,
}
pub trait NativeCheckpointObserver: std::fmt::Debug + Send + Sync {
    fn observe(
        &self,
        point: NativeCheckpoint,
        attempt: &str,
        activity: Option<&str>,
        runtime_id: Option<&str>,
    ) -> Result<()>;
    /// Completed bytes are the actual runner's sealed native observation and
    /// exact retained paths, before ledger settlement, never a fixture receipt.
    fn completed(
        &self,
        attempt: &str,
        activity: &str,
        _run: &critx_runners::engine::local::LocalRun,
        _record: &critx_state::lifecycle::ValidatedRecord,
    ) -> Result<()> {
        self.observe(NativeCheckpoint::AfterResult, attempt, Some(activity), None)
    }
}

/// A read projection, never domain acceptance, execution authority or a grant.
#[derive(Debug, Serialize)]
pub struct NativeJobProjection {
    pub head: Head,
    pub state_sha256: Digest,
    pub provider: ProviderIdentity,
    pub ledger: String,
    pub operation: OperationRecord,
}
/// Correlation and exact CAS operand only; authenticated capabilities are resolved
/// separately by the installed host. No actor/grant assertion is deserialized.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeJobIntent {
    pub attempt: String,
    pub request: String,
    pub action: ControlAction,
    pub expected_state_sha256: Digest,
}
impl NativeProvider {
    /// Explicit native source only: no CLI/environment/Installation field can
    /// install a callback. The observer records actual boundaries, not outcomes.
    pub fn observe_checkpoints(&mut self, observer: Arc<dyn NativeCheckpointObserver>) {
        self.checkpoints = Some(observer);
    }
    fn checkpoint(
        &self,
        point: NativeCheckpoint,
        attempt: &str,
        activity: Option<&str>,
    ) -> Result<()> {
        if let Some(observer) = &self.checkpoints {
            observer.observe(point, attempt, activity, None)?;
        }
        Ok(())
    }
    pub fn project_job(&mut self, attempt: &str) -> Result<NativeJobProjection> {
        self.refresh()?;
        let store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (head, operation, state_sha256) =
            store.operation(attempt, &self.governance, &read, time)?;
        Ok(NativeJobProjection {
            head,
            state_sha256,
            provider: self.runtime.provider.clone(),
            ledger: self.runtime.ledger.clone(),
            operation,
        })
    }
    pub fn apply_intent(&mut self, intent: &NativeJobIntent) -> Result<ControlReceipt> {
        let _administration = self.custody.lock()?;
        self.refresh()?;
        let store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (_, operation, _) = store.operation(&intent.attempt, &self.governance, &read, time)?;
        let permission = match intent.action {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        let control = self.capability(permission, Some(&operation.plan.digest), time)?;
        let execute = if intent.action == ControlAction::Resume {
            Some(self.capability(Permission::Execute, Some(&operation.plan.digest), time)?)
        } else {
            None
        };
        self.apply_intent_authorized(intent, &control, execute.as_ref())
    }
    /// Caller retains the private administration lock. Supplied native handles
    /// are rechecked by the existing store under its own CAS/writer lock.
    pub(super) fn apply_intent_authorized(
        &mut self,
        intent: &NativeJobIntent,
        control: &Capability,
        execute: Option<&Capability>,
    ) -> Result<ControlReceipt> {
        self.refresh()?;
        let mut store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        published(store.control(
            &intent.expected_state_sha256,
            &intent.attempt,
            &intent.request,
            intent.action,
            &self.governance,
            control,
            execute,
            time,
        )?)?;
        let (_, current, _) = store.operation(&intent.attempt, &self.governance, &read, now()?)?;
        current
            .controls
            .get(&intent.request)
            .cloned()
            .ok_or(Error::Unresolved)
    }
    pub(super) fn submit_local(&mut self, request: SubmitRequest<'_>) -> Result<Submission> {
        if request.authority_binding != "local-operator" {
            return Err(Error::Denied);
        }
        self.admit_local(request.prepared, request.delivery)
    }
    /// Admit an already prepared exact native plan under current operator grants.
    /// Matching submissions only look up the original operation; they never run it.
    pub fn admit_local(
        &mut self,
        prepared: &PreparedPlan,
        delivery: Delivery,
    ) -> Result<Submission> {
        let administration = self.custody.lock()?;
        self.refresh()?;
        let mut store = self.store()?;
        let time = now()?;
        let plan = &prepared.plan;
        self.check_admitted_dispatch(plan)?;
        if plan.plan().stages.iter().any(|c| {
            !self
                .installation
                .definitions
                .iter()
                .any(|d| d.binds(&c.definition))
        }) {
            return Err(Error::Denied);
        }
        let admit = self.capability(Permission::Admit, Some(&plan.binding().digest), time)?;
        // Resolve Execute before reservation, even for explicit submit-only.
        let _execute = self.capability(Permission::Execute, Some(&plan.binding().digest), time)?;
        let read = self.capability(Permission::Read, None, time)?;
        self.checkpoint(
            NativeCheckpoint::BeforeAdmission,
            &plan.plan().attempt,
            None,
        )?;
        let (head, known) =
            store.find_operation(&plan.plan().attempt, &self.governance, &read, time)?;
        if let Some((operation, _)) = known {
            if operation.dispatch != *plan.admission().intent()
                || operation.plan != *plan.binding()
                || operation.request != plan.plan().request
                || operation.operation_id != plan.plan().operation_id
                || operation.semantic_preferences != plan.plan().semantic_preferences
            {
                return Err(Error::Conflict);
            }
            // A matching original job is lookup, never a fresh effect dispatch.
            let observation = self.observation(&operation.attempt)?;
            let terminal = if matches!(delivery, Delivery::Wait) {
                self.terminal(&operation.attempt)?
            } else {
                None
            };
            return Ok(Submission {
                admission: AdmissionDisposition::AlreadyKnown,
                observation,
                terminal,
            });
        }
        let supplied = supplied(&prepared.artifacts);
        let sources = ArtifactSet::new(&supplied, evidence_limits().artifact_limits())
            .map_err(|_| Error::Invalid)?;
        self.validate_local_plan(plan, &prepared.artifacts, time)?;
        #[cfg(feature = "engine-bridge")]
        self.retain_compiled_mapping(plan)?;
        let context = AdmissionContext {
            registry: &self.registry,
            runtime: &self.runtime,
            semantic_preferences: &plan.plan().semantic_preferences,
            governance: &self.governance,
            gates: &[],
            now_ms: time,
        };
        let publication = plan.reserve_files(&mut store, &head, &sources, &admit, &context)?;
        let admission = match &publication {
            Publication::Published(_) => AdmissionDisposition::Admitted,
            Publication::Replayed(_) => AdmissionDisposition::AlreadyKnown,
            Publication::Uncertain { .. } => AdmissionDisposition::Unresolved,
        };
        // Uncertain commits never dispatch. The native locator remains the same.
        if admission == AdmissionDisposition::Unresolved {
            return Err(Error::Unresolved);
        }
        self.checkpoint(NativeCheckpoint::AfterAdmission, &plan.plan().attempt, None)?;
        drop(administration);
        if admission == AdmissionDisposition::Admitted && matches!(delivery, Delivery::Wait) {
            self.work_prepared(prepared)?;
        }
        let observation = self.observation(plan.plan().attempt.as_str())?;
        let terminal = if matches!(delivery, Delivery::Wait) {
            self.terminal(&observation.attempt)?
        } else {
            None
        };
        Ok(Submission {
            admission,
            observation,
            terminal,
        })
    }
    pub(super) fn job_local(&mut self, request: JobRequest<'_>) -> Result<JobOutcome> {
        if let Some(control) = request.control {
            if control.authority_binding != "local-operator" {
                return Err(Error::Denied);
            }
            let receipt = self.apply_intent(&NativeJobIntent {
                attempt: request.id.into(),
                request: control.request_id.into(),
                action: control.action,
                expected_state_sha256: control.expected_state_sha256,
            })?;
            Ok(JobOutcome::Control {
                observation: self.observation(request.id)?,
                receipt,
            })
        } else {
            let observation = self.observation(request.id)?;
            if !request.result {
                Ok(JobOutcome::Status(observation))
            } else {
                let terminal = self.terminal(request.id)?;
                Ok(JobOutcome::Result {
                    observation,
                    terminal,
                })
            }
        }
    }
    pub(super) fn observation(&mut self, attempt: &str) -> Result<JobObservation> {
        let projection = self.project_job(attempt)?;
        let operation = projection.operation;
        let has = |state| {
            operation
                .activities
                .values()
                .any(|a| a.reconciliation == state)
        };
        let reconciliation = if has(ReconciliationState::Unknown) {
            ReconciliationState::Unknown
        } else if has(ReconciliationState::Required) {
            ReconciliationState::Required
        } else if has(ReconciliationState::InProgress) {
            ReconciliationState::InProgress
        } else if operation.state.terminal() {
            ReconciliationState::Resolved
        } else {
            ReconciliationState::NotRequired
        };
        Ok(JobObservation {
            attempt: operation.attempt,
            request: operation.request,
            operation_id: operation.operation_id,
            plan: operation.plan,
            provider: projection.provider,
            ledger: projection.ledger,
            execution: operation.state,
            reconciliation,
            state_sha256: projection.state_sha256,
        })
    }
    /// Run eligible original reserved activities. This is an explicit bounded
    /// worker, not a second scheduler: CompiledPlan::ready and ExecutionStore
    /// own dependency admission, native concurrency, request replay and fencing.
    pub fn work(&mut self, attempt: &str) -> Result<JobObservation> {
        let administration = self.custody.lock()?;
        self.refresh()?;
        let mut store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (head, operation, _) = store.operation(attempt, &self.governance, &read, time)?;
        if operation.state.terminal() {
            self.record_terminal(&mut store, &head, &operation, &read, time)?;
            return self.observation(attempt);
        }
        drop(administration);
        let prepared = self.retained_prepared(attempt)?;
        self.work_prepared(&prepared)?;
        self.observation(attempt)
    }
    fn retained_prepared(&self, attempt: &str) -> Result<PreparedPlan> {
        let store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (_, operation, _) = store.operation(attempt, &self.governance, &read, time)?;
        let artifacts = self.original_artifacts(&store, &operation, &read, time)?;
        let admission =
            store.reopen_admission(attempt, &self.governance, &read, time, &Default::default())?;
        let supplied = supplied(&self.artifacts);
        let native = ArtifactSet::new(&supplied, evidence_limits().artifact_limits())
            .map_err(|_| Error::Invalid)?;
        let plan = CompiledPlan::compile_admission(
            admission,
            &Default::default(),
            &native,
            &self.registry,
            &self.runtime,
            &operation.semantic_preferences,
            &self.governance,
            time,
        )?;
        Ok(PreparedPlan { plan, artifacts })
    }
    fn work_prepared(&mut self, prepared: &PreparedPlan) -> Result<()> {
        self.refresh()?;
        let plan = Arc::new(
            self.compile(
                prepared
                    .plan
                    .admission()
                    .journal_objects()
                    .next()
                    .ok_or(Error::Invalid)?
                    .1
                    .into(),
                &prepared.artifacts,
                now()?,
            )?,
        );
        let attempt = plan.plan().attempt.clone();
        self.validate_local_plan(&plan, &prepared.artifacts, now()?)?;
        let total = prepared.artifacts.iter().try_fold(0u64, |n, a| {
            n.checked_add(a.binding.bytes).ok_or(Error::Bound)
        })?;
        let largest = prepared
            .artifacts
            .iter()
            .map(|a| a.binding.bytes)
            .max()
            .unwrap_or(0);
        let local_sources: Arc<[LocalSource]> = prepared
            .artifacts
            .iter()
            .map(|a| LocalSource {
                binding: a.binding.clone(),
                bytes: a.bytes.to_vec(),
            })
            .collect::<Vec<_>>()
            .into();
        // Existing ready-set/admission owns dependency, global/capability limits,
        // identities and fences. The host only runs its original Ready permits.
        for _ in 0..=plan.plan().stages.len() {
            let administration = self.custody.lock()?;
            self.refresh()?;
            let mut store = self.store()?;
            let time = now()?;
            let read = self.capability(Permission::Read, None, time)?;
            let (head, operation, _) = store.operation(&attempt, &self.governance, &read, time)?;
            if operation.state.terminal() {
                self.record_terminal(&mut store, &head, &operation, &read, time)?;
                return Ok(());
            }
            let ready = plan.ready(&operation, usize::from(plan.plan().maximum_parallel))?;
            if ready.is_empty() {
                return Ok(());
            }
            let execute =
                self.capability(Permission::Execute, Some(&plan.binding().digest), time)?;
            let observe =
                self.capability(Permission::Observe, Some(&plan.binding().digest), time)?;
            let context = AdmissionContext {
                registry: &self.registry,
                runtime: &self.runtime,
                semantic_preferences: &plan.plan().semantic_preferences,
                governance: &self.governance,
                gates: &[],
                now_ms: time,
            };
            let mut jobs = Vec::with_capacity(ready.len());
            let mut unresolved = false;
            for activity in ready {
                let job = (|| -> Result<_> {
                    let selected = plan.check(activity)?;
                    let local = self
                        .installation
                        .local
                        .iter()
                        .find(|l| &l.capability == selected.registered().binding())
                        .ok_or(Error::Invalid)?;
                    let registration = local.native(
                        self.readers
                            .get(&local.registration)
                            .ok_or(Error::Denied)?
                            .clone(),
                    );
                    let roots = self.roots.remove(activity).ok_or(Error::Invalid)?;
                    let limits = &selected.definition().limits;
                    let agreement = local_evidence_requirements(
                        limits,
                        total,
                        largest,
                        prepared.artifacts.len(),
                        &registration.outputs,
                    )?;
                    let runner = LocalRunner::prepare(
                        registration,
                        &plan,
                        activity,
                        time,
                        evidence_limits(),
                        agreement,
                    )?;
                    let lease = limits
                        .wall_ms
                        .checked_add(limits.cancel_grace_ms)
                        .and_then(|n| n.checked_add(10_000))
                        .ok_or(Error::Bound)?;
                    let head = store.head(&self.governance, &read, now()?)?;
                    let delivery = operation
                        .activities
                        .get(activity)
                        .ok_or(Error::Invalid)?
                        .delivery
                        .checked_add(1)
                        .ok_or(Error::Bound)?;
                    let request = format!(
                        "begin-{}-{}-{delivery}",
                        &plan.binding().digest.as_str()[7..39],
                        activity
                    );
                    let permit = match plan.begin_files(
                        &mut store,
                        &head,
                        activity,
                        &request,
                        "native-local-worker",
                        lease,
                        &execute,
                        &context,
                    )? {
                        StepAdmission::Ready { permit, .. } => permit,
                        _ => return Err(Error::Unresolved),
                    };
                    if let Some(observer) = &self.checkpoints {
                        observer.observe(
                            NativeCheckpoint::BeforeEffect,
                            &attempt,
                            Some(activity),
                            None,
                        )?;
                    }
                    Ok((
                        activity.to_owned(),
                        runner,
                        permit,
                        roots,
                        limits.output_bytes,
                        limits.scratch_bytes,
                    ))
                })();
                match job {
                    Ok(job) => jobs.push(job),
                    Err(_) => unresolved = true,
                }
            }
            drop(administration);
            let completed = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(jobs.len());
                for (activity, runner, permit, roots, output_limit, scratch_limit) in jobs {
                    let plan = plan.clone();
                    let sources = local_sources.clone();
                    let execute = execute.clone();
                    let read = read.clone();
                    let observe = observe.clone();
                    let observer = RefreshingObserver {
                        root: self.custody.root.clone(),
                        uid: self.custody.uid,
                        trust: self.trust.clone(),
                        mission: self.installation.mission.clone(),
                        ledger: self.runtime.ledger.clone(),
                        provider: self.runtime.provider.clone(),
                        execute: execute.clone(),
                        checkpoints: self.checkpoints.clone(),
                    };
                    let context = &context;
                    let handle = std::thread::Builder::new()
                        .name(format!("native-{activity}"))
                        .spawn_scoped(scope, move || -> Result<_> {
                            // Root/setup/spawn failure after Ready retains the original
                            // permit/uncertainty; there is no release or redispatch.
                            let owned = OwnedRoots::claim(
                                roots.work,
                                roots.output,
                                roots.scratch,
                                output_limit,
                                scratch_limit,
                            )?;
                            let runtime = tokio::runtime::Builder::new_current_thread()
                                .enable_time()
                                .build()
                                .map_err(|_| Error::Storage)?;
                            let run = runtime
                                .block_on(runner.execute(
                                    permit, plan, &observer, owned, sources, &execute, &read,
                                    &observe, context,
                                ))
                                .map_err(|_| Error::Unresolved)?;
                            Ok((activity, run))
                        });
                    match handle {
                        Ok(handle) => handles.push(handle),
                        Err(_) => unresolved = true,
                    }
                }
                handles
                    .into_iter()
                    .map(|handle| handle.join().unwrap_or(Err(Error::Unresolved)))
                    .collect::<Vec<_>>()
            });
            // Retain every completed independent branch even when a sibling lost
            // contact or failed setup. Never replace original Ready identities.
            for completed in completed {
                let settled = (|| -> Result<()> {
                    let (activity, mut run) = completed?;
                    let _settlement = self.custody.lock()?;
                    self.refresh()?;
                    let time = now()?;
                    let observe =
                        self.capability(Permission::Observe, Some(&plan.binding().digest), time)?;
                    let read = self.capability(Permission::Read, None, time)?;
                    run.finalize_observer(&plan, &self.governance, &observe)?;
                    let record = stage_record(&plan, &activity, &run)?;
                    if let Some(observer) = &self.checkpoints {
                        observer.completed(&attempt, &activity, &run, &record)?;
                    }
                    let delivery = run.observation.delivery;
                    let head = store.head(&self.governance, &read, time)?;
                    published(run.settle_files(
                        &mut store,
                        &head,
                        &record,
                        &format!(
                            "settle-{}-{activity}-{delivery}",
                            &plan.binding().digest.as_str()[7..39]
                        ),
                        &self.governance,
                        &observe,
                        time,
                    )?)?;
                    Ok(())
                })();
                if settled.is_err() {
                    unresolved = true;
                }
            }
            if unresolved {
                return Err(Error::Unresolved);
            }
        }
        Err(Error::Bound)
    }
    fn record_terminal(
        &self,
        store: &mut ExecutionStore,
        head: &Head,
        operation: &OperationRecord,
        read: &Capability,
        time: u64,
    ) -> Result<()> {
        if operation.receipt.is_some() {
            return Ok(());
        }
        if !operation.state.terminal() {
            return Err(Error::Invalid);
        }
        self.checkpoint(NativeCheckpoint::BeforeProjection, &operation.attempt, None)?;
        let mut entries = BTreeMap::new();
        for r in std::iter::once(&operation.plan).chain(
            operation
                .activities
                .values()
                .flat_map(|a| a.last_observation.iter().chain(&a.result)),
        ) {
            let body = store.body(r, &self.governance, read, time)?;
            let k = critx_wire::Key::parse(&r.id).map_err(|_| Error::Invalid)?;
            let binding = critx_wire::Bytes::of(k.clone(), &body);
            if entries
                .insert(k, binding.clone())
                .is_some_and(|v| v != binding)
            {
                return Err(Error::Conflict);
            }
        }
        let bytes = critx_wire::inventory_bytes(
            &entries.into_values().collect::<Vec<_>>(),
            &Default::default(),
        )
        .map_err(|_| Error::Invalid)?;
        let reference = binding("terminal.json", critx_wire::INVENTORY_FORMAT, &bytes);
        let observe = self.capability(Permission::Observe, Some(&operation.plan.digest), time)?;
        published(store.publish_receipt(
            head,
            &operation.attempt,
            &format!("receipt-{}", &operation.plan.digest.as_str()[7..39]),
            &reference,
            &bytes,
            &self.governance,
            &observe,
            time,
        )?)?;
        self.checkpoint(NativeCheckpoint::AfterProjection, &operation.attempt, None)?;
        Ok(())
    }
    /// Export the original terminal receipt and its retained body closure.
    pub fn terminal(&mut self, attempt: &str) -> Result<Option<TerminalResult>> {
        self.refresh()?;
        let store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (_, operation, _) = store.operation(attempt, &self.governance, &read, time)?;
        let Some(receipt) = operation.receipt.as_ref() else {
            return Ok(None);
        };
        if !operation.state.terminal() {
            return Err(Error::Invalid);
        }
        let mut artifacts = self.original_artifacts(&store, &operation, &read, time)?;
        let bytes = store.body(receipt, &self.governance, &read, time)?;
        add_artifact(&mut artifacts, receipt.clone(), &bytes)?;
        Ok(Some(TerminalResult {
            receipt: receipt.clone(),
            artifacts,
        }))
    }
    pub(super) fn original_artifacts(
        &self,
        store: &ExecutionStore,
        operation: &OperationRecord,
        read: &Capability,
        time: u64,
    ) -> Result<Vec<OwnedArtifact>> {
        let admission = store.reopen_admission(
            &operation.attempt,
            &self.governance,
            read,
            time,
            &Default::default(),
        )?;
        let mut artifacts = Vec::new();
        for (r, b) in admission.journal_objects() {
            add_artifact(&mut artifacts, r, b)?;
        }
        for r in operation
            .activities
            .values()
            .flat_map(|a| a.last_observation.iter().chain(&a.result))
        {
            let b = store.body(r, &self.governance, read, time)?;
            let mut refs = vec![];
            if r.format == critx_protocol::Run::FORMAT {
                let critx_protocol::Record::Run(run) =
                    critx_protocol::decode(critx_protocol::Run::FORMAT, &b, &Default::default())
                        .map_err(|_| Error::Invalid)?
                else {
                    return Err(Error::Conflict);
                };
                refs.extend(run.outputs.iter().map(ArtifactBinding::raw_bytes));
                refs.extend(run.native.iter().flatten().map(ArtifactBinding::record));
            } else if r.format == effect::FORMAT {
                refs.extend(
                    effect::decode(&b)
                        .map_err(|_| Error::Invalid)?
                        .sources()
                        .cloned(),
                );
            }
            for r in refs {
                let b = store.body(&r, &self.governance, read, time)?;
                add_artifact(&mut artifacts, r, &b)?;
            }
            add_artifact(&mut artifacts, r.clone(), &b)?;
        }
        Ok(artifacts)
    }
    /// Recover only the original ledger's expired permits and fences. No effect
    /// is resubmitted. Reserved work is dispatched only by the separate work call.
    pub fn recover(&mut self, attempt: &str, request: &str) -> Result<JobObservation> {
        let _administration = self.custody.lock()?;
        self.refresh()?;
        let mut store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (head, operation, _) = store.operation(attempt, &self.governance, &read, time)?;
        if operation.state.terminal() {
            self.record_terminal(&mut store, &head, &operation, &read, time)?;
            return self.observation(attempt);
        }
        let observe = self.capability(Permission::Observe, Some(&operation.plan.digest), time)?;
        if let Some(p) =
            store.recover_pending(&head, attempt, request, &self.governance, &observe, time)?
        {
            published(p)?;
        }
        self.observation(attempt)
    }
    /// A native operator supplies the exact retained completion/checkpoint, not
    /// a replacement execution. The store checks original admitted fence/time.
    pub fn reconcile(
        &mut self,
        attempt: &str,
        activity: &str,
        fence: u64,
        request: &str,
        run: &critx_state::lifecycle::ValidatedRecord,
        completed_at_ms: Option<u64>,
        artifacts: &[OwnedArtifact],
    ) -> Result<JobObservation> {
        let _administration = self.custody.lock()?;
        self.refresh()?;
        let mut store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let (head, operation, _) = store.operation(attempt, &self.governance, &read, time)?;
        let observe = self.capability(Permission::Observe, Some(&operation.plan.digest), time)?;
        let supplied = supplied(artifacts);
        let sources = ArtifactSet::new(&supplied, evidence_limits().artifact_limits())
            .map_err(|_| Error::Invalid)?;
        let references = artifacts
            .iter()
            .map(|a| a.binding.clone())
            .collect::<Vec<_>>();
        store.stage_artifacts(
            &operation.plan.digest,
            &references,
            &sources,
            &self.governance,
            &observe,
            time,
        )?;
        published(store.reconcile_effect(
            &head,
            attempt,
            activity,
            fence,
            request,
            Reconciliation::Run {
                run,
                completed_at_ms,
            },
            &self.governance,
            &observe,
            time,
        )?)?;
        let (head, current, _) = store.operation(attempt, &self.governance, &read, now()?)?;
        if current.state.terminal() {
            self.record_terminal(&mut store, &head, &current, &read, now()?)?;
        }
        self.observation(attempt)
    }
}
/// Reload current native governance on each live read, including cross-process
/// revocation, while allowing only the original admitted atomic continuation.
struct RefreshingObserver {
    root: PathBuf,
    uid: u32,
    trust: HostTrust,
    mission: String,
    ledger: String,
    provider: ProviderIdentity,
    execute: Capability,
    checkpoints: Option<Arc<dyn NativeCheckpointObserver>>,
}
impl NativeExecutionObserver for RefreshingObserver {
    fn container_created(
        &self,
        permit: &StepPermit,
        runtime_id: &str,
    ) -> critx_runners::engine::local::Result<()> {
        if let Some(observer) = &self.checkpoints {
            observer
                .observe(
                    NativeCheckpoint::ContainerCreated,
                    permit.attempt(),
                    Some(permit.activity()),
                    Some(runtime_id),
                )
                .map_err(|_| {
                    critx_runners::engine::local::LocalError::Invalid(
                        "native checkpoint observer failed",
                    )
                })?;
        }
        Ok(())
    }
    fn observe<'a>(
        &'a self,
        permit: &'a StepPermit,
        _g: &'a Governance,
        _read: &'a Capability,
        _time: u64,
    ) -> Pin<
        Box<dyn Future<Output = critx_runners::engine::local::Result<OperationRecord>> + Send + 'a>,
    > {
        let root = self.root.clone();
        let uid = self.uid;
        let trust = self.trust.clone();
        let mission = self.mission.clone();
        let ledger = self.ledger.clone();
        let provider = self.provider.clone();
        let execute = self.execute.clone();
        let identity = permit.read_identity();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || -> Result<OperationRecord> {
                let custody = Custody::open(&root, false)?;
                let time = now()?;
                let committed: Mission = custody.load("governance.json", 1024 * 1024)?;
                let g = Governance::from_committed(committed, trust.clone(), time)?;
                g.recheck_continuation(&execute, execute.scope())?;
                let actor = authenticate(&trust, &g, uid, time)?;
                let store = original_store(&custody, &ledger, &mission, &provider)?;
                let read = g.authorize(&actor, &store.scope(Permission::Read, None), time)?;
                Ok(store.observe_permit(&identity, &g, &read, time)?)
            })
            .await
            .map_err(|_| {
                critx_runners::engine::local::LocalError::Invalid(
                    "native observer task unavailable",
                )
            })?
            .map_err(|_| {
                critx_runners::engine::local::LocalError::Invalid(
                    "native observer permission, custody or fence changed",
                )
            })
        })
    }
}

/// Bind the actual process capture and original verifier inputs, not a reconstructed command or a later checkout.
fn stage_record(
    plan: &CompiledPlan,
    activity: &str,
    run: &critx_runners::engine::local::LocalRun,
) -> Result<critx_state::lifecycle::ValidatedRecord> {
    let stage = plan.check(activity)?.definition();
    let a = plan.admission();
    let pr = a.plan().reference();
    let critx_protocol::Record::Plan(p) = a.plan().record() else {
        return Err(Error::Conflict);
    };
    let limits = critx_wire::Limits::default();
    let baseline = &a.originals().sets[a.plan().view()];
    let mut keys =
        std::collections::BTreeSet::from([&stage.selection.catalog_entry, &stage.selection.policy]);
    keys.extend(
        stage
            .selection
            .inputs
            .values()
            .chain(stage.selection.subjects.values())
            .flatten(),
    );
    keys.extend(
        stage
            .selection
            .mapping
            .iter()
            .chain(stage.selection.expected_members.iter().flatten())
            .chain(stage.selection.scan_subjects.iter().flatten()),
    );
    let entries = keys
        .into_iter()
        .map(|k| {
            Ok(critx_wire::Bytes::of(
                k.clone(),
                baseline.get(k).ok_or(Error::Invalid)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let inventory = critx_wire::inventory_bytes(&entries, &limits).map_err(|_| Error::Invalid)?;
    let ik = critx_wire::Key::parse(&format!("inputs-{}.json", stage.run_id))
        .map_err(|_| Error::Invalid)?;
    let key = critx_wire::Key::parse(&format!("run-{}.json", stage.run_id))
        .map_err(|_| Error::Invalid)?;
    let mut attempt = Vec::new();
    let mut outputs = Vec::new();
    let mut native = Vec::new();
    let mut roles = BTreeMap::new();
    for item in &run.artifacts {
        let binding = &item.binding;
        let k = critx_wire::Key::parse(&binding.id).map_err(|_| Error::Invalid)?;
        if run.observation.outputs.contains(binding) {
            outputs.push(critx_wire::Bytes::of(k.clone(), &item.bytes));
            roles.insert(binding.id.clone(), vec![k]);
        } else {
            native.push(crate::lifecycle::store::bind(
                k,
                &item.bytes,
                &binding.format,
            ));
        }
        attempt.push(SealedArtifact {
            key: &binding.id,
            bytes: &item.bytes,
        });
    }
    let capture = &run.observation;
    let termination = if let Some(code) = capture.process.exit_code {
        serde_json::json!({"code":code})
    } else if let Some(signal) = &capture.process.signal {
        serde_json::json!({"signal":signal})
    } else {
        serde_json::json!("incomplete")
    };
    let mut record = serde_json::json!({"format":critx_protocol::Run::FORMAT,"work_id":p.work_id,"id":stage.run_id,"revision":1,"activity":activity,"plan":pr,"role":stage.role,"stage_id":stage.stage_id,"cell_id":stage.cell_id,"target":stage.target,"selection":stage.selection,"inputs":crate::lifecycle::store::bind(ik.clone(),&inventory,critx_wire::INVENTORY_FORMAT),"outputs":outputs,"native":native,"outcome":if capture.execution==ExecutionState::Succeeded{"completed"}else{"failed"},"tool_receipt":{"tool":{"id":plan.check(activity)?.registered().descriptor().implementation.id,"version":env!("CARGO_PKG_VERSION"),"sha256":&plan.check(activity)?.registered().descriptor().implementation.digest.as_str()[7..]},"argv":[activity],"configuration":{},"inputs":stage.selection.inputs,"outputs":roles,"termination":termination,"coverage":[],"omissions":capture.missing}});
    if let Some(v) = &stage.dispatch_basis {
        record["dispatch_basis"] = serde_json::json!(v);
    }
    let bytes = critx_wire::canonical_json_bytes(&record).map_err(|_| Error::Invalid)?;
    let mut views = a.originals().views(&limits)?;
    let mut inputs = baseline
        .iter()
        .map(|(k, b)| SealedArtifact {
            key: k.as_str(),
            bytes: b,
        })
        .collect::<Vec<_>>();
    inputs.push(SealedArtifact {
        key: ik.as_str(),
        bytes: &inventory,
    });
    attempt.push(SealedArtifact {
        key: key.as_str(),
        bytes: &bytes,
    });
    attempt.push(SealedArtifact {
        key: pr.key.as_str(),
        bytes: a.plan().bytes(),
    });
    let view = critx_protocol::ViewId::Attempt(key.clone());
    views.sets.insert(
        view.clone(),
        ArtifactSet::new(&attempt, limits.artifacts).map_err(|_| Error::Bound)?,
    );
    views.sets.insert(
        critx_protocol::ViewId::AttemptInputs(key.clone()),
        ArtifactSet::new(&inputs, limits.artifacts).map_err(|_| Error::Bound)?,
    );
    critx_state::lifecycle::ValidatedRecord::read(
        critx_protocol::Run::FORMAT,
        view,
        &key,
        &views,
        &limits,
    )
    .map_err(|_| Error::Invalid)
}

impl NativeProvider {
    /// Validate an original completion after a crash; the execution store still checks its fence and authority.
    pub fn validate_retained_run(
        &self,
        attempt: &str,
        activity: &str,
        bytes: &[u8],
        artifacts: &[OwnedArtifact],
    ) -> Result<critx_state::lifecycle::ValidatedRecord> {
        let store = self.store()?;
        let time = now()?;
        let read = self.capability(Permission::Read, None, time)?;
        let limits = critx_wire::Limits::default();
        let a = store.reopen_admission(attempt, &self.governance, &read, time, &limits)?;
        let s = a
            .spec()
            .stages
            .iter()
            .find(|s| s.activity == activity)
            .ok_or(Error::Invalid)?;
        let key = critx_wire::Key::parse(&format!("run-{}.json", s.run_id))
            .map_err(|_| Error::Invalid)?;
        let critx_protocol::Record::Run(run) =
            critx_protocol::decode(critx_protocol::Run::FORMAT, bytes, &limits)
                .map_err(|_| Error::Invalid)?
        else {
            return Err(Error::Invalid);
        };
        let baseline = &a.originals().sets[a.plan().view()];
        let mut keys =
            std::collections::BTreeSet::from([&s.selection.catalog_entry, &s.selection.policy]);
        keys.extend(
            s.selection
                .inputs
                .values()
                .chain(s.selection.subjects.values())
                .flatten(),
        );
        keys.extend(
            s.selection
                .mapping
                .iter()
                .chain(s.selection.expected_members.iter().flatten())
                .chain(s.selection.scan_subjects.iter().flatten()),
        );
        let entries = keys
            .into_iter()
            .map(|k| {
                Ok(critx_wire::Bytes::of(
                    k.clone(),
                    baseline.get(k).ok_or(Error::Invalid)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let inventory =
            critx_wire::inventory_bytes(&entries, &limits).map_err(|_| Error::Invalid)?;
        let mut inputs = baseline
            .iter()
            .map(|(k, b)| SealedArtifact {
                key: k.as_str(),
                bytes: b,
            })
            .collect::<Vec<_>>();
        inputs.push(SealedArtifact {
            key: run.inputs.key.as_str(),
            bytes: &inventory,
        });
        let mut held = supplied(artifacts);
        held.push(SealedArtifact {
            key: key.as_str(),
            bytes,
        });
        held.push(SealedArtifact {
            key: a.plan().reference().key.as_str(),
            bytes: a.plan().bytes(),
        });
        let view = critx_protocol::ViewId::Attempt(key.clone());
        let mut views = a.originals().views(&limits)?;
        views.sets.insert(
            view.clone(),
            ArtifactSet::new(&held, limits.artifacts).map_err(|_| Error::Bound)?,
        );
        views.sets.insert(
            critx_protocol::ViewId::AttemptInputs(key.clone()),
            ArtifactSet::new(&inputs, limits.artifacts).map_err(|_| Error::Bound)?,
        );
        critx_state::lifecycle::ValidatedRecord::read(
            critx_protocol::Run::FORMAT,
            view,
            &key,
            &views,
            &limits,
        )
        .map_err(|_| Error::Invalid)
    }
}
