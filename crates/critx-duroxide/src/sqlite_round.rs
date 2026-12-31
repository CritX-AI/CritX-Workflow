//! Release storage for the single-writer provider. Journal encoding, admission
//! keys and the reducer are shared with the PostgreSQL host.
use super::{
    Access, Bytes, Closure, Digest, Entry, Error, Identity, JournalRecord, MAX_BYTES, MAX_ENTRIES,
    Membership, Orchestration, Permission, Result, Revision, RoundCapture, RoundObservation, Wake,
    admission_keys, conflict, destination_keys, encode, instance, release_key, replay, slot,
};
use crate::{
    SqliteProvider,
    runtime::{ORCHESTRATION, WAKE},
    sqlite_provider::{enqueue, now_ms},
};
use critx_state::durable_sqlite::rusqlite::{Connection, OptionalExtension, params};
use duroxide::providers::WorkItem;
use std::sync::Arc;

fn records(
    db: &Connection,
    id: &str,
    mut journal: Option<&mut Vec<u8>>,
) -> Result<Vec<JournalRecord>> {
    let (count, size): (i64, i64) = db.query_row(
        "SELECT count(*),coalesce(sum(length(body)),0) FROM round_journal
         WHERE round=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if count > MAX_ENTRIES || size > MAX_BYTES {
        return Err(Error::Capacity("release journal capture"));
    }
    let mut q = db.prepare(
        "SELECT sequence,digest,body FROM round_journal WHERE round=?
         ORDER BY sequence",
    )?;
    let mut rows = q.query([id])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let body: Vec<u8> = row.get(2)?;
        if row.get::<_, String>(1)? != Digest::from_bytes(&body).as_str() {
            return Err(Error::Conflict);
        }
        let record: JournalRecord = serde_json::from_slice(&body)?;
        if record.sequence != row.get::<_, u64>(0)? || encode(&record)? != body {
            return Err(Error::Conflict);
        }
        if let Some(buf) = &mut journal {
            buf.extend_from_slice(&body);
            buf.push(b'\n');
        }
        result.push(record);
    }
    Ok(result)
}
fn insert(db: &Connection, id: &str, record: &JournalRecord) -> Result<()> {
    let body = encode(record)?;
    let size: i64 = db.query_row(
        "SELECT coalesce(sum(length(body)),0) FROM round_journal WHERE round=?",
        [id],
        |r| r.get(0),
    )?;
    if i64::try_from(record.sequence).map_err(conflict)? > MAX_ENTRIES
        || i64::try_from(body.len()).map_err(conflict)? > MAX_BYTES - size
    {
        return Err(Error::Capacity("release journal capacity"));
    }
    db.execute(
        "INSERT INTO round_journal VALUES(?,?,?,?)",
        params![
            id,
            record.sequence,
            Digest::from_bytes(&body).as_str(),
            body
        ],
    )?;
    Ok(())
}
fn owner(db: &Connection, key: &[u8]) -> Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT round,genesis FROM round_slots WHERE slot=?",
            [slot(key)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}
fn validate_slots(db: &Connection, r: &RoundCapture) -> Result<()> {
    for key in admission_keys(&r.membership)? {
        if owner(db, &key)?
            .is_none_or(|(id, g)| id != r.membership.round || g != r.genesis.as_str())
        {
            return Err(Error::Restore("restore the original release reservations"));
        }
    }
    Ok(())
}
fn release(db: &Connection, r: &RoundCapture) -> Result<()> {
    let mut keys = destination_keys(&r.membership)?;
    if r.closure == Some(Closure::Retired) && r.version_disposition().released {
        keys.insert(release_key(&r.membership)?);
    }
    for key in keys {
        if db.execute(
            "DELETE FROM round_slots WHERE slot=? AND round=? AND genesis=?",
            params![slot(&key), r.membership.round, r.genesis.as_str()],
        )? != 1
        {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}
fn fenced(db: &Connection, id: &str, genesis: &Digest) -> Result<bool> {
    let value: Option<String> = db
        .query_row(
            "SELECT genesis FROM round_starts WHERE round=?",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if value.as_ref().is_some_and(|s| s != genesis.as_str()) {
        return Err(Error::Conflict);
    }
    Ok(value.is_some())
}
fn wake(db: &Connection, id: &str) -> Result<()> {
    enqueue(
        db,
        &WorkItem::QueueMessage {
            instance: instance(id),
            name: WAKE.into(),
            data: "resume original round".into(),
        },
        None,
    )
}
impl SqliteProvider {
    fn load_round(
        &self,
        db: &Connection,
        id: &str,
        at: Option<u64>,
        journal: Option<&mut Vec<u8>>,
    ) -> Result<RoundCapture> {
        replay(
            records(db, id, journal)?,
            id,
            self.identity(),
            self.selection.history(),
            at,
        )
    }
    fn prior(&self, db: &Connection, m: &Membership) -> Result<Option<Arc<RoundCapture>>> {
        let Some(link) = &m.follows else {
            return Ok(None);
        };
        let r = self.load_round(db, &link.round, None, None)?;
        if link.round == m.round
            || r.closure != Some(Closure::Retired)
            || r.membership.environment != m.environment
            || r.membership.product != m.product
            || r.sequence != link.closed_sequence
            || r.head != link.final_head
        {
            return Err(Error::Restore(
                "restore the retired predecessor at its committed head",
            ));
        }
        Ok(Some(Arc::new(r)))
    }
    fn links(&self, db: &Connection, r: &mut RoundCapture, current: bool) -> Result<()> {
        if let Some(link) = &r.membership.follows {
            if owner(db, &encode(&("follows", &link.round))?)?
                .is_none_or(|(id, g)| id != r.membership.round || g != r.genesis.as_str())
            {
                return Err(Error::Conflict);
            }
            r.predecessor = self.prior(db, &r.membership)?;
        }
        if current
            && r.closure == Some(Closure::Retired)
            && let Some((id, g)) = owner(db, &encode(&("follows", &r.membership.round))?)?
        {
            let b = self.load_round(db, &id, Some(1), None)?;
            if b.genesis.as_str() != g
                || b.membership.follows.as_ref().is_none_or(|l| {
                    l.round != r.membership.round
                        || l.final_head != r.head
                        || l.closed_sequence != r.sequence
                })
            {
                return Err(Error::Conflict);
            }
            r.current_follower = Some(id);
        }
        Ok(())
    }
    /// # Errors
    /// Refuses incompatible enrollment, occupied coordinates or an invalid predecessor.
    pub fn admit_round(
        &self,
        access: Access<'_>,
        membership: Membership,
        revision: Revision,
    ) -> Result<RoundCapture> {
        self.permit(access, None, Permission::Manage)?;
        if membership.provider != *self.identity() || membership.history != self.selection.history {
            return Err(Error::Conflict);
        }
        let id = membership.round.clone();
        let head = revision.head(&membership)?;
        self.write(|db| {
            let prior = self.prior(db, &membership)?;
            match self.load_round(db, &id, None, None) {
                Ok(existing) => {
                    if head != existing.genesis {
                        return Err(Error::Occupied(id));
                    }
                    if existing.closure.is_none() {
                        validate_slots(db, &existing)?;
                    }
                    self.permit(access, None, Permission::Manage)?;
                    return Ok(existing);
                }
                Err(Error::RoundMissing) => {}
                Err(e) => return Err(e),
            }
            let version = release_key(&membership)?;
            if let Some((owner, g)) = owner(db, &version)? {
                let other = self.load_round(db, &owner, None, None)?;
                if g != other.genesis.as_str() || release_key(&other.membership)? != version {
                    return Err(Error::Conflict);
                }
                return Err(Error::VersionReserved {
                    owner,
                    reason: other.version_disposition().reason,
                });
            }
            if prior.is_some_and(|p| {
                p.membership.version == membership.version && !p.version_disposition().released
            }) {
                return Err(Error::Restore(
                    "restore the predecessor version reservation",
                ));
            }
            for key in admission_keys(&membership)? {
                if let Some((other, _)) = owner(db, &key)? {
                    return Err(Error::Occupied(other));
                }
                db.execute(
                    "INSERT INTO round_slots VALUES(?,?,?)",
                    params![slot(&key), id, head.as_str()],
                )?;
            }
            insert(
                db,
                &id,
                &JournalRecord {
                    sequence: 1,
                    head,
                    entry: Entry::Admission {
                        membership: Some(Box::new(membership)),
                        revision,
                    },
                },
            )?;
            let capture = self.load_round(db, &id, None, None)?;
            self.permit(access, None, Permission::Manage)?;
            Ok(capture)
        })
    }
    /// Capture the current head for the single writer before a native send.
    /// The host serializes sends through settlement. Publication rechecks the head.
    ///
    /// # Errors
    /// Refuses stale management authority, changed history or a different head.
    pub fn capture_for_update(
        &self,
        id: &str,
        head: &Digest,
        access: Access<'_>,
    ) -> Result<RoundCapture> {
        self.permit(access, None, Permission::Manage)?;
        self.read_db(|db| {
            let mut r = self.load_round(db, id, None, None)?;
            self.links(db, &mut r, false)?;
            if &r.head != head {
                return Err(critx_state::Error::StaleHead.into());
            }
            if r.closure.is_none() {
                validate_slots(db, &r)?;
            }
            self.permit(access, None, Permission::Manage)?;
            Ok(r)
        })
    }

    /// # Errors
    /// Refuses a stale head, missing journal or mismatched observation scope.
    pub fn capture_round(
        &self,
        id: &str,
        head: Option<&Digest>,
        access: Access<'_>,
    ) -> Result<RoundCapture> {
        self.permit(access, head, Permission::Observe)?;
        self.read_db(|db| {
            let mut r = self.load_round(db, id, None, None)?;
            if head.is_some_and(|h| h != &r.head) {
                return Err(Error::Conflict);
            }
            if head.is_none() {
                self.links(db, &mut r, true)?;
            }
            self.permit(access, head, Permission::Observe)?;
            Ok(r)
        })
    }
    /// # Errors
    /// Refuses a missing sequence or any gap in the full journal.
    pub fn capture_at(&self, id: &str, sequence: u64, access: Access<'_>) -> Result<RoundCapture> {
        self.permit(access, None, Permission::Observe)?;
        self.read_db(|db| {
            let mut r = self.load_round(db, id, Some(sequence), None)?;
            self.links(db, &mut r, false)?;
            self.permit(access, None, Permission::Observe)?;
            Ok(r)
        })
    }
    /// # Errors
    /// Refuses missing originals, replay failure and mismatched observation scope.
    pub fn round_history(&self, id: &str, access: Access<'_>) -> Result<Vec<JournalRecord>> {
        self.permit(access, None, Permission::Observe)?;
        self.read_db(|db| {
            self.load_round(db, id, None, None)?;
            let rows = records(db, id, None)?;
            self.permit(access, None, Permission::Observe)?;
            Ok(rows)
        })
    }
    /// # Errors
    /// Refuses a conflicting enqueue fence, stale scope or invalid history.
    pub fn observe_round(
        &self,
        id: &str,
        access: Access<'_>,
        include_journal: bool,
    ) -> Result<RoundObservation> {
        self.permit(access, None, Permission::Observe)?;
        self.read_db(|db| {
            let mut journal = Vec::new();
            let mut capture =
                self.load_round(db, id, None, include_journal.then_some(&mut journal))?;
            self.links(db, &mut capture, true)?;
            let instance = instance(id);
            let enqueue_fenced = fenced(db, id, &capture.genesis)?;
            let status: Option<String> = db
                .query_row(
                    "SELECT status FROM executions WHERE instance=? ORDER BY execution DESC
                     LIMIT 1",
                    [&instance],
                    |r| r.get(0),
                )
                .optional()?;
            let orchestration = match status.as_deref() {
                Some("Completed") => Orchestration::Completed,
                Some("Failed") => Orchestration::Failed,
                Some("Running" | "ContinuedAsNew") => Orchestration::Running,
                None => Orchestration::NotFound,
                _ => return Err(Error::Conflict),
            };
            self.permit(access, None, Permission::Observe)?;
            Ok(RoundObservation {
                capture,
                instance,
                enqueue_fenced,
                orchestration,
                journal,
            })
        })
    }
    /// Commit the start marker and queued start together.
    /// # Errors
    /// Refuses a different genesis or missing authority.
    pub fn wake_round(&self, id: &str, genesis: &Digest, access: Access<'_>) -> Result<Wake> {
        self.permit(access, None, Permission::Manage)?;
        self.write(|db| {
            let r = self.load_round(db, id, None, None)?;
            if r.genesis != *genesis {
                return Err(Error::Conflict);
            }
            let outcome = if fenced(db, id, genesis)? {
                if db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM instances WHERE id=?)",
                    [instance(id)],
                    |r| r.get::<_, bool>(0),
                )? {
                    wake(db, id)?;
                    Wake::Visible
                } else {
                    Wake::Pending
                }
            } else {
                db.execute(
                    "INSERT INTO round_starts VALUES(?,?)",
                    params![id, genesis.as_str()],
                )?;
                let input = serde_json::to_string(&Identity {
                    attempt: id.into(),
                    plan: genesis.clone(),
                })?;
                enqueue(
                    db,
                    &WorkItem::StartOrchestration {
                        instance: instance(id),
                        orchestration: ORCHESTRATION.into(),
                        input,
                        version: None,
                        parent_instance: None,
                        parent_id: None,
                        parent_execution_id: None,
                        execution_id: 1,
                    },
                    None,
                )?;
                Wake::Submitted
            };
            self.permit(access, None, Permission::Manage)?;
            Ok(outcome)
        })
    }
    /// Atomically replay, check the frozen head and publish a batch of entries.
    /// # Errors
    /// Refuses stale claims, invalid answers and returns outside reconciliation.
    pub fn append_round(
        &self,
        id: &str,
        head: &Digest,
        access: Access<'_>,
        entries: Vec<Entry>,
    ) -> Result<RoundCapture> {
        if entries.is_empty() || entries.iter().any(|e| matches!(e, Entry::Returned { .. })) {
            return Err(Error::Invalid("use return_claim for reconciliation"));
        }
        self.change_round(id, head, access, |_| entries)
    }
    /// # Errors
    /// The reducer refuses a live lease or a claim lacking a matching observation.
    pub fn return_claim(
        &self,
        id: &str,
        head: &Digest,
        access: Access<'_>,
        step: String,
        fence: u64,
        observation: (Option<Digest>, Bytes),
    ) -> Result<RoundCapture> {
        self.change_round(id, head, access, |at_ms| {
            vec![Entry::Returned {
                step,
                fence,
                at_ms,
                state: observation.0,
                evidence: observation.1,
            }]
        })
    }
    fn change_round(
        &self,
        id: &str,
        head: &Digest,
        access: Access<'_>,
        entries: impl FnOnce(u64) -> Vec<Entry>,
    ) -> Result<RoundCapture> {
        self.permit(access, None, Permission::Manage)?;
        self.write(|db| {
            let mut r = self.load_round(db, id, None, None)?;
            self.links(db, &mut r, false)?;
            if head != &r.head || r.closure.is_some() {
                return Err(critx_state::Error::StaleHead.into());
            }
            validate_slots(db, &r)?;
            for entry in entries(now_ms()?.max(r.latest_ms)) {
                if let Entry::Answer { sheet, .. } = &entry {
                    sheet.check_partition(&r)?;
                }
                if let Entry::Intent { claim } = &entry {
                    let now = now_ms()?.max(r.latest_ms);
                    if now < claim.claimed_at_ms || now >= claim.lease_until_ms {
                        return Err(Error::Denied);
                    }
                    claim.intent.check(&r, now)?;
                }
                let record = JournalRecord {
                    head: r.head.clone(),
                    sequence: r.sequence.checked_add(1).ok_or(Error::Conflict)?,
                    entry,
                };
                insert(db, id, &record)?;
                r.append(record.sequence, &record.head, record.entry)?;
                if r.closure.is_some() {
                    release(db, &r)?;
                }
            }
            if fenced(db, id, &r.genesis)? {
                wake(db, id)?;
            }
            self.permit(access, None, Permission::Manage)?;
            Ok(r)
        })
    }
    /// # Errors
    /// Refuses a mismatched object, missing management scope or a body over 256 MiB.
    pub fn retain_round_object(
        &self,
        access: Access<'_>,
        reference: &Bytes,
        body: &[u8],
    ) -> Result<()> {
        self.permit(access, None, Permission::Manage)?;
        if body.len() > 256 * 1024 * 1024 || &Bytes::of(reference.key.clone(), body) != reference {
            return Err(Error::Conflict);
        }
        self.write(|db| {
            db.execute(
                "INSERT INTO round_objects VALUES(?,?) ON CONFLICT DO NOTHING",
                params![reference.sha256.as_str(), body],
            )?;
            if !db.query_row(
                "SELECT body=? FROM round_objects WHERE digest=?",
                params![body, reference.sha256.as_str()],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Conflict);
            }
            self.permit(access, None, Permission::Manage)
        })
    }
    /// # Errors
    /// Refuses a missing or altered original when assembling objects for handoff.
    pub fn round_object(&self, access: Access<'_>, reference: &Bytes) -> Result<Vec<u8>> {
        self.permit(access, None, Permission::Observe)?;
        self.read_db(|db| {
            let body: Vec<u8> = db.query_row(
                "SELECT body FROM round_objects WHERE digest=? AND length(body)=?
                 AND length(body)<=268435456",
                params![reference.sha256.as_str(), reference.byte_len],
                |r| r.get(0),
            )?;
            if &Bytes::of(reference.key.clone(), &body) != reference {
                return Err(Error::Conflict);
            }
            self.permit(access, None, Permission::Observe)?;
            Ok(body)
        })
    }
}
