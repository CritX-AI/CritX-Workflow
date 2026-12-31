use crate::{Error, OpenProvider, Result};
use critx_state::ledger::{OperationRecord, Permission, permission_scope};
use critx_state::{
    execution::{StepPermit, provider_ledger_identity},
    governance::{Capability, Governance},
};
use critx_wire::Digest;
#[cfg(all(feature = "local-exec", target_os = "linux", target_arch = "x86_64"))]
use std::pin::Pin;

/// Plan-scoped read result for one immutable dashboard publication.
#[derive(Debug)]
pub struct OperationCapture {
    pub journal_sequence: u64,
    pub operation: OperationRecord,
}
#[derive(Debug)]
pub struct PlanCapture {
    pub journal_sequence: u64,
    pub operations: std::collections::BTreeMap<String, OperationRecord>,
}
impl OpenProvider {
    /// Read original admission metadata under plan-scoped Observe authority.
    /// Unlike `observe_step`, this remains usable after lease/fence changes and
    /// does not require the lost in-process permit. It grants no continuation.
    pub async fn observe_operation(
        &self,
        attempt: &str,
        plan: &Digest,
        governance: &Governance,
        observe: &Capability,
        now_ms: u64,
    ) -> Result<OperationRecord> {
        Ok(self
            .capture_operation(attempt, plan, governance, observe, now_ms)
            .await?
            .operation)
    }
    /// The sequence and the operation come from one repeatable-read snapshot.
    pub async fn capture_operation(
        &self,
        attempt: &str,
        plan: &Digest,
        governance: &Governance,
        observe: &Capability,
        now_ms: u64,
    ) -> Result<OperationCapture> {
        let mut capture = self.capture_plan(plan, governance, observe, now_ms).await?;
        Ok(OperationCapture {
            journal_sequence: capture.journal_sequence,
            operation: capture.operations.remove(attempt).ok_or(Error::Conflict)?,
        })
    }
    /// All attempts of this plan from the same read-only journal revision.
    pub async fn capture_plan(
        &self,
        plan: &Digest,
        governance: &Governance,
        observe: &Capability,
        now_ms: u64,
    ) -> Result<PlanCapture> {
        if governance.mission().id != self.selection.mission {
            return Err(Error::Denied);
        }
        let scope = permission_scope(
            &self.selection.mission,
            &self.selection.store,
            &self.selection.identity,
            Some(plan),
            Permission::Observe,
        );
        governance.recheck(observe, &scope, now_ms)?;
        let mut snapshot = self.current_snapshot().await?;
        governance.recheck(observe, &scope, now_ms)?;
        snapshot.operations.retain(|_, op| &op.plan.digest == plan);
        Ok(PlanCapture {
            journal_sequence: snapshot.revision,
            operations: snapshot.operations,
        })
    }

    /// Observe an already-issued native permit against this actual PG history.
    /// This method is the host adapter seam for a provider-neutral local process
    /// loop; it never reserves work, creates a permit or consults a shadow file.
    ///
    /// A superseding fence, worker or expired lease rejects observation; the
    /// native runner must stop on that rejection. The caller refreshes its clock
    /// after this awaited read and before spawn/continuation.
    pub async fn observe_step(
        &self,
        permit: &StepPermit,
        governance: &Governance,
        read: &Capability,
        now_ms: u64,
    ) -> Result<OperationRecord> {
        let binding = provider_ledger_identity(
            &self.selection.store,
            &self.selection.mission,
            &self.selection.identity,
        )?;
        if permit.ledger_binding() != &binding || governance.mission().id != self.selection.mission
        {
            return Err(Error::Denied);
        }
        let scope = permission_scope(
            &self.selection.mission,
            &self.selection.store,
            &self.selection.identity,
            Some(permit.plan()),
            Permission::Read,
        );
        governance.recheck(read, &scope, now_ms)?;
        let mut snapshot = self.current_snapshot().await?;
        governance.recheck(read, &scope, now_ms)?;
        let operation = snapshot
            .operations
            .remove(permit.attempt())
            .ok_or(Error::Conflict)?;
        let activity = operation
            .activities
            .get(permit.activity())
            .ok_or(Error::Conflict)?;
        if &operation.plan.digest != permit.plan() || activity.effect != permit.effect() {
            return Err(Error::Conflict);
        }
        if activity.fence != permit.fence()
            || activity.admitted_fence != permit.fence()
            || activity.owner.as_deref() != Some(permit.owner())
            || activity.atomic_deadline_ms != Some(permit.deadline_ms())
            || activity.lease_expires_at_ms.is_none_or(|end| now_ms >= end)
            || now_ms >= permit.deadline_ms()
            || !matches!(
                activity.state,
                critx_state::runtime::ExecutionState::Running
                    | critx_state::runtime::ExecutionState::Paused
                    | critx_state::runtime::ExecutionState::Settling
            )
        {
            return Err(Error::Denied);
        }
        Ok(operation)
    }
}

#[cfg(all(feature = "local-exec", target_os = "linux", target_arch = "x86_64"))]
impl critx_runners::engine::local::NativeExecutionObserver for OpenProvider {
    fn observe<'a>(
        &'a self,
        permit: &'a StepPermit,
        governance: &'a Governance,
        read: &'a Capability,
        now_ms: u64,
    ) -> Pin<
        Box<dyn Future<Output = critx_runners::engine::local::Result<OperationRecord>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.observe_step(permit, governance, read, now_ms)
                .await
                .map_err(|_| {
                    critx_runners::engine::local::LocalError::Invalid(
                        "native PG execution observation rejected",
                    )
                })
        })
    }
}
