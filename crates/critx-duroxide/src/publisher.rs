use crate::{NativeActivities, OpenProvider, Result, storage::LockedHistory};
use critx_state::records::{self as state, Head};
use critx_state::{
    execution::transaction::{PreparedTransaction, TransactionInput, TransactionPublisher},
    store::Publication,
};
use critx_wire::Digest;
use sqlx::{Postgres, Row, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    pin::Pin,
};

pub(crate) struct PgPublisher<'db, 'auth> {
    tx: Option<Transaction<'db, Postgres>>,
    governance: &'auth critx_state::governance::Governance,
    host: &'auth dyn NativeActivities,
    attempt: Option<&'auth str>,
    existing: BTreeSet<Digest>,
    receipt_count: usize,
    namespace: String,
    store: String,
    expected: Option<Head>,
    outbox: Option<(String, String, Digest, Vec<u8>)>,
    agreements: BTreeMap<String, crate::budget::Agreement>,
}
impl std::fmt::Debug for PgPublisher<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgPublisher")
            .field("store", &self.store)
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}
impl<'a> LockedHistory<'a> {
    pub(crate) fn into_native<'auth>(
        self,
        provider: &OpenProvider,
        governance: &'auth critx_state::governance::Governance,
        host: &'auth dyn NativeActivities,
        attempt: Option<&'auth str>,
    ) -> Result<(TransactionInput, PgPublisher<'a, 'auth>)> {
        let expected = self.history.head.clone();
        let existing = self
            .history
            .objects
            .keys()
            .chain(self.history.snapshots.keys())
            .cloned()
            .collect();
        let receipt_count = self.history.receipts.len();
        let input = TransactionInput {
            store: provider.selection.store.clone(),
            mission: provider.selection.mission.clone(),
            provider: provider.selection.identity.clone(),
            head: self.history.head,
            snapshot: self.history.snapshot,
            receipts: self.history.receipts,
            snapshots: self.history.snapshots,
            objects: self.history.objects,
        };
        Ok((
            input,
            PgPublisher {
                tx: Some(self.tx),
                namespace: self.ns,
                store: provider.selection.store.clone(),
                expected,
                outbox: None,
                governance,
                host,
                attempt,
                existing,
                receipt_count,
                agreements: self.agreements,
            },
        ))
    }
}
impl PgPublisher<'_, '_> {
    pub(crate) fn reserve_outbox(
        &mut self,
        instance: String,
        input: String,
        binding: Digest,
        agreement: crate::budget::Agreement,
    ) -> Result<()> {
        if agreement.plan != binding || self.agreements.contains_key(&agreement.attempt) {
            return Err(crate::Error::Conflict);
        }
        let bytes = agreement.encode()?;
        self.agreements.insert(agreement.attempt.clone(), agreement);
        self.outbox = Some((instance, input, binding, bytes));
        Ok(())
    }
    pub(crate) fn required(
        &self,
        attempt: &str,
        activity: &str,
        plan: &Digest,
    ) -> Result<critx_runners::engine::EvidenceRequirements> {
        crate::budget::required(&self.agreements, attempt, activity, plan)
    }
    async fn commit(&mut self, prepared: &PreparedTransaction) -> critx_state::Result<Publication> {
        let mut tx = self.tx.take().ok_or(critx_state::Error::RequestConflict)?;
        let ns = &self.namespace;
        if prepared.expected() != self.expected.as_ref() {
            return Err(critx_state::Error::StaleHead);
        }
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*)::bigint FROM {ns}.critx_requests"))
                .fetch_one(&mut *tx)
                .await
                .map_err(storage)?;
        if count < 0 || count as usize != self.receipt_count {
            return Err(critx_state::Error::RequestConflict);
        }
        let snapshot: critx_state::ledger::LedgerSnapshot = state::decode(prepared.snapshot())?;
        let reserved = crate::budget::reservation(&snapshot, &self.agreements)
            .map_err(crate::budget::state_error)?;
        // SQL is source-owned. Namespace has a strict native identifier grammar;
        // every request, digest and byte body is a bound value.
        for (digest, bytes) in prepared.objects() {
            if bytes.len() as u64
                > critx_runners::engine::EvidenceLimits::POSTGRES.maximum_object_bytes
            {
                return Err(critx_state::Error::Capacity("immutable object byte budget"));
            }
            if self.existing.contains(digest) {
                continue;
            }
            if Digest::from_bytes(bytes) != *digest {
                return Err(critx_state::Error::RequestConflict);
            }
            sqlx::query(&format!(
                "INSERT INTO {ns}.critx_objects(digest,body) VALUES($1,$2) ON CONFLICT DO NOTHING"
            ))
            .bind(digest.as_str())
            .bind(bytes)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
            let stored: Vec<u8> = sqlx::query_scalar(&format!(
                "SELECT body FROM {ns}.critx_objects WHERE digest=$1"
            ))
            .bind(digest.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
            if stored != bytes {
                return Err(critx_state::Error::RequestConflict);
            }
        }
        let head = prepared.head();
        sqlx::query(&format!(
            "INSERT INTO {ns}.critx_objects(digest,body) VALUES($1,$2) ON CONFLICT DO NOTHING"
        ))
        .bind(head.digest.as_str())
        .bind(prepared.snapshot())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        let revision = i64::try_from(head.revision)
            .map_err(|_| critx_state::Error::Invalid("PG revision bound"))?;
        let changed = if let Some(expected) = &self.expected {
            sqlx::query(&format!("UPDATE {ns}.critx_ledger SET revision=$2,digest=$3,body=$4 WHERE id=$1 AND revision=$5 AND digest=$6"))
                .bind(&self.store).bind(revision).bind(head.digest.as_str()).bind(prepared.snapshot())
                .bind(i64::try_from(expected.revision).map_err(|_| critx_state::Error::Invalid("PG revision bound"))?).bind(expected.digest.as_str())
                .execute(&mut *tx).await.map_err(storage)?.rows_affected()
        } else {
            sqlx::query(&format!("INSERT INTO {ns}.critx_ledger(id,revision,digest,body) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING"))
                .bind(&self.store).bind(revision).bind(head.digest.as_str()).bind(prepared.snapshot())
                .execute(&mut *tx).await.map_err(storage)?.rows_affected()
        };
        if changed != 1 {
            return Err(critx_state::Error::StaleHead);
        }
        let receipt = state::encode(prepared.receipt())?;
        sqlx::query(&format!(
            "INSERT INTO {ns}.critx_requests(request,intent,receipt) VALUES($1,$2,$3)"
        ))
        .bind(prepared.request())
        .bind(prepared.intent().as_str())
        .bind(receipt)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        if let Some((instance, payload, binding, budget)) = &self.outbox {
            sqlx::query(&format!("INSERT INTO {ns}.critx_outbox(instance,binding,phase,payload,budget) VALUES($1,$2,'reserved',$3,$4) ON CONFLICT DO NOTHING"))
                .bind(instance).bind(binding.as_str().as_bytes()).bind(payload).bind(budget).execute(&mut *tx).await.map_err(storage)?;
            let row = sqlx::query(&format!(
                "SELECT binding,payload,budget FROM {ns}.critx_outbox WHERE instance=$1"
            ))
            .bind(instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
            let stored: Vec<u8> = row.try_get("binding").map_err(storage)?;
            let input: String = row.try_get("payload").map_err(storage)?;
            let stored_budget: Vec<u8> = row.try_get("budget").map_err(storage)?;
            if stored != binding.as_str().as_bytes()
                || &input != payload
                || &stored_budget != budget
            {
                return Err(critx_state::Error::RequestConflict);
            }
        }
        crate::storage::check_publication_capacity(
            &mut tx,
            ns,
            &self.store,
            &reserved,
            prepared.objects().len() as u64,
        )
        .await?;
        if let Some(attempt) = self.attempt {
            let current = self
                .host
                .context(attempt)
                .map_err(|_| critx_state::Error::Denied)?;
            if current.plan.plan().provider != *prepared.provider()
                || current.plan.plan().ledger != prepared.store()
            {
                return Err(critx_state::Error::Denied);
            }
            prepared.recheck(&current.governance, self.host.now_ms())?;
        } else {
            prepared.recheck(self.governance, self.host.now_ms())?;
        }
        match tx.commit().await {
            Ok(()) => Ok(Publication::Published(prepared.receipt().clone())),
            Err(_) => Ok(Publication::Uncertain {
                request: prepared.request().into(),
                binding: prepared.receipt().binding.clone(),
            }),
        }
    }
}
fn storage(_: sqlx::Error) -> critx_state::Error {
    // Never propagate backend Display strings: they can contain coordinates or
    // bound private payloads. The original request remains the recovery key.
    critx_state::Error::Backend("selected PostgreSQL transaction unavailable".into())
}
impl TransactionPublisher for PgPublisher<'_, '_> {
    fn publish<'a>(
        &'a mut self,
        prepared: &'a PreparedTransaction,
    ) -> Pin<Box<dyn Future<Output = critx_state::Result<Publication>> + Send + 'a>> {
        Box::pin(self.commit(prepared))
    }
}
