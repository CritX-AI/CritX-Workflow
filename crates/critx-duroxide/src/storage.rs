use crate::{Error, OpenProvider, Result};
use critx_state::execution::{Admission, RetainedDispatch};
use critx_state::governance::{Capability, Governance};
use critx_state::ledger::{Permission, permission_scope};
use critx_state::{
    ledger::LedgerSnapshot,
    records::{self as state, Head, Receipt},
};
use critx_wire::Digest;
use sqlx::{Postgres, Row, Transaction};
use std::collections::BTreeMap;

const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;
/// Apply the same read budget to the transaction's prospective committed state.
/// A rejected write rolls back, leaving the previously readable history intact.
pub(crate) async fn check_publication_capacity(
    tx: &mut Transaction<'_, Postgres>,
    ns: &str,
    store: &str,
    reserved: &crate::budget::Reservation,
    evidence_count: u64,
) -> critx_state::Result<()> {
    let current: i64 = sqlx::query_scalar(&format!(
        "SELECT COALESCE(sum(octet_length(body)),0)::bigint FROM {ns}.critx_ledger WHERE id=$1"
    ))
    .bind(store)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| critx_state::Error::Backend("native capacity query unavailable".into()))?;
    let mut total = usize::try_from(current)
        .map_err(|_| critx_state::Error::Capacity("invalid retained byte count"))?;
    let mut receipts = 0_u64;
    let mut objects = 0_u64;
    for (table, column) in [
        ("critx_requests", "receipt"),
        ("critx_objects", "body"),
        ("critx_outbox", "budget"),
    ] {
        let (count,bytes):(i64,i64)=sqlx::query_as(&format!("SELECT count(*)::bigint,COALESCE(sum(octet_length({column})),0)::bigint FROM {ns}.{table}"))
            .fetch_one(&mut **tx).await.map_err(|_|critx_state::Error::Backend("native capacity query unavailable".into()))?;
        let bytes = usize::try_from(bytes)
            .map_err(|_| critx_state::Error::Capacity("invalid retained byte count"))?;
        if count < 0
            || count > state::MAX_ENTITIES as i64
            || bytes > MAX_HISTORY_BYTES.saturating_sub(total)
        {
            return Err(critx_state::Error::Capacity(
                "retained history row/byte budget",
            ));
        }
        total = total
            .checked_add(bytes)
            .ok_or(critx_state::Error::Capacity("retained byte overflow"))?;
        if table == "critx_requests" {
            receipts = count as u64;
        } else if table == "critx_objects" {
            objects = count as u64;
        }
    }
    if total > MAX_HISTORY_BYTES {
        return Err(critx_state::Error::Capacity("retained history byte budget"));
    }
    crate::budget::check_capacity(total as u64, receipts, objects, evidence_count, reserved)
        .map_err(crate::budget::state_error)?;
    Ok(())
}
#[derive(Debug)]
pub struct StoredHistory {
    pub head: Option<Head>,
    pub snapshot: Option<Vec<u8>>,
    pub receipts: BTreeMap<String, Receipt>,
    pub snapshots: BTreeMap<Digest, Vec<u8>>,
    pub objects: BTreeMap<Digest, Vec<u8>>,
}

pub(crate) struct LockedHistory<'a> {
    pub(crate) tx: Transaction<'a, Postgres>,
    pub(crate) ns: String,
    pub(crate) history: StoredHistory,
    pub(crate) agreements: BTreeMap<String, crate::budget::Agreement>,
}
impl std::fmt::Debug for LockedHistory<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockedHistory")
            .field("namespace", &self.ns)
            .finish_non_exhaustive()
    }
}
fn digest(text: String) -> Result<Digest> {
    serde_json::from_value(serde_json::Value::String(text)).map_err(|_| Error::Conflict)
}
impl OpenProvider {
    pub(crate) async fn lock(&self) -> Result<LockedHistory<'_>> {
        let ns = self.selection.identity.namespace.clone();
        let mut tx = self
            .provider
            .pool()
            .begin()
            .await
            .map_err(|_| Error::Storage)?;
        sqlx::query("SET LOCAL lock_timeout = '5s'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        let marker: Vec<u8> = sqlx::query_scalar(&format!(
            "SELECT binding FROM {ns}.critx_history WHERE singleton=TRUE FOR SHARE"
        ))
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
        if marker != self.selection.binding()?.as_str().as_bytes() {
            return Err(Error::Conflict);
        }
        let oversized: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM {ns}.critx_ledger WHERE id=$1 AND octet_length(body)>$2)"
        ))
        .bind(&self.selection.store)
        .bind(state::MAX_RECORD_BYTES as i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
        if oversized {
            return Err(Error::Capacity("ledger snapshot bound"));
        }
        // Serializes genesis as well as existing heads; provider queue leases are
        // separate and do not authorize a second native effect reservation.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("{ns}:{}", self.selection.store))
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        let row = sqlx::query(&format!("SELECT revision,digest,body FROM {ns}.critx_ledger WHERE id=$1 AND octet_length(body)<=$2 FOR UPDATE"))
            .bind(&self.selection.store).bind(state::MAX_RECORD_BYTES as i64)
            .fetch_optional(&mut *tx).await.map_err(|_| Error::Storage)?;
        let (head, snapshot) = match row {
            Some(row) => {
                let revision: i64 = row.try_get("revision").map_err(|_| Error::Conflict)?;
                let hash = digest(row.try_get("digest").map_err(|_| Error::Conflict)?)?;
                let body: Vec<u8> = row.try_get("body").map_err(|_| Error::Conflict)?;
                let parsed: LedgerSnapshot = state::decode(&body).map_err(|_| Error::Conflict)?;
                if revision < 1
                    || parsed.revision != revision as u64
                    || Digest::from_bytes(&body) != hash
                    || parsed.store != self.selection.store
                    || parsed.mission != self.selection.mission
                    || parsed.provider != self.selection.identity
                {
                    return Err(Error::Conflict);
                }
                (
                    Some(Head {
                        revision: revision as u64,
                        digest: hash,
                    }),
                    Some(body),
                )
            }
            None => (None, None),
        };
        let mut history = StoredHistory {
            head,
            snapshot,
            receipts: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            objects: BTreeMap::new(),
        };
        let mut total = history.snapshot.as_ref().map_or(0, Vec::len);
        for (table, column) in [
            ("critx_requests", "receipt"),
            ("critx_objects", "body"),
            ("critx_outbox", "budget"),
        ] {
            let (count, bytes): (i64, i64) = sqlx::query_as(&format!("SELECT count(*)::bigint,COALESCE(sum(octet_length({column})),0)::bigint FROM {ns}.{table}"))
                .fetch_one(&mut *tx).await.map_err(|_| Error::Storage)?;
            if count < 0
                || count > state::MAX_ENTITIES as i64
                || bytes < 0
                || bytes as usize > MAX_HISTORY_BYTES.saturating_sub(total)
            {
                return Err(Error::Capacity("retained history bounds"));
            }
            total += bytes as usize;
        }
        let rows = sqlx::query(&format!(
            "SELECT request,intent,receipt FROM {ns}.critx_requests"
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
        for row in rows {
            let request: String = row.try_get("request").map_err(|_| Error::Conflict)?;
            let bytes: Vec<u8> = row.try_get("receipt").map_err(|_| Error::Conflict)?;
            let receipt: Receipt = state::decode(&bytes).map_err(|_| Error::Conflict)?;
            if receipt.request != request || receipt.store != self.selection.store {
                return Err(Error::Conflict);
            }
            history.receipts.insert(request, receipt);
        }
        let rows = sqlx::query(&format!("SELECT digest,body FROM {ns}.critx_objects"))
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        for row in rows {
            let key = digest(row.try_get("digest").map_err(|_| Error::Conflict)?)?;
            let bytes: Vec<u8> = row.try_get("body").map_err(|_| Error::Conflict)?;
            if Digest::from_bytes(&bytes) != key {
                return Err(Error::Conflict);
            }
            if let Ok(snapshot) = state::decode::<LedgerSnapshot>(&bytes) {
                if snapshot.store != self.selection.store
                    || snapshot.mission != self.selection.mission
                    || snapshot.provider != self.selection.identity
                {
                    return Err(Error::Conflict);
                }
                history.snapshots.insert(key, bytes);
            } else {
                history.objects.insert(key, bytes);
            }
        }
        let mut agreements = BTreeMap::new();
        let rows = sqlx::query(&format!("SELECT binding,budget FROM {ns}.critx_outbox"))
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        for row in rows {
            let binding: Vec<u8> = row.try_get("binding").map_err(|_| Error::Conflict)?;
            let bytes: Vec<u8> = row.try_get("budget").map_err(|_| Error::Conflict)?;
            let agreement = crate::budget::Agreement::decode(&bytes, &binding)?;
            if agreements
                .insert(agreement.attempt.clone(), agreement)
                .is_some()
            {
                return Err(Error::Conflict);
            }
        }
        // Genesis is valid only before the first retained request/object.
        if history.head.is_none()
            && (!history.receipts.is_empty()
                || !history.snapshots.is_empty()
                || !history.objects.is_empty()
                || !agreements.is_empty())
        {
            return Err(Error::Conflict);
        }
        Ok(LockedHistory {
            tx,
            ns,
            history,
            agreements,
        })
    }
    pub async fn inspect(
        &self,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<StoredHistory> {
        if g.mission().id != self.selection.mission {
            return Err(Error::Denied);
        }
        g.recheck(
            read,
            &permission_scope(
                &self.selection.mission,
                &self.selection.store,
                &self.selection.identity,
                None,
                Permission::Read,
            ),
            now,
        )?;
        let locked = self.lock().await?;
        Ok(locked.history)
    }
}

impl OpenProvider {
    /// One bounded consistent read, without loading receipt/history populations.
    pub(crate) async fn current_snapshot(&self) -> Result<LedgerSnapshot> {
        let (tx, snapshot) = self.read_snapshot().await?;
        tx.commit().await.map_err(|_| Error::Storage)?;
        Ok(snapshot)
    }

    /// Recover one original dispatch under plan-scoped Read without taking the writer lock.
    pub async fn reopen_admission(
        &self,
        attempt: &str,
        plan: &Digest,
        governance: &Governance,
        read: &Capability,
        now: u64,
        limits: &critx_wire::Limits,
    ) -> Result<Admission> {
        if governance.mission().id != self.selection.mission {
            return Err(Error::Denied);
        }
        let scope = permission_scope(
            &self.selection.mission,
            &self.selection.store,
            &self.selection.identity,
            Some(plan),
            Permission::Read,
        );
        governance.recheck(read, &scope, now)?;
        let (mut tx, mut snapshot) = self.read_snapshot().await?;
        let op = snapshot
            .operations
            .remove(attempt)
            .filter(|op| &op.plan.digest == plan)
            .ok_or(Error::Conflict)?;
        let ns = &self.selection.identity.namespace;
        let journal: Vec<u8> = sqlx::query_scalar(&format!(
            "SELECT body FROM {ns}.critx_objects WHERE digest=$1 AND octet_length(body)<=$2"
        ))
        .bind(op.dispatch.as_str())
        .bind(state::MAX_RECORD_BYTES as i64)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Conflict)?;
        let retained = RetainedDispatch::read(&op, &journal, limits)?;
        // Multiple citing views may share one stored body.
        let mut objects = BTreeMap::new();
        for r in retained.inputs() {
            if r.byte_len > self.evidence_limits().maximum_object_bytes {
                return Err(Error::Capacity("retained dispatch input"));
            }
            if objects
                .insert(r.sha256.to_artifact_digest().to_string(), r.byte_len as i64)
                .is_some_and(|length| length != r.byte_len as i64)
            {
                return Err(Error::Conflict);
            }
        }
        if objects.values().sum::<i64>() > MAX_HISTORY_BYTES as i64 {
            return Err(Error::Capacity("retained dispatch inputs"));
        }
        let (keys, lengths): (Vec<_>, Vec<_>) = objects.into_iter().unzip();
        let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(&format!(
            "SELECT digest,body FROM {ns}.critx_objects WHERE (digest,octet_length(body)) IN
             (SELECT * FROM unnest($1::text[], $2::bigint[]))"
        ))
        .bind(keys)
        .bind(lengths)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
        let objects: BTreeMap<_, std::sync::Arc<[u8]>> =
            rows.into_iter().map(|(k, b)| (k, b.into())).collect();
        let admission = retained.reopen(|r| {
            objects
                .get(r.sha256.to_artifact_digest().as_str())
                .cloned()
                .ok_or(critx_state::Error::Unavailable)
        })?;
        tx.commit().await.map_err(|_| Error::Storage)?;
        governance.recheck(read, &scope, now)?;
        Ok(admission)
    }

    async fn read_snapshot(&self) -> Result<(Transaction<'_, Postgres>, LedgerSnapshot)> {
        let ns = &self.selection.identity.namespace;
        let mut tx = self
            .provider
            .pool()
            .begin()
            .await
            .map_err(|_| Error::Storage)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        let marker: Vec<u8> = sqlx::query_scalar(&format!(
            "SELECT binding FROM {ns}.critx_history WHERE singleton=TRUE"
        ))
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
        if marker != self.selection.binding()?.as_str().as_bytes() {
            return Err(Error::Conflict);
        }
        let row = sqlx::query(&format!("SELECT revision,digest,body FROM {ns}.critx_ledger WHERE id=$1 AND octet_length(body)<=$2"))
            .bind(&self.selection.store).bind(state::MAX_RECORD_BYTES as i64)
            .fetch_optional(&mut *tx).await.map_err(|_| Error::Storage)?.ok_or(Error::Conflict)?;
        let revision: i64 = row.try_get("revision").map_err(|_| Error::Conflict)?;
        let hash = digest(row.try_get("digest").map_err(|_| Error::Conflict)?)?;
        let bytes: Vec<u8> = row.try_get("body").map_err(|_| Error::Conflict)?;
        let snapshot: LedgerSnapshot = state::decode(&bytes).map_err(|_| Error::Conflict)?;
        if revision < 1
            || snapshot.revision != revision as u64
            || Digest::from_bytes(&bytes) != hash
            || snapshot.store != self.selection.store
            || snapshot.mission != self.selection.mission
            || snapshot.provider != self.selection.identity
        {
            return Err(Error::Conflict);
        }
        Ok((tx, snapshot))
    }
}
