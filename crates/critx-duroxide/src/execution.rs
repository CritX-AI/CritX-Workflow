use crate::{
    Error, OpenProvider, Result,
    runtime::{
        ActivityOutcome, DurableExecutor, Identity, NativeActivities, NativeActivity, RunContext,
        instance,
    },
};
use critx_state::execution::transaction::InputEvidence;
use critx_state::{
    execution::{
        derive_operation,
        transaction::{PreparedTransaction, TransactionInput, TransactionOutcome},
    },
    governance::{Capability, Governance},
};
use critx_state::{
    ledger::{self as execution, LedgerSnapshot, OperationRecord, Permission},
    records::{self as state, Head},
    runtime::{
        ArtifactBinding, ControlAction, ControlReceipt, ExecutionState, ReconciliationState,
        RetryStrategy,
    },
};
use critx_wire::{Digest, canonical_json_bytes};
use duroxide::ActivityContext;
use std::collections::BTreeMap;

fn intent(value: &impl serde::Serialize) -> Result<Digest> {
    Ok(Digest::from_bytes(
        &canonical_json_bytes(value).map_err(|_| Error::Invalid("native request binding"))?,
    ))
}
fn request(kind: &str, attempt: &str, activity: &str, fence: u64) -> String {
    format!(
        "{kind}-{}",
        &Digest::from_bytes(
            format!(
                "{}:{attempt}{}:{activity}{fence}",
                attempt.len(),
                activity.len()
            )
            .as_bytes()
        )
        .as_str()[7..]
    )
}
fn snapshot(input: &TransactionInput) -> Result<LedgerSnapshot> {
    state::decode(input.snapshot.as_deref().ok_or(Error::Conflict)?).map_err(|_| Error::Conflict)
}
fn advance(next: &mut LedgerSnapshot, head: &Head, request: &str, intent: &Digest) -> Result<()> {
    next.revision = head
        .revision
        .checked_add(1)
        .ok_or(Error::Invalid("ledger revision overflow"))?;
    next.parent = Some(head.digest.clone());
    next.last_request = request.into();
    next.intent = intent.clone();
    Ok(())
}
fn spend(operation: &mut OperationRecord) -> Result<()> {
    operation.remaining_reservations = operation
        .remaining_reservations
        .checked_sub(1)
        .ok_or(Error::Capacity("reservation budget exhausted"))?;
    Ok(())
}
pub(crate) fn retain(
    input: &mut TransactionInput,
    reference: &ArtifactBinding,
    bytes: &[u8],
) -> Result<()> {
    if bytes.len() as u64 > critx_engine::EvidenceLimits::POSTGRES.maximum_object_bytes {
        return Err(Error::Capacity("retained artifact object bound"));
    }
    if !reference.matches(bytes) {
        return Err(Error::Conflict);
    }
    if let Some(old) = input.objects.get(&reference.digest) {
        return if old == bytes {
            Ok(())
        } else {
            Err(Error::Conflict)
        };
    }
    let total: usize = input.objects.values().map(Vec::len).sum();
    if input.objects.len() >= critx_state::runtime::MAX_ARTIFACTS
        || bytes.len() > (64 * 1024 * 1024usize).saturating_sub(total)
    {
        return Err(Error::Capacity("retained artifact byte/population budget"));
    }
    input
        .objects
        .insert(reference.digest.clone(), bytes.to_vec());
    Ok(())
}
fn active(state: ExecutionState) -> bool {
    matches!(
        state,
        ExecutionState::Running
            | ExecutionState::Paused
            | ExecutionState::Settling
            | ExecutionState::Unknown
    )
}
fn successful(outcome: &TransactionOutcome) -> bool {
    matches!(
        outcome,
        TransactionOutcome::Published { .. } | TransactionOutcome::Replayed(_)
    )
}
impl OpenProvider {
    pub const fn evidence_limits(&self) -> critx_engine::EvidenceLimits {
        critx_engine::EvidenceLimits::POSTGRES
    }
    pub async fn initialize(
        &self,
        g: &Governance,
        manage: &Capability,
        host: &dyn NativeActivities,
        request: &str,
    ) -> Result<TransactionOutcome> {
        let locked = self.lock().await?;
        let (input, mut publisher) = locked.into_native(self, g, host, None)?;
        let now = host.now_ms();
        let intent = intent(&(
            "initialize",
            &self.selection.store,
            &self.selection.mission,
            &self.selection.identity,
        ))?;
        let next = LedgerSnapshot {
            format: execution::FORMAT.into(),
            store: self.selection.store.clone(),
            mission: self.selection.mission.clone(),
            provider: self.selection.identity.clone(),
            revision: 1,
            parent: None,
            next_fence: 0,
            operations: BTreeMap::new(),
            last_request: request.into(),
            intent: intent.clone(),
            last_scope: manage.scope().clone(),
        };
        let prepared = PreparedTransaction::prepare(
            input,
            request,
            intent,
            next,
            Permission::Manage,
            None,
            g,
            manage,
            now,
        )?;
        Ok(prepared.publish(&mut publisher).await?)
    }
}
impl DurableExecutor {
    /// Reserve the exact plan and dispatch its durable native outbox. A repeated
    /// request reattaches to the original instance; unknown dispatch stays held.
    pub async fn submit(&self, attempt: &str, digest: &Digest) -> Result<TransactionOutcome> {
        let context = self.context(attempt, digest)?;
        let locked = self.store.lock().await?;
        let (mut input, mut publisher) = locked.into_native(
            &self.store,
            &context.governance,
            self.host.as_ref(),
            Some(attempt),
        )?;
        let now = self.host.now_ms();
        context.recheck(Permission::Admit, &context.admit, now)?;
        let mut next = snapshot(&input)?;
        let plan = context.plan.plan();
        let identity = intent(&(
            "reserve",
            context.plan.admission().intent(),
            context.admit.principal(),
        ))?;
        if !next.operations.contains_key(attempt) {
            if next
                .operations
                .values()
                .any(|o| o.request == plan.request || o.operation_id == plan.operation_id)
            {
                return Err(Error::Conflict);
            }
            let mut agreement = crate::budget::Agreement::new(attempt.into(), digest.clone());
            for selected in &plan.stages {
                let check = context.plan.check(&selected.activity)?;
                let definition = check.definition();
                let registration = check.registered().descriptor();
                let implementation = self
                    .host
                    .activity(&registration.registration)
                    .ok_or(Error::Denied)?;
                if implementation.implementation() != &registration.implementation {
                    return Err(Error::Conflict);
                }
                let mut required = implementation.evidence_requirements(check)?;
                self.store.evidence_limits().admit(required)?;
                if let Some(capability) = &definition.retry.reconciliation_capability {
                    let registered = context
                        .registry
                        .capability(capability, &plan.profile, now)?;
                    let reconciler = self
                        .host
                        .activity(&registered.descriptor().registration)
                        .ok_or(Error::Denied)?;
                    if reconciler.implementation() != &registered.descriptor().implementation {
                        return Err(Error::Conflict);
                    }
                    let reconciler_required = reconciler.evidence_requirements(check)?;
                    self.store.evidence_limits().admit(reconciler_required)?;
                    required = required.union(reconciler_required);
                }
                self.store.evidence_limits().admit(required)?;
                agreement
                    .activities
                    .insert(selected.activity.clone(), required);
            }
            let operation = context.plan.admission().initial(&context.admit, now)?;
            let budget = operation.remaining_reservations;
            let reserved: u64 = next
                .operations
                .values()
                .map(|o| u64::from(o.remaining_reservations))
                .sum();
            if input.receipts.len() as u64 + reserved + u64::from(budget) + 1
                > state::MAX_ENTITIES as u64
            {
                return Err(Error::Capacity("insufficient durable settlement capacity"));
            }
            publisher.reserve_outbox(
                instance(&context),
                serde_json::to_string(&Identity {
                    attempt: attempt.into(),
                    plan: digest.clone(),
                })?,
                digest.clone(),
                agreement,
            )?;
            for (reference, bytes) in context.sources.iter() {
                retain(&mut input, reference, bytes)?;
            }
            for (r, b) in context.plan.admission().journal_objects() {
                retain(&mut input, &r, b)?;
            }
            next.operations.insert(attempt.into(), operation);
        }
        let head = input.head.as_ref().ok_or(Error::Conflict)?;
        advance(&mut next, head, &plan.request, &identity)?;
        let prepared = PreparedTransaction::prepare_bound(
            input,
            &plan.request,
            identity,
            next,
            Permission::Admit,
            Some(digest),
            &context.governance,
            &context.admit,
            None,
            Some(InputEvidence::Admission(context.plan.admission())),
            now,
        )?;
        let outcome = prepared.publish(&mut publisher).await?;
        if successful(&outcome) {
            self.dispatch_outbox(&context).await?;
        }
        Ok(outcome)
    }
    /// Pause/resume/cancel latch the native ledger before runtime transport.
    /// Applied/reconciled flags are derived only from observed activity states.
    pub async fn control(
        &self,
        attempt: &str,
        digest: &Digest,
        request: &str,
        action: ControlAction,
        expected_state: &Digest,
        control: &Capability,
    ) -> Result<TransactionOutcome> {
        let context = self.context(attempt, digest)?;
        let locked = self.store.lock().await?;
        let (input, mut publisher) = locked.into_native(
            &self.store,
            &context.governance,
            self.host.as_ref(),
            Some(attempt),
        )?;
        let now = self.host.now_ms();
        let permission = match action {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        context.recheck(permission, control, now)?;
        if action == ControlAction::Resume {
            context.recheck(Permission::Execute, &context.execute, now)?;
        }
        let mut next = snapshot(&input)?;
        let identity = intent(&(
            "control",
            attempt,
            digest,
            request,
            action,
            expected_state,
            control.principal(),
        ))?;
        if !input.receipts.contains_key(request) {
            let operation = next.operations.get_mut(attempt).ok_or(Error::Conflict)?;
            if &intent(operation)? != expected_state {
                return Err(Error::Conflict);
            }
            let control_binding = intent(&(attempt, request, action, expected_state))?;
            if operation.state.terminal()
                || (action == ControlAction::Resume && operation.cancellation_latched)
            {
                return Err(Error::Conflict);
            }
            spend(operation)?;
            match action {
                ControlAction::Pause => operation.pause_latched = true,
                ControlAction::Resume => operation.pause_latched = false,
                ControlAction::Cancel => {
                    if !operation.cancellation_latched {
                        operation.cancellation_targets = operation
                            .activities
                            .values()
                            .filter(|a| !a.state.terminal())
                            .map(|a| a.activity.clone())
                            .collect();
                    }
                    operation.cancellation_latched = true;
                }
            }
            let receipt = ControlReceipt {
                request: request.into(),
                action,
                binding: control_binding,
                requested: true,
                applied: action != ControlAction::Cancel,
                reconciled: action != ControlAction::Cancel,
                observed_stop: false,
                time_ms: now,
            };
            operation.controls.insert(request.into(), receipt);
            derive_operation(operation)?;
        }
        advance(
            &mut next,
            input.head.as_ref().ok_or(Error::Conflict)?,
            request,
            &identity,
        )?;
        let prepared = PreparedTransaction::prepare_with_execution(
            input,
            request,
            identity,
            next,
            permission,
            Some(digest),
            &context.governance,
            control,
            (action == ControlAction::Resume).then_some(&context.execute),
            now,
        )?;
        let outcome = prepared.publish(&mut publisher).await?;
        if successful(&outcome) {
            if action == ControlAction::Cancel {
                // Runtime cancellation is a stop notification, never stop proof.
                self.client
                    .cancel_instance(instance(&context), "native cancellation latched")
                    .await
                    .map_err(|_| Error::Unknown)?;
                self.reconcile_effects(attempt, digest, Some(control))
                    .await?;
            } else {
                self.client
                    .enqueue_event(instance(&context), crate::runtime::WAKE, request)
                    .await
                    .map_err(|_| Error::Unknown)?;
            }
        }
        Ok(outcome)
    }
    /// Recovery always inspects this provider and original fences. No new
    /// workflow, attempt, provider or effect identity is minted by reconciliation.
    pub async fn reconcile(&self, attempt: &str, digest: &Digest) -> Result<()> {
        self.reconcile_effects(attempt, digest, None).await
    }
    async fn reconcile_effects(
        &self,
        attempt: &str,
        digest: &Digest,
        stop_authority: Option<&Capability>,
    ) -> Result<()> {
        let context = self.context(attempt, digest)?;
        reconcile_active(&self.store, self.host.as_ref(), &context, stop_authority).await
    }
}

pub(crate) async fn reconcile_active(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    context: &RunContext,
    stop_authority: Option<&Capability>,
) -> Result<()> {
    context.recheck(Permission::Observe, &context.observe, host.now_ms())?;
    let native = store.current_snapshot().await?;
    let attempt = &context.plan.plan().attempt;
    let operation = native.operations.get(attempt).ok_or(Error::Conflict)?;
    if stop_authority.is_some() && !operation.cancellation_latched {
        return Err(Error::Denied);
    }
    let activities: Vec<_> = operation
        .activities
        .values()
        .filter(|activity| active(activity.state))
        .filter(|activity| {
            stop_authority.is_some()
                || activity.state == ExecutionState::Unknown
                || activity
                    .lease_expires_at_ms
                    .is_some_and(|end| host.now_ms() >= end)
        })
        .map(|activity| (activity.activity.clone(), activity.fence))
        .collect();
    for (activity, fence) in activities {
        let current =
            crate::runtime::selected_context(store, host, attempt, &context.plan.binding().digest)?;
        current.recheck(Permission::Observe, &current.observe, host.now_ms())?;
        let check = current.plan.check(&activity)?;
        let registration = if stop_authority.is_none() {
            if let Some(reconciler) = &check.definition().retry.reconciliation_capability {
                current.registry.capability(
                    reconciler,
                    &current.plan.plan().profile,
                    host.now_ms(),
                )?
            } else {
                current.registry.capability(
                    &check.definition().capability,
                    &current.plan.plan().profile,
                    host.now_ms(),
                )?
            }
        } else {
            current.registry.capability(
                &check.definition().capability,
                &current.plan.plan().profile,
                host.now_ms(),
            )?
        };
        let implementation = host
            .activity(&registration.descriptor().registration)
            .ok_or(Error::Denied)?;
        if implementation.implementation() != &registration.descriptor().implementation {
            return Err(Error::Conflict);
        }
        let locked = store.lock().await?;
        let required = crate::budget::required(
            &locked.agreements,
            attempt,
            &activity,
            &current.plan.binding().digest,
        )?;
        required.covers(implementation.evidence_requirements(check)?)?;
        drop(locked);
        let fence = recover_expired(store, host, &current, &activity, fence).await?;
        let outcome = if let Some(capability) = stop_authority {
            current.recheck(Permission::Cancel, capability, host.now_ms())?;
            bounded_stop(implementation.as_ref(), &current, &activity, fence).await?
        } else {
            tokio::time::timeout(
                std::time::Duration::from_millis(
                    registration.descriptor().limits.wall_ms.min(30_000),
                ),
                implementation.reconcile(&current, &activity, fence),
            )
            .await
            .map_err(|_| Error::Unknown)??
        };
        let source = if stop_authority.is_none()
            && check.definition().retry.reconciliation_capability.is_some()
        {
            execution::effect::ObserverMechanism::Reconciler {
                capability: registration.binding().clone(),
            }
        } else {
            execution::effect::ObserverMechanism::Handler {
                capability: registration.binding().clone(),
            }
        };
        settle(
            store,
            host,
            &current,
            &activity,
            fence,
            NativeSettlement {
                outcome,
                reconcile: true,
                source,
            },
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn retire_expired(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    context: &RunContext,
) -> Result<()> {
    let current = crate::runtime::selected_context(
        store,
        host,
        &context.plan.plan().attempt,
        &context.plan.binding().digest,
    )?;
    let locked = store.lock().await?;
    let (mut input, mut publisher) = locked.into_native(
        store,
        &current.governance,
        host,
        Some(&current.plan.plan().attempt),
    )?;
    let now = host.now_ms();
    current.recheck(Permission::Observe, &current.observe, now)?;
    let mut next = snapshot(&input)?;
    let operation = next
        .operations
        .get_mut(&current.plan.plan().attempt)
        .ok_or(Error::Conflict)?;
    let Some((reference, bytes)) =
        critx_state::execution::retire_reserved(operation, &current.observe, now)?
    else {
        return Ok(());
    };
    spend(operation)?;
    let request = request(
        "expiry",
        &operation.attempt,
        "reserved",
        operation.deadline_ms.min(operation.authority.expires_at_ms),
    );
    let identity = intent(&(
        "expiry",
        &operation.plan,
        &request,
        current.observe.principal(),
    ))?;
    retain(&mut input, &reference, &bytes)?;
    advance(
        &mut next,
        input.head.as_ref().ok_or(Error::Conflict)?,
        &request,
        &identity,
    )?;
    let prepared = PreparedTransaction::prepare(
        input,
        &request,
        identity,
        next,
        Permission::Observe,
        Some(&current.plan.binding().digest),
        &current.governance,
        &current.observe,
        now,
    )?;
    if !successful(&prepared.publish(&mut publisher).await?) {
        return Err(Error::Unknown);
    }
    Ok(())
}

pub(crate) async fn run_step(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    node: &str,
    runtime: &ActivityContext,
    context: &RunContext,
    activity: &str,
    implementation: &dyn NativeActivity,
) -> Result<()> {
    let locked = store.lock().await?;
    let (input, mut publisher) = locked.into_native(
        store,
        &context.governance,
        host,
        Some(&context.plan.plan().attempt),
    )?;
    let now = host.now_ms();
    context.recheck(Permission::Execute, &context.execute, now)?;
    let mut next = snapshot(&input)?;
    let operation = next
        .operations
        .get(&context.plan.plan().attempt)
        .ok_or(Error::Conflict)?;
    let selected = operation.activities.get(activity).ok_or(Error::Conflict)?;
    // Duplicate provider delivery never turns an existing admission into a permit.
    if selected.state != ExecutionState::Reserved {
        return Ok(());
    }
    if !context.plan.ready(operation, 64)?.contains(&activity) {
        return Err(Error::Denied);
    }
    let required = publisher.required(&operation.attempt, activity, &operation.plan.digest)?;
    store.evidence_limits().admit(required)?;
    required.covers(implementation.evidence_requirements(context.plan.check(activity)?)?)?;
    let deadline = now
        .checked_add(selected.limits.wall_ms)
        .ok_or(Error::Invalid("atomic deadline overflow"))?
        .min(operation.deadline_ms);
    if now >= deadline || now >= operation.authority.expires_at_ms {
        return Err(Error::Denied);
    }
    let delivery = selected.delivery;
    let request = request("begin", &operation.attempt, activity, u64::from(delivery));
    let identity = intent(&(
        "begin",
        &operation.attempt,
        activity,
        &request,
        node,
        &context.plan.binding().digest,
    ))?;
    next.next_fence = next
        .next_fence
        .checked_add(1)
        .ok_or(Error::Invalid("fence overflow"))?;
    let fence = next.next_fence;
    let operation = next
        .operations
        .get_mut(&context.plan.plan().attempt)
        .ok_or(Error::Conflict)?;
    spend(operation)?;
    let selected = operation
        .activities
        .get_mut(activity)
        .ok_or(Error::Conflict)?;
    selected.delivery = selected
        .delivery
        .checked_add(1)
        .ok_or(Error::Invalid("delivery overflow"))?;
    selected.fence = fence;
    selected.admitted_fence = fence;
    selected.owner = Some(node.into());
    selected.request = Some(request.clone());
    selected.authority_binding = Some(context.execute.binding().clone());
    selected.started_at_ms = Some(now);
    selected.completed_at_ms = None;
    selected.atomic_deadline_ms = Some(deadline);
    // The bounded native lease covers the already-admitted atomic step. No
    // background renewal can extend its original deadline or effect authority.
    selected.lease_expires_at_ms = Some(deadline.min(now.saturating_add(600_000)));
    selected.state = ExecutionState::Running;
    selected.reconciliation = ReconciliationState::Required;
    selected.reconciliation_observations = 0;
    selected.stop_observed = false;
    selected.result = None;
    selected.last_observation = None;
    selected.observer = None;
    derive_operation(operation)?;
    advance(
        &mut next,
        input.head.as_ref().ok_or(Error::Conflict)?,
        &request,
        &identity,
    )?;
    let prepared = PreparedTransaction::prepare(
        input,
        &request,
        identity,
        next,
        Permission::Execute,
        Some(&context.plan.binding().digest),
        &context.governance,
        &context.execute,
        now,
    )?;
    let outcome = prepared.publish(&mut publisher).await?;
    let permit = match outcome {
        TransactionOutcome::Published {
            permit: Some(permit),
            ..
        } => permit,
        TransactionOutcome::Published { permit: None, .. } | TransactionOutcome::Replayed(_) => {
            return Ok(());
        }
        TransactionOutcome::Unresolved { .. } => return Err(Error::Unknown),
    };
    // No handler has been invoked yet. A denied post-commit dispatch retires
    // that exact delivery as known no-effect when current Observe is available.
    let admission: Result<()> = async {
        let current = crate::runtime::selected_context(
            store,
            host,
            &context.plan.plan().attempt,
            &context.plan.binding().digest,
        )?;
        let operation = store
            .observe_step(&permit, &current.governance, &current.read, host.now_ms())
            .await?;
        current.recheck(Permission::Execute, &context.execute, host.now_ms())?;
        if operation.cancellation_latched {
            return Err(Error::Denied);
        }
        Ok(())
    }
    .await;
    if let Err(error) = admission {
        if record_admission_hold(store, host, context, activity, &permit)
            .await
            .is_err()
        {
            return Err(Error::Unknown);
        }
        return Err(error);
    }
    let check = context.plan.check(activity)?;
    let remaining = permit.deadline_ms().saturating_sub(host.now_ms());
    if remaining == 0 {
        record_admission_hold(store, host, context, activity, &permit).await?;
        return Err(Error::Denied);
    }
    let delivery = permit.read_identity();
    let run = implementation.run(permit, check, runtime, required);
    tokio::pin!(run);
    let deadline = tokio::time::sleep(std::time::Duration::from_millis(remaining));
    tokio::pin!(deadline);
    let outcome = loop {
        tokio::select! {
            outcome = &mut run => break match outcome {
                Ok(outcome) => outcome,
                Err(_) => bounded_stop(implementation, context, activity, delivery.fence()).await?,
            },
            _ = runtime.cancelled() => break bounded_stop(implementation, context, activity, delivery.fence()).await?,
            _ = &mut deadline => break bounded_stop(implementation, context, activity, delivery.fence()).await?,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                let current = match host.context(&context.plan.plan().attempt) {
                    Ok(current) => current,
                    Err(_) => break bounded_stop(implementation, context, activity, delivery.fence()).await?,
                };
                // Expiry prevents successors, not completion of this admitted
                // atomic step. Revocation/current policy changes stop it.
                // Re-evaluate current native code/registry/governance/gates at
                // this step's original admission instant. This is continuation,
                // never successor admission or a fresh delivery capability.
                if current.recheck(Permission::Execute, &context.execute, now).is_err() {
                    break bounded_stop(implementation, &current, activity, delivery.fence()).await?;
                }
            }
        }
    };
    let fence = recover_expired(store, host, context, activity, delivery.fence()).await?;
    settle(
        store,
        host,
        context,
        activity,
        fence,
        NativeSettlement {
            outcome,
            reconcile: fence != delivery.fence(),
            source: execution::effect::ObserverMechanism::Handler {
                capability: check.definition().capability.clone(),
            },
        },
    )
    .await
}
async fn recover_expired(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    context: &RunContext,
    activity: &str,
    expected_fence: u64,
) -> Result<u64> {
    let current = crate::runtime::selected_context(
        store,
        host,
        &context.plan.plan().attempt,
        &context.plan.binding().digest,
    )?;
    let context = &current;
    let locked = store.lock().await?;
    let (input, mut publisher) = locked.into_native(
        store,
        &context.governance,
        host,
        Some(&context.plan.plan().attempt),
    )?;
    let now = host.now_ms();
    context.recheck(Permission::Observe, &context.observe, now)?;
    let mut next = snapshot(&input)?;
    let attempt = &context.plan.plan().attempt;
    let operation = next.operations.get_mut(attempt).ok_or(Error::Conflict)?;
    let selected = operation.activities.get(activity).ok_or(Error::Conflict)?;
    if selected.fence != expected_fence || !active(selected.state) {
        return Err(Error::Conflict);
    }
    if selected.state == ExecutionState::Unknown
        || selected
            .lease_expires_at_ms
            .is_none_or(|expires| now < expires)
    {
        return Ok(selected.fence);
    }
    spend(operation)?;
    next.next_fence = next
        .next_fence
        .checked_add(1)
        .ok_or(Error::Invalid("recovery fence overflow"))?;
    let fence = next.next_fence;
    let selected = operation
        .activities
        .get_mut(activity)
        .ok_or(Error::Conflict)?;
    selected.fence = fence;
    selected.owner = None;
    selected.lease_expires_at_ms = Some(now);
    selected.state = ExecutionState::Unknown;
    selected.completed_at_ms = None;
    selected.reconciliation = ReconciliationState::Required;
    derive_operation(operation)?;
    let request = request("recover", attempt, activity, expected_fence);
    let identity = intent(&("recover", attempt, activity, expected_fence))?;
    advance(
        &mut next,
        input.head.as_ref().ok_or(Error::Conflict)?,
        &request,
        &identity,
    )?;
    let prepared = PreparedTransaction::prepare(
        input,
        &request,
        identity,
        next,
        Permission::Observe,
        Some(&context.plan.binding().digest),
        &context.governance,
        &context.observe,
        now,
    )?;
    if !successful(&prepared.publish(&mut publisher).await?) {
        return Err(Error::Unknown);
    }
    Ok(fence)
}
async fn bounded_stop(
    implementation: &dyn NativeActivity,
    context: &RunContext,
    activity: &str,
    fence: u64,
) -> Result<ActivityOutcome> {
    let grace = context
        .plan
        .check(activity)?
        .definition()
        .limits
        .cancel_grace_ms;
    tokio::time::timeout(
        std::time::Duration::from_millis(grace),
        implementation.stop(context, activity, fence),
    )
    .await
    .map_err(|_| Error::Unknown)?
}
// The first observation at a fence can enter Unknown without incrementing its
// repeated-observation counter. Every later observation starts from Unknown:
// it either increments that counter or ends this fence's lifecycle. Reserve
// the next ordinal for both repeated uncertainty and its terminal resolution.
fn observation_ordinal(fence: u64, repeated: u16, was_unknown: bool) -> Option<u64> {
    fence
        .checked_mul(256)?
        .checked_add(u64::from(repeated))?
        .checked_add(u64::from(was_unknown))
}

struct NativeSettlement {
    outcome: ActivityOutcome,
    reconcile: bool,
    source: execution::effect::ObserverMechanism,
}
async fn settle(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    context: &RunContext,
    activity: &str,
    fence: u64,
    observation: NativeSettlement,
) -> Result<()> {
    let NativeSettlement {
        outcome,
        reconcile,
        source,
    } = observation;
    let engine_hold = matches!(
        source,
        execution::effect::ObserverMechanism::EngineAdmissionHold
    );
    let current = crate::runtime::selected_context(
        store,
        host,
        &context.plan.plan().attempt,
        &context.plan.binding().digest,
    )?;
    let context = &current;
    let locked = store.lock().await?;
    let (mut input, mut publisher) = locked.into_native(
        store,
        &context.governance,
        host,
        Some(&context.plan.plan().attempt),
    )?;
    let now = host.now_ms();
    context.recheck(Permission::Observe, &context.observe, now)?;
    let mut next = snapshot(&input)?;
    let attempt = &context.plan.plan().attempt;
    let operation = next.operations.get_mut(attempt).ok_or(Error::Conflict)?;
    let selected = operation.activities.get(activity).ok_or(Error::Conflict)?;
    if selected.fence != fence || !active(selected.state) {
        return Err(Error::Conflict);
    }
    let stage_run = if let ActivityOutcome::Run { record, .. } = &outcome {
        Some(critx_state::execution::check_run(
            record, operation, selected,
        )?)
    } else {
        None
    };
    let effect = if let ActivityOutcome::Effect { binding, bytes, .. } = &outcome {
        if binding.format != execution::effect::FORMAT || !binding.matches(bytes) {
            return Err(Error::Invalid("typed effect observation binding"));
        }
        let record = execution::effect::decode(bytes)
            .map_err(|_| Error::Invalid("typed effect observation"))?;
        record
            .validate_binding(
                operation,
                selected,
                &context.observe.observation(&operation.authority.issuer)?,
                now,
            )
            .map_err(|_| Error::Invalid("typed effect observation identity/mechanism"))?;
        if record.mechanism != source {
            return Err(Error::Invalid(
                "effect observation differs from invoked native observer",
            ));
        }
        Some(record)
    } else {
        if engine_hold {
            return Err(Error::Invalid(
                "engine hold requires typed effect observation",
            ));
        }
        None
    };
    let unknown = effect
        .as_ref()
        .is_some_and(|r| r.execution() == ExecutionState::Unknown);
    let repeated_unknown = unknown && selected.state == ExecutionState::Unknown;
    if repeated_unknown
        && selected.reconciliation_observations >= execution::MAX_RECONCILIATION_OBSERVATIONS
    {
        return Err(Error::Capacity(
            "reconciliation observation budget exhausted; settlement capacity retained",
        ));
    }
    let required = publisher.required(attempt, activity, &operation.plan.digest)?;
    let required = if engine_hold {
        crate::budget::ENGINE_HOLD
    } else {
        required
    };
    required.check(
        outcome
            .artifacts()
            .iter()
            .map(|(_, bytes)| bytes.as_slice())
            .chain([outcome.evidence().1]),
    )?;
    for (reference, bytes) in outcome.artifacts() {
        retain(&mut input, reference, bytes)?;
    }
    let (bound, bytes) = outcome.evidence();
    let reference = &bound;
    retain(&mut input, reference, bytes)?;
    let request = request(
        if reconcile { "reconcile" } else { "settle" },
        attempt,
        activity,
        observation_ordinal(
            fence,
            selected.reconciliation_observations,
            selected.state == ExecutionState::Unknown,
        )
        .ok_or(Error::Invalid("observation identity overflow"))?,
    );
    let identity = intent(&(
        "observation",
        attempt,
        activity,
        fence,
        reference,
        reconcile,
    ))?;
    spend(operation)?;
    let selected = operation
        .activities
        .get_mut(activity)
        .ok_or(Error::Conflict)?;
    if repeated_unknown {
        selected.reconciliation_observations += 1;
    }
    selected.last_observation = Some(reference.clone());
    selected.observer = Some(context.observe.observation(&operation.authority.issuer)?);
    match &outcome {
        ActivityOutcome::Run {
            completed_at_ms, ..
        } => {
            let state = stage_run.ok_or(Error::Invalid("stage run"))?;
            if state.terminal() != completed_at_ms.is_some()
                || completed_at_ms.is_some_and(|end| {
                    end > now
                        || selected.started_at_ms.is_none_or(|start| end < start)
                        || state == ExecutionState::Succeeded
                            && selected
                                .atomic_deadline_ms
                                .is_none_or(|deadline| end > deadline)
                })
            {
                return Err(Error::Conflict);
            }
            selected.state = state;
            selected.result = Some(reference.clone());
            selected.completed_at_ms = *completed_at_ms;
            selected.stop_observed = false;
            selected.reconciliation = ReconciliationState::Resolved;
        }
        ActivityOutcome::Effect { .. } => {
            let record = effect.ok_or(Error::Invalid("typed effect observation missing"))?;
            selected.stop_observed = record.stop_observed();
            selected.state = record.execution();
            selected.completed_at_ms = selected.state.terminal().then_some(record.observed_at_ms);
            selected.reconciliation = if selected.state == ExecutionState::Unknown {
                ReconciliationState::Required
            } else {
                ReconciliationState::Resolved
            };
            if record.is_no_effect() {
                if !reconcile
                    || selected.delivery >= selected.retry.maximum_deliveries
                    || selected.retry.strategy == RetryStrategy::Never
                    || operation.cancellation_latched
                    || now >= operation.deadline_ms
                    || now >= operation.authority.expires_at_ms
                {
                    selected.state = ExecutionState::Cancelled;
                    selected.completed_at_ms = Some(record.observed_at_ms);
                } else {
                    selected.state = ExecutionState::Reserved;
                    selected.completed_at_ms = None;
                }
            }
        }
    }
    derive_operation(operation)?;
    advance(
        &mut next,
        input.head.as_ref().ok_or(Error::Conflict)?,
        &request,
        &identity,
    )?;
    let prepared = PreparedTransaction::prepare_bound(
        input,
        &request,
        identity,
        next,
        Permission::Observe,
        Some(&context.plan.binding().digest),
        &context.governance,
        &context.observe,
        None,
        match &outcome {
            ActivityOutcome::Run { record, .. } => Some(InputEvidence::Run(record)),
            _ => None,
        },
        now,
    )?;
    if !successful(&prepared.publish(&mut publisher).await?) {
        return Err(Error::Unknown);
    }
    duroxide::Client::new(store.provider.clone())
        .enqueue_event(instance(context), crate::runtime::WAKE, "native settlement")
        .await
        .map_err(|_| Error::Unknown)?;
    Ok(())
}

async fn record_admission_hold(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    context: &RunContext,
    activity: &str,
    permit: &critx_state::execution::StepPermit,
) -> Result<()> {
    let current = crate::runtime::selected_context(
        store,
        host,
        &context.plan.plan().attempt,
        &context.plan.binding().digest,
    )?;
    let context = &current;
    context.recheck(Permission::Observe, &context.observe, host.now_ms())?;
    let bytes=canonical_json_bytes(&serde_json::json!({
        "format":"critx-native-admission-hold/1","attempt":permit.attempt(),"activity":activity,
        "effect":permit.effect(),"admitted_fence":permit.fence(),"plan":permit.plan(),
        "observed_at_ms":host.now_ms(),"handler_invoked":false,"reason":"current-dispatch-admission-unavailable"
    })).map_err(|_|Error::Invalid("native admission hold encoding"))?;
    let digest = Digest::from_bytes(&bytes);
    let binding = ArtifactBinding {
        id: format!("hold:{}", &digest.as_str()[7..]),
        format: "critx-native-admission-hold/1".into(),
        bytes: bytes.len() as u64,
        digest,
    };
    let native = store.current_snapshot().await?;
    let operation = native
        .operations
        .get(permit.attempt())
        .ok_or(Error::Conflict)?;
    let selected = operation.activities.get(activity).ok_or(Error::Conflict)?;
    if selected.fence != permit.fence() {
        return Err(Error::Unknown);
    }
    let record = execution::effect::EffectObservation::admission_hold(
        operation,
        selected,
        context.observe.observation(&operation.authority.issuer)?,
        host.now_ms(),
        vec![binding.clone()],
    );
    let typed = execution::effect::encode(&record)
        .map_err(|_| Error::Invalid("typed engine admission hold"))?;
    let digest = Digest::from_bytes(&typed);
    let primary = ArtifactBinding {
        id: format!("effect:{}", &digest.as_str()[7..]),
        format: execution::effect::FORMAT.into(),
        bytes: typed.len() as u64,
        digest,
    };
    settle(
        store,
        host,
        context,
        activity,
        permit.fence(),
        NativeSettlement {
            outcome: ActivityOutcome::Effect {
                binding: primary,
                bytes: typed,
                artifacts: vec![(binding, bytes)],
            },
            reconcile: false,
            source: execution::effect::ObserverMechanism::EngineAdmissionHold,
        },
    )
    .await
}

#[cfg(test)]
#[path = "../tests/support/resume.rs"]
mod resume_test;

#[cfg(test)]
mod tests {
    use super::{observation_ordinal, request};
    #[test]
    fn unknown_observations_keep_distinct_request_identities() -> super::Result<()> {
        let ordinal = |repeated, was_unknown| {
            observation_ordinal(7, repeated, was_unknown)
                .ok_or(super::Error::Invalid("test observation ordinal"))
        };
        let initial = request("reconcile", "attempt", "activity", ordinal(0, false)?);
        let repeated = request("reconcile", "attempt", "activity", ordinal(0, true)?);
        let resolved = request("reconcile", "attempt", "activity", ordinal(1, true)?);
        assert_ne!(initial, repeated);
        assert_ne!(repeated, resolved);
        let last = ordinal(super::execution::MAX_RECONCILIATION_OBSERVATIONS, true)?;
        let next_fence = observation_ordinal(8, 0, false)
            .ok_or(super::Error::Invalid("test next-fence ordinal"))?;
        assert!(last < next_fence);
        assert_eq!(observation_ordinal(u64::MAX, 0, false), None);
        Ok(())
    }
    #[test]
    fn delivery_identity_is_stable_and_delimiter_safe() {
        assert_eq!(request("begin", "a", "b", 1), request("begin", "a", "b", 1));
        assert_ne!(
            request("begin", "a:b", "c", 1),
            request("begin", "a", "b:c", 1)
        );
        assert_ne!(request("begin", "a", "b", 1), request("begin", "a", "b", 2));
        assert_ne!(
            request("begin", "a", "b", 1),
            request("settle", "a", "b", 1)
        );
        assert_ne!(
            request("begin", "a", "b", 1),
            request("begin", "other", "b", 1)
        );
    }
}

#[cfg(kani)]
mod proofs {
    use super::observation_ordinal;

    #[kani::proof]
    fn unknown_observation_ordinals_are_distinct() {
        let fence = match kani::any::<u8>() {
            0 => 0,
            1 => 1,
            2 => u64::MAX / 256,
            _ => u64::MAX,
        };
        let repeated: u16 = kani::any();
        kani::assume(repeated < super::execution::MAX_RECONCILIATION_OBSERVATIONS);
        let initial = observation_ordinal(fence, repeated, false);
        let unknown = observation_ordinal(fence, repeated, true);
        let later = observation_ordinal(fence, repeated + 1, true);
        if fence == u64::MAX {
            assert!(initial.is_none() && unknown.is_none() && later.is_none());
        } else {
            assert!(initial.is_some() && unknown.is_some() && later.is_some());
            assert!(initial != unknown && unknown != later && initial != later);
        }
    }
}
