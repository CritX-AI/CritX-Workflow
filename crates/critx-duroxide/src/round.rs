//! Release entries share the enrolled provider's ledger, locks and original orchestration.
use crate::{Error, NativeFuture, OpenProvider, Result, runtime::Identity};
use critx_state::{
    governance::{Capability, Governance},
    ledger::{Permission, permission_scope},
    release::{Closure, Entry, Membership, Revision, RoundCapture, Sheet, Target},
    runtime::ProviderIdentity,
};
use critx_wire::{Bytes, Digest, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeSet;

#[cfg(feature = "durable-sqlite")]
#[path = "sqlite_round.rs"]
mod sqlite;

const MAX_ENTRIES: i64 = 65_536;
const MAX_BYTES: i64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Submitted,
    Visible,
    Pending,
}

/// The journal and enqueue fence share a snapshot. Duroxide history is sampled
/// separately, after that snapshot; its status is not a delivery observation.
#[derive(Debug)]
pub struct RoundObservation {
    pub capture: RoundCapture,
    pub instance: String,
    pub enqueue_fenced: bool,
    pub orchestration: Orchestration,
    /// Exact database bodies, each followed by LF, only when requested.
    pub journal: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Orchestration {
    NotFound,
    Running,
    Completed,
    Failed,
}

#[derive(Debug)]
pub struct Ready {
    pub members: Vec<String>,
    /// Delay until the earliest provider refusal's wait ends.
    pub retry_ms: Option<u64>,
}

/// These callbacks run inside the existing registered frontier and step activities.
pub trait NativeActivities: Send + Sync {
    fn ready<'a>(&'a self, round: &'a str, genesis: &'a Digest) -> NativeFuture<'a, Ready>;
    fn deliver<'a>(
        &'a self,
        round: &'a str,
        genesis: &'a Digest,
        member: &'a str,
        runtime: &'a duroxide::ActivityContext,
    ) -> NativeFuture<'a, ()>;
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalRecord {
    pub sequence: u64,
    pub head: Digest,
    pub entry: Entry,
}

pub(crate) fn instance(round: &str) -> String {
    format!("train-{}", Digest::from_bytes(round.as_bytes()).as_str())
}
fn prefix(round: &str) -> String {
    format!("@train/{}/", Digest::from_bytes(round.as_bytes()).as_str())
}
fn slot(key: &[u8]) -> String {
    format!("@train-slot/{}", Digest::from_bytes(key).as_str())
}
fn release_key(m: &Membership) -> Result<Vec<u8>> {
    encode(&("release", &m.environment, &m.product, &m.version))
}
fn destination_key(t: &Target) -> Result<Vec<u8>> {
    encode(&("destination", &t.service, &t.coordinate))
}
fn destination_keys(m: &Membership) -> Result<BTreeSet<Vec<u8>>> {
    use critx_state::release::{Lifecycle, Registration};
    use std::collections::btree_map::Entry;
    let mut keys = std::collections::BTreeMap::new();
    for (id, member) in &m.steps {
        let Some(target) = &member.target else {
            continue;
        };
        let role = Registration::lifecycle(&member.kind);
        match keys.entry(destination_key(target)?) {
            Entry::Vacant(slot) => {
                slot.insert(Some((id, member, role)));
            }
            Entry::Occupied(mut slot) => {
                let paired = slot.get().is_some_and(|(other, prior, prior_role)| {
                    member.target == prior.target
                        && match (prior_role, role) {
                            (
                                Some(Lifecycle::Opens(a)),
                                Some(Lifecycle::Closes { name: b, .. }),
                            ) if a == b => member.needs.contains(other),
                            (
                                Some(Lifecycle::Closes { name: a, .. }),
                                Some(Lifecycle::Opens(b)),
                            ) if a == b => prior.needs.contains(id),
                            _ => false,
                        }
                });
                if !paired {
                    return Err(Error::Invalid(
                        "coordinate_writer: two writers at one resolved destination",
                    ));
                }
                slot.insert(None);
            }
        }
    }
    if keys
        .values()
        .flatten()
        .any(|(_, _, role)| matches!(role, Some(Lifecycle::Closes { .. })))
    {
        return Err(Error::Invalid(
            "coordinate_writer: lifecycle closer without its opener",
        ));
    }
    Ok(keys.into_keys().collect())
}

fn admission_keys(m: &Membership) -> Result<BTreeSet<Vec<u8>>> {
    let mut keys = destination_keys(m)?;
    keys.insert(encode(&("round", &m.round))?);
    keys.insert(release_key(m)?);
    if let Some(link) = &m.follows {
        keys.insert(encode(&("follows", &link.round))?);
    }
    Ok(keys)
}

// Database and transport errors may contain credentials. Preserve their disposition, not their text.
fn storage<E>(_: E) -> Error {
    Error::Storage
}
fn unknown<E>(_: E) -> Error {
    Error::Unknown
}
fn conflict<E>(_: E) -> Error {
    Error::Conflict
}
fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    Ok(canonical_json_bytes(value).map_err(critx_state::Error::from)?)
}

/// Replay every entry even when returning an earlier capture. A history that fails replay
/// cannot be used at any sequence.
fn replay(
    rows: Vec<JournalRecord>,
    round: &str,
    identity: &ProviderIdentity,
    history: &Digest,
    at: Option<u64>,
) -> Result<RoundCapture> {
    let mut rows = rows.into_iter();
    let first = rows.next().ok_or(Error::RoundMissing)?;
    let mut state = RoundCapture::first(first.entry)?;
    if first.sequence != 1
        || first.head != state.head
        || state.membership.round != round
        || &state.membership.provider != identity
        || &state.membership.history != history
    {
        return Err(Error::Conflict);
    }
    let mut found = (at == Some(state.sequence)).then(|| state.clone());
    for row in rows {
        // A journal that its own reducer refuses must be restored, never rewritten.
        state
            .append(row.sequence, &row.head, row.entry)
            .map_err(|_refused_record| Error::Replay)?;
        if at == Some(state.sequence) {
            found = Some(state.clone());
        }
    }
    match at {
        None => Ok(state),
        Some(_) => found.ok_or(Error::Invalid("the round's journal has no such entry")),
    }
}

/// Capability checked on the actual database transaction, including immediately before publication.
#[derive(Clone, Copy, Debug)]
pub struct Access<'a> {
    pub governance: &'a Governance,
    pub capability: &'a Capability,
    pub now: fn() -> u64,
}
impl OpenProvider {
    fn permit_round(
        &self,
        access: Access<'_>,
        head: Option<&Digest>,
        permission: Permission,
    ) -> Result<()> {
        let scope = permission_scope(
            &self.selection.mission,
            &self.selection.store,
            self.identity(),
            head,
            permission,
        );
        access
            .governance
            .recheck(access.capability, &scope, (access.now)())?;
        Ok(())
    }
    async fn journal_tx(&self, id: &str, write: bool) -> Result<Transaction<'_, Postgres>> {
        let mut tx = self.provider.pool().begin().await.map_err(storage)?;
        if write {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
                .bind(format!("{}:{}", self.identity().namespace, prefix(id)))
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        } else {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        let marker: Vec<u8> = sqlx::query_scalar(&format!(
            "SELECT binding FROM {}.critx_history WHERE singleton",
            self.identity().namespace
        ))
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if marker != self.selection.binding()?.as_str().as_bytes() {
            return Err(Error::Conflict);
        }
        Ok(tx)
    }
    fn table(&self) -> String {
        format!("{}.critx_ledger", self.identity().namespace)
    }
    async fn rows(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        round: &str,
        mut originals: Option<&mut Vec<u8>>,
    ) -> Result<Vec<JournalRecord>> {
        let table = self.table();
        let pattern = format!("{}%", prefix(round));
        let (count, size): (i64,i64) = sqlx::query_as(&format!("SELECT count(*), coalesce(sum(octet_length(body)),0)::bigint FROM {table} WHERE id LIKE $1")).bind(&pattern).fetch_one(&mut **tx).await.map_err(storage)?;
        if count > MAX_ENTRIES || size > MAX_BYTES {
            return Err(Error::Capacity("release journal capture"));
        }
        if let Some(bodies) = &mut originals {
            bodies.reserve(usize::try_from(size + count).map_err(conflict)?);
        }
        let rows: Vec<(i64, String, Vec<u8>)> = sqlx::query_as(&format!(
            "SELECT revision,digest,body FROM {table} WHERE id LIKE $1 ORDER BY revision"
        ))
        .bind(pattern)
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
        rows.into_iter()
            .map(|(seq, hash, body)| {
                if Digest::from_bytes(&body).as_str() != hash {
                    return Err(Error::Conflict);
                }
                let record: JournalRecord = serde_json::from_slice(&body)?;
                if i64::try_from(record.sequence) != Ok(seq) {
                    return Err(Error::Conflict);
                }
                if let Some(bodies) = &mut originals {
                    bodies.extend_from_slice(&body);
                    bodies.push(b'\n');
                }
                Ok(record)
            })
            .collect()
    }
    async fn capture_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        round: &str,
    ) -> Result<RoundCapture> {
        self.replay_in(tx, round, None).await
    }
    async fn replay_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        round: &str,
        at: Option<u64>,
    ) -> Result<RoundCapture> {
        replay(
            self.rows(tx, round, None).await?,
            round,
            self.identity(),
            &self.selection.history,
            at,
        )
    }
    /// Reads a closed predecessor without taking its lock or changing its journal.
    async fn predecessor(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        m: &Membership,
    ) -> Result<Option<std::sync::Arc<RoundCapture>>> {
        let Some(link) = &m.follows else {
            return Ok(None);
        };
        if link.round == m.round {
            return Err(Error::Invalid(
                "choose a new round ID for the following release",
            ));
        }
        let prior = self.capture_in(tx, &link.round).await?;
        if prior.closure != Some(Closure::Retired) {
            return Err(Error::Invalid(
                "the predecessor must have retired; inspect train status before starting the following round",
            ));
        }
        if m.environment != prior.membership.environment || m.product != prior.membership.product {
            return Err(Error::Invalid(
                "the following round must use the same environment and product",
            ));
        }
        if link.final_head != prior.head || link.closed_sequence != prior.sequence {
            return Err(Error::Restore(
                "restore the predecessor at its committed retirement",
            ));
        }
        Ok(Some(std::sync::Arc::new(prior)))
    }

    async fn attach_predecessor(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        r: &mut RoundCapture,
    ) -> Result<()> {
        if let Some(link) = &r.membership.follows {
            let bound: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE id=$1 AND digest=$2 AND body=$3)",
                self.table()
            ))
            .bind(slot(&encode(&("follows", &link.round))?))
            .bind(r.genesis.as_str())
            .bind(r.membership.round.as_bytes())
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?;
            if !bound {
                return Err(Error::Restore(
                    "restore the committed predecessor link of this admission",
                ));
            }
            r.predecessor = self.predecessor(tx, &r.membership).await?;
        }
        Ok(())
    }

    async fn reverse_link(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        a: &RoundCapture,
    ) -> Result<Option<String>> {
        let row: Option<(String, Vec<u8>)> = sqlx::query_as(&format!(
            "SELECT digest,body FROM {} WHERE id=$1",
            self.table()
        ))
        .bind(slot(&encode(&("follows", &a.membership.round))?))
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        let Some((digest, bytes)) = row else {
            return Ok(None);
        };
        let owner = String::from_utf8(bytes).map_err(conflict)?;
        let b = self.replay_in(tx, &owner, Some(1)).await?;
        if b.genesis.as_str() != digest
            || b.membership.follows.as_ref().is_none_or(|link| {
                link.round != a.membership.round
                    || link.final_head != a.head
                    || link.closed_sequence != a.sequence
            })
        {
            return Err(Error::Restore(
                "restore the matching following admission and its predecessor link",
            ));
        }
        Ok(Some(owner))
    }

    async fn insert_record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        round: &str,
        record: &JournalRecord,
    ) -> Result<()> {
        let body = encode(record)?;
        let seq = i64::try_from(record.sequence).map_err(conflict)?;
        let prefix = prefix(round);
        let table = self.table();
        let size: i64 = sqlx::query_scalar(&format!(
            "SELECT coalesce(sum(octet_length(body)),0)::bigint FROM {table} WHERE id LIKE $1"
        ))
        .bind(format!("{prefix}%"))
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
        if seq > MAX_ENTRIES || i64::try_from(body.len()).map_or(true, |s| s > MAX_BYTES - size) {
            return Err(Error::Capacity("release journal capacity"));
        }
        sqlx::query(&format!(
            "INSERT INTO {table}(id,revision,digest,body) VALUES($1,$2,$3,$4)"
        ))
        .bind(format!("{prefix}{seq}"))
        .bind(seq)
        .bind(Digest::from_bytes(&body).as_str())
        .bind(body)
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
        Ok(())
    }
    async fn reserve_membership(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        m: &Membership,
        head: &Digest,
        existing: bool,
    ) -> Result<()> {
        let keys: Vec<_> = admission_keys(m)?.into_iter().map(|k| slot(&k)).collect();
        let table = self.table();
        // All keys, including the permanent follows edge, arbitrate in the same order.
        // Attaching an existing journal never creates a missing reservation.
        let affected: i64 = if existing {
            sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE id=ANY($1) AND digest=$2 AND body=$3"
            ))
            .bind(&keys)
            .bind(head.as_str())
            .bind(m.round.as_bytes())
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?
        } else {
            let result = sqlx::query(&format!("INSERT INTO {table}(id,revision,digest,body) SELECT id,1,$2,$3 FROM unnest($1::text[]) AS id ORDER BY id ON CONFLICT DO NOTHING"))
                .bind(&keys).bind(head.as_str()).bind(m.round.as_bytes()).execute(&mut **tx).await.map_err(storage)?;
            i64::try_from(result.rows_affected()).map_err(conflict)?
        };
        if usize::try_from(affected) == Ok(keys.len()) {
            return Ok(());
        }
        if !existing {
            let release_slot = slot(&release_key(m)?);
            let row: Option<(String,String,Vec<u8>)> = sqlx::query_as(&format!("SELECT id,digest,body FROM {table} WHERE id=ANY($1) AND (digest<>$2 OR body<>$3) ORDER BY (id=$4) DESC,id LIMIT 1"))
                .bind(&keys).bind(head.as_str()).bind(m.round.as_bytes()).bind(&release_slot)
                .fetch_optional(&mut **tx).await.map_err(storage)?;
            if let Some((id, digest, owner)) = row {
                let owner = String::from_utf8(owner).map_err(conflict)?;
                if id == release_slot {
                    let other = self.capture_in(tx, &owner).await?;
                    if other.genesis.as_str() != digest
                        || release_key(&other.membership)? != release_key(m)?
                    {
                        return Err(Error::Restore(
                            "restore the original version reservation and its owning admission",
                        ));
                    }
                    return Err(Error::VersionReserved {
                        owner,
                        reason: other.version_disposition().reason,
                    });
                }
                return Err(Error::Occupied(owner));
            }
            // Under READ COMMITTED, a conflicting slot can be released before this lookup.
            return Err(Error::Conflict);
        }
        Err(Error::Restore(
            "restore the original release journal and its reservations",
        ))
    }

    /// # Errors
    /// Returns the existing round name on any overlapping reservation. No effects are dispatched here.
    pub async fn admit_round(
        &self,
        access: Access<'_>,
        membership: Membership,
        revision: Revision,
    ) -> Result<RoundCapture> {
        self.permit_round(access, None, Permission::Manage)?;
        let name = membership.round.clone();
        let head = revision.head(&membership)?;
        if &membership.provider != self.identity() || membership.history != self.selection.history {
            return Err(Error::Conflict);
        }
        let mut tx = self.journal_tx(&name, true).await?;
        let prior = self.predecessor(&mut tx, &membership).await?;
        let existing: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM {} WHERE id=$1)",
            self.table()
        ))
        .bind(format!("{}1", prefix(&name)))
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if existing {
            let r = self.capture_in(&mut tx, &name).await?;
            if r.genesis != head {
                return Err(Error::Occupied(name));
            }
            if r.closure.is_some() {
                self.permit_round(access, None, Permission::Manage)?;
                tx.commit().await.map_err(storage)?;
                return Ok(r);
            }
        }
        self.reserve_membership(&mut tx, &membership, &head, existing)
            .await?;
        if !existing {
            if let Some(a) = prior
                && a.membership.version == membership.version
                && !a.version_disposition().released
            {
                return Err(Error::Restore(
                    "the predecessor kept its version; restore its reservation",
                ));
            }
            let record = JournalRecord {
                sequence: 1,
                head,
                entry: Entry::Admission {
                    membership: Some(Box::new(membership)),
                    revision,
                },
            };
            self.insert_record(&mut tx, &name, &record).await?;
        }
        let result = self.capture_in(&mut tx, &name).await?;
        self.permit_round(access, None, Permission::Manage)?;
        tx.commit().await.map_err(unknown)?;
        Ok(result)
    }
    /// A read-only, scoped snapshot. A head-scoped observer cannot read a different revision.
    /// # Errors
    /// Missing history, a mismatched scope or an invalid journal refuses the capture.
    pub async fn capture_round(
        &self,
        round: &str,
        head: Option<&Digest>,
        access: Access<'_>,
    ) -> Result<RoundCapture> {
        self.permit_round(access, head, Permission::Observe)?;
        let mut tx = self.journal_tx(round, false).await?;
        let mut capture = self.capture_in(&mut tx, round).await?;
        if head.is_some_and(|h| h != &capture.head) {
            return Err(Error::Conflict);
        }
        if head.is_none() {
            self.attach_predecessor(&mut tx, &mut capture).await?;
            if capture.closure == Some(Closure::Retired) {
                capture.current_follower = self.reverse_link(&mut tx, &capture).await?;
            }
        }
        self.permit_round(access, head, Permission::Observe)?;
        tx.commit().await.map_err(storage)?;
        Ok(capture)
    }
    async fn fenced(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        instance: &str,
        round: &str,
        genesis: &Digest,
    ) -> Result<bool> {
        let marker: Option<bool> = sqlx::query_scalar(&format!(
            "SELECT revision=1 AND digest=$2 AND body=$3 FROM {} WHERE id=$1",
            self.table()
        ))
        .bind(format!("@train-instance/{instance}"))
        .bind(genesis.as_str())
        .bind(round.as_bytes())
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        match marker {
            Some(false) => Err(Error::Conflict),
            other => Ok(other.is_some()),
        }
    }

    /// Observe the original round without acquiring worker authority or waking it.
    /// A fence with no visible start is unresolved, including while a start is queued.
    /// # Errors
    /// Refuses a broken journal, conflicting fence, unavailable history or stale access.
    pub async fn observe_round(
        &self,
        round: &str,
        access: Access<'_>,
        include_journal: bool,
    ) -> Result<RoundObservation> {
        self.permit_round(access, None, Permission::Observe)?;
        let mut tx = self.journal_tx(round, false).await?;
        let mut journal = Vec::new();
        let rows = self
            .rows(&mut tx, round, include_journal.then_some(&mut journal))
            .await?;
        let mut capture = replay(rows, round, self.identity(), &self.selection.history, None)?;
        self.attach_predecessor(&mut tx, &mut capture).await?;
        if capture.closure == Some(Closure::Retired) {
            capture.current_follower = self.reverse_link(&mut tx, &capture).await?;
        }
        let instance = instance(round);
        let enqueue_fenced = self
            .fenced(&mut tx, &instance, round, &capture.genesis)
            .await?;
        tx.commit().await.map_err(storage)?;
        let orchestration = match duroxide::Client::new(self.provider.clone())
            .get_orchestration_status(&instance)
            .await
            .map_err(storage)?
        {
            duroxide::OrchestrationStatus::NotFound => Orchestration::NotFound,
            duroxide::OrchestrationStatus::Running { .. } => Orchestration::Running,
            duroxide::OrchestrationStatus::Completed { .. } => Orchestration::Completed,
            duroxide::OrchestrationStatus::Failed { .. } => Orchestration::Failed,
        };
        self.permit_round(access, None, Permission::Observe)?;
        Ok(RoundObservation {
            capture,
            instance,
            enqueue_fenced,
            orchestration,
            journal,
        })
    }

    /// The round as it stood right after its entry `sequence`, read in one read-only snapshot
    /// that replays the whole history. Returned only to a ledger-wide observer.
    /// # Errors
    /// As for `round_history`; `Invalid` when the history has no entry `sequence`.
    pub async fn capture_at(
        &self,
        round: &str,
        sequence: u64,
        access: Access<'_>,
    ) -> Result<RoundCapture> {
        self.permit_round(access, None, Permission::Observe)?;
        let mut tx = self.journal_tx(round, false).await?;
        let mut capture = self.replay_in(&mut tx, round, Some(sequence)).await?;
        self.attach_predecessor(&mut tx, &mut capture).await?;
        self.permit_round(access, None, Permission::Observe)?;
        tx.commit().await.map_err(storage)?;
        Ok(capture)
    }
    /// # Errors
    /// As for `capture_round`: a missing round, a history that does not start at its admission
    /// or does not replay refuses. Returns history only to a ledger-wide observer.
    pub async fn round_history(
        &self,
        round: &str,
        access: Access<'_>,
    ) -> Result<Vec<JournalRecord>> {
        self.permit_round(access, None, Permission::Observe)?;
        let mut tx = self.journal_tx(round, false).await?;
        // Only a history that starts at its admission and replays without a gap is returned, so
        // an absent record in it means absent; the replay reads the same snapshot.
        self.capture_in(&mut tx, round).await?;
        let rows = self.rows(&mut tx, round, None).await?;
        self.permit_round(access, None, Permission::Observe)?;
        tx.commit().await.map_err(storage)?;
        Ok(rows)
    }
    /// # Errors
    /// Reopens only the original head. Losing a commit acknowledgement grants no send.
    pub async fn lock_round<'a>(
        &'a self,
        round: &str,
        head: &Digest,
        access: Access<'a>,
    ) -> Result<LockedRound<'a>> {
        self.permit_round(access, None, Permission::Manage)?;
        let mut tx = self.journal_tx(round, true).await?;
        let mut capture = self.capture_in(&mut tx, round).await?;
        self.attach_predecessor(&mut tx, &mut capture).await?;
        if head != &capture.head {
            return Err(critx_state::Error::StaleHead.into());
        }
        Ok(LockedRound {
            provider: self,
            access,
            tx,
            capture,
        })
    }
    /// The ledger's own time (Unix milliseconds) from the PostgreSQL server. Every controller
    /// shares it, unlike a controller's clock.
    /// # Errors
    /// The provider cannot be reached.
    pub async fn ledger_now(&self) -> Result<u64> {
        ledger_time(self.provider.pool()).await
    }
    /// Dispatch the original provider instance once. A missing history after an uncertain enqueue never resubmits it.
    /// # Errors
    /// Missing or unavailable original history must be restored, not replaced.
    pub async fn wake_round(
        &self,
        round: &str,
        genesis: &Digest,
        access: Access<'_>,
    ) -> Result<Wake> {
        self.permit_round(access, None, Permission::Manage)?;
        let mut tx = self.journal_tx(round, true).await?;
        let capture = self.capture_in(&mut tx, round).await?;
        if genesis != &capture.genesis {
            return Err(Error::Conflict);
        }
        let instance = instance(round);
        let changed = sqlx::query(&format!(
            "INSERT INTO {} (id,revision,digest,body) VALUES($1,1,$2,$3) ON CONFLICT DO NOTHING",
            self.table()
        ))
        .bind(format!("@train-instance/{instance}"))
        .bind(genesis.as_str())
        .bind(round.as_bytes())
        .execute(&mut *tx)
        .await
        .map_err(storage)?
        .rows_affected();
        if changed == 0 && !self.fenced(&mut tx, &instance, round, genesis).await? {
            return Err(Error::Conflict);
        }
        self.permit_round(access, None, Permission::Manage)?;
        tx.commit().await.map_err(unknown)?;
        let client = duroxide::Client::new(self.provider.clone());
        if changed == 1 {
            let payload = serde_json::to_string(&Identity {
                attempt: round.into(),
                plan: genesis.clone(),
            })?;
            client
                .start_orchestration(&instance, crate::runtime::ORCHESTRATION, payload)
                .await
                .map_err(unknown)?;
            Ok(Wake::Submitted)
        } else {
            if matches!(
                client
                    .get_orchestration_status(&instance)
                    .await
                    .map_err(storage)?,
                duroxide::OrchestrationStatus::NotFound
            ) {
                // A marker commits before enqueue. Absence is not permission to replace it.
                return Ok(Wake::Pending);
            }
            client
                .enqueue_event(instance, crate::runtime::WAKE, "resume original round")
                .await
                .map_err(unknown)?;
            Ok(Wake::Visible)
        }
    }
}

async fn ledger_time<'e>(executor: impl sqlx::PgExecutor<'e>) -> Result<u64> {
    let ms: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(executor)
            .await
            .map_err(storage)?;
    u64::try_from(ms).map_err(conflict)
}

/// Holds the same per-round transaction lock across the last precondition check and native send.
#[derive(Debug)]
pub struct LockedRound<'a> {
    provider: &'a OpenProvider,
    access: Access<'a>,
    tx: Transaction<'a, Postgres>,
    capture: RoundCapture,
}
impl LockedRound<'_> {
    #[must_use]
    pub fn capture(&self) -> &RoundCapture {
        &self.capture
    }
    /// The ledger's time, read in this transaction while it holds the round's lock. Lease ends,
    /// waits and answer expiry are decided by this clock, never by a controller's.
    /// # Errors
    /// The provider cannot be reached.
    pub async fn now(&mut self) -> Result<u64> {
        // The time a round uses never goes back: a database clock set back cannot make an
        // expired answer, lease or wait current again.
        Ok(ledger_time(&mut *self.tx)
            .await?
            .max(self.capture.latest_ms))
    }
    /// The reconciliation route's only write that returns a held claim to its intent: binds the
    /// current claim by its fence and takes the time from the ledger under this lock. The journal
    /// accepts it only for a kind whose duplicate arrival is harmless, after the lease, on a
    /// reading that shows the frozen precondition.
    /// # Errors
    /// Refuses another claim, a live lease, another state, another kind or a zero-length reading.
    pub async fn return_claim(
        mut self,
        step: &str,
        fence: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> Result<RoundCapture> {
        let at_ms = self.now().await?;
        self.write(std::iter::once(Entry::Returned {
            step: step.into(),
            fence,
            at_ms,
            state,
            evidence,
        }))
        .await
    }
    /// # Errors
    /// A stale claim, head, permission or uncertain commit cannot produce a send permit.
    pub async fn append(self, entry: Entry) -> Result<RoundCapture> {
        self.append_all(std::iter::once(entry)).await
    }

    /// Record the owner's exact answer against the displayed sheet under the current head lock.
    /// # Errors
    /// Refuses a stale revision, sheet, member, binding or replayed answer.
    pub async fn record_answer(self, sheet: Sheet, authorization: String) -> Result<RoundCapture> {
        self.append(Entry::Answer {
            sheet: Box::new(sheet),
            authorization,
        })
        .await
    }

    async fn release_slots(&mut self) -> Result<()> {
        let r = &self.capture;
        let m = &r.membership;
        let mut ids: Vec<_> = destination_keys(m)?
            .into_iter()
            .map(|key| slot(&key))
            .collect();
        if r.closure == Some(Closure::Retired) && r.version_disposition().released {
            ids.push(slot(&release_key(m)?));
        } else {
            let owned: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE id=$1 AND digest=$2 AND body=$3)",
                self.provider.table()
            ))
            .bind(slot(&release_key(m)?))
            .bind(r.genesis.as_str())
            .bind(m.round.as_bytes())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(storage)?;
            if !owned {
                return Err(Error::Restore(
                    "restore the version reservation owned by this round before closing it",
                ));
            }
        }
        let deleted = sqlx::query(&format!(
            "DELETE FROM {} WHERE id=ANY($1) AND digest=$2 AND body=$3",
            self.provider.table()
        ))
        .bind(&ids)
        .bind(r.genesis.as_str())
        .bind(m.round.as_bytes())
        .execute(&mut *self.tx)
        .await
        .map_err(storage)?
        .rows_affected();
        if deleted != ids.len() as u64 {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// Append inseparable hosted child intents or observations in one transaction.
    /// # Errors
    /// If one transition is refused, no member of the group is claimed.
    pub async fn append_all(
        self,
        entries: impl IntoIterator<Item = Entry> + Send,
    ) -> Result<RoundCapture> {
        let entries: Vec<Entry> = entries.into_iter().collect();
        // Only the reconciliation route writes a return to the intent, with its own ledger time.
        if entries.iter().any(|e| matches!(e, Entry::Returned { .. })) {
            return Err(Error::Invalid(
                "a held write returns to its intent only through reconciliation",
            ));
        }
        self.write(entries).await
    }

    async fn write(
        mut self,
        entries: impl IntoIterator<Item = Entry> + Send,
    ) -> Result<RoundCapture> {
        for entry in entries {
            if let Entry::Answer { sheet, .. } = &entry {
                sheet.check_partition(&self.capture)?;
            }
            if let Entry::Intent { claim } = &entry {
                let now = self.now().await?;
                if now < claim.claimed_at_ms || now >= claim.lease_until_ms {
                    return Err(Error::Denied);
                }
                claim.intent.check(&self.capture, now)?;
            }
            let seq = self
                .capture
                .sequence
                .checked_add(1)
                .ok_or(Error::Conflict)?;
            let record = JournalRecord {
                sequence: seq,
                head: self.capture.head.clone(),
                entry,
            };
            self.provider
                .insert_record(&mut self.tx, &self.capture.membership.round, &record)
                .await?;
            self.capture.append(seq, &record.head, record.entry)?;
            if self.capture.closure.is_some() {
                self.release_slots().await?;
            }
        }
        self.provider
            .permit_round(self.access, None, Permission::Manage)?;
        self.tx.commit().await.map_err(unknown)?;
        Ok(self.capture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The admission bytes and genesis come from the recorded synthetic Atlas controller restart.
    // This build computes the reservation slot set and the encoded journal record digests.
    #[test]
    fn replay_and_close_a_unique_destination_admission() -> Result<()> {
        let raw = include_bytes!("../tests/fixtures/unique-destinations.json");
        let entry: Entry = serde_json::from_slice(raw)?;
        assert_eq!(serde_json::to_vec(&entry)?, raw.as_slice());
        let mut r = RoundCapture::first(entry.clone())?;
        assert_eq!(
            r.genesis.as_str(),
            "sha256:d3448f0168948cc0645708a0e1657e8c4a78030bdc63cf1cf2edc73af865c397"
        );
        let keys = admission_keys(&r.membership)?;
        let slots: BTreeSet<_> = keys.iter().map(|k| slot(k)).collect();
        assert_eq!(
            Digest::from_bytes(&encode(&slots)?).as_str(),
            "sha256:a75d67f9a0bb15430c59c5dfc3660dd69d51a425e0b788bb0e6174fb25026c5e"
        );
        let record = JournalRecord {
            sequence: 1,
            head: r.genesis.clone(),
            entry,
        };
        assert_eq!(
            Digest::from_bytes(&encode(&record)?).as_str(),
            "sha256:ca9d3de6a29146b8eff11c97a0a0c4ac49a4e3d2545333e080f4d8c992d18e48"
        );
        r.append(
            2,
            &record.head,
            Entry::Closed {
                closure: Closure::Retired,
            },
        )?;
        assert_eq!(r.closure, Some(Closure::Retired));
        assert!(r.version_disposition().released);
        Ok(())
    }

    #[test]
    fn replay_keeps_an_answer_recorded_with_a_settled_row() -> Result<()> {
        let rows = include_str!("../tests/fixtures/legacy-settlement.jsonl")
            .lines()
            .map(|raw| {
                let record: JournalRecord = serde_json::from_str(raw)?;
                assert_eq!(encode(&record)?, raw.as_bytes());
                Ok(record)
            })
            .collect::<Result<Vec<_>>>()?;
        let first = rows.first().ok_or(Error::RoundMissing)?;
        let Entry::Admission {
            membership: Some(membership),
            revision,
        } = &first.entry
        else {
            return Err(Error::Conflict);
        };
        let identity = membership.provider.clone();
        let history = membership.history.clone();
        let revision = revision.clone();
        // Each recorded answer's digest with the decision basis its exact text states.
        let answers = rows
            .iter()
            .filter_map(|row| match &row.entry {
                Entry::Answer { authorization, .. } => Some(authorization),
                _ => None,
            })
            .map(|raw| {
                let text: serde_json::Value = serde_json::from_str(raw)?;
                let field = |name| text.get(name).cloned().ok_or(Error::Conflict);
                let basis = critx_state::release::DecisionBasis {
                    work_id: serde_json::from_value(field("work_id")?)?,
                    decision: serde_json::from_value(field("decision")?)?,
                    candidate: serde_json::from_value(field("candidate")?)?,
                };
                Ok((Digest::from_bytes(raw.as_bytes()), basis))
            })
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(answers.len(), 2);
        let last = rows.last().ok_or(Error::RoundMissing)?;
        let (sequence, entry) = (last.sequence, last.entry.clone());
        let Entry::Answer { sheet, .. } = &entry else {
            return Err(Error::Conflict);
        };
        let sheet = sheet.clone();
        let capture = replay(rows, "stale-settlement", &identity, &history, None)?;
        assert!(matches!(
            sheet.check_partition(&capture),
            Err(critx_state::Error::StaleHead)
        ));
        assert_eq!(
            encode(&capture)?,
            include_bytes!("../tests/fixtures/legacy-settlement-capture.json").as_slice()
        );
        // What the serialized capture does not carry: the delivered row's decision is the first
        // answer's, both answers keep their basis, and the fixture's head admits its revision.
        let delivered = capture.write_row("first").ok_or(Error::Conflict)?;
        assert!(delivered.settlement.is_some());
        assert_eq!(delivered.decision, answers.first().map(|(_, basis)| basis));
        for (digest, basis) in &answers {
            assert_eq!(capture.answer_basis(digest), Some(basis));
        }
        assert_eq!(capture.admission(&capture.head), Some(&revision));
        // An answer that reuses a recorded identifier is refused.
        let mut again = capture.clone();
        assert!(matches!(
            again.append(sequence + 1, &capture.head, entry),
            Err(critx_state::Error::RequestConflict)
        ));
        again.append(
            sequence + 1,
            &capture.head,
            Entry::Closed {
                closure: Closure::Retired,
            },
        )?;
        assert!(!again.version_disposition().released);
        Ok(())
    }
}
