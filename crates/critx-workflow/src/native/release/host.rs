use super::provider::{Selection, Store};
use super::{Result, *};
use critx_duroxide::{
    DurableExecutor, EngineeringMissionHost, NativeActivities, NativeActivity, RunContext,
    SqliteWorker,
};
use critx_runners::engine::{CompiledPlan, Registry, RuntimeSelection};
use critx_state::release::{RoundCapture, Sheet};
use critx_state::{
    governance::{AuthenticatedPrincipal, Capability, Governance, HostTrust},
    records::{Subject, Validity},
};
use critx_state::{
    ledger::{self as execution, Permission},
    runtime::*,
};
use critx_wire::Bytes;
use std::{fs::File, io::Write, path::Path, sync::Arc};
use train_host::{AnswerLookup, Refusal};

#[derive(Debug)]
pub struct OperatorOptions {
    pub root: PathBuf,
    pub credential_file: PathBuf,
}
pub(super) struct State {
    pub custody: Custody,
    pub enrollment: Enrollment,
    pub trust: HostTrust,
    pub runtime: Arc<RuntimeSelection>,
    pub store: Store,
    pub activity: Arc<filesystem::Activity>,
    worker_lock: std::sync::Mutex<Option<File>>,
    pub train: train_host::TrainHost,
}
pub struct ReleaseHost {
    pub(super) state: Arc<State>,
    executor: Option<Executor>,
}
impl std::fmt::Debug for ReleaseHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseHost").finish_non_exhaustive()
    }
}
/// An enrollment opened by the answer command. No worker or release host is exposed.
pub struct Recorder(Arc<State>);

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder").finish_non_exhaustive()
    }
}

impl Recorder {
    /// # Errors
    /// The round is missing or its enrolled history cannot be read.
    pub async fn status(&self, round: &str) -> train_host::Result<RoundCapture, Refusal> {
        self.0.train.status(round).await
    }
    /// # Errors
    /// The history does not replay or the entry does not belong to the round.
    pub async fn capture_at(
        &self,
        round: &str,
        sequence: u64,
    ) -> train_host::Result<RoundCapture, Refusal> {
        self.0.train.capture_at(round, sequence).await
    }
    /// # Errors
    /// The input is not frozen by this round or its bytes cannot be restored.
    pub async fn frozen(&self, round: &str, input: &Bytes) -> train_host::Result<Vec<u8>, Refusal> {
        self.0.train.frozen(round, input).await
    }
    pub(crate) async fn captured_input(
        &self,
        round: &str,
        sequence: u64,
        input: &Bytes,
    ) -> train_host::Result<Vec<u8>, Refusal> {
        self.0.train.captured_input(round, sequence, input).await
    }
    /// # Errors
    /// The history cannot establish whether the round recorded this answer.
    pub async fn find_answer(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> train_host::Result<AnswerLookup, Refusal> {
        self.0.train.find_answer(round, id, record).await
    }
    /// # Errors
    /// The head or sheet changed, the answer was refused, or its append failed.
    pub async fn record_answer(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
    ) -> train_host::Result<RoundCapture, Refusal> {
        self.0.train.record_answer(round, head, sheet, text).await
    }
    pub(crate) async fn record_checked<G>(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
        guard: impl FnOnce(&RoundCapture) -> train_host::Result<G, Refusal>,
    ) -> train_host::Result<RoundCapture, Refusal> {
        self.0
            .train
            .record_checked(round, head, sheet, text, guard)
            .await
    }
}
fn no_decision(action: ReleaseAction, next: &str) -> serde_json::Value {
    serde_json::json!({"attempt":attempt(action), "decision":null,
        "message":"No decision has been recorded yet.", "next":next})
}
fn binary() -> Result<Digest> {
    Digest::from_reader(
        File::open(std::env::current_exe().map_err(|_| Error::Custody)?)
            .map_err(|_| Error::Custody)?,
    )
    .map_err(|_| Error::Custody)
}
fn trust(uid: u32) -> Result<HostTrust> {
    let t = HostTrust::default();
    let p = principal(uid);
    t.enroll(&p, Some(&p), u64::MAX, 1)?;
    Ok(t)
}
fn actor(t: &HostTrust, g: &Governance, uid: u32, time: u64) -> Result<AuthenticatedPrincipal> {
    if uid != rustix::process::geteuid().as_raw() || uid != rustix::process::getuid().as_raw() {
        return Err(Error::Custody);
    }
    Ok(t.authenticate(
        &principal(uid),
        1,
        time,
        g.mission().policy_generation,
        g.mission().entity_generation,
    )?)
}
pub(super) fn capability(
    t: &HostTrust,
    g: &Governance,
    uid: u32,
    runtime: &RuntimeSelection,
    plan: Option<&Digest>,
    permission: Permission,
    time: u64,
) -> Result<Capability> {
    Ok(g.authorize(
        &actor(t, g, uid, time)?,
        &execution::permission_scope(MISSION, LEDGER, &runtime.provider, plan, permission),
        time,
    )?)
}
enum Executor {
    Postgres(DurableExecutor),
    Sqlite(SqliteWorker),
}

impl critx_duroxide::engineering::EngineeringActivities for State {
    fn train(&self) -> Option<&dyn critx_duroxide::round::NativeActivities> {
        Some(&self.train)
    }
}
pub(crate) fn credential(path: &Path) -> Result<String> {
    let b = super::super::custody_file(path, 16 * 1024)?;
    let s = String::from_utf8(b).map_err(|_| Error::Invalid)?;
    Ok(s.trim().into())
}
impl ReleaseHost {
    /// Explicit fresh namespace bootstrap; never invoked by create/open/read.
    pub async fn bootstrap(
        options: OperatorOptions,
        destination: PathBuf,
        expires_at_ms: u64,
    ) -> Result<()> {
        let custody = Custody::open(&options.root, true)?;
        let _lock = custody.lock()?;
        if custody.root.join("enrollment.json").exists() {
            return Err(Error::Conflict);
        }
        let time = now()?;
        if expires_at_ms <= time || expires_at_ms - time > 30 * 86_400_000 {
            return Err(Error::Denied);
        }
        if destination.starts_with(&custody.root) || custody.root.starts_with(&destination) {
            return Err(Error::Custody);
        }
        let url = credential(&options.credential_file)?;
        let (observation, baseline) = filesystem::observe(&destination)?;
        let e = Enrollment {
            format: "critx-workflow.release-enrollment/1".into(),
            uid: custody.uid,
            binary: binary()?,
            history: super::super::custody::random()?,
            credential: Digest::from_bytes(url.as_bytes()),
            destination_binding: Digest::from_bytes(&encoded(&(&destination, &observation))?),
            destination,
            baseline,
            created_at_ms: time,
            expires_at_ms,
            observation,
        };
        let t = trust(e.uid)?;
        let p = t.authenticate(&principal(e.uid), 1, time, 1, 1)?;
        let g = Governance::initialize(MISSION, &p, t.clone(), time)?;
        let selected = local(Selection::new(url, &e))?;
        let runtime = RuntimeSelection {
            executor: EXECUTOR.into(),
            profile: PROFILE.into(),
            ledger: LEDGER.into(),
            provider: selected.identity().clone(),
        };
        let manage = capability(&t, &g, e.uid, &runtime, None, Permission::Manage, time)?;
        let authority = local(selected.authority(&g, &manage, time))?;
        // Retain enrollment before DDL. Any interrupted bootstrap is an explicit
        // recovery incident, never an implicit new history or schema reset.
        custody.save("enrollment.json", &e, false)?;
        custody.save("governance.json", g.mission(), false)?;
        let store = local(selected.bootstrap(authority, &g, time).await)?;
        if let Store::Sqlite { .. } = store {
            // SQLite bootstraps the release journal and genesis in one transaction.
            return custody.save("initialized.json", &e.history, false);
        }
        let pg = local(store.postgres())?.clone();
        let implementation = catalog::Catalog::create(&e)?.implementation;
        let state = Arc::new_cyclic(|weak| State {
            custody,
            enrollment: e,
            trust: t,
            runtime: Arc::new(runtime),
            store,
            activity: Arc::new(filesystem::Activity {
                host: weak.clone(),
                implementation,
            }),
            train: train_host::TrainHost::new(weak.clone(), train_host::Installed::bare()),
            worker_lock: std::sync::Mutex::new(None),
        });
        match local(
            pg.initialize(&g, &manage, state.as_ref(), "release-ledger-initialize")
                .await,
        )? {
            critx_duroxide::TransactionOutcome::Published { .. }
            | critx_duroxide::TransactionOutcome::Replayed(_) => {}
            _ => return Err(Error::Unresolved),
        }
        state
            .custody
            .save("initialized.json", &state.enrollment.history, false)
    }
    #[must_use]
    pub fn restore_hint(options: &OperatorOptions) -> String {
        let history = Custody::open(&options.root, false)
            .and_then(|c| c.load::<Enrollment>("enrollment.json", MAX_RECORD))
            .map_or_else(
                |_| "and its original enrollment.json".into(),
                |e| format!("history {}", e.history),
            );
        format!("restore database namespace critx_release_hephaestus1 {history}")
    }
    pub async fn open(options: OperatorOptions) -> Result<Self> {
        Self::open_profile(&options, train_host::Installed::bare(), true).await
    }
    /// Open the enrolled release history for calls on [`Self::train`], such as recording an
    /// owner's answer, without checking the local file target of single-file promotion.
    /// # Errors
    /// Refuses a changed enrollment, binary, credential or provider history.
    pub async fn open_train(options: &OperatorOptions) -> Result<Self> {
        Self::open_profile(options, train_host::Installed::bare(), false).await
    }
    /// Open the enrolled release history for the owner's recorder, which runs in another
    /// program than the one the enrollment binds (`critx-workflow authorize`, while the release
    /// binary drives the round). It installs no adapter, starts no worker and sends nothing: it
    /// reads the round and appends an answer through the journal's answer route, under the
    /// enrollment's user, credential and history, which it checks as every open does. The
    /// enrollment's binary binds the program that drives sends; it is not checked here.
    ///
    /// ```compile_fail,E0599
    /// use critx_workflow::native::release::{OperatorOptions, ReleaseAction, ReleaseHost};
    /// async fn recorder_cannot_promote(options: &OperatorOptions) {
    ///     let recorder = ReleaseHost::open_recorder(options).await.unwrap();
    ///     recorder.submit(ReleaseAction::Release).await.unwrap();
    /// }
    /// ```
    /// # Errors
    /// Refuses a changed enrollment, user, credential or provider history.
    pub async fn open_recorder(options: &OperatorOptions) -> Result<Recorder> {
        let host = Self::open_checked(options, train_host::Installed::bare(), false, false).await?;
        Ok(Recorder(host.state))
    }
    /// Supply only source-owned adapters and native resolver/recorder attachments.
    /// # Errors
    /// Refuses a changed enrollment, binary, credential or provider history.
    pub(super) async fn open_with_train(
        options: &OperatorOptions,
        installed: train_host::Installed,
    ) -> Result<Self> {
        Self::open_profile(options, installed, false).await
    }
    async fn open_profile(
        options: &OperatorOptions,
        installed: train_host::Installed,
        check_local_target: bool,
    ) -> Result<Self> {
        Self::open_checked(options, installed, check_local_target, true).await
    }
    async fn open_checked(
        options: &OperatorOptions,
        installed: train_host::Installed,
        check_local_target: bool,
        bound_binary: bool,
    ) -> Result<Self> {
        let custody = Custody::open(&options.root, false)?;
        let e: Enrollment = custody.load("enrollment.json", MAX_RECORD)?;
        if e.format != "critx-workflow.release-enrollment/1"
            || e.uid != custody.uid
            || bound_binary && e.binary != binary()?
            || custody.load::<Digest>("initialized.json", 1024)? != e.history
        {
            return Err(Error::Custody);
        }
        if check_local_target {
            filesystem::destination(&e)?;
        }
        let url = credential(&options.credential_file)?;
        if Digest::from_bytes(url.as_bytes()) != e.credential {
            return Err(Error::Custody);
        }
        let selected = local(Selection::new(url, &e))?;
        let runtime = Arc::new(RuntimeSelection {
            executor: EXECUTOR.into(),
            profile: PROFILE.into(),
            ledger: LEDGER.into(),
            provider: selected.identity().clone(),
        });
        let store = local(selected.open().await)?;
        if check_local_target {
            local(store.postgres())?;
        }
        let t = trust(e.uid)?;
        let implementation = catalog::Catalog::create(&e)?.implementation;
        let state = Arc::new_cyclic(|weak| State {
            custody,
            enrollment: e,
            trust: t,
            runtime,
            store,
            activity: Arc::new(filesystem::Activity {
                host: weak.clone(),
                implementation,
            }),
            train: train_host::TrainHost::new(weak.clone(), installed),
            worker_lock: std::sync::Mutex::new(None),
        });
        Ok(Self {
            state,
            executor: None,
        })
    }
    /// Explicit worker activation, separate from verify-only open and reads.
    pub async fn start(&mut self) -> Result<()> {
        if self.executor.is_some() {
            return Ok(());
        }
        // Keep the OS guard in the context loader retained by actual worker
        // tasks, not merely the CLI handle: early caller drop cannot release a
        // stable node identity while its original native activity is still live.
        {
            let mut guard = self.state.worker_lock.lock().map_err(|_| Error::Custody)?;
            if guard.is_some() {
                return Err(Error::Conflict);
            }
            let mut file = self.state.custody.execution_lock()?;
            // Diagnostic only. The OS lock, not the PID, owns the worker.
            file.write_all(&std::process::id().to_le_bytes())
                .map_err(|_write_error| Error::Custody)?;
            *guard = Some(file);
        }
        self.executor = Some(match &self.state.store {
            Store::Sqlite { db, .. } => Executor::Sqlite(local(
                EngineeringMissionHost::new(db.clone())
                    .worker(self.state.clone(), 1)
                    .await,
            )?),
            Store::Postgres(pg) => Executor::Postgres(local(
                DurableExecutor::start(
                    pg.clone(),
                    self.state.clone(),
                    format!("release-uid-{}", self.state.enrollment.uid),
                    1,
                )
                .await,
            )?),
        });
        Ok(())
    }
    pub(super) fn worker_holder(&self) -> String {
        let worker = format!("release-uid-{}", self.state.enrollment.uid);
        let pid = self
            .state
            .custody
            .read("execution.lock", 4)
            .ok()
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes);
        pid.map_or_else(
            || worker.clone(),
            |id| format!("{worker} (registered PID {id})"),
        )
    }
    #[must_use]
    pub fn train(&self) -> &train_host::TrainHost {
        &self.state.train
    }
    fn executor(&self) -> Result<&DurableExecutor> {
        match &self.executor {
            Some(Executor::Postgres(executor)) => Ok(executor),
            _ => Err(Error::Denied),
        }
    }
    pub async fn preflight(&self, action: ReleaseAction, expected: Option<&Digest>) -> Result<()> {
        let r = self.state.retained(attempt(action))?;
        r.decision.validate(
            &r.candidate,
            &self.state.enrollment.destination_binding,
            now()?,
        )?;
        if action == ReleaseAction::Rollback {
            let c = local(self.state.context(attempt(ReleaseAction::Release)))?;
            let original = local(
                local(self.state.store.postgres())?
                    .observe_operation(
                        attempt(ReleaseAction::Release),
                        &c.plan.binding().digest,
                        &c.governance,
                        &c.observe,
                        now()?,
                    )
                    .await,
            )?;
            if !original.state.terminal()
                || original.activities.values().any(|a| {
                    matches!(
                        a.state,
                        ExecutionState::Running
                            | ExecutionState::Settling
                            | ExecutionState::Unknown
                            | ExecutionState::PauseRequested
                            | ExecutionState::CancelRequested
                    )
                })
            {
                return Err(Error::Unresolved);
            }
        }
        if let Some(expected) = expected {
            let c = local(self.state.context(attempt(action)))?;
            let op = local(
                local(self.state.store.postgres())?
                    .observe_operation(
                        attempt(action),
                        &c.plan.binding().digest,
                        &c.governance,
                        &c.observe,
                        now()?,
                    )
                    .await,
            )?;
            if &Digest::from_bytes(&encoded(&op)?) != expected {
                return Err(Error::Conflict);
            }
        }
        Ok(())
    }
    pub fn original_request(&self, action: ReleaseAction) -> Result<String> {
        Ok(self.state.retained(attempt(action))?.plan.request)
    }
    pub fn create(&self, candidate: Candidate) -> Result<Digest> {
        candidate.validate()?;
        let digest = candidate.digest()?;
        let _lock = self.state.custody.lock()?;
        if self.state.custody.root.join("candidate.json").exists() {
            let old: Candidate = self.state.custody.load("candidate.json", MAX_RECORD)?;
            return if old.digest()? == digest {
                Ok(digest)
            } else {
                Err(Error::Conflict)
            };
        }
        if now()? >= self.state.enrollment.expires_at_ms {
            return Err(Error::Denied);
        }
        self.state
            .custody
            .save("candidate.json", &candidate, false)?;
        Ok(digest)
    }
    /// An operator-native decision, never an MCP capability or review grant.
    pub fn approve(
        &self,
        action: ReleaseAction,
        expected_candidate: &Digest,
        expires: u64,
        domain_accepted: bool,
        approve_effects: bool,
    ) -> Result<Digest> {
        let _lock = self.state.custody.lock()?;
        let candidate: Candidate = self.state.custody.load("candidate.json", MAX_RECORD)?;
        candidate.validate()?;
        let time = now()?;
        if &candidate.digest()? != expected_candidate
            || expires > self.state.enrollment.expires_at_ms
        {
            return Err(Error::Denied);
        }
        let decision = Decision {
            format: "critx-workflow.release-decision/1".into(),
            candidate: candidate.digest()?,
            artifact: candidate.artifact.clone(),
            check: candidate.check.clone(),
            review: candidate.review.clone(),
            destination: self.state.enrollment.destination_binding.clone(),
            principal: principal(self.state.enrollment.uid),
            domain_accepted,
            approve_effects,
            action,
            decided_at_ms: time,
            expires_at_ms: expires,
        };
        decision.validate(&candidate, &self.state.enrollment.destination_binding, time)?;
        let record = self.state.compose(candidate, decision)?;
        let digest = record.schedule.digest.clone();
        self.state
            .custody
            .save(&retained_name(action), &record, false)?;
        Ok(digest)
    }
    pub async fn submit(&self, action: ReleaseAction) -> Result<serde_json::Value> {
        self.preflight(action, None).await?;
        let r = self.state.retained(attempt(action))?;
        let digest = r.schedule.digest.clone();
        let outcome = local(self.executor()?.submit(attempt(action), &digest).await)?;
        if matches!(
            outcome,
            critx_duroxide::TransactionOutcome::Unresolved { .. }
        ) {
            return Err(Error::Unresolved);
        }
        Ok(
            serde_json::json!({"attempt":attempt(action),"plan_digest":digest,"publication":format!("{outcome:?}")}),
        )
    }
    /// Inspect before enrollment without creating storage or opening a provider.
    pub fn inspect_fresh(
        options: &OperatorOptions,
        action: ReleaseAction,
    ) -> Result<Option<serde_json::Value>> {
        let fresh = || {
            Some(no_decision(
                action,
                "Run bootstrap --help to set up release state.",
            ))
        };
        let Some(custody) = Custody::inspect_root(&options.root)? else {
            return Ok(fresh());
        };
        for entry in std::fs::read_dir(&custody.root).map_err(|_| Error::Custody)? {
            let entry = entry.map_err(|_| Error::Custody)?;
            match entry.file_name().to_str() {
                Some(name @ ("administration.lock" | "execution.lock"))
                    if entry.file_type().is_ok_and(|t| t.is_file()) =>
                {
                    custody.read(name, 0)?;
                }
                _ => return Ok(None),
            }
        }
        Ok(fresh())
    }
    pub async fn inspect(&self, action: ReleaseAction) -> Result<serde_json::Value> {
        let id = attempt(action);
        let retained =
            match std::fs::symlink_metadata(self.state.custody.root.join(retained_name(action))) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(Error::Custody),
                Ok(_) => Some(self.state.retained(id)?),
            };
        let governance = if retained.is_some() {
            local(self.state.context(id))?.governance
        } else {
            Arc::new(Governance::from_committed(
                self.state.custody.load("governance.json", 1024 * 1024)?,
                self.state.trust.clone(),
                now()?,
            )?)
        };
        let read = capability(
            &self.state.trust,
            &governance,
            self.state.enrollment.uid,
            &self.state.runtime,
            None,
            Permission::Read,
            now()?,
        )?;
        let history = local(
            local(self.state.store.postgres())?
                .inspect(&governance, &read, now()?)
                .await,
        )?;
        let snapshot: execution::LedgerSnapshot =
            critx_state::records::decode(history.snapshot.as_deref().ok_or(Error::Unresolved)?)
                .map_err(|_| Error::Conflict)?;
        let operation = snapshot.operations.get(id);
        let Some(r) = retained else {
            return if operation.is_some() {
                Err(Error::Unresolved)
            } else {
                Ok(no_decision(
                    action,
                    "Use create to stage the candidate, then approve to record your decision.",
                ))
            };
        };
        let digest = r.schedule.digest.clone();
        let d = filesystem::destination(&self.state.enrollment)?;
        let current = match std::fs::symlink_metadata(d.root.join("current")) {
            Ok(_) => Some(d.read("current", MAX_CANDIDATE)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(Error::Custody),
        };
        let operation_digest = operation
            .map(encoded)
            .transpose()?
            .map(|b| Digest::from_bytes(&b));
        Ok(
            serde_json::json!({"format":"critx-workflow.release-projection/1","attempt":attempt(action),"original_request":r.plan.request,"plan_digest":digest,"head":history.head,"expected_state":operation_digest,"operation":operation,"candidate":r.candidate.artifact,"check":r.candidate.check,"review":r.candidate.review,"decision":r.decision,"target_observed":current.as_deref().map(|b|binding("selected-target","application/octet-stream",b)),"target_matches_candidate":current.as_deref()==Some(r.candidate.bytes.as_slice()),"target_matches_approved_destination":current.as_deref()==if action==ReleaseAction::Rollback{self.state.enrollment.baseline.as_deref()}else{Some(r.candidate.bytes.as_slice())},"limitations":LIMITATIONS}),
        )
    }
    pub async fn control(
        &self,
        action: ReleaseAction,
        request: &str,
        control: ControlAction,
        expected: &Digest,
    ) -> Result<serde_json::Value> {
        let c = local(self.state.context(attempt(action)))?;
        let p = match control {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        let cap = capability(
            &self.state.trust,
            &c.governance,
            self.state.enrollment.uid,
            &self.state.runtime,
            Some(&c.plan.binding().digest),
            p,
            now()?,
        )?;
        let result = local(
            self.executor()?
                .control(
                    attempt(action),
                    &c.plan.binding().digest,
                    request,
                    control,
                    expected,
                    &cap,
                )
                .await,
        )?;
        if matches!(
            result,
            critx_duroxide::TransactionOutcome::Unresolved { .. }
        ) {
            return Err(Error::Unresolved);
        }
        Ok(serde_json::json!({"request":request,"publication":format!("{result:?}")}))
    }
    pub async fn reconcile(
        &self,
        action: ReleaseAction,
        request: &str,
    ) -> Result<serde_json::Value> {
        if self.original_request(action)? != request {
            return Err(Error::Conflict);
        }
        let c = local(self.state.context(attempt(action)))?;
        local(
            self.executor()?
                .reconcile(attempt(action), &c.plan.binding().digest)
                .await,
        )?;
        self.inspect(action).await
    }
    /// Existing Duroxide worker continues original work; no replacement submit.
    pub async fn wait(&self, seconds: u64) -> Result<()> {
        if seconds > 300 {
            return Err(Error::Bound);
        }
        tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
        Ok(())
    }
    pub async fn shutdown(self) -> Result<()> {
        match self.executor {
            Some(Executor::Postgres(e)) => local(e.shutdown(5000).await),
            Some(Executor::Sqlite(e)) => local(e.shutdown(5000).await),
            None => Ok(()),
        }
    }
}
impl State {
    pub fn retained(&self, id: &str) -> Result<Retained> {
        let action = match id {
            "selected-release" => ReleaseAction::Release,
            "selected-rollback" => ReleaseAction::Rollback,
            _ => return Err(Error::Invalid),
        };
        let r: Retained = self.custody.load(&retained_name(action), MAX_RECORD)?;
        if r.plan.attempt != id
            || r.decision.action != action
            || r.decision.principal != principal(self.enrollment.uid)
        {
            return Err(Error::Conflict);
        }
        r.candidate.validate()?;
        Ok(r)
    }
    fn compose(&self, candidate: Candidate, decision: Decision) -> Result<Retained> {
        let (catalog, sources, plan, schedule) = schedule(
            &self.enrollment,
            &self.runtime.provider,
            &candidate,
            &decision,
        )?;
        let digest = schedule.digest.clone();
        let mission = self.custody.load("governance.json", 1024 * 1024)?;
        let mut g =
            Governance::from_committed(mission, self.trust.clone(), decision.decided_at_ms)?;
        for p in [
            Permission::Admit,
            Permission::Execute,
            Permission::Pause,
            Permission::Resume,
            Permission::Cancel,
        ] {
            let a = actor(&self.trust, &g, self.enrollment.uid, decision.decided_at_ms)?;
            let scope = execution::permission_scope(
                MISSION,
                LEDGER,
                &self.runtime.provider,
                Some(&digest),
                p,
            );
            let authority = self.trust.attest_authority(
                &g,
                &a,
                scope,
                Validity {
                    not_before: decision.decided_at_ms,
                    expires: decision.expires_at_ms,
                    revoked: false,
                },
                decision.decided_at_ms,
            )?;
            g.issue_authority_grant(
                &authority,
                p.label(),
                Subject::Principal(principal(self.enrollment.uid)),
                decision.decided_at_ms,
            )?;
        }
        let record = Retained {
            candidate,
            decision,
            plan,
            schedule,
            sources,
            governance: g.mission().clone(),
            catalog,
        };
        self.compile(&record)?;
        if encoded(&record)?.len() > MAX_RECORD {
            return Err(Error::Bound);
        }
        Ok(record)
    }
    pub(super) fn compile(
        &self,
        r: &Retained,
    ) -> Result<(Arc<CompiledPlan>, Arc<Registry>, Arc<Governance>)> {
        let time = r.plan.created_at_ms;
        let g = Arc::new(Governance::from_committed(
            r.governance.clone(),
            self.trust.clone(),
            time,
        )?);
        let held = r
            .sources
            .iter()
            .map(|(binding, b)| critx_wire::SealedArtifact {
                key: &binding.id,
                bytes: b,
            })
            .collect::<Vec<_>>();
        let sources =
            critx_wire::ArtifactSet::new(&held, Default::default()).map_err(|_| Error::Invalid)?;
        let a = actor(&self.trust, &g, self.enrollment.uid, time)?;
        let registry = Arc::new(Registry::admit(
            r.catalog.policy.clone(),
            r.catalog.bytes(&r.catalog.policy)?,
            r.catalog.registry.clone(),
            r.catalog.bytes(&r.catalog.registry)?,
            &sources,
            vec![r.catalog.qualification()],
            &g,
            &a,
            time,
        )?);
        let key = critx_wire::Key::parse(&r.schedule.id).map_err(|_| Error::Invalid)?;
        let mut round = critx_runners::engine::RoundInputs::default();
        let mut baseline = std::collections::BTreeMap::new();
        for (reference, bytes) in &r.sources {
            if !reference.matches(bytes) {
                return Err(Error::Conflict);
            }
            baseline.insert(
                critx_wire::Key::parse(&reference.id).map_err(|_| Error::Invalid)?,
                Arc::from(bytes.as_slice()),
            );
        }
        round
            .sets
            .insert(critx_protocol::ViewId::Baseline(key.clone()), baseline);
        let plan = Arc::new(CompiledPlan::compile(
            &key,
            round,
            &sources,
            &Default::default(),
            r.plan.clone(),
            &registry,
            &self.runtime,
            &r.plan.semantic_preferences,
            &g,
            time,
        )?);
        if plan.binding() != &r.schedule
            || r.sources
                .iter()
                .find(|(b, _)| b.id == "dispatch.json")
                .is_none_or(|(_, b)| encoded(&r.plan).as_ref().ok() != Some(b))
        {
            return Err(Error::Conflict);
        }
        Ok((plan, registry, g))
    }
}
pub(super) fn schedule(
    enrollment: &Enrollment,
    provider: &ProviderIdentity,
    candidate: &Candidate,
    decision: &Decision,
) -> Result<(
    catalog::Catalog,
    Vec<(ArtifactBinding, Vec<u8>)>,
    critx_runners::engine::Dispatch,
    ArtifactBinding,
)> {
    let catalog = catalog::Catalog::create(enrollment)?;
    let mut sources = catalog.sources.clone();
    let input = put(
        &mut sources,
        "selected-candidate",
        "critx-workflow.release-candidate/1",
        encoded(candidate)?,
    );
    let config = put(
        &mut sources,
        "release-decision",
        "critx-workflow.release-decision/1",
        encoded(decision)?,
    );
    let steps: &[&str] = match decision.action {
        ReleaseAction::Release => &["stage", "promote", "verify"],
        ReleaseAction::Rollback => &["rollback"],
    };
    let mut checks = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let name = format!("catalog/{step}.toml");
        let definition = put(
            &mut sources,
            &name,
            "application/toml",
            format!("activity = \"{step}\"\n").into_bytes(),
        );
        let key = |name: &str| critx_wire::Key::parse(name).map_err(|_| Error::Invalid);
        let selection:critx_protocol::Selection=serde_json::from_value(serde_json::json!({"catalog_entry":name,"policy":catalog.policy.id,"parameters":{},"reader":{"id":"release-readback","version":"1","build":env!("CARGO_PKG_VERSION")},"features":[],"subjects":{"candidate":[input.id]},"inputs":{"decision":[config.id]},"required_outputs":["readback"]})).map_err(|_|Error::Invalid)?;
        checks.push(critx_runners::engine::Stage {
            activity: (*step).into(),
            effect: format!("{}-{step}-effect", attempt(decision.action)),
            cell_id: "local".into(),
            stage_id: (*step).into(),
            run_id: format!("{}-{step}", attempt(decision.action)),
            target: catalog.target.clone(),
            operation: Operation::Verify,
            class: ActivityClass::Comparison,
            role: critx_protocol::Role::Verify,
            dispatch_basis: None,
            selection,
            definition: Bytes {
                key: key(&name)?,
                byte_len: definition.bytes,
                sha256: critx_wire::Sha256Hex::parse(&definition.digest.as_str()[7..])
                    .map_err(|_| Error::Invalid)?,
            },
            capability: catalog.capability.clone(),
            dependencies: index
                .checked_sub(1)
                .map(|n| vec![steps[n].into()])
                .unwrap_or_default(),
            effect_class: EffectClass::OwnedWorkspace,
            limits: catalog::limits(),
            retry: catalog::retry(),
            capability_parallel: 1,
        });
    }
    let plan = critx_runners::engine::Dispatch {
        attempt: attempt(decision.action).into(),
        request: format!(
            "{}-{}",
            candidate.request,
            if decision.action == ReleaseAction::Release {
                "release"
            } else {
                "rollback"
            }
        ),
        operation_id: format!("{}-operation", attempt(decision.action)),
        stages: checks,
        semantic_preferences: Digest::from_bytes(PROFILE.as_bytes()),
        registry: catalog.registry.clone(),
        executor: EXECUTOR.into(),
        profile: PROFILE.into(),
        ledger: LEDGER.into(),
        provider: provider.clone(),
        authority: AuthorityRequirements {
            mission: MISSION.into(),
            principal: principal(enrollment.uid),
            delegates: vec![],
            issuer: EXECUTOR.into(),
            scope: Digest::from_bytes(PROFILE.as_bytes()),
            policy: catalog.policy.clone(),
            gates: vec![],
            expires_at_ms: decision.expires_at_ms,
        },
        maximum_parallel: 1,
        limits: catalog::limits(),
        created_at_ms: decision.decided_at_ms,
        expires_at_ms: decision.expires_at_ms,
    };
    // This internal schedule binds the existing operator decision and the exact native dispatch.
    // It grants no release or acceptance credit of its own.
    let (pk, pb) = critx_protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/mission/"))
        .ok_or(Error::Invalid)?;
    let profile = put(
        &mut sources,
        pk,
        critx_protocol::Profile::FORMAT,
        pb.to_vec(),
    );
    let dispatch = put(
        &mut sources,
        "dispatch.json",
        critx_state::records::DISPATCH_SCHEMA_ID,
        encoded(&plan)?,
    );
    let raw = |b: &ArtifactBinding| serde_json::json!({"key":b.id,"byte_len":b.bytes,"sha256":&b.digest.as_str()[7..]});
    let mut profile_ref = raw(&profile);
    profile_ref["format"] = critx_protocol::Profile::FORMAT.into();
    let schedule = serde_json::json!({"format":critx_protocol::Plan::FORMAT,"work_id":MISSION,"id":plan.attempt,"revision":1,"objective":"Read back each authorized private destination operation","domain_owner":decision.principal,
            "context":{"profile":profile_ref,"guidelines":raw(&catalog.policy),"rules":[raw(&dispatch)],"catalog":plan.stages.iter().map(|s|&s.definition).collect::<Vec<_>>(),"risk_class":critx_protocol::RiskClass::Severe,"rigor":"scope_limited","release_type":"development","triggers":["private destination write"]},
            "scope":{"subjects":[raw(&input),raw(&config)],"outputs":["local-target-readback"],"in":["already approved native operation"],"out":["release authorization"],"constraints":[],"effects":["private destination write"],"reversibility":"separately authorized rollback"},
            "routes":[{"subject":"delivery","author":decision.principal,"reviewer":decision.principal}],"criteria":[{"id":"AC-1","condition":"The local target matches the requested operation","basis":"owner","subject":"local-target-readback","claim":"Operator inspects returned bytes","checks":[]}],"cells":[{"id":"local","suite":"release-readback@1","units":["target"],"target":catalog.target,"features":[]} ]});
    let schedule = put(
        &mut sources,
        "schedule.json",
        critx_protocol::Plan::FORMAT,
        encoded(&schedule)?,
    );
    Ok((catalog, sources, plan, schedule))
}
impl NativeActivities for State {
    fn context(&self, id: &str) -> critx_duroxide::Result<RunContext> {
        let r = native(self.retained(id))?;
        let (plan, registry, g) = native(self.compile(&r))?;
        let original = r.plan.created_at_ms;
        let cap = |p, t| {
            native(capability(
                &self.trust,
                &g,
                self.enrollment.uid,
                &self.runtime,
                Some(&plan.binding().digest),
                p,
                t,
            ))
        };
        Ok(RunContext {
            admit: cap(Permission::Admit, original)?,
            execute: cap(Permission::Execute, original)?,
            observe: cap(Permission::Observe, native(now())?)?,
            read: cap(Permission::Read, native(now())?)?,
            preferences: r.plan.semantic_preferences,
            plan,
            registry,
            runtime: self.runtime.clone(),
            governance: g,
            gates: Arc::from([]),
            sources: r
                .sources
                .into_iter()
                .map(|(b, v)| (b, Arc::from(v)))
                .collect::<Vec<_>>()
                .into(),
        })
    }
    fn activity(&self, registration: &str) -> Option<Arc<dyn NativeActivity>> {
        (registration == REGISTRATION).then(|| self.activity.clone() as Arc<dyn NativeActivity>)
    }
    fn train(&self) -> Option<&dyn critx_duroxide::round::NativeActivities> {
        Some(&self.train)
    }
    fn now_ms(&self) -> u64 {
        now().unwrap_or(u64::MAX)
    }
}
