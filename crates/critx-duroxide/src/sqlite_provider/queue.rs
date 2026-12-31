use super::{
    Connection, Error, IMPLEMENTATION, MAX_BYTES, MAX_ROWS, Reply, Result, SqliteProvider, VERSION,
    after, millis, now_ms, params, reply,
};
use critx_state::durable_sqlite::rusqlite::OptionalExtension;
use duroxide::{
    Event, EventKind, SystemStats,
    providers::{
        DispatcherCapabilityFilter, ExecutionMetadata, KvEntry, OrchestrationItem, Provider,
        ProviderAdmin, ScheduledActivityIdentifier, SessionFetchConfig, TagFilter, WorkItem,
    },
};
use std::{collections::HashMap, sync::atomic::Ordering, time::Duration};

type Batch = Option<(OrchestrationItem, String, u32)>;
type Job = Option<(WorkItem, String, u32)>;

fn bounded(rows: usize, bytes: usize) -> Result<()> {
    if rows > MAX_ROWS || bytes > MAX_BYTES {
        return Err(Error::Capacity(
            "SQLite execution or queue exceeds 65536 entries or 64 MiB",
        ));
    }
    Ok(())
}
pub(super) fn latest(db: &Connection, id: &str) -> Result<u64> {
    Ok(db.query_row(
        "SELECT COALESCE(MAX(execution),1) FROM executions WHERE instance=?",
        [id],
        |r| r.get(0),
    )?)
}
pub(super) fn history(db: &Connection, id: &str, execution: u64) -> Result<Vec<Event>> {
    let mut q = db.prepare(
        "SELECT event,body FROM history WHERE instance=? AND execution=?
         ORDER BY event",
    )?;
    let mut rows = q.query(params![id, execution])?;
    let mut result = Vec::new();
    let mut total = 0usize;
    while let Some(row) = rows.next()? {
        let bytes = row
            .get_ref(1)?
            .as_blob()
            .map_err(|_error| Error::Conflict)?;
        total = total.saturating_add(bytes.len());
        bounded(result.len() + 1, total)?;
        let event: Event = serde_json::from_slice(bytes).map_err(|_error| Error::Conflict)?;
        if event.event_id() != row.get::<_, u64>(0)?
            || event.instance_id != id
            || event.execution_id != execution
        {
            return Err(Error::Conflict);
        }
        result.push(event);
    }
    Ok(result)
}
fn append(db: &Connection, id: &str, execution: u64, delta: &[Event]) -> Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    let (mut count, mut bytes): (usize, usize) = db.query_row(
        "SELECT count(*),coalesce(sum(length(body)),0) FROM history WHERE instance=?
             AND execution=?",
        params![id, execution],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut insert = db.prepare("INSERT INTO history VALUES(?,?,?,?)")?;
    for event in delta {
        if event.event_id() == 0 || event.instance_id != id || event.execution_id != execution {
            return Err(Error::Conflict);
        }
        let body = serde_json::to_vec(event)?;
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(body.len());
        bounded(count, bytes)?;
        insert.execute(params![id, execution, event.event_id(), body])?;
    }
    Ok(())
}
fn kv(db: &Connection, id: &str, base: bool) -> Result<HashMap<String, KvEntry>> {
    let mut q = db.prepare(if base {
        "SELECT key,value,updated FROM kv_base WHERE instance=?"
    } else {
        "SELECT key,value,updated FROM kv WHERE instance=?"
    })?;
    let mut rows = q.query([id])?;
    let mut kv = HashMap::new();
    let mut bytes = 0usize;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let value: String = row.get(1)?;
        bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
        bounded(kv.len() + 1, bytes)?;
        kv.insert(
            key,
            KvEntry {
                value,
                last_updated_at_ms: row.get(2)?,
            },
        );
    }
    Ok(kv)
}
// The current map is visible to clients immediately. Replay starts from the
// previous execution's terminal map and reapplies this execution's history.
fn materialize(db: &Connection, id: &str, delta: &[Event], terminal: bool) -> Result<()> {
    if let Some(status) = delta.iter().rev().find_map(|e| match &e.kind {
        EventKind::CustomStatusUpdated { status } => Some(status),
        _ => None,
    }) {
        db.execute(
            "UPDATE instances SET custom=?,custom_version=custom_version+1 WHERE id=?",
            params![status, id],
        )?;
    }
    for event in delta {
        match &event.kind {
            EventKind::KeyValueSet {
                key,
                value,
                last_updated_at_ms,
            } => {
                db.execute(
                    "INSERT OR REPLACE INTO kv VALUES(?,?,?,?)",
                    params![id, key, value, last_updated_at_ms],
                )?;
            }
            EventKind::KeyValueCleared { key } => {
                db.execute("DELETE FROM kv WHERE instance=? AND key=?", [id, key])?;
            }
            EventKind::KeyValuesCleared => {
                db.execute("DELETE FROM kv WHERE instance=?", [id])?;
            }
            _ => {}
        }
    }
    if terminal {
        db.execute("DELETE FROM kv_base WHERE instance=?", [id])?;
        db.execute(
            "INSERT INTO kv_base SELECT * FROM kv WHERE instance=?",
            [id],
        )?;
    }
    Ok(())
}
pub(crate) fn enqueue(db: &Connection, item: &WorkItem, delay: Option<Duration>) -> Result<()> {
    let mut visible = after(now_ms()?, delay.unwrap_or_default())?;
    let instance = match item {
        WorkItem::StartOrchestration { instance, .. }
        | WorkItem::ContinueAsNew { instance, .. }
        | WorkItem::QueueMessage { instance, .. }
        | WorkItem::ExternalRaised { instance, .. }
        | WorkItem::CancelInstance { instance, .. }
        | WorkItem::ActivityCompleted { instance, .. }
        | WorkItem::ActivityFailed { instance, .. } => instance,
        WorkItem::SubOrchCompleted {
            parent_instance, ..
        }
        | WorkItem::SubOrchFailed {
            parent_instance, ..
        } => parent_instance,
        WorkItem::TimerFired {
            instance,
            fire_at_ms,
            ..
        } => {
            visible = visible.max(*fire_at_ms);
            instance
        }
        WorkItem::ActivityExecute { .. } => {
            return Err(Error::Invalid("expected orchestration item"));
        }
    };
    let body = serde_json::to_vec(item)?;
    bounded(1, body.len())?;
    let start = matches!(
        item,
        WorkItem::StartOrchestration { .. } | WorkItem::ContinueAsNew { .. }
    );
    db.execute(
        "INSERT INTO queue(instance,worker,body,visible,start,timer)
         VALUES(?,0,?,?,?,?)",
        params![
            instance,
            body,
            visible,
            start,
            matches!(item, WorkItem::TimerFired { .. })
        ],
    )?;
    Ok(())
}
fn work(db: &Connection, item: &WorkItem) -> Result<()> {
    let WorkItem::ActivityExecute {
        instance,
        execution_id,
        id,
        session_id,
        tag,
        ..
    } = item
    else {
        return Err(Error::Invalid("expected activity"));
    };
    let body = serde_json::to_vec(item)?;
    bounded(1, body.len())?;
    db.execute(
        "INSERT INTO queue(instance,worker,body,visible,session,tag,execution,
         activity) VALUES(?,1,?,?,?,?,?,?)",
        params![instance, body, now_ms()?, session_id, tag, execution_id, id],
    )?;
    Ok(())
}
fn token(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT hex(randomblob(24))", [], |r| r.get(0))?)
}
fn next_batch(
    db: &Connection,
    now: u64,
    filter: Option<&DispatcherCapabilityFilter>,
) -> Result<Option<String>> {
    let mut q = db.prepare(
        "SELECT q.instance,e.pin FROM queue q
         LEFT JOIN instances i ON i.id=q.instance LEFT JOIN executions e
         ON e.instance=i.id AND e.execution=i.current
         WHERE q.worker=0 AND q.visible<=?1
         AND NOT EXISTS(SELECT 1 FROM queue l WHERE l.instance=q.instance
         AND l.worker=0 AND l.expiry>?1)
         GROUP BY q.instance
         HAVING i.id IS NOT NULL OR max(q.start)=1
             OR min(CASE WHEN i.id IS NULL AND q.start=0
                  THEN json_type(CAST(q.body AS TEXT),'$.QueueMessage') IS NOT NULL
                  ELSE 0 END)
         ORDER BY min(q.seq)",
    )?;
    let mut rows = q.query([now])?;
    loop {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        if let (Some(filter), Some(pin)) = (filter, row.get::<_, Option<String>>(1)?)
            && !filter.is_compatible(&pin.parse().map_err(|_error| Error::Conflict)?)
        {
            continue;
        }
        return Ok(Some(row.get(0)?));
    }
}
fn fetch_batch(
    db: &Connection,
    lock: Duration,
    filter: Option<&DispatcherCapabilityFilter>,
) -> Result<Batch> {
    let now = now_ms()?;
    let Some(id) = next_batch(db, now, filter)? else {
        return Ok(None);
    };
    let token = token(db)?;
    let count = db.execute(
        "UPDATE queue SET token=?,expiry=?,attempts=attempts+1 WHERE worker=0
         AND instance=? AND visible<=?",
        params![token, after(now, lock)?, id, now],
    )?;
    bounded(count, 0)?;
    let mut q = db.prepare("SELECT body,attempts FROM queue WHERE token=? ORDER BY seq")?;
    let mut rows = q.query([&token])?;
    let mut messages = Vec::new();
    let mut bytes = 0usize;
    let mut attempts = 0u32;
    while let Some(row) = rows.next()? {
        let body = row
            .get_ref(0)?
            .as_blob()
            .map_err(|_error| Error::Conflict)?;
        bytes = bytes.saturating_add(body.len());
        bounded(count, bytes)?;
        messages.push(serde_json::from_slice(body)?);
        attempts = attempts.max(row.get(1)?);
    }
    let existing = db
        .query_row(
            "SELECT name,version,current FROM instances WHERE id=?",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    // Duroxide drops persistent events sent before a start. Cancellation
    // and completion can race a start and stay queued by the HAVING clause.
    if existing.is_none()
        && messages
            .iter()
            .all(|m| matches!(m, WorkItem::QueueMessage { .. }))
    {
        db.execute("DELETE FROM queue WHERE token=?", [&token])?;
        return Ok(None);
    }
    let (orchestration_name, version, execution_id) = existing
        .or_else(|| {
            messages.iter().find_map(|item| match item {
                WorkItem::StartOrchestration {
                    orchestration,
                    version,
                    ..
                }
                | WorkItem::ContinueAsNew {
                    orchestration,
                    version,
                    ..
                } => Some((
                    orchestration.clone(),
                    version.clone().unwrap_or_else(|| "unknown".into()),
                    1,
                )),
                _ => None,
            })
        })
        .ok_or(Error::Conflict)?;
    let (history, history_error) = match history(db, &id, execution_id) {
        Ok(events) => (events, None),
        Err(Error::Conflict) => (
            Vec::new(),
            Some("invalid retained execution history".into()),
        ),
        Err(e) => return Err(e),
    };
    let kv_snapshot = kv(db, &id, true)?;
    Ok(Some((
        OrchestrationItem {
            instance: id,
            orchestration_name,
            version,
            execution_id,
            history,
            messages,
            history_error,
            kv_snapshot,
        },
        token,
        attempts,
    )))
}
fn fetch_job(
    db: &Connection,
    lock: Duration,
    session: Option<&SessionFetchConfig>,
    filter: &TagFilter,
) -> Result<Job> {
    let now = now_ms()?;
    let mut q = db.prepare(
        "SELECT seq,tag FROM queue q WHERE worker=1 AND visible<=?1 AND expiry<=?1
         AND (session IS NULL OR (?2 IS NOT NULL AND NOT EXISTS(SELECT 1
         FROM sessions s WHERE s.id=q.session AND s.owner<>?2 AND s.expiry>?1)))
         ORDER BY seq",
    )?;
    let mut rows = q.query(params![now, session.map(|s| &s.owner_id)])?;
    let seq: i64 = loop {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        if filter.matches(row.get::<_, Option<String>>(1)?.as_deref()) {
            break row.get(0)?;
        }
    };
    let token = token(db)?;
    let (body, attempts, sid): (Vec<u8>, u32, Option<String>) = db.query_row(
        "UPDATE queue SET token=?,expiry=?,attempts=attempts+1 WHERE seq=?
             RETURNING body,attempts,session",
        params![token, after(now, lock)?, seq],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if let (Some(sid), Some(owner)) = (sid, session) {
        db.execute(
            "INSERT OR REPLACE INTO sessions VALUES(?,?,?,?)",
            params![sid, owner.owner_id, after(now, owner.lock_timeout)?, now],
        )?;
    }
    Ok(Some((serde_json::from_slice(&body)?, token, attempts)))
}
fn metadata(
    db: &Connection,
    id: &str,
    execution: u64,
    meta: &ExecutionMetadata,
    delta: &[Event],
) -> Result<()> {
    let now = now_ms()?;
    if let (Some(name), Some(version)) = (&meta.orchestration_name, &meta.orchestration_version) {
        db.execute(
            "INSERT INTO instances(id,name,version,parent,current,created,updated)
             VALUES(?,?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,version=excluded.version",
            params![
                id,
                name,
                version,
                meta.parent_instance_id,
                execution,
                now,
                now
            ],
        )?;
    }
    db.execute(
        "UPDATE instances SET current=max(current,?),updated=? WHERE id=?",
        params![execution, now, id],
    )?;
    let terminal = matches!(
        meta.status.as_deref(),
        Some("Completed" | "Failed" | "ContinuedAsNew")
    );
    db.execute(
        "INSERT INTO executions(instance,execution,pin,status,output,started,
         completed) VALUES(?1,?2,?3,coalesce(?4,'Running'),?5,?6,?7)
         ON CONFLICT(instance,execution) DO UPDATE
         SET pin=coalesce(?3,pin),status=coalesce(?4,status),
         output=coalesce(?5,output),completed=coalesce(?7,completed)",
        params![
            id,
            execution,
            meta.pinned_duroxide_version
                .as_ref()
                .map(ToString::to_string),
            meta.status,
            meta.output,
            now,
            terminal.then_some(now)
        ],
    )?;
    append(db, id, execution, delta)?;
    if meta.status.as_deref() == Some("Failed") {
        crate::mission::execution_failed(db, id)?;
    }
    materialize(db, id, delta, terminal)
}
fn changed(count: usize) -> Result<()> {
    if count == 0 {
        return Err(Error::Invalid("lock expired or activity cancelled"));
    }
    Ok(())
}
impl SqliteProvider {
    // Subscribe before checking visibility to close the empty-read/sleep race.
    // The timer is only for a queued deadline, lease expiry or caller poll bound.
    fn fetch<'a, T: Send + 'a>(
        &'a self,
        worker: bool,
        poll: Duration,
        select: impl Fn(&Connection) -> Result<Option<T>> + Send + Sync + 'a,
    ) -> Reply<'a, Option<T>> {
        Box::pin(async move {
            let mut changes = self.changes.subscribe();
            let take = || {
                self.write(|db| {
                    if self.stopping.load(Ordering::Acquire) {
                        Ok(None)
                    } else {
                        select(db)
                    }
                })
                .map_err(|error| super::provider_error(&error))
            };
            let checked_at = now_ms().map_err(|error| super::provider_error(&error))?;
            let first = take()?;
            if first.is_some() || poll.is_zero() || self.stopping.load(Ordering::Acquire) {
                return Ok(first);
            }
            let delay = self
                .read_db(|db| {
                    let now = now_ms()?;
                    let due: Option<u64> = db.query_row(
                        "SELECT min(due) FROM (
                             SELECT max(visible,expiry) AS due FROM queue WHERE worker=?1
                             UNION ALL SELECT expiry FROM sessions WHERE ?1
                             ) WHERE due>?2",
                        params![worker, checked_at],
                        |r| r.get(0),
                    )?;
                    Ok(due.map_or(poll, |at| {
                        Duration::from_millis(at.saturating_sub(now)).min(poll)
                    }))
                })
                .map_err(|error| super::provider_error(&error))?;
            let _wake = tokio::time::timeout(delay, changes.changed()).await;
            take()
        })
    }
    fn renew(&self, worker: bool, token: &str, duration: Duration) -> Result<()> {
        self.write(|db| {
            let now = now_ms()?;
            changed(db.execute(
                "UPDATE queue SET expiry=? WHERE worker=? AND token=? AND expiry>?",
                params![after(now, duration)?, worker, token, now],
            )?)
        })
    }
    fn abandon(
        &self,
        worker: bool,
        token: &str,
        delay: Option<Duration>,
        ignore: bool,
    ) -> Result<()> {
        self.write(|db| {
            let now = now_ms()?;
            changed(db.execute(
                "UPDATE queue SET token=NULL,expiry=0,visible=?,attempts=max(0,attempts-?)
                 WHERE worker=? AND token=? AND expiry>?",
                params![
                    after(now, delay.unwrap_or_default())?,
                    ignore,
                    worker,
                    token,
                    now
                ],
            )?)
        })
    }
}
impl Provider for SqliteProvider {
    fn name(&self) -> &str {
        IMPLEMENTATION
    }
    fn version(&self) -> &str {
        VERSION
    }
    fn as_management_capability(&self) -> Option<&dyn ProviderAdmin> {
        Some(self)
    }
    fn fetch_orchestration_item<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        lock: Duration,
        poll: Duration,
        filter: Option<&'a DispatcherCapabilityFilter>,
    ) -> Reply<'f, Batch> {
        self.fetch(false, poll, move |db| fetch_batch(db, lock, filter))
    }
    fn ack_orchestration_item<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        token: &'a str,
        execution: u64,
        delta: Vec<Event>,
        jobs: Vec<WorkItem>,
        messages: Vec<WorkItem>,
        meta: ExecutionMetadata,
        cancelled: Vec<ScheduledActivityIdentifier>,
    ) -> Reply<'f, ()> {
        reply(move || {
            self.write(|db| {
                let id: String = db.query_row(
                    "SELECT instance FROM queue WHERE worker=0 AND token=? AND expiry>?",
                    params![token, now_ms()?],
                    |r| r.get(0),
                )?;
                metadata(db, &id, execution, &meta, &delta)?;
                for item in &jobs {
                    work(db, item)?;
                }
                for item in &cancelled {
                    db.execute(
                        "DELETE FROM queue WHERE worker=1 AND instance=? AND execution=?
                         AND activity=?",
                        params![item.instance, item.execution_id, item.activity_id],
                    )?;
                }
                for item in &messages {
                    enqueue(db, item, None)?;
                }
                changed(db.execute(
                    "DELETE FROM queue WHERE worker=0 AND token=? AND expiry>?",
                    params![token, now_ms()?],
                )?)
            })
        })
    }
    fn abandon_orchestration_item<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        t: &'a str,
        d: Option<Duration>,
        ignore: bool,
    ) -> Reply<'f, ()> {
        reply(move || self.abandon(false, t, d, ignore))
    }
    fn renew_orchestration_item_lock<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        t: &'a str,
        d: Duration,
    ) -> Reply<'f, ()> {
        reply(move || self.renew(false, t, d))
    }
    fn read<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, Vec<Event>> {
        reply(move || self.read_db(|db| history(db, id, latest(db, id)?)))
    }
    fn read_with_execution<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        execution: u64,
    ) -> Reply<'f, Vec<Event>> {
        reply(move || self.read_db(|db| history(db, id, execution)))
    }
    fn append_with_execution<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        execution: u64,
        events: Vec<Event>,
    ) -> Reply<'f, ()> {
        reply(move || self.write(|db| append(db, id, execution, &events)))
    }
    fn enqueue_for_worker<'s: 'f, 'f>(&'s self, item: WorkItem) -> Reply<'f, ()> {
        reply(move || self.write(|db| work(db, &item)))
    }
    fn enqueue_for_orchestrator<'s: 'f, 'f>(
        &'s self,
        item: WorkItem,
        delay: Option<Duration>,
    ) -> Reply<'f, ()> {
        reply(move || self.write(|db| enqueue(db, &item, delay)))
    }
    fn fetch_work_item<'s: 'f, 'a: 'f, 'b: 'f, 'f>(
        &'s self,
        lock: Duration,
        poll: Duration,
        session: Option<&'a SessionFetchConfig>,
        filter: &'b TagFilter,
    ) -> Reply<'f, Job> {
        self.fetch(true, poll, move |db| fetch_job(db, lock, session, filter))
    }
    fn ack_work_item<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        t: &'a str,
        completion: Option<WorkItem>,
    ) -> Reply<'f, ()> {
        reply(move || {
            if self.stopping.load(Ordering::Acquire) {
                return self.abandon(true, t, None, true);
            }
            self.write(|db| {
                let now = now_ms()?;
                let (id, execution, activity, session): (String, u64, u64, Option<String>) = db
                    .query_row(
                        "DELETE FROM queue WHERE token=? AND worker=1 AND expiry>?
                         RETURNING instance,execution,activity,session",
                        params![t, now],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )?;
                if let Some(sid) = session {
                    db.execute(
                        "UPDATE sessions SET active=?1 WHERE id=?2 AND expiry>?1",
                        params![now, sid],
                    )?;
                }
                if let Some(item) = &completion {
                    match item {
                        WorkItem::ActivityCompleted {
                            instance,
                            execution_id,
                            id: job,
                            ..
                        }
                        | WorkItem::ActivityFailed {
                            instance,
                            execution_id,
                            id: job,
                            ..
                        } if *instance == id && *execution_id == execution && *job == activity => {
                            enqueue(db, item, None)?;
                        }
                        _ => return Err(Error::Conflict),
                    }
                }
                Ok(())
            })
        })
    }
    fn abandon_work_item<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        t: &'a str,
        d: Option<Duration>,
        ignore: bool,
    ) -> Reply<'f, ()> {
        reply(move || self.abandon(true, t, d, ignore))
    }
    fn renew_work_item_lock<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        t: &'a str,
        d: Duration,
    ) -> Reply<'f, ()> {
        reply(move || self.renew(true, t, d))
    }
    fn renew_session_lock<'s: 'f, 'a: 'f, 'b: 'f, 'f>(
        &'s self,
        owners: &'a [&'b str],
        extend: Duration,
        idle: Duration,
    ) -> Reply<'f, usize> {
        reply(move || {
            self.write(|db| {
                bounded(owners.len(), 0)?;
                let now = now_ms()?;
                Ok(db.execute(
                    "UPDATE sessions SET expiry=? WHERE expiry>? AND active>?
                     AND owner IN (SELECT value FROM json_each(?))",
                    params![
                        after(now, extend)?,
                        now,
                        now.saturating_sub(millis(idle)?),
                        serde_json::to_string(owners)?
                    ],
                )?)
            })
        })
    }
    fn cleanup_orphaned_sessions<'s: 'f, 'f>(&'s self, _idle: Duration) -> Reply<'f, usize> {
        reply(move || {
            self.write(|db| {
                Ok(db.execute(
                    "DELETE FROM sessions WHERE expiry<=? AND NOT EXISTS(SELECT 1 FROM queue
             WHERE session=sessions.id)",
                    [now_ms()?],
                )?)
            })
        })
    }
    fn get_custom_status<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        last: u64,
    ) -> Reply<'f, Option<(Option<String>, u64)>> {
        reply(move || {
            self.read_db(|db| {
                Ok(db
                    .query_row(
                        "SELECT custom,custom_version FROM instances WHERE id=? AND custom_version>?",
                        params![id, last],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?)
            })
        })
    }
    fn get_kv_value<'s: 'f, 'a: 'f, 'b: 'f, 'f>(
        &'s self,
        id: &'a str,
        key: &'b str,
    ) -> Reply<'f, Option<String>> {
        reply(move || {
            self.read_db(|db| {
                Ok(db
                    .query_row(
                        "SELECT value FROM kv WHERE instance=? AND key=?",
                        [id, key],
                        |r| r.get(0),
                    )
                    .optional()?)
            })
        })
    }
    fn get_kv_all_values<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
    ) -> Reply<'f, HashMap<String, String>> {
        reply(move || {
            self.read_db(|db| {
                Ok(kv(db, id, false)?
                    .into_iter()
                    .map(|(k, v)| (k, v.value))
                    .collect())
            })
        })
    }
    fn get_instance_stats<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
    ) -> Reply<'f, Option<SystemStats>> {
        reply(move || {
            self.read_db(|db| {
                let execution = latest(db, id)?;
                let (history_event_count, history_size_bytes): (u64, u64) = db.query_row(
                    "SELECT count(*),coalesce(sum(length(body)),0) FROM history WHERE instance=?
                         AND execution=?",
                    params![id, execution],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if history_event_count == 0 {
                    return Ok(None);
                }
                let (kv_user_key_count, kv_total_value_bytes) = db.query_row(
                    "SELECT count(*),coalesce(sum(length(CAST(value AS BLOB))),0) FROM kv
                         WHERE instance=?",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let queue_pending_count = db.query_row(
                    "SELECT coalesce(json_array_length(CAST(body AS
                         TEXT),'$.carry_forward_events'),0) FROM history WHERE instance=?
                         AND execution=? ORDER BY event LIMIT 1",
                    params![id, execution],
                    |r| r.get(0),
                )?;
                Ok(Some(SystemStats {
                    history_event_count,
                    history_size_bytes,
                    kv_user_key_count,
                    kv_total_value_bytes,
                    queue_pending_count,
                }))
            })
        })
    }
}
