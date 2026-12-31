//! Workstation mission coordination. Submission, observation and reconciliation
//! are separate paths. Every cursor and wake is committed with its predicate.
use crate::{
    Error, Result, SqliteProvider, SqliteWorker, WaitKey, WorkerShutdown,
    engineering::{
        self, AgentCheckpoint, Child, EngineeringActivities, MissionIntent, MissionStep, Outcome,
        Verdict, decode, digest, encode, id, read, wire,
    },
    runtime::{self, park},
    sqlite_provider::{enqueue, now_ms},
};
use critx_state::durable_sqlite::rusqlite::{Connection, OptionalExtension, params};
use critx_wire::Digest;
use duroxide::{
    OrchestrationContext, OrchestrationRegistry, providers::WorkItem,
    runtime::registry::ActivityRegistry,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[path = "mission_activity.rs"]
mod activity;
#[cfg(all(test, unix))]
#[path = "mission_tests.rs"]
mod tests;

pub const MISSION: &str = "critx.duroxide.mission/1";
const BOUNDARY: &str = "critx.duroxide.boundary/1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubmissionHandle {
    pub request_id: String,
    pub intent: Digest,
    pub instance: String,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MissionStatus {
    HeldUnknown,
    Queued,
    Running,
    Parked,
    Completed,
    TestFailed,
    Refused,
    Cancelled,
}
impl MissionStatus {
    #[must_use]
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::TestFailed | Self::Refused | Self::Cancelled
        )
    }
}
#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MissionCursor(pub u64);
#[derive(Debug, Serialize)]
pub struct MissionDelta {
    pub cursor: MissionCursor,
    pub status: MissionStatus,
    pub receipt: Option<Digest>,
}
#[derive(Clone, Debug)]
pub struct EngineeringMissionHost {
    store: Arc<SqliteProvider>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundaryRequest {
    handle: SubmissionHandle,
    position: usize,
    previous: Option<Outcome>,
    woken: bool,
}
#[derive(Debug, Serialize, Deserialize)]
enum Boundary {
    Run(Child),
    Wait {
        key: WaitKey,
        revision: u64,
        until_ms: Option<u64>,
    },
    Advance,
    Done(MissionStatus),
}
fn event(
    db: &Connection,
    root: &str,
    state: MissionStatus,
    receipt: Option<&Digest>,
) -> Result<()> {
    let status = serde_json::to_string(&state)?;
    if db.execute(
        "UPDATE missions SET state=? WHERE instance=?",
        params![status, root],
    )? != 1
    {
        return Err(Error::Conflict);
    }
    db.execute(
        "INSERT INTO mission_events(instance,state,receipt) VALUES(?,?,?)",
        params![root, status, receipt.map(Digest::as_str)],
    )?;
    Ok(())
}
fn store_receipt(db: &Connection, data: &[u8]) -> Result<Digest> {
    if data.len() > 64 * 1024 {
        return Err(Error::Capacity("engineering receipt exceeds 64 KiB"));
    }
    let key = Digest::from_bytes(data);
    db.execute(
        "INSERT INTO mission_receipts VALUES(?,?) ON CONFLICT DO NOTHING",
        params![key.as_str(), data],
    )?;
    Ok(key)
}
fn receipt<T: serde::de::DeserializeOwned>(db: &Connection, key: &Digest) -> Result<T> {
    let bytes: Vec<u8> = db.query_row(
        "SELECT body FROM mission_receipts WHERE digest=? AND length(body)<=65536",
        [key.as_str()],
        |r| r.get(0),
    )?;
    if Digest::from_bytes(&bytes) != *key {
        return Err(Error::Conflict);
    }
    decode(&bytes)
}
fn parse(s: &str) -> Result<Digest> {
    Digest::parse(s).map_err(|_e| Error::Conflict)
}
fn state(db: &Connection, h: &SubmissionHandle) -> Result<MissionStatus> {
    let raw: String = db.query_row(
        "SELECT state FROM missions WHERE instance=? AND request=? AND binding=?",
        params![h.instance, h.request_id, h.intent.as_str()],
        |r| r.get(0),
    )?;
    decode(raw.as_bytes())
}
// A failed child propagates to its parent through Duroxide. When the root
// fails, publish its last observation in the same commit as the failed turn.
// Otherwise a read-only waiter could wait forever for a boundary that cannot run.
pub(crate) fn execution_failed(db: &Connection, root: &str) -> Result<()> {
    let status: Option<String> = db
        .query_row("SELECT state FROM missions WHERE instance=?", [root], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(status) = status else { return Ok(()) };
    if decode::<MissionStatus>(status.as_bytes())?.terminal() {
        return Ok(());
    }
    let fence = unresolved(db, root)?;
    let status = if fence.is_some() {
        MissionStatus::HeldUnknown
    } else {
        MissionStatus::Refused
    };
    event(db, root, status, fence.as_ref())
}
fn unresolved(db: &Connection, root: &str) -> Result<Option<Digest>> {
    let fence: Option<String> = db
        .query_row(
            "SELECT fence FROM mission_effects WHERE instance=? AND receipt IS NULL",
            [root],
            |r| r.get(0),
        )
        .optional()?;
    fence.as_deref().map(parse).transpose()
}
fn intent(db: &Connection, root: &str) -> Result<MissionIntent> {
    let (bytes, key): (Vec<u8>, String) = db.query_row(
        "SELECT intent,binding FROM missions WHERE instance=?
             AND length(intent)<=262144",
        [root],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if Digest::from_bytes(&bytes).as_str() != key {
        return Err(Error::Conflict);
    }
    decode(&bytes)
}
fn start(db: &Connection, h: &SubmissionHandle) -> Result<()> {
    if db.execute(
        "UPDATE missions SET queued=1 WHERE instance=? AND queued=0",
        [&h.instance],
    )? != 1
    {
        return Err(Error::Conflict);
    }
    enqueue(
        db,
        &WorkItem::StartOrchestration {
            instance: h.instance.clone(),
            orchestration: MISSION.into(),
            input: serde_json::to_string(h)?,
            version: None,
            parent_instance: None,
            parent_id: None,
            parent_execution_id: None,
            execution_id: 1,
        },
        None,
    )?;
    event(db, &h.instance, MissionStatus::Queued, None)
}
// Include the new row in the same immediate transaction. Keep a conservative
// full reservation until the mission terminates. Replays consume no new rows.
fn capacity(db: &Connection) -> Result<()> {
    use crate::budget::{Reservation, check_capacity};
    let (bytes, rows) = db.query_row(
        "SELECT coalesce(sum(n),0),count(*) FROM (
            SELECT length(request)+length(instance)+length(binding)+length(intent)+length(state)
                +coalesce(length(steer),0)+coalesce(length(waiting),0)+32 AS n FROM missions
            UNION ALL SELECT length(digest)+length(body) FROM mission_receipts
            UNION ALL SELECT length(instance)+length(input)+length(result)+16 FROM mission_boundaries
            UNION ALL SELECT length(instance)+length(state)+coalesce(length(receipt),0)+8 FROM mission_events
        )", [], |r| Ok((r.get(0)?,r.get(1)?)))?;
    let mut total = Reservation::default();
    check_capacity(bytes, rows, 0, 0, &total)?;
    let mut query = db.prepare("SELECT instance,state FROM missions")?;
    let mut entries = query.query([])?;
    while let Some(row) = entries.next()? {
        let instance: String = row.get(0)?;
        let status: MissionStatus = decode(row.get::<_, String>(1)?.as_bytes())?;
        let extra = if !status.terminal() {
            intent(db, &instance)?.validate()?
        } else if status == MissionStatus::Cancelled && unresolved(db, &instance)?.is_some() {
            Reservation {
                bytes: 65536 + 512,
                receipts: 2,
                ..Default::default()
            }
        } else {
            continue;
        };
        total.bytes = total
            .bytes
            .checked_add(extra.bytes)
            .ok_or(Error::Capacity("mission bytes"))?;
        total.receipts = total
            .receipts
            .checked_add(extra.receipts)
            .ok_or(Error::Capacity("mission rows"))?;
        check_capacity(bytes, rows, 0, 0, &total)?;
    }
    Ok(())
}

impl EngineeringMissionHost {
    #[must_use]
    pub fn new(store: Arc<SqliteProvider>) -> Self {
        Self { store }
    }
    /// # Errors
    /// Refuses a changed intent under the same request ID, malformed campaigns
    /// or an unverified checkpoint. Redelivery only returns the original handle.
    pub fn submit(&self, request: &str, plan: &MissionIntent) -> Result<SubmissionHandle> {
        if plan.parent_checkpoint.is_some() {
            return Err(Error::Invalid("use branch at a recorded checkpoint"));
        }
        self.submit_inner(request, plan)
    }
    fn reserve(&self, request: &str, plan: &MissionIntent) -> Result<(SubmissionHandle, bool)> {
        id(request)?;
        plan.validate()?;
        let body = encode(plan)?;
        let h = SubmissionHandle {
            request_id: request.into(),
            intent: Digest::from_bytes(&body),
            instance: format!(
                "mission-{}",
                Digest::from_bytes(request.as_bytes()).as_str()
            ),
        };
        self.store.write(|db| {
            let created = db.execute(
                "INSERT INTO missions(request,instance,binding,intent,state)
                 VALUES(?,?,?,?,'') ON CONFLICT(request) DO NOTHING",
                params![request, h.instance, h.intent.as_str(), body],
            )? == 1;
            if created {
                let fresh = db.execute(
                    "INSERT INTO mission_worktrees VALUES(?,?) ON CONFLICT DO NOTHING",
                    params![plan.worktree.as_str(), h.instance],
                )? == 1;
                if plan.parent_checkpoint.is_some() && !fresh {
                    return Err(Error::Conflict);
                }
                event(db, &h.instance, MissionStatus::HeldUnknown, None)?;
                capacity(db)?;
            } else {
                state(db, &h)?;
                if encode(&intent(db, &h.instance)?)? != body {
                    return Err(Error::Conflict);
                }
            }
            Ok((h, created))
        })
    }
    fn submit_inner(&self, request: &str, plan: &MissionIntent) -> Result<SubmissionHandle> {
        let (h, new) = self.reserve(request, plan)?;
        if new {
            self.store.write(|db| {
                // A concurrent reconcile may already have committed this start.
                if state(db, &h)? == MissionStatus::HeldUnknown {
                    start(db, &h)?;
                }
                Ok(())
            })?;
        }
        Ok(h)
    }
    /// Reopen the original submission by its idempotency key.
    /// # Errors
    /// Refuses an absent request or a binding that disagrees with the intent.
    pub fn handle(&self, request: &str) -> Result<SubmissionHandle> {
        id(request)?;
        self.store.read_db(|db| {
            let instance: String = db.query_row(
                "SELECT instance FROM missions WHERE request=?",
                [request],
                |r| r.get(0),
            )?;
            let handle = SubmissionHandle {
                request_id: request.to_owned(),
                intent: digest(&intent(db, &instance)?)?,
                instance,
            };
            state(db, &handle)?;
            Ok(handle)
        })
    }
    /// # Errors
    /// Refuses an unrelated handle or unreadable local state.
    pub fn status(&self, h: &SubmissionHandle) -> Result<MissionStatus> {
        self.store.read_db(|db| state(db, h))
    }
    /// Wait for a terminal result or an uncertain attempt using post-commit notifications.
    /// # Errors
    /// Refuses an unrelated handle or unavailable history.
    pub async fn wait(&self, h: &SubmissionHandle) -> Result<MissionStatus> {
        let mut changes = self.store.changes.subscribe();
        loop {
            let value = self.status(h)?;
            if value.terminal() || value == MissionStatus::HeldUnknown {
                return Ok(value);
            }
            changes.changed().await.map_err(|_e| Error::Storage)?;
        }
    }
    /// Read up to 128 committed changes strictly after the cursor.
    /// # Errors
    /// Refuses a mismatched handle or malformed receipt.
    pub fn watch(&self, h: &SubmissionHandle, after: MissionCursor) -> Result<Vec<MissionDelta>> {
        self.store.read_db(|db| {
            state(db, h)?;
            let mut q = db.prepare(
                "SELECT cursor,state,receipt FROM mission_events WHERE instance=?
                 AND cursor>? ORDER BY cursor LIMIT 128",
            )?;
            let mut rows = q.query(params![h.instance, after.0])?;
            let mut changes = Vec::new();
            while let Some(row) = rows.next()? {
                changes.push(MissionDelta {
                    cursor: MissionCursor(row.get(0)?),
                    status: decode(row.get::<_, String>(1)?.as_bytes())?,
                    receipt: row
                        .get::<_, Option<String>>(2)?
                        .as_deref()
                        .map(parse)
                        .transpose()?,
                });
            }
            Ok(changes)
        })
    }
    /// Only an unclaimed reservation can commit its first start. The queued bit
    /// shares that transaction, so missing execution history never permits a resend.
    /// # Errors
    /// Refuses a mismatched handle, lost intent or ambiguous queued state.
    pub fn reconcile(&self, h: &SubmissionHandle) -> Result<MissionStatus> {
        self.store.write(|db| {
            if state(db, h)? == MissionStatus::HeldUnknown
                && !db.query_row(
                    "SELECT queued FROM missions WHERE instance=?",
                    [&h.instance],
                    |r| r.get::<_, bool>(0),
                )?
            {
                intent(db, &h.instance)?.validate()?;
                let exists: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM instances WHERE id=?1) OR EXISTS(SELECT 1
                     FROM queue WHERE instance=?1)",
                    [&h.instance],
                    |r| r.get(0),
                )?;
                if !exists {
                    start(db, h)?;
                }
            }
            state(db, h)
        })
    }
    /// Latch steering data for the next safe step boundary.
    /// # Errors
    /// Refuses terminal work and a second unconsumed direction.
    pub fn steer(&self, h: &SubmissionHandle, direction: &Digest) -> Result<()> {
        self.store.write(|db| {
            let current = state(db, h)?;
            if current.terminal()
                || db.execute(
                    "UPDATE missions SET steer=? WHERE instance=? AND steer IS NULL",
                    params![direction.as_str(), h.instance],
                )? != 1
            {
                return Err(Error::Conflict);
            }
            event(db, &h.instance, current, Some(direction))
        })
    }
    /// Notify the exact parked predicate after the native host observes its decision.
    /// # Errors
    /// Rejects a stale binding, duplicate wake, expired deadline or wrong revision.
    pub fn wake(&self, h: &SubmissionHandle, key: &Digest, revision: u64) -> Result<()> {
        self.store.write(|db| {
            if state(db, h)? != MissionStatus::Parked
                || db.execute(
                    "UPDATE missions SET signalled=1 WHERE instance=? AND waiting=?
                     AND revision=? AND signalled=0 AND (until_ms IS NULL OR until_ms>?)",
                    params![h.instance, key.as_str(), revision, now_ms()?],
                )? != 1
            {
                return Err(Error::Conflict);
            }
            enqueue(
                db,
                &WorkItem::QueueMessage {
                    instance: h.instance.clone(),
                    name: WaitKey::Governance(key.clone()).queue(revision),
                    data: String::new(),
                },
                None,
            )?;
            event(db, &h.instance, MissionStatus::Running, Some(key))
        })
    }
    /// # Errors
    /// Refuses a mismatched handle. Children are enqueued before their parent.
    pub fn cancel(&self, h: &SubmissionHandle) -> Result<()> {
        self.store.write(|db| {
            if state(db, h)?.terminal() {
                return Ok(());
            }
            if !db.query_row(
                "SELECT queued FROM missions WHERE instance=?",
                [&h.instance],
                |r| r.get::<_, bool>(0),
            )? {
                return event(db, &h.instance, MissionStatus::Cancelled, None);
            }
            let mut q = db.prepare(
                "WITH RECURSIVE tree(id,depth) AS (SELECT ?1,0 UNION ALL
                 SELECT i.id,t.depth+1 FROM instances i JOIN tree t ON t.id=i.parent
                 WHERE depth<64)
                 SELECT id FROM tree ORDER BY depth DESC,id LIMIT 1025",
            )?;
            let mut rows = q.query([&h.instance])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                count += 1;
                if count > 1024 {
                    return Err(Error::Capacity("mission child count"));
                }
                let instance: String = row.get(0)?;
                enqueue(
                    db,
                    &WorkItem::CancelInstance {
                        instance,
                        reason: "mission cancelled".into(),
                    },
                    None,
                )?;
            }
            let fence = unresolved(db, &h.instance)?;
            event(db, &h.instance, MissionStatus::Cancelled, fence.as_ref())
        })
    }
    /// # Errors
    /// Refuses a checkpoint from a different mission or missing original bytes.
    pub fn checkpoint(&self, h: &SubmissionHandle, key: &Digest) -> Result<AgentCheckpoint> {
        self.store.read_db(|db| {
            state(db, h)?;
            db.query_row(
                "SELECT 1 FROM mission_checkpoints WHERE digest=? AND instance=?",
                params![key.as_str(), h.instance],
                |_| Ok(()),
            )?;
            receipt(db, key)
        })
    }
    /// Branch the remaining steps into a newly selected linked worktree.
    /// # Errors
    /// Refuses a reused worktree, missing checkpoint or empty continuation.
    pub fn branch(
        &self,
        h: &SubmissionHandle,
        key: &Digest,
        request: &str,
        tree: &std::path::Path,
    ) -> Result<SubmissionHandle> {
        let point = self.checkpoint(h, key)?;
        let worktree = worktree_id(tree)?;
        if point.worktree == worktree || point.mission != h.intent {
            return Err(Error::Conflict);
        }
        let plan = self.store.read_db(|db| intent(db, &h.instance))?;
        let remaining = plan
            .steps
            .get(point.next..)
            .ok_or(Error::Conflict)?
            .to_vec();
        self.submit_inner(
            request,
            &MissionIntent {
                steps: remaining,
                worktree,
                capture: point.capture,
                projection: point.projection,
                parent_checkpoint: Some(key.clone()),
            },
        )
    }
    /// # Errors
    /// Refuses invalid concurrency or a second local dispatcher.
    pub async fn worker(
        &self,
        native: Arc<dyn EngineeringActivities>,
        workers: u16,
    ) -> Result<SqliteWorker> {
        let stop = WorkerShutdown::new(&self.store);
        let frontier = Arc::clone(&native);
        let delivery = Arc::clone(&native);
        let host = self.clone();
        let boundary = self.clone();
        let token = stop.clone();
        let activities = ActivityRegistry::builder()
            .register(BOUNDARY, move |ctx, input| {
                let host = boundary.clone();
                async move {
                    host.boundary(ctx.instance_id(), &input)
                        .map_err(|e| e.to_string())
                }
            })
            .register(engineering::EXECUTE, move |ctx, input| {
                let host = host.clone();
                let native = Arc::clone(&native);
                let token = token.clone();
                async move {
                    host.deliver(&ctx, &input, native.as_ref(), &token)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .register(runtime::FRONTIER, move |ctx, input| {
                let native = Arc::clone(&frontier);
                async move {
                    let train = native.train().ok_or_else(|| Error::Denied.to_string())?;
                    runtime::train_frontier(train, &ctx, &input, now_ms)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .register(runtime::STEP, move |ctx, input| {
                let native = Arc::clone(&delivery);
                async move {
                    let train = native.train().ok_or_else(|| Error::Denied.to_string())?;
                    runtime::train_step(train, &ctx, &input)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .build();
        SqliteWorker::start(
            Arc::clone(&self.store),
            stop,
            activities,
            registry(),
            workers,
        )
        .await
    }
}
pub use activity::worktree_id;
pub(crate) fn registry() -> OrchestrationRegistry {
    OrchestrationRegistry::builder()
        .register(MISSION, mission)
        .register(engineering::VERIFY, engineering::child)
        .register(engineering::DELEGATE, engineering::child)
        .register(engineering::COMPACT, engineering::child)
        .register(runtime::ORCHESTRATION, runtime::run_plan)
        .build()
}
async fn mission(ctx: OrchestrationContext, input: String) -> Result<String, String> {
    let handle: SubmissionHandle = read(&input)?;
    if handle.instance != ctx.instance_id() {
        return Err("mission instance mismatch".into());
    }
    let mut request = BoundaryRequest {
        handle,
        position: 0,
        previous: None,
        woken: false,
    };
    for _ in 0..=128 {
        let boundary: Boundary = read(&ctx.schedule_activity(BOUNDARY, wire(&request)?).await?)?;
        match boundary {
            Boundary::Done(status) => return wire(&status),
            Boundary::Wait {
                key,
                revision,
                until_ms,
            } => {
                park(&ctx, &key, revision, until_ms).await?;
                request.woken = true;
                continue;
            }
            Boundary::Run(child) => {
                let output = ctx
                    .schedule_sub_orchestration_with_id(
                        &child.name,
                        child.instance(),
                        wire(&child)?,
                    )
                    .await?;
                request.previous = Some(read(&output)?);
            }
            Boundary::Advance => {}
        }
        request.woken = false;
        request.position += 1;
    }
    Err("mission boundary count exceeded".into())
}
