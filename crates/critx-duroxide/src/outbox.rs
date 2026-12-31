use crate::{
    Error, Result,
    runtime::{DurableExecutor, RunContext, instance},
};
use critx_state::ledger::Permission;
use sqlx::Row;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutboxPhase {
    Reserved,
    Sending,
    Acknowledged,
    Unknown,
}
impl OutboxPhase {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "reserved" => Ok(Self::Reserved),
            "sending" => Ok(Self::Sending),
            "acknowledged" => Ok(Self::Acknowledged),
            "unknown" => Ok(Self::Unknown),
            _ => Err(Error::Conflict),
        }
    }
    fn may_start(self) -> bool {
        self == Self::Reserved
    }
}

impl DurableExecutor {
    pub(crate) async fn dispatch_outbox(&self, context: &RunContext) -> Result<()> {
        let ns = &self.store.selection.identity.namespace;
        let instance = instance(context);
        let mut tx = self
            .store
            .provider
            .pool()
            .begin()
            .await
            .map_err(|_| Error::Storage)?;
        let row = sqlx::query(&format!(
            "SELECT binding,phase,fence,payload FROM {ns}.critx_outbox WHERE instance=$1 FOR UPDATE"
        ))
        .bind(&instance)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Conflict)?;
        let binding: Vec<u8> = row.try_get("binding").map_err(|_| Error::Conflict)?;
        if binding != context.plan.binding().digest.as_str().as_bytes() {
            return Err(Error::Conflict);
        }
        let phase: String = row.try_get("phase").map_err(|_| Error::Conflict)?;
        let phase = OutboxPhase::parse(&phase)?;
        if phase == OutboxPhase::Acknowledged {
            return Ok(());
        }
        if !phase.may_start() {
            drop(tx);
            return self.reconcile_dispatch(context).await;
        }
        context.recheck(Permission::Execute, &context.execute, self.host.now_ms())?;
        let fence: i64 = row.try_get("fence").map_err(|_| Error::Conflict)?;
        let fence = fence
            .checked_add(1)
            .ok_or(Error::Invalid("outbox fence overflow"))?;
        let payload: String = row.try_get("payload").map_err(|_| Error::Conflict)?;
        if payload.len() > 4096 {
            return Err(Error::Invalid("outbox input bound"));
        }
        sqlx::query(&format!("UPDATE {ns}.critx_outbox SET phase='sending',fence=$2,owner=$3,lease_until=$4 WHERE instance=$1"))
            .bind(&instance).bind(fence).bind(&self.node).bind(i64::try_from(self.host.now_ms().saturating_add(30_000)).map_err(|_| Error::Invalid("clock bound"))?)
            .execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        // Durable reservation precedes even the orchestration enqueue. An
        // uncertain marker COMMIT must never produce a transport attempt.
        tx.commit().await.map_err(|_| Error::Unknown)?;
        context.recheck(Permission::Execute, &context.execute, self.host.now_ms())?;
        let sent = self
            .client
            .start_orchestration(&instance, crate::runtime::ORCHESTRATION, payload)
            .await;
        let phase = if sent.is_ok() {
            "acknowledged"
        } else {
            "unknown"
        };
        let changed = sqlx::query(&format!("UPDATE {ns}.critx_outbox SET phase=$4 WHERE instance=$1 AND fence=$2 AND owner=$3 AND phase='sending'"))
            .bind(&instance).bind(fence).bind(&self.node).bind(phase).execute(self.store.provider.pool()).await.map_err(|_| Error::Unknown)?;
        if changed.rows_affected() != 1 || sent.is_err() {
            return Err(Error::Unknown);
        }
        Ok(())
    }
    pub(crate) async fn reconcile_dispatch(&self, context: &RunContext) -> Result<()> {
        context.recheck(Permission::Read, &context.read, self.host.now_ms())?;
        let instance = instance(context);
        let status = self
            .client
            .get_orchestration_status(&instance)
            .await
            .map_err(|_| Error::Storage)?;
        // NotFound reads history only; an accepted queue message can still lack
        // OrchestrationStarted. It never proves that enqueue did not occur.
        if matches!(status, duroxide::OrchestrationStatus::NotFound) {
            return Err(Error::Unknown);
        }
        let ns = &self.store.selection.identity.namespace;
        let changed = sqlx::query(&format!("UPDATE {ns}.critx_outbox SET phase='acknowledged' WHERE instance=$1 AND binding=$2 AND phase IN ('sending','unknown','acknowledged')"))
            .bind(&instance).bind(context.plan.binding().digest.as_str().as_bytes())
            .execute(self.store.provider.pool()).await.map_err(|_| Error::Unknown)?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict);
        }
        Ok(())
    }
    /// Reattach to the retained provider/instance. Only a provably unclaimed
    /// reserved outbox can send its first start; sending/unknown never resubmit.
    pub async fn recover(&self, attempt: &str, digest: &critx_wire::Digest) -> Result<()> {
        let context = self.context(attempt, digest)?;
        self.dispatch_outbox(&context).await?;
        self.reconcile(attempt, digest).await
    }
}

#[cfg(test)]
mod tests {
    use super::OutboxPhase;
    #[test]
    fn uncertain_send_and_known_history_never_authorize_start() {
        assert!(OutboxPhase::Reserved.may_start());
        for phase in [
            OutboxPhase::Sending,
            OutboxPhase::Acknowledged,
            OutboxPhase::Unknown,
        ] {
            assert!(!phase.may_start());
        }
        assert!(OutboxPhase::parse("replace-provider").is_err());
    }
}

#[cfg(kani)]
#[kani::proof]
fn uncertain_outbox_never_authorizes_start() {
    let state: u8 = kani::any();
    let phase = match state {
        0 => OutboxPhase::Reserved,
        1 => OutboxPhase::Sending,
        2 => OutboxPhase::Acknowledged,
        _ => OutboxPhase::Unknown,
    };
    assert_eq!(phase.may_start(), state == 0);
}
