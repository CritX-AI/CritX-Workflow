//! Native activities run only after a committed, stable attempt reservation.
//! A lost result leaves that reservation held until a matching observation.
use super::{
    AgentCheckpoint, Boundary, BoundaryRequest, Connection, Digest, EngineeringActivities,
    EngineeringMissionHost, Error, MissionIntent, MissionStatus, MissionStep, Outcome, Result,
    SubmissionHandle, Verdict, WaitKey, WorkerShutdown, decode, digest, encode, enqueue, event,
    intent, params, parse, receipt, state, store_receipt,
};
use crate::engineering::{
    Attempt, Child, DelegateReceipt, Delivery, Job, Observation, ProjectionReceipt, SUMMARY,
    StageReceipt, SummaryNode,
};
use critx_state::durable_sqlite::rusqlite::OptionalExtension;
use duroxide::{ActivityContext, providers::WorkItem};
use std::path::Path;

fn point(db: &Connection, root: &str, position: usize) -> Result<AgentCheckpoint> {
    let s: String = db.query_row(
        "SELECT digest FROM mission_checkpoints WHERE instance=? AND position=?",
        params![root, position],
        |r| r.get(0),
    )?;
    receipt(db, &parse(&s)?)
}
fn checkpoint(db: &Connection, request: &BoundaryRequest, plan: &MissionIntent) -> Result<Digest> {
    let root = &request.handle.instance;
    let position = request.position;
    let mut projection = plan.projection.clone();
    if let Some(previous) = position.checked_sub(1) {
        projection = point(db, root, previous)?.projection;
        if let Some(MissionStep::ContextCompact(c)) = plan.steps.get(previous)
            && request
                .previous
                .as_ref()
                .is_some_and(|o| o.verdict == Verdict::Passed)
        {
            let stored: String = db.query_row(
                "SELECT receipt FROM projections WHERE capture=? AND boundary=?",
                params![plan.capture.as_str(), c.boundary.as_str()],
                |r| r.get(0),
            )?;
            projection = parse(&stored)?;
        }
    }
    let cp = AgentCheckpoint {
        instance: root.clone(),
        mission: request.handle.intent.clone(),
        next: position,
        capture: plan.capture.clone(),
        projection,
        worktree: plan.worktree.clone(),
        previous: request.previous.as_ref().map(|o| o.receipt.clone()),
    };
    let key = store_receipt(db, &encode(&cp)?)?;
    db.execute(
        "INSERT INTO mission_checkpoints VALUES(?,?,?)",
        params![key.as_str(), root, position],
    )?;
    Ok(key)
}
fn decide(db: &Connection, req: &BoundaryRequest) -> Result<Boundary> {
    let h = &req.handle;
    let root = &h.instance;
    let status = state(db, h)?;
    if status.terminal() {
        return Ok(Boundary::Done(status));
    }
    let plan = intent(db, root)?;
    if req.position > plan.steps.len() {
        return Err(Error::Conflict);
    }
    if req.woken {
        let signal: bool = db.query_row(
            "SELECT signalled FROM missions WHERE instance=? AND waiting IS NOT NULL",
            [root],
            |r| r.get(0),
        )?;
        if !signal {
            event(db, root, MissionStatus::Refused, None)?;
            return Ok(Boundary::Done(MissionStatus::Refused));
        }
        db.execute(
            "UPDATE missions SET waiting=NULL,revision=NULL,until_ms=NULL,signalled=0
             WHERE instance=?",
            [root],
        )?;
        return Ok(Boundary::Advance);
    }
    if let Some(previous) = &req.previous
        && previous.verdict != Verdict::Passed
    {
        let outcome = if previous.verdict == Verdict::TestFailed {
            MissionStatus::TestFailed
        } else {
            MissionStatus::Refused
        };
        event(db, root, outcome, Some(&previous.receipt))?;
        return Ok(Boundary::Done(outcome));
    }
    let key = checkpoint(db, req, &plan)?;
    if req.position == plan.steps.len() {
        event(db, root, MissionStatus::Completed, Some(&key))?;
        return Ok(Boundary::Done(MissionStatus::Completed));
    }
    let step = plan.steps.get(req.position).ok_or(Error::Conflict)?;
    if let MissionStep::Wait {
        key: binding,
        revision,
        until_ms,
    } = step
    {
        db.execute(
            "UPDATE missions SET waiting=?,revision=?,until_ms=?,signalled=0
             WHERE instance=?",
            params![binding.as_str(), revision, until_ms, root],
        )?;
        event(db, root, MissionStatus::Parked, Some(&key))?;
        return Ok(Boundary::Wait {
            key: WaitKey::Governance(binding.clone()),
            revision: *revision,
            until_ms: *until_ms,
        });
    }
    let steer: Option<String> =
        db.query_row("SELECT steer FROM missions WHERE instance=?", [root], |r| {
            r.get(0)
        })?;
    db.execute("UPDATE missions SET steer=NULL WHERE instance=?", [root])?;
    event(db, root, MissionStatus::Running, Some(&key))?;
    let jobs = step.jobs()?.iter().map(digest).collect::<Result<_>>()?;
    Ok(Boundary::Run(Child {
        root: root.clone(),
        name: step.name()?.into(),
        position: req.position,
        jobs,
        steering: steer.as_deref().map(parse).transpose()?,
    }))
}

enum Claim {
    Known(Observation),
    Run(Job, Box<Attempt>),
}
fn current(db: &Connection, root: &str) -> Result<MissionStatus> {
    let raw: String = db.query_row("SELECT state FROM missions WHERE instance=?", [root], |r| {
        r.get(0)
    })?;
    decode(raw.as_bytes())
}
fn claim(db: &Connection, ctx: &ActivityContext, d: &Delivery) -> Result<Claim> {
    let root = &d.root;
    if current(db, root)?.terminal() {
        return Err(Error::Denied);
    }
    let result: String = db.query_row(
        "SELECT result FROM mission_boundaries WHERE instance=? AND position=?
         AND woken=0",
        params![root, d.position],
        |r| r.get(0),
    )?;
    let Boundary::Run(child) = decode(result.as_bytes())? else {
        return Err(Error::Conflict);
    };
    if child.instance() != ctx.instance_id()
        || child.name != ctx.orchestration_name()
        || child.jobs.get(d.index) != Some(&d.job)
    {
        return Err(Error::Conflict);
    }
    let plan = intent(db, root)?;
    let job = plan
        .steps
        .get(d.position)
        .ok_or(Error::Conflict)?
        .jobs()?
        .into_iter()
        .nth(d.index)
        .ok_or(Error::Conflict)?;
    let prior = if let Some(prev) = d.index.checked_sub(1) {
        let s: String = db.query_row(
            "SELECT receipt FROM mission_effects WHERE instance=? AND position=?
             AND job=? AND verdict=?",
            params![
                root,
                d.position,
                prev,
                serde_json::to_string(&Verdict::Passed)?
            ],
            |r| r.get(0),
        )?;
        Some(parse(&s)?)
    } else {
        None
    };
    if d.prior != prior || digest(&job)? != d.job {
        return Err(Error::Conflict);
    }
    let fence = digest(&(root, d.position, d.index, &d.job))?;
    let inserted = db.execute(
        "INSERT INTO mission_effects(instance,position,job,fence,owner)
         VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING",
        params![root, d.position, d.index, fence.as_str(), ctx.instance_id()],
    )?;
    if inserted == 0 {
        let stored: Option<(String, String)> = db
            .query_row(
                "SELECT receipt,verdict FROM mission_effects WHERE fence=?
                 AND receipt IS NOT NULL",
                [fence.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((key, v)) = stored {
            return Ok(Claim::Known(Observation::Settled(Outcome {
                receipt: parse(&key)?,
                verdict: decode(v.as_bytes())?,
            })));
        }
        event(db, root, MissionStatus::HeldUnknown, Some(&fence))?;
        return Ok(Claim::Known(Observation::Held(fence)));
    }
    let cp = point(db, root, d.position)?;
    let attempt = Attempt {
        stage_key: match &job {
            Job::Stage { key, .. } => Some(key.clone()),
            _ => None,
        },
        campaign: digest(&(root, d.position, &child.jobs))?,
        fence,
        job: d.job.clone(),
        worktree: cp.worktree,
        capture: cp.capture,
        projection: cp.projection,
        steering: child.steering,
        correlation: d.correlation.clone(),
        started_ms: d.started_ms,
    };
    Ok(Claim::Run(job, Box::new(attempt)))
}
fn settle(
    db: &Connection,
    root: &str,
    fence: &Digest,
    verdict: Verdict,
    bytes: &[u8],
) -> Result<Outcome> {
    let key = store_receipt(db, bytes)?;
    if db.execute(
        "UPDATE mission_effects SET receipt=?,verdict=? WHERE instance=? AND fence=?
         AND receipt IS NULL",
        params![
            key.as_str(),
            serde_json::to_string(&verdict)?,
            root,
            fence.as_str()
        ],
    )? != 1
    {
        return Err(Error::Conflict);
    }
    let status = current(db, root)?;
    if status == MissionStatus::Cancelled {
        event(db, root, status, Some(&key))?;
    } else if !status.terminal() {
        // An observation can release an effect after a transport failure.
        // A failed root has no live continuation to wake.
        let failed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM executions WHERE instance=? AND status='Failed')",
            [root],
            |r| r.get(0),
        )?;
        let next = if failed {
            MissionStatus::Refused
        } else {
            MissionStatus::Running
        };
        event(db, root, next, Some(&key))?;
    }
    Ok(Outcome {
        verdict,
        receipt: key,
    })
}
fn checked_stage(
    job: &Job,
    campaign: &Digest,
    fence: &Digest,
    result: &StageReceipt,
) -> Result<(Verdict, Vec<u8>)> {
    if result.stage != digest(job)?
        || result.fence != *fence
        || result.campaign != *campaign
        || result.artifacts.len() > 32
    {
        return Err(Error::Conflict);
    }
    if let Job::Stage { key, stage } = job {
        let id = stage.runner_attempt(campaign, key)?;
        if result.source != stage.source
            || result.attempt_sha256 != id.digest().map_err(|_e| Error::Conflict)?
        {
            return Err(Error::Conflict);
        }
    }
    if result.verdict == Verdict::Passed {
        let [run, examination] = result.artifacts.as_slice() else {
            return Err(Error::Conflict);
        };
        if run.bytes == 0 || examination.bytes == 0 || run.sha256 == examination.sha256 {
            return Err(Error::Conflict);
        }
    }
    Ok((result.verdict, encode(result)?))
}
impl EngineeringMissionHost {
    pub(super) fn boundary(&self, instance: &str, raw: &str) -> Result<String> {
        let req: BoundaryRequest = decode(raw.as_bytes())?;
        if req.handle.instance != instance {
            return Err(Error::Conflict);
        }
        let binding = Digest::from_bytes(raw.as_bytes());
        self.store.write(|db| {
            let previous: Option<(String, String)> = db
                .query_row(
                    "SELECT input,result FROM mission_boundaries WHERE instance=? AND position=?
                     AND woken=?",
                    params![instance, req.position, req.woken],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((stored, result)) = previous {
                if stored != binding.as_str() {
                    return Err(Error::Conflict);
                }
                return Ok(result);
            }
            let result = serde_json::to_string(&decide(db, &req)?)?;
            db.execute(
                "INSERT INTO mission_boundaries VALUES(?,?,?,?,?)",
                params![instance, req.position, req.woken, binding.as_str(), result],
            )?;
            Ok(result)
        })
    }
    async fn cancelled(&self, root: &str) -> Result<()> {
        let mut changes = self.store.changes.subscribe();
        loop {
            if self.store.read_db(|db| current(db, root))? == MissionStatus::Cancelled {
                return Ok(());
            }
            changes.changed().await.map_err(|_e| Error::Storage)?;
        }
    }
    pub(super) async fn deliver(
        &self,
        ctx: &ActivityContext,
        raw: &str,
        native: &dyn EngineeringActivities,
        stop: &WorkerShutdown,
    ) -> Result<String> {
        let d: Delivery = decode(raw.as_bytes())?;
        let (job, attempt) = match self.store.write(|db| claim(db, ctx, &d))? {
            Claim::Known(observed) => return Ok(serde_json::to_string(&observed)?),
            Claim::Run(job, attempt) => (job, attempt),
        };
        let result = tokio::select! {
            biased;
            ()=stop.cancelled()=>Err(Error::Unknown),
            ()=ctx.cancelled()=>Err(Error::Unknown),
            _=self.cancelled(&d.root)=>Err(Error::Unknown),
            result=self.perform(native,&attempt,job,d.prior.as_ref())=>result,
        };
        let observation = self.store.write(|db| {
            let fence = &attempt.fence;
            let (verdict, body) = match result {
                Ok(data) => data,
                Err(Error::Unknown | Error::Storage) => {
                    if !current(db, &d.root)?.terminal() {
                        event(db, &d.root, MissionStatus::HeldUnknown, Some(fence))?;
                    }
                    return Ok(Observation::Held(fence.clone()));
                }
                Err(Error::Invalid(reason)) => (
                    Verdict::Refused,
                    encode(&(fence, Verdict::Refused, reason))?,
                ),
                Err(_refusal) => (Verdict::Refused, encode(&(fence, Verdict::Refused))?),
            };
            let outcome = settle(db, &d.root, fence, verdict, &body)?;
            db.execute("DELETE FROM worktree_holds WHERE fence=?", [fence.as_str()])?;
            Ok(Observation::Settled(outcome))
        })?;
        Ok(serde_json::to_string(&observation)?)
    }
    async fn perform(
        &self,
        native: &dyn EngineeringActivities,
        a: &Attempt,
        job: Job,
        prior: Option<&Digest>,
    ) -> Result<(Verdict, Vec<u8>)> {
        let body = match job {
            Job::Stage { ref stage, .. } => {
                let observation = native.execute_once(a, stage).await?;
                return checked_stage(&job, &a.campaign, &a.fence, &observation);
            }
            Job::Delegate(task) => return self.delegate(native, a, &task).await,
            Job::VerifyArchive => {
                let chunks = native.manifest(&a.capture).await?;
                if chunks.is_empty() || chunks.len() > 1024 {
                    return Err(Error::Capacity("archive chunk count"));
                }
                for key in &chunks {
                    let bytes = native.chunk(key).await?;
                    if bytes.is_empty()
                        || bytes.len() > 256 * 1024
                        || Digest::from_bytes(&bytes) != *key
                    {
                        return Err(Error::Conflict);
                    }
                }
                encode(&(&a.capture, digest(&chunks)?))?
            }
            Job::Project(boundary) => {
                let lookup = |db: &Connection| -> Result<Option<ProjectionReceipt>> {
                    let s: Option<String> = db
                        .query_row(
                            "SELECT receipt FROM projections WHERE capture=? AND boundary=?",
                            params![a.capture.as_str(), boundary.as_str()],
                            |r| r.get(0),
                        )
                        .optional()?;
                    s.map(|key| receipt(db, &parse(&key)?)).transpose()
                };
                if let Some(p) = self.store.read_db(lookup)? {
                    encode(&p)?
                } else {
                    let projection = native.project(a, &boundary).await?;
                    let p = ProjectionReceipt {
                        capture: a.capture.clone(),
                        boundary: boundary.clone(),
                        projection,
                    };
                    self.store.write(|db| {
                        if let Some(existing) = lookup(db)? {
                            return encode(&existing);
                        }
                        let bytes = encode(&p)?;
                        let key = store_receipt(db, &bytes)?;
                        db.execute(
                            "INSERT INTO projections VALUES(?,?,?)",
                            params![a.capture.as_str(), boundary.as_str(), key.as_str()],
                        )?;
                        Ok(bytes)
                    })?
                }
            }
            Job::Summarize(tier) => {
                let source = prior.ok_or(Error::Conflict)?;
                let summary = native.summarize(a, tier, source).await?;
                encode(&SummaryNode {
                    format: SUMMARY.into(),
                    capture: a.capture.clone(),
                    tier,
                    source: source.clone(),
                    summary,
                })?
            }
        };
        Ok((Verdict::Passed, body))
    }
    /// Reconcile a single attempt without scheduling another invocation.
    /// # Errors
    /// Refuses a stale fence, incompatible receipt or missing history.
    pub fn reconcile_attempt(
        &self,
        h: &SubmissionHandle,
        fence: &Digest,
        result: &StageReceipt,
    ) -> Result<()> {
        self.resolve(h, fence, |_db, job, campaign| {
            if matches!(job, Job::Delegate(_))
                || (!matches!(job, Job::Stage { .. }) && result.verdict != Verdict::Refused)
            {
                return Err(Error::Denied);
            }
            checked_stage(job, campaign, fence, result)
        })
    }
    /// Release a worktree only after the recorded process group has exited
    /// and a native observation settles its original fence.
    /// # Errors
    /// Refuses live descendants, absent incarnation evidence or a stale fence.
    pub fn reconcile_delegate(&self, h: &SubmissionHandle, result: &DelegateReceipt) -> Result<()> {
        self.resolve(h, &result.fence, |db, job, _campaign| {
            if !matches!(job, Job::Delegate(_)) {
                return Err(Error::Denied);
            }
            confirm_stopped(db, &result.fence)?;
            db.execute(
                "DELETE FROM worktree_holds WHERE fence=?",
                [result.fence.as_str()],
            )?;
            Ok((
                if result.finished {
                    Verdict::Passed
                } else {
                    Verdict::Refused
                },
                encode(result)?,
            ))
        })
    }
    fn resolve(
        &self,
        h: &SubmissionHandle,
        fence: &Digest,
        observe: impl FnOnce(&Connection, &Job, &Digest) -> Result<(Verdict, Vec<u8>)>,
    ) -> Result<()> {
        self.store.write(|db| {
            let status = state(db, h)?;
            if !matches!(
                status,
                MissionStatus::HeldUnknown | MissionStatus::Cancelled
            ) {
                return Err(Error::Conflict);
            }
            let (owner, pos, index): (String, usize, usize) = db.query_row(
                "SELECT owner,position,job FROM mission_effects
                     WHERE instance=? AND fence=? AND receipt IS NULL",
                params![h.instance, fence.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let jobs = intent(db, &h.instance)?
                .steps
                .get(pos)
                .ok_or(Error::Conflict)?
                .jobs()?;
            let job = jobs.get(index).ok_or(Error::Conflict)?;
            let keys = jobs.iter().map(digest).collect::<Result<Vec<_>>>()?;
            let campaign = digest(&(&h.instance, pos, &keys))?;
            if digest(&(&h.instance, pos, index, digest(job)?))? != *fence {
                return Err(Error::Conflict);
            }
            let (verdict, body) = observe(db, job, &campaign)?;
            let outcome = settle(db, &h.instance, fence, verdict, &body)?;
            if !current(db, &h.instance)?.terminal() {
                enqueue(
                    db,
                    &WorkItem::QueueMessage {
                        instance: owner,
                        name: fence.as_str().into(),
                        data: serde_json::to_string(&outcome)?,
                    },
                    None,
                )?;
            }
            Ok(())
        })
    }
    /// Read a compact receipt from the enrolled history.
    /// # Errors
    /// Refuses an unrelated handle, missing receipt or changed bytes.
    pub fn receipt(&self, h: &SubmissionHandle, key: &Digest) -> Result<Vec<u8>> {
        self.store.read_db(|db| {
            state(db, h)?;
            let body: Vec<u8> = db.query_row(
                "SELECT body FROM mission_receipts WHERE digest=?1 AND length(body)<=65536
                     AND EXISTS(SELECT 1 FROM mission_events WHERE instance=?2 AND receipt=?1)",
                params![key.as_str(), h.instance],
                |r| r.get(0),
            )?;
            if Digest::from_bytes(&body) != *key {
                return Err(Error::Conflict);
            }
            Ok(body)
        })
    }
}
/// Identify a linked worktree by the canonical directory and its Git
/// administrative directory. Paths and commands come from the native host.
/// # Errors
/// Rejects a primary checkout, missing backlink or unresolvable paths.
pub fn worktree_id(path: &Path) -> Result<Digest> {
    let tree = path.canonicalize().map_err(|_e| Error::Denied)?;
    let link = tree.join(".git");
    let read_link = |p: &Path| -> Result<String> {
        let meta = std::fs::symlink_metadata(p).map_err(|_e| Error::Denied)?;
        if !meta.is_file() || meta.len() > 4096 {
            return Err(Error::Denied);
        }
        std::fs::read_to_string(p).map_err(|_e| Error::Denied)
    };
    let git = read_link(&link)?;
    let admin = tree
        .join(
            git.trim_end()
                .strip_prefix("gitdir: ")
                .ok_or(Error::Denied)?,
        )
        .canonicalize()
        .map_err(|_e| Error::Denied)?;
    let back = read_link(&admin.join("gitdir"))?;
    if admin.parent().and_then(Path::file_name) != Some("worktrees".as_ref())
        || admin
            .join(back.trim_end())
            .canonicalize()
            .map_err(|_e| Error::Denied)?
            != link
    {
        return Err(Error::Denied);
    }
    digest(&("linked-worktree", &tree, &admin))
}
#[cfg(target_os = "linux")]
fn incarnation(pid: i32) -> Result<String> {
    use std::io::Read;
    let read = |file: &str, limit: u64| -> Result<String> {
        let mut value = String::new();
        std::fs::File::open(file)
            .and_then(|f| f.take(limit + 1).read_to_string(&mut value))
            .map_err(|_e| Error::Unknown)?;
        if value.trim().is_empty() || value.len() as u64 > limit {
            return Err(Error::Unknown);
        }
        Ok(value)
    };
    let boot = read("/proc/sys/kernel/random/boot_id", 128)?;
    let process = read(&format!("/proc/{pid}/stat"), 8192)?;
    let start = process
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|start| start.parse::<u64>().ok())
        .ok_or(Error::Unknown)?;
    Ok(format!("{}-{pid}-{start}", boot.trim()))
}
#[cfg(target_os = "linux")]
fn confirm_stopped(db: &Connection, fence: &Digest) -> Result<()> {
    use critx_state::durable_sqlite::rustix::{
        io::Errno,
        process::{Pid, test_kill_process_group},
    };
    let (pid, original): (i32, String) = db.query_row(
        "SELECT pid,incarnation FROM worktree_holds WHERE fence=?",
        [fence.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if pid <= 1
        || incarnation(pid).is_ok_and(|s| s == original)
        || test_kill_process_group(Pid::from_raw(pid).ok_or(Error::Conflict)?) != Err(Errno::SRCH)
    {
        return Err(Error::Unknown);
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn confirm_stopped(_db: &Connection, _fence: &Digest) -> Result<()> {
    Err(Error::Denied)
}
impl EngineeringMissionHost {
    #[cfg(target_os = "linux")]
    async fn delegate(
        &self,
        native: &dyn EngineeringActivities,
        a: &Attempt,
        task: &crate::engineering::DelegateAttempt,
    ) -> Result<(Verdict, Vec<u8>)> {
        let (tree, mut command) = native.delegate(a, task)?;
        if worktree_id(&tree)? != a.worktree
            || !Path::new(command.as_std().get_program()).is_absolute()
        {
            return Err(Error::Denied);
        }
        command.current_dir(&tree);
        self.store.write(|db| {
            db.execute(
                "INSERT INTO worktree_holds(worktree,fence) VALUES(?,?)",
                params![a.worktree.as_str(), a.fence.as_str()],
            )?;
            Ok(())
        })?;
        let guard = crate::ChildGroupGuard::spawn(&mut command).map_err(|_e| Error::Denied)?;
        let pid = guard.pid();
        let anchor = incarnation(pid)?;
        self.store
            .write(|db| {
                if db.execute(
                    "UPDATE worktree_holds SET pid=?,incarnation=? WHERE fence=?",
                    params![pid, anchor, a.fence.as_str()],
                )? != 1
                {
                    return Err(Error::Unknown);
                }
                Ok(())
            })
            .map_err(|_e| Error::Unknown)?;
        let status = guard
            .wait(std::time::Duration::from_millis(task.timeout_ms))
            .await?;
        self.store
            .read_db(|db| confirm_stopped(db, &a.fence))
            .map_err(|_e| Error::Unknown)?;
        let result = if status.success() {
            Verdict::Passed
        } else {
            Verdict::Refused
        };
        Ok((
            result,
            encode(&("delegate-attempt/1", &a.fence, anchor, status.code()))?,
        ))
    }
    #[cfg(not(target_os = "linux"))]
    async fn delegate(
        &self,
        _native: &dyn EngineeringActivities,
        _a: &Attempt,
        _task: &crate::engineering::DelegateAttempt,
    ) -> Result<(Verdict, Vec<u8>)> {
        Err(Error::Denied)
    }
}
