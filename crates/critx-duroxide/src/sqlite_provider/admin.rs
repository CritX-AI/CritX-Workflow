use super::{
    Connection, Error, MAX_ROWS, Reply, Result, SqliteProvider, params,
    queue::{history, latest},
    reply,
};
use critx_state::durable_sqlite::rusqlite::{self, OptionalExtension, Params, types::FromSql};
use duroxide::{
    Event,
    providers::{
        DeleteInstanceResult, ExecutionInfo, InstanceFilter, InstanceInfo, ProviderAdmin,
        PruneOptions, PruneResult, QueueDepths, SystemMetrics,
    },
};

fn list<T: FromSql>(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<T>> {
    let mut q = db.prepare(sql)?;
    let rows = q
        .query_map(args, |r| r.get(0))?
        .take(MAX_ROWS + 1)
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.len() > MAX_ROWS {
        return Err(Error::Capacity("SQLite management row limit"));
    }
    Ok(rows)
}
fn selected(db: &Connection, f: &InstanceFilter, roots: bool) -> Result<Vec<String>> {
    if f.instance_ids
        .as_ref()
        .is_some_and(|ids| ids.len() > MAX_ROWS)
    {
        return Err(Error::Capacity("instance filter"));
    }
    list(
        db,
        "SELECT id FROM instances i JOIN executions e ON i.id=e.instance
         AND i.current=e.execution
         WHERE (?1 IS NULL OR id IN (SELECT value FROM json_each(?1))) AND (?2 IS NULL
         OR completed<?2)
         AND (NOT ?3 OR (parent IS NULL AND e.status IN ('Completed','Failed')))
         ORDER BY id LIMIT ?4",
        params![
            f.instance_ids
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            f.completed_before,
            roots,
            f.limit.unwrap_or(1000)
        ],
    )
}
fn tree(db: &Connection, id: &str) -> Result<Vec<String>> {
    list(
        db,
        "WITH RECURSIVE tree(id) AS (SELECT ? UNION SELECT i.id FROM instances i
         JOIN tree t ON i.parent=t.id) SELECT id FROM tree",
        [id],
    )
}
fn remove(db: &Connection, ids: &[String], force: bool) -> Result<DeleteInstanceResult> {
    if ids.len() > MAX_ROWS {
        return Err(Error::Capacity("instance deletion bound"));
    }
    let json = serde_json::to_string(ids)?;
    let blocked: bool = db.query_row(
        "WITH targets(id) AS (SELECT value FROM json_each(?1))
         SELECT EXISTS(SELECT 1 FROM instances WHERE parent IN targets
         AND id NOT IN targets)
         OR EXISTS(SELECT 1 FROM instances i JOIN executions e ON i.id=e.instance
         AND i.current=e.execution
         WHERE id IN targets AND e.status='Running' AND NOT ?2)",
        params![json, force],
        |r| r.get(0),
    )?;
    if blocked {
        return Err(Error::Conflict);
    }
    let delete = |table: &str, column: &str| -> Result<u64> {
        Ok(db.execute(
            &format!("DELETE FROM {table} WHERE {column} IN (SELECT value FROM json_each(?))"),
            [&json],
        )? as u64)
    };
    delete("kv", "instance")?;
    delete("kv_base", "instance")?;
    Ok(DeleteInstanceResult {
        events_deleted: delete("history", "instance")?,
        executions_deleted: delete("executions", "instance")?,
        queue_messages_deleted: delete("queue", "instance")?,
        instances_deleted: delete("instances", "id")?,
    })
}
fn prune(db: &Connection, ids: &[String], options: &PruneOptions) -> Result<PruneResult> {
    let mut result = PruneResult::default();
    for id in ids {
        let old: Vec<u64> = list(
            db,
            "SELECT execution FROM executions WHERE instance=?1
             AND completed IS NOT NULL AND (?2 IS NULL OR completed<?2)
             AND execution NOT IN (SELECT execution FROM executions WHERE instance=?1
             ORDER BY execution DESC LIMIT ?3)",
            params![
                id,
                options.completed_before,
                options.keep_last.unwrap_or(1).max(1)
            ],
        )?;
        for e in old {
            result.events_deleted += db.execute(
                "DELETE FROM history WHERE instance=? AND execution=?",
                params![id, e],
            )? as u64;
            result.executions_deleted += db.execute(
                "DELETE FROM executions WHERE instance=? AND execution=?",
                params![id, e],
            )? as u64;
        }
        result.instances_processed += 1;
    }
    Ok(result)
}
impl ProviderAdmin for SqliteProvider {
    fn list_instances<'s: 'f, 'f>(&'s self) -> Reply<'f, Vec<String>> {
        reply(move || self.read_db(|db| list(db, "SELECT id FROM instances ORDER BY id", [])))
    }
    fn list_instances_by_status<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        status: &'a str,
    ) -> Reply<'f, Vec<String>> {
        reply(move || {
            self.read_db(|db| {
                list(
                    db,
                    "SELECT id FROM instances i JOIN executions e ON i.id=e.instance
             AND i.current=e.execution WHERE status=? ORDER BY id",
                    [status],
                )
            })
        })
    }
    fn list_executions<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, Vec<u64>> {
        reply(move || {
            self.read_db(|db| {
                list(
                    db,
                    "SELECT execution FROM executions WHERE instance=? ORDER BY execution",
                    [id],
                )
            })
        })
    }
    fn read_history_with_execution_id<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        e: u64,
    ) -> Reply<'f, Vec<Event>> {
        reply(move || self.read_db(|db| history(db, id, e)))
    }
    fn read_history<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, Vec<Event>> {
        reply(move || self.read_db(|db| history(db, id, latest(db, id)?)))
    }
    fn latest_execution_id<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, u64> {
        reply(move || self.read_db(|db| latest(db, id)))
    }
    fn get_instance_info<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, InstanceInfo> {
        reply(move || {
            self.read_db(|db| {
                Ok(db.query_row(
                    "SELECT name,version,current,status,output,created,updated,parent
                     FROM instances i JOIN executions e ON i.id=e.instance
                     AND i.current=e.execution WHERE id=?",
                    [id],
                    |r| {
                        Ok(InstanceInfo {
                            instance_id: id.into(),
                            orchestration_name: r.get(0)?,
                            orchestration_version: r.get(1)?,
                            current_execution_id: r.get(2)?,
                            status: r.get(3)?,
                            output: r.get(4)?,
                            created_at: r.get(5)?,
                            updated_at: r.get(6)?,
                            parent_instance_id: r.get(7)?,
                        })
                    },
                )?)
            })
        })
    }
    fn get_execution_info<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        execution_id: u64,
    ) -> Reply<'f, ExecutionInfo> {
        reply(move || {
            self.read_db(|db| {
                Ok(db.query_row(
                    "SELECT status,output,started,completed,(SELECT count(*) FROM history
                     WHERE instance=?1 AND execution=?2)
                     FROM executions WHERE instance=?1 AND execution=?2",
                    params![id, execution_id],
                    |r| {
                        Ok(ExecutionInfo {
                            execution_id,
                            status: r.get(0)?,
                            output: r.get(1)?,
                            started_at: r.get(2)?,
                            completed_at: r.get(3)?,
                            event_count: r.get(4)?,
                        })
                    },
                )?)
            })
        })
    }
    fn get_system_metrics<'s: 'f, 'f>(&'s self) -> Reply<'f, SystemMetrics> {
        reply(move || {
            self.read_db(|db| {
                Ok(db.query_row(
                    "SELECT count(*),(SELECT count(*) FROM executions),(SELECT count(*)
                     FROM history),
                     count(*) FILTER(WHERE status='Running'),count(*) FILTER(WHERE
                     status='Completed'),count(*) FILTER(WHERE status='Failed')
                     FROM instances i JOIN executions e ON i.id=e.instance
                     AND i.current=e.execution",
                    [],
                    |r| {
                        Ok(SystemMetrics {
                            total_instances: r.get(0)?,
                            total_executions: r.get(1)?,
                            total_events: r.get(2)?,
                            running_instances: r.get(3)?,
                            completed_instances: r.get(4)?,
                            failed_instances: r.get(5)?,
                        })
                    },
                )?)
            })
        })
    }
    fn get_queue_depths<'s: 'f, 'f>(&'s self) -> Reply<'f, QueueDepths> {
        reply(move || {
            self.read_db(|db| {
                Ok(db.query_row(
                    "SELECT count(*) FILTER(WHERE worker=0),count(*) FILTER(WHERE worker=1)
                     FROM queue WHERE token IS NULL",
                    [],
                    |r| {
                        Ok(QueueDepths {
                            orchestrator_queue: r.get(0)?,
                            worker_queue: r.get(1)?,
                            timer_queue: 0,
                        })
                    },
                )?)
            })
        })
    }
    fn list_children<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, Vec<String>> {
        reply(move || {
            self.read_db(|db| {
                list(
                    db,
                    "SELECT id FROM instances WHERE parent=? ORDER BY id",
                    [id],
                )
            })
        })
    }
    fn get_parent_id<'s: 'f, 'a: 'f, 'f>(&'s self, id: &'a str) -> Reply<'f, Option<String>> {
        reply(move || {
            self.read_db(|db| {
                Ok(db
                    .query_row("SELECT parent FROM instances WHERE id=?", [id], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .flatten())
            })
        })
    }
    fn delete_instances_atomic<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        ids: &'a [String],
        force: bool,
    ) -> Reply<'f, DeleteInstanceResult> {
        reply(move || self.write(|db| remove(db, ids, force)))
    }
    fn delete_instance_bulk<'s: 'f, 'f>(
        &'s self,
        filter: InstanceFilter,
    ) -> Reply<'f, DeleteInstanceResult> {
        reply(move || {
            self.write(|db| {
                let mut ids = Vec::new();
                for id in selected(db, &filter, true)? {
                    ids.extend(tree(db, &id)?);
                    if ids.len() > MAX_ROWS {
                        return Err(Error::Capacity("instance deletion bound"));
                    }
                }
                remove(db, &ids, false)
            })
        })
    }
    fn prune_executions<'s: 'f, 'a: 'f, 'f>(
        &'s self,
        id: &'a str,
        options: PruneOptions,
    ) -> Reply<'f, PruneResult> {
        reply(move || self.write(|db| prune(db, &[id.into()], &options)))
    }
    fn prune_executions_bulk<'s: 'f, 'f>(
        &'s self,
        filter: InstanceFilter,
        options: PruneOptions,
    ) -> Reply<'f, PruneResult> {
        reply(move || self.write(|db| prune(db, &selected(db, &filter, false)?, &options)))
    }
}
