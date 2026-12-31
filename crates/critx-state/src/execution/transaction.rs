//! Sealed native transactions for one provider-owned ledger/history.
//!
//! Native adapters load these inputs under their own transaction/lock. No input
//! or receipt is a publication capability: only the native publisher callback
//! can complete a prepared transition and release its pending delivery permit.
use super::{StepPermit, active};
use crate::{
    Error, Result,
    governance::{Capability, Governance},
    store::{Publication, StoreKind},
};
use crate::{
    ledger::{
        self as execution, ActivityRecord, LedgerSnapshot, OperationRecord, Permission, effect,
    },
    records::{self as state, Head, Receipt, Record, Scope},
    runtime::{
        self as checks, ArtifactBinding, ControlAction, ExecutionState, ProviderIdentity,
        ReconciliationState,
    },
};
use critx_wire::{Digest, canonical_json_bytes};
use std::{borrow::Cow, collections::BTreeMap, pin::Pin};

/// Native transaction input, intentionally not Deserialize. A provider must bind
/// this population to its selected namespace and retain the lock through publish.
#[derive(Debug)]
pub struct TransactionInput {
    pub store: String,
    pub mission: String,
    pub provider: ProviderIdentity,
    pub head: Option<Head>,
    pub snapshot: Option<Vec<u8>>,
    pub receipts: BTreeMap<String, Receipt>,
    pub snapshots: BTreeMap<Digest, Vec<u8>>,
    pub objects: BTreeMap<Digest, Vec<u8>>,
}
#[derive(Debug)]
pub struct PreparedTransaction {
    store: String,
    mission: String,
    provider: ProviderIdentity,
    expected: Option<Head>,
    head: Head,
    snapshot: Vec<u8>,
    request: String,
    intent: Digest,
    receipt: Receipt,
    objects: BTreeMap<Digest, Vec<u8>>,
    authorization: Capability,
    scope: Scope,
    pending: Option<StepPermit>,
    replay: Option<Receipt>,
    resume_authorization: Option<Capability>,
}
#[derive(Debug)]
pub enum TransactionOutcome {
    Published {
        receipt: Receipt,
        permit: Option<StepPermit>,
    },
    Replayed(Receipt),
    Unresolved {
        request: String,
        binding: Digest,
    },
}
/// Trusted compiled adapter, never an artifact-selected callback. The publisher
/// owns the original locked transaction and must recheck native authority/time
/// before commit. Lost commit acknowledgement returns Uncertain, not rejection.
pub trait TransactionPublisher {
    fn publish<'a>(
        &'a mut self,
        prepared: &'a PreparedTransaction,
    ) -> Pin<Box<dyn Future<Output = Result<Publication>> + Send + 'a>>;
}
#[derive(Debug)]
pub(crate) struct PendingDelivery<'a> {
    attempt: &'a str,
    activity: &'a ActivityRecord,
    plan: &'a Digest,
}
fn checked<T>(result: checks::Result<T>) -> Result<T> {
    result.map_err(|_| Error::Invalid("execution contract"))
}
// Readers below have already checked the content-addressed digest; do not hash a
// large output a second time merely to check its declaration's length.
fn raw(reference: &ArtifactBinding, bytes: &[u8]) -> Result<()> {
    checked(reference.validate())?;
    if reference.bytes != bytes.len() as u64 {
        return Err(Error::Invalid("execution raw length"));
    }
    Ok(())
}
fn same_operation(a: &OperationRecord, b: &OperationRecord) -> bool {
    a.retained_inputs == b.retained_inputs
        && a.dispatch == b.dispatch
        && a.attempt == b.attempt
        && a.request == b.request
        && a.operation_id == b.operation_id
        && a.plan == b.plan
        && a.semantic_preferences == b.semantic_preferences
        && a.registry == b.registry
        && a.authority == b.authority
        && a.actor == b.actor
        && a.maximum_parallel == b.maximum_parallel
        && a.deadline_ms == b.deadline_ms
        && a.admitted_at_ms == b.admitted_at_ms
        && a.activities.keys().eq(b.activities.keys())
}
fn same_activity(a: &ActivityRecord, b: &ActivityRecord) -> bool {
    a.role == b.role
        && a.dispatch_basis == b.dispatch_basis
        && a.selection == b.selection
        && a.cell_id == b.cell_id
        && a.run_id == b.run_id
        && a.target == b.target
        && a.check == b.check
        && a.activity == b.activity
        && a.effect == b.effect
        && a.definition == b.definition
        && a.capability == b.capability
        && a.dependencies == b.dependencies
        && a.effect_class == b.effect_class
        && a.retry == b.retry
        && a.limits == b.limits
        && a.capability_parallel == b.capability_parallel
}
fn same_admission(a: &ActivityRecord, b: &ActivityRecord) -> bool {
    a.delivery == b.delivery
        && a.fence == b.fence
        && a.admitted_fence == b.admitted_fence
        && a.owner == b.owner
        && a.request == b.request
        && a.authority_binding == b.authority_binding
        && a.started_at_ms == b.started_at_ms
        && a.completed_at_ms == b.completed_at_ms
        && a.atomic_deadline_ms == b.atomic_deadline_ms
        && a.lease_expires_at_ms == b.lease_expires_at_ms
        && a.result == b.result
        && a.reconciliation_observations == b.reconciliation_observations
        && a.stop_observed == b.stop_observed
}
fn same_delivery(a: &ActivityRecord, b: &ActivityRecord) -> bool {
    same_admission(a, b) && a.last_observation == b.last_observation && a.observer == b.observer
}
fn blocked(operation: &OperationRecord, activity: &ActivityRecord) -> bool {
    operation.cancellation_latched
        || activity.dependencies.iter().any(|id| {
            operation.activities.get(id).is_some_and(|dependency| {
                matches!(
                    dependency.state,
                    ExecutionState::Failed | ExecutionState::Cancelled | ExecutionState::Skipped
                )
            })
        })
}
fn derived_state(operation: &OperationRecord) -> ExecutionState {
    if operation.activities.values().any(|a| active(a.state)) {
        if operation.cancellation_latched {
            ExecutionState::CancelRequested
        } else if operation.pause_latched {
            ExecutionState::PauseRequested
        } else if operation
            .activities
            .values()
            .any(|a| a.state == ExecutionState::Unknown)
        {
            ExecutionState::Settling
        } else {
            ExecutionState::Running
        }
    } else if operation.cancellation_latched {
        ExecutionState::Cancelled
    } else if operation
        .activities
        .values()
        .all(|a| a.state == ExecutionState::Succeeded)
    {
        ExecutionState::Succeeded
    } else if operation.activities.values().all(|a| a.state.terminal()) {
        ExecutionState::Failed
    } else if operation.pause_latched {
        ExecutionState::Paused
    } else {
        ExecutionState::Admitted
    }
}
fn fixed_point(operation: &OperationRecord) -> Result<()> {
    if operation.state != derived_state(operation)
        || operation
            .activities
            .values()
            .any(|a| a.state == ExecutionState::Reserved && blocked(operation, a))
    {
        return Err(Error::Invalid("operation state/frontier not derived"));
    }
    Ok(())
}
/// Only live validated entries can introduce a plan or a stage result. Replay uses the retained request.
#[derive(Clone, Copy, Debug)]
pub enum InputEvidence<'a> {
    Admission(&'a super::Admission),
    Run(&'a crate::lifecycle::ValidatedRecord),
}
pub(super) fn terminal_inventory(
    operation: &OperationRecord,
    reference: &ArtifactBinding,
    bytes: &[u8],
) -> Result<()> {
    use critx_wire::{Bytes, Key, Limits};
    if reference.format != critx_wire::INVENTORY_FORMAT {
        return Err(Error::Invalid("terminal inventory format"));
    }
    let mut entries = BTreeMap::new();
    for r in std::iter::once(&operation.plan).chain(
        operation
            .activities
            .values()
            .flat_map(|a| a.last_observation.iter().chain(a.result.iter())),
    ) {
        let key = Key::parse(&r.id)?;
        if key.as_str() == reference.id {
            return Err(Error::Invalid("self-citing terminal inventory"));
        }
        let entry = Bytes {
            key: key.clone(),
            byte_len: r.bytes,
            sha256: critx_wire::Sha256Hex::parse(&r.digest.as_str()[7..])?,
        };
        if entries
            .insert(key, entry.clone())
            .is_some_and(|prior| prior != entry)
        {
            return Err(Error::Invalid("terminal inventory alias"));
        }
    }
    let expected = critx_wire::inventory_bytes(
        &entries.into_values().collect::<Vec<_>>(),
        &Limits::default(),
    )?;
    if expected != bytes {
        return Err(Error::Invalid(
            "terminal inventory differs from observed population",
        ));
    }
    Ok(())
}
fn validate_controls(old: &OperationRecord, next: &OperationRecord) -> Result<()> {
    let cancelled = next.cancellation_targets.iter().all(|id| {
        next.activities.get(id).is_some_and(|activity| {
            matches!(
                activity.state,
                ExecutionState::Cancelled | ExecutionState::Skipped
            )
        })
    });
    let stopped = next.cancellation_targets.iter().any(|id| {
        next.activities
            .get(id)
            .is_some_and(|activity| activity.stop_observed)
    });
    for (request, after) in &next.controls {
        let prior = old.controls.get(request);
        if prior.is_some_and(|before| {
            before.request != after.request
                || before.action != after.action
                || before.binding != after.binding
                || before.requested != after.requested
                || before.time_ms != after.time_ms
        }) {
            return Err(Error::Invalid("immutable control request"));
        }
        let applied = match after.action {
            ControlAction::Cancel => prior.is_some_and(|before| before.applied) || cancelled,
            _ => true,
        };
        let reconciled = match after.action {
            ControlAction::Cancel => prior.is_some_and(|before| before.reconciled) || cancelled,
            _ => true,
        };
        let observed_stop = after.action == ControlAction::Cancel
            && (prior.is_some_and(|before| before.observed_stop) || cancelled && stopped);
        if after.applied != applied
            || after.reconciled != reconciled
            || after.observed_stop != observed_stop
        {
            return Err(Error::Invalid(
                "control observation does not follow retained activity states",
            ));
        }
    }
    Ok(())
}

pub(super) fn check_repeat(previous: &LedgerSnapshot, operation: &OperationRecord) -> Result<()> {
    for prior in previous.operations.values() {
        let unsettled = !prior.state.terminal()
            || prior.activities.values().any(|p| {
                !p.state.terminal()
                    || !matches!(
                        p.reconciliation,
                        ReconciliationState::Resolved | ReconciliationState::NotRequired
                    )
            });
        if prior.activities.values().any(|p| {
            operation.activities.values().any(|a| {
                p.run_id == a.run_id || unsettled && p.cell_id == a.cell_id && p.check == a.check
            })
        }) {
            return Err(Error::Invalid(
                "repeat requires fresh run identities and reconciled prior effects",
            ));
        }
    }
    Ok(())
}

/// Validate a single native transaction without performing I/O or minting authority.
/// File and database adapters retain different storage mechanics but share this
/// permission, immutable identity and lifecycle check.
#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_delta<'a, 's>(
    previous: Option<&LedgerSnapshot>,
    next: &'s LedgerSnapshot,
    permission: Permission,
    plan: Option<&Digest>,
    g: &Governance,
    cap: &Capability,
    now: u64,
    resume_execute: Option<&Capability>,
    evidence: Option<InputEvidence<'_>>,
    body: impl Fn(&ArtifactBinding) -> Result<Cow<'a, [u8]>>,
) -> Result<Option<PendingDelivery<'s>>> {
    next.validate()?;
    let scope =
        execution::permission_scope(&next.mission, &next.store, &next.provider, plan, permission);
    if g.mission().id != next.mission {
        return Err(Error::Denied);
    }
    g.recheck(cap, &scope, now)?;
    let Some(previous) = previous else {
        if permission != Permission::Manage
            || plan.is_some()
            || next.revision != 1
            || next.parent.is_some()
            || next.next_fence != 0
            || !next.operations.is_empty()
        {
            return Err(Error::Invalid("execution initialization delta"));
        }
        return Ok(None);
    };
    previous.validate()?;
    if previous.store != next.store
        || previous.mission != next.mission
        || previous.provider != next.provider
        || next.revision
            != previous
                .revision
                .checked_add(1)
                .ok_or(Error::Invalid("revision overflow"))?
        || previous
            .operations
            .keys()
            .any(|id| !next.operations.contains_key(id))
        || next.next_fence < previous.next_fence
    {
        return Err(Error::Invalid("immutable ledger identity/history"));
    }
    let mut changed = next
        .operations
        .iter()
        .filter(|(id, operation)| previous.operations.get(*id) != Some(*operation));
    let Some((attempt, operation)) = changed.next() else {
        return Err(Error::Invalid("empty execution mutation"));
    };
    if changed.next().is_some() {
        return Err(Error::Invalid("transaction changes multiple operations"));
    }
    if plan != Some(&operation.plan.digest) {
        return Err(Error::Denied);
    }
    if permission == Permission::Admit {
        if previous.operations.contains_key(attempt)
            || next.operations.len() != previous.operations.len() + 1
            || next.next_fence != previous.next_fence
        {
            return Err(Error::Invalid("admission replaces existing operation"));
        }
        let bytes = body(&operation.plan)?;
        raw(&operation.plan, &bytes)?;
        let Some(InputEvidence::Admission(proof)) = evidence else {
            return Err(Error::Invalid("missing validated admission"));
        };
        if proof.spec().authority.mission != next.mission {
            return Err(Error::Denied);
        }
        if proof.binding() != &operation.plan
            || proof.spec().ledger != next.store
            || proof.spec().provider != next.provider
            || operation != &proof.initial(cap, now)?
        {
            return Err(Error::Invalid("admission differs from frozen selection"));
        }
        check_repeat(previous, operation)?;
        for (r, _) in proof.journal_objects() {
            raw(&r, &body(&r)?)?;
        }
        for stage in &proof.spec().stages {
            let reference = ArtifactBinding::catalog(&stage.definition);
            raw(&reference, &body(&reference)?)?;
        }
        return Ok(None);
    }
    if matches!(permission, Permission::Read | Permission::Manage) {
        return Err(Error::Denied);
    }
    let old = previous
        .operations
        .get(attempt)
        .ok_or(Error::Invalid("operation not admitted"))?;
    if now < old.admitted_at_ms {
        return Err(Error::Invalid("backdated operation mutation"));
    }
    if !same_operation(old, operation)
        || old.state.terminal()
            && !(permission == Permission::Observe
                && old.receipt.is_none()
                && operation.receipt.is_some())
    {
        return Err(Error::Invalid("immutable operation or terminal mutation"));
    }
    if old.receipt.is_some() && operation.receipt != old.receipt {
        return Err(Error::Invalid("terminal receipt replaced"));
    }
    let publishing = old.receipt.is_none() && operation.receipt.is_some();
    if publishing {
        if permission != Permission::Observe
            || !old.state.terminal()
            || operation.remaining_reservations != 0
            || operation.activities != old.activities
            || operation.controls != old.controls
            || operation.state != old.state
        {
            return Err(Error::Invalid("terminal publication delta"));
        }
    } else if operation.remaining_reservations
        != old
            .remaining_reservations
            .checked_sub(1)
            .ok_or(Error::Invalid("reservation exhausted"))?
    {
        return Err(Error::Invalid("mutation reservation cost"));
    }
    let mut new_fences = 0u64;
    let mut primary_changes = 0usize;
    let mut pending = None;
    let native_observer = if permission == Permission::Observe {
        Some(cap.observation(&operation.authority.issuer)?)
    } else {
        None
    };
    let mut retirement = None;
    for (id, after) in &operation.activities {
        let before = old
            .activities
            .get(id)
            .ok_or(Error::Invalid("activity added outside admission"))?;
        if !same_activity(before, after) {
            return Err(Error::Invalid("immutable activity contract"));
        }
        if before == after {
            continue;
        }
        if permission == Permission::Observe
            && before.state == ExecutionState::Reserved
            && after.state == ExecutionState::Skipped
            && (now >= operation.deadline_ms || now >= operation.authority.expires_at_ms)
            // A dependency-derived skip preserves its existing delivery evidence,
            // even when the predecessor settles after an expiry boundary. It is
            // not an explicit expiry retirement and needs no invented observation.
            && !(blocked(operation, after) && same_delivery(before, after))
        {
            if !same_admission(before, after)
                || after.reconciliation != ReconciliationState::NotRequired
                || after.observer.as_ref() != native_observer.as_ref()
            {
                return Err(Error::Invalid("expired activity invents execution"));
            }
            let reference = after
                .last_observation
                .as_ref()
                .ok_or(Error::Invalid("expiry observation missing"))?;
            if reference.format != super::EXPIRY_OBSERVATION_FORMAT {
                return Err(Error::Invalid("expiry observation format"));
            }
            if let Some(previous) = retirement {
                if previous != reference {
                    return Err(Error::Invalid("expiry observation population differs"));
                }
            } else {
                let bytes = body(reference)?;
                raw(reference, &bytes)?;
                super::expiry::validate_retirement(old, &bytes, now)?;
                retirement = Some(reference);
            }
            continue;
        }
        if before.state == ExecutionState::Reserved
            && blocked(operation, after)
            && matches!(
                after.state,
                ExecutionState::Cancelled | ExecutionState::Skipped
            )
        {
            let expected = if operation.cancellation_latched {
                ExecutionState::Cancelled
            } else {
                ExecutionState::Skipped
            };
            if !same_delivery(before, after)
                || after.state != expected
                || after.reconciliation != ReconciliationState::NotRequired
            {
                return Err(Error::Invalid("blocked activity invents execution"));
            }
            continue;
        }
        primary_changes += 1;
        match permission {
            Permission::Execute => {
                if primary_changes > 1
                    || old.cancellation_latched
                    || old.pause_latched
                    || now >= old.deadline_ms
                    || now >= old.authority.expires_at_ms
                    || cap.principal() != old.authority.principal
                        && !old
                            .authority
                            .delegates
                            .iter()
                            .any(|id| id == cap.principal())
                    || before.state != ExecutionState::Reserved
                    || after.state != ExecutionState::Running
                    || after.delivery != before.delivery + 1
                    || after.delivery > after.retry.maximum_deliveries
                    || after
                        .dependencies
                        .iter()
                        .any(|id| old.activities[id].state != ExecutionState::Succeeded)
                    || after.fence
                        != previous
                            .next_fence
                            .checked_add(1)
                            .ok_or(Error::Invalid("fence overflow"))?
                    || after.admitted_fence != after.fence
                    || after.authority_binding.as_ref() != Some(cap.binding())
                    || after.started_at_ms != Some(now)
                    || after.atomic_deadline_ms
                        != Some(
                            now.checked_add(after.limits.wall_ms)
                                .ok_or(Error::Invalid("deadline overflow"))?
                                .min(old.deadline_ms),
                        )
                    || after.lease_expires_at_ms.is_none_or(|end| {
                        end <= now
                            || end > after.atomic_deadline_ms.unwrap_or(0)
                            || end - now > 600_000
                    })
                    || after.owner.is_none()
                    || after.request.is_none()
                    || after.result.is_some()
                    || after.observer.is_some()
                    || after.last_observation.is_some()
                    || after.completed_at_ms.is_some()
                    || after.reconciliation != ReconciliationState::Required
                {
                    return Err(Error::Invalid("new delivery eligibility/identity"));
                }
                let global = previous
                    .operations
                    .values()
                    .flat_map(|operation| operation.activities.values());
                if old.activities.values().filter(|a| active(a.state)).count()
                    >= usize::from(old.maximum_parallel)
                    || global.clone().filter(|a| active(a.state)).count() >= 64
                    || global
                        .filter(|a| active(a.state) && a.capability == after.capability)
                        .count()
                        >= usize::from(after.capability_parallel)
                {
                    return Err(Error::Invalid("delivery concurrency ceiling"));
                }
                new_fences += 1;
                pending = Some(PendingDelivery {
                    attempt,
                    activity: after,
                    plan: &operation.plan.digest,
                });
            }
            Permission::Observe => {
                if before.delivery != after.delivery
                    || before.admitted_fence != after.admitted_fence
                    || before.authority_binding != after.authority_binding
                    || before.started_at_ms != after.started_at_ms
                    || before.atomic_deadline_ms != after.atomic_deadline_ms
                    || before.request != after.request
                {
                    return Err(Error::Invalid("observation changes admitted identity"));
                }
                if after.fence != before.fence {
                    new_fences += 1;
                    if after.fence
                        != previous
                            .next_fence
                            .checked_add(new_fences)
                            .ok_or(Error::Invalid("fence overflow"))?
                        || !matches!(
                            before.state,
                            ExecutionState::Running
                                | ExecutionState::Paused
                                | ExecutionState::Settling
                        )
                        || before.lease_expires_at_ms.is_none_or(|end| now < end)
                        || after.state != ExecutionState::Unknown
                        || after.owner.is_some()
                        || after.lease_expires_at_ms != Some(now)
                        || after.reconciliation != ReconciliationState::Required
                        || after.result != before.result
                        || after.observer != before.observer
                        || after.last_observation != before.last_observation
                        || after.reconciliation_observations != before.reconciliation_observations
                    {
                        return Err(Error::Invalid("lease recovery/fencing"));
                    }
                    continue;
                }
                if !matches!(
                    before.state,
                    ExecutionState::Running
                        | ExecutionState::Paused
                        | ExecutionState::Settling
                        | ExecutionState::Unknown
                ) || !matches!(
                    after.state,
                    ExecutionState::Succeeded
                        | ExecutionState::Failed
                        | ExecutionState::Cancelled
                        | ExecutionState::Unknown
                        | ExecutionState::Reserved
                ) || after.observer.as_ref() != native_observer.as_ref()
                {
                    return Err(Error::Invalid("native observation transition/actor"));
                }
                let observation = after
                    .last_observation
                    .as_ref()
                    .ok_or(Error::Invalid("observation body missing"))?;
                let bytes = body(observation)?;
                raw(observation, &bytes)?;
                if observation.format == critx_protocol::Run::FORMAT {
                    let Some(InputEvidence::Run(run)) = evidence else {
                        return Err(Error::Invalid("missing validated run"));
                    };
                    if before.result.is_some()
                        || ArtifactBinding::record(run.reference()) != *observation
                        || super::admission::check_run(run, operation, after)? != after.state
                        || after.result.as_ref() != Some(observation)
                        || after.stop_observed
                    {
                        return Err(Error::Invalid("stage run settlement"));
                    }
                    let critx_protocol::Record::Run(run) = run.record() else {
                        return Err(Error::Invalid("stage result type"));
                    };
                    for n in run.native.iter().flatten() {
                        let r = ArtifactBinding::record(n);
                        raw(&r, &body(&r)?)?;
                    }
                    for output in &run.outputs {
                        let r = ArtifactBinding::raw_bytes(output);
                        raw(&r, &body(&r)?)?;
                    }
                } else if observation.format == effect::FORMAT {
                    let record = effect::decode(&bytes)?;
                    record.validate_binding(
                        operation,
                        before,
                        native_observer.as_ref().ok_or(Error::Denied)?,
                        now,
                    )?;
                    let state_matches = if record.is_no_effect() {
                        matches!(
                            after.state,
                            ExecutionState::Reserved | ExecutionState::Cancelled
                        )
                    } else {
                        record.execution() == after.state
                    };
                    if !state_matches
                        || after.stop_observed != record.stop_observed()
                        || after.result != before.result
                        || after.completed_at_ms
                            != after.state.terminal().then_some(record.observed_at_ms)
                        || after.reconciliation
                            != if after.state == ExecutionState::Unknown {
                                ReconciliationState::Required
                            } else {
                                ReconciliationState::Resolved
                            }
                    {
                        return Err(Error::Invalid("typed effect observation disposition"));
                    }
                    for source in record.sources() {
                        let bytes = body(source)?;
                        raw(source, &bytes)?;
                    }
                } else {
                    return Err(Error::Invalid("opaque native observation is not evidence"));
                }
                if before.state != ExecutionState::Unknown
                    && before.lease_expires_at_ms.is_none_or(|end| now >= end)
                {
                    return Err(Error::StaleAuthorization);
                }
                if after.state == ExecutionState::Succeeded {
                    if after.completed_at_ms.is_none_or(|end| {
                        end > now
                            || end < after.started_at_ms.unwrap_or(u64::MAX)
                            || end > after.atomic_deadline_ms.unwrap_or(0)
                    }) || after.reconciliation != ReconciliationState::Resolved
                    {
                        return Err(Error::Invalid("success outside original deadline"));
                    }
                    if observation.format != critx_protocol::Run::FORMAT {
                        return Err(Error::Invalid("success requires a validated stage run"));
                    }
                }
                if after.state == ExecutionState::Reserved
                    && (before.state != ExecutionState::Unknown
                        || operation.cancellation_latched
                        || now >= operation.deadline_ms
                        || now >= operation.authority.expires_at_ms
                        || after.delivery >= after.retry.maximum_deliveries
                        || after.retry.strategy == checks::RetryStrategy::Never
                        || after.reconciliation != ReconciliationState::Resolved)
                {
                    return Err(Error::Invalid(
                        "retry without reconciled no-effect observation",
                    ));
                }
                let expected_observations = before.reconciliation_observations
                    + u16::from(
                        before.state == ExecutionState::Unknown
                            && after.state == ExecutionState::Unknown,
                    );
                if after.reconciliation_observations != expected_observations {
                    return Err(Error::Invalid("reconciliation observation count"));
                }
            }
            _ => return Err(Error::Invalid("control changes admitted activity")),
        }
    }
    if let Some(reference) = retirement
        && old
            .activities
            .iter()
            .filter(|(_, activity)| activity.state == ExecutionState::Reserved)
            .any(|(id, _)| {
                let after = &operation.activities[id];
                after.state != ExecutionState::Skipped
                    || after.last_observation.as_ref() != Some(reference)
            })
    {
        return Err(Error::Invalid(
            "expiry did not retire complete reserved population",
        ));
    }
    if next.next_fence
        != previous
            .next_fence
            .checked_add(new_fences)
            .ok_or(Error::Invalid("fence overflow"))?
    {
        return Err(Error::Invalid("global delivery fence"));
    }
    let control_permission = matches!(
        permission,
        Permission::Pause | Permission::Resume | Permission::Cancel
    );
    if !control_permission {
        if operation.pause_latched != old.pause_latched
            || operation.cancellation_latched != old.cancellation_latched
            || operation.cancellation_targets != old.cancellation_targets
            || operation.controls.keys().ne(old.controls.keys())
        {
            return Err(Error::Invalid("non-control changes control identity"));
        }
    } else {
        if operation.controls.len() != old.controls.len() + 1
            || old
                .controls
                .keys()
                .any(|id| !operation.controls.contains_key(id))
            || operation.controls.len() > execution::MAX_CONTROLS
        {
            return Err(Error::Invalid("control population"));
        }
        let (_, control) = operation
            .controls
            .iter()
            .find(|(id, _)| !old.controls.contains_key(*id))
            .ok_or(Error::Invalid("new control missing"))?;
        let action = match permission {
            Permission::Pause => ControlAction::Pause,
            Permission::Resume => ControlAction::Resume,
            _ => ControlAction::Cancel,
        };
        let expected = Digest::from_bytes(&canonical_json_bytes(old)?);
        if control.action != action
            || control.time_ms != now
            || !control.requested
            || control.binding
                != Digest::from_bytes(&canonical_json_bytes(&(
                    attempt,
                    &control.request,
                    action,
                    &expected,
                ))?)
        {
            return Err(Error::Invalid("control request binding"));
        }
        if permission != Permission::Cancel && operation.controls.len() >= execution::MAX_CONTROLS {
            return Err(Error::Invalid("cancel capacity must remain reserved"));
        }
        if permission == Permission::Resume {
            let execute = resume_execute.ok_or(Error::Denied)?;
            g.recheck(
                execute,
                &execution::permission_scope(
                    &next.mission,
                    &next.store,
                    &next.provider,
                    plan,
                    Permission::Execute,
                ),
                now,
            )?;
            if execute.principal() != old.authority.principal
                && !old
                    .authority
                    .delegates
                    .iter()
                    .any(|id| id == execute.principal())
            {
                return Err(Error::Denied);
            }
        }
        match permission {
            Permission::Pause
                if !operation.pause_latched
                    || operation.cancellation_latched != old.cancellation_latched =>
            {
                return Err(Error::Invalid("pause delta"));
            }
            Permission::Resume
                if operation.pause_latched
                    || !old.pause_latched
                    || old.cancellation_latched
                    || now >= operation.deadline_ms
                    || now >= operation.authority.expires_at_ms =>
            {
                return Err(Error::Invalid("resume delta"));
            }
            Permission::Cancel
                if !operation.cancellation_latched
                    || operation.pause_latched != old.pause_latched =>
            {
                return Err(Error::Invalid("cancel delta"));
            }
            _ => {}
        }
        if permission != Permission::Cancel
            && operation.cancellation_targets != old.cancellation_targets
        {
            return Err(Error::Invalid("control changes cancel targets"));
        }
        if permission == Permission::Cancel {
            if old.cancellation_latched {
                if operation.cancellation_targets != old.cancellation_targets {
                    return Err(Error::Invalid("latched cancel targets changed"));
                }
            } else if !operation
                .cancellation_targets
                .iter()
                .map(String::as_str)
                .eq(old
                    .activities
                    .iter()
                    .filter(|(_, activity)| !activity.state.terminal())
                    .map(|(id, _)| id.as_str()))
            {
                return Err(Error::Invalid("cancel target population"));
            }
        }
    }
    fixed_point(operation)?;
    validate_controls(old, operation)?;
    if permission == Permission::Execute && pending.is_none() {
        return Err(Error::Invalid("execute mutation has no delivery"));
    }
    if publishing {
        let reference = operation
            .receipt
            .as_ref()
            .ok_or(Error::Invalid("receipt absent"))?;
        let bytes = body(reference)?;
        raw(reference, &bytes)?;
        terminal_inventory(operation, reference, &bytes)?;
    }
    Ok(pending)
}
impl PreparedTransaction {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        input: TransactionInput,
        request: &str,
        intent: Digest,
        next: LedgerSnapshot,
        permission: Permission,
        plan: Option<&Digest>,
        g: &Governance,
        cap: &Capability,
        now: u64,
    ) -> Result<Self> {
        Self::prepare_with_execution(
            input, request, intent, next, permission, plan, g, cap, None, now,
        )
    }
    /// Resume additionally binds a separately checked current execution capability.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_with_execution(
        input: TransactionInput,
        request: &str,
        intent: Digest,
        next: LedgerSnapshot,
        permission: Permission,
        plan: Option<&Digest>,
        g: &Governance,
        cap: &Capability,
        resume_execute: Option<&Capability>,
        now: u64,
    ) -> Result<Self> {
        Self::prepare_bound(
            input,
            request,
            intent,
            next,
            permission,
            plan,
            g,
            cap,
            resume_execute,
            None,
            now,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_bound(
        input: TransactionInput,
        request: &str,
        intent: Digest,
        mut next: LedgerSnapshot,
        permission: Permission,
        plan: Option<&Digest>,
        g: &Governance,
        cap: &Capability,
        resume_execute: Option<&Capability>,
        evidence: Option<InputEvidence<'_>>,
        now: u64,
    ) -> Result<Self> {
        state::id(request)?;
        state::id(&input.store)?;
        state::id(&input.mission)?;
        checked(input.provider.validate())?;
        if input.head.is_some() != input.snapshot.is_some()
            || input.receipts.len() > state::MAX_ENTITIES
            || input.snapshots.len() > state::MAX_ENTITIES
            || input.objects.len() > checks::MAX_ARTIFACTS
        {
            return Err(Error::Invalid("native transaction input bounds"));
        }
        let mut total = 0usize;
        for (digest, bytes) in input.snapshots.iter().chain(&input.objects) {
            total = total
                .checked_add(bytes.len())
                .ok_or(Error::Invalid("transaction byte overflow"))?;
            if total > 512 * 1024 * 1024 || &Digest::from_bytes(bytes) != digest {
                return Err(Error::Invalid("transaction immutable body binding/bounds"));
            }
        }
        let previous = match (&input.head, &input.snapshot) {
            (Some(head), Some(bytes)) => {
                if Digest::from_bytes(bytes) != head.digest {
                    return Err(Error::Invalid("transaction head digest"));
                }
                let snapshot: LedgerSnapshot = state::decode(bytes)?;
                if snapshot.revision != head.revision
                    || snapshot.store != input.store
                    || snapshot.mission != input.mission
                    || snapshot.provider != input.provider
                {
                    return Err(Error::Invalid("native transaction selected identity"));
                }
                Some(snapshot)
            }
            _ => None,
        };
        if next.store != input.store
            || next.mission != input.mission
            || next.provider != input.provider
        {
            return Err(Error::Invalid("new transaction selected identity"));
        }
        let scope = execution::permission_scope(
            &input.mission,
            &input.store,
            &input.provider,
            plan,
            permission,
        );
        g.recheck(cap, &scope, now)?;
        if let Some(receipt) = input.receipts.get(request) {
            receipt.validate()?;
            let bytes = input
                .snapshots
                .get(&receipt.head.digest)
                .ok_or(Error::Unavailable)?;
            let snapshot: LedgerSnapshot = state::decode(bytes)?;
            if receipt.request != request
                || receipt.store != input.store
                || snapshot.store != input.store
                || snapshot.mission != input.mission
                || snapshot.provider != input.provider
                || snapshot.revision != receipt.head.revision
                || snapshot.parent != receipt.previous.as_ref().map(|head| head.digest.clone())
                || snapshot.last_request != request
                || snapshot.intent != intent
                || snapshot.last_scope != scope
            {
                return Err(Error::RequestConflict);
            }
            return Ok(Self {
                store: input.store,
                mission: input.mission,
                provider: input.provider,
                expected: receipt.previous.clone(),
                head: receipt.head.clone(),
                snapshot: bytes.clone(),
                request: request.into(),
                intent,
                receipt: receipt.clone(),
                objects: BTreeMap::new(),
                authorization: cap.clone(),
                scope,
                pending: None,
                replay: Some(receipt.clone()),
                resume_authorization: None,
            });
        }
        if next.parent != input.head.as_ref().map(|head| head.digest.clone()) {
            return Err(Error::StaleHead);
        }
        next.last_request = request.into();
        next.intent = intent.clone();
        next.last_scope = scope.clone();
        let pending = validate_delta(
            previous.as_ref(),
            &next,
            permission,
            plan,
            g,
            cap,
            now,
            resume_execute,
            evidence,
            |reference| {
                let bytes = input
                    .objects
                    .get(&reference.digest)
                    .or_else(|| input.snapshots.get(&reference.digest))
                    .ok_or(Error::Unavailable)?;
                Ok(Cow::Borrowed(bytes.as_slice()))
            },
        )?;
        let pending = pending
            .map(|delivery| -> Result<StepPermit> {
                let activity = delivery.activity;
                Ok(StepPermit::new(super::PermitIdentity {
                    store: super::provider_ledger_identity(
                        &input.store,
                        &input.mission,
                        &input.provider,
                    )?,
                    attempt: delivery.attempt.into(),
                    activity: activity.activity.clone(),
                    effect: activity.effect.clone(),
                    plan: delivery.plan.clone(),
                    fence: activity.fence,
                    deadline_ms: activity
                        .atomic_deadline_ms
                        .ok_or(Error::Invalid("deadline missing"))?,
                    owner: activity
                        .owner
                        .clone()
                        .ok_or(Error::Invalid("owner missing"))?,
                }))
            })
            .transpose()?;
        let snapshot = state::encode(&next)?;
        let head = Head {
            revision: next.revision,
            digest: Digest::from_bytes(&snapshot),
        };
        let receipt = Receipt {
            format: state::RECEIPT_SCHEMA_ID.into(),
            store: input.store.clone(),
            request: request.into(),
            binding: Digest::from_bytes(&canonical_json_bytes(&(
                &input.store,
                StoreKind::Execution,
                request,
                &input.head,
                &head.digest,
                cap.binding(),
            ))?),
            previous: input.head.clone(),
            head: head.clone(),
        };
        receipt.validate()?;
        let reserved: u64 = next
            .operations
            .values()
            .map(|operation| u64::from(operation.remaining_reservations))
            .sum();
        if input.receipts.len() as u64 + reserved + 1 > state::MAX_ENTITIES as u64 {
            return Err(Error::Invalid("transaction settlement capacity"));
        }
        Ok(Self {
            store: input.store,
            mission: input.mission,
            provider: input.provider,
            expected: input.head,
            head,
            snapshot,
            request: request.into(),
            intent,
            receipt,
            objects: input.objects,
            authorization: cap.clone(),
            scope,
            pending,
            replay: None,
            resume_authorization: resume_execute.cloned(),
        })
    }
    pub fn store(&self) -> &str {
        &self.store
    }
    pub fn mission(&self) -> &str {
        &self.mission
    }
    pub fn provider(&self) -> &ProviderIdentity {
        &self.provider
    }
    pub fn expected(&self) -> Option<&Head> {
        self.expected.as_ref()
    }
    pub fn head(&self) -> &Head {
        &self.head
    }
    pub fn snapshot(&self) -> &[u8] {
        &self.snapshot
    }
    pub fn request(&self) -> &str {
        &self.request
    }
    pub fn intent(&self) -> &Digest {
        &self.intent
    }
    pub fn receipt(&self) -> &Receipt {
        &self.receipt
    }
    pub fn objects(&self) -> impl ExactSizeIterator<Item = (&Digest, &[u8])> {
        self.objects
            .iter()
            .map(|(digest, bytes)| (digest, bytes.as_slice()))
    }
    pub fn recheck(&self, g: &Governance, now: u64) -> Result<()> {
        g.recheck(&self.authorization, &self.scope, now)?;
        if let Some(execute) = &self.resume_authorization {
            g.recheck(
                execute,
                &execution::permission_scope(
                    &self.mission,
                    &self.store,
                    &self.provider,
                    self.scope.artifact.as_ref(),
                    Permission::Execute,
                ),
                now,
            )?;
        }
        Ok(())
    }
    pub async fn publish(
        mut self,
        publisher: &mut impl TransactionPublisher,
    ) -> Result<TransactionOutcome> {
        if let Some(receipt) = self.replay.take() {
            return Ok(TransactionOutcome::Replayed(receipt));
        }
        match publisher.publish(&self).await? {
            Publication::Published(receipt) if receipt == self.receipt => {
                Ok(TransactionOutcome::Published {
                    receipt,
                    permit: self.pending.take(),
                })
            }
            Publication::Replayed(receipt) if receipt == self.receipt => {
                Ok(TransactionOutcome::Replayed(receipt))
            }
            Publication::Uncertain { request, binding }
                if request == self.request && binding == self.receipt.binding =>
            {
                Ok(TransactionOutcome::Unresolved { request, binding })
            }
            _ => Ok(TransactionOutcome::Unresolved {
                request: self.request,
                binding: self.receipt.binding,
            }),
        }
    }
}
