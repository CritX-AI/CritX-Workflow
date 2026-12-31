//! Persisted execution observations. These data records are never execution grants.
pub mod effect;
use crate::{
    records::{self as state, Record},
    runtime::{
        self as checks, ArtifactBinding, AuthorityRequirements, ControlReceipt, EffectClass,
        ExecutionLimits, ExecutionState, ProviderIdentity, ReconciliationState, RetryPolicy,
    },
};
use critx_wire::Digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FORMAT: &str = "critx-execution-ledger/2";
pub const MAX_OPERATIONS: usize = 64;
pub const MAX_ACTIVITIES: usize = 4096;
pub const MAX_CONTROLS: usize = 32;
pub const MAX_RECONCILIATION_OBSERVATIONS: u16 = 8;

/// Selecting a permission does not grant it. Native capabilities remain separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Manage,
    Read,
    Admit,
    Execute,
    Observe,
    Pause,
    Resume,
    Cancel,
}
impl Permission {
    pub fn action(self) -> state::Action {
        match self {
            Self::Manage => state::Action::Govern,
            Self::Read => state::Action::Read,
            Self::Admit => state::Action::RequestExecution,
            Self::Observe => state::Action::Review,
            Self::Execute | Self::Pause | Self::Resume | Self::Cancel => {
                state::Action::ExternalOperation
            }
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Manage => "manage",
            Self::Read => "read",
            Self::Admit => "admit",
            Self::Execute => "execute",
            Self::Observe => "observe",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Cancel => "cancel",
        }
    }
}
pub fn permission_scope(
    mission: &str,
    ledger: &str,
    provider: &ProviderIdentity,
    plan: Option<&Digest>,
    permission: Permission,
) -> state::Scope {
    state::Scope {
        mission: mission.into(),
        resource: ledger.into(),
        action: permission.action(),
        destination: Some(format!("{}:{}", provider.binding, permission.label())),
        artifact: plan.cloned(),
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LedgerSnapshot {
    pub format: String,
    pub store: String,
    pub mission: String,
    pub provider: ProviderIdentity,
    pub revision: u64,
    pub parent: Option<Digest>,
    pub next_fence: u64,
    pub operations: BTreeMap<String, OperationRecord>,
    pub last_request: String,
    pub intent: Digest,
    pub last_scope: state::Scope,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OperationRecord {
    pub dispatch: Digest,
    pub retained_inputs: Vec<ArtifactBinding>,
    pub attempt: String,
    pub request: String,
    pub operation_id: String,
    pub plan: ArtifactBinding,
    pub semantic_preferences: Digest,
    pub registry: ArtifactBinding,
    pub authority: AuthorityRequirements,
    pub actor: checks::ActorObservation,
    pub state: ExecutionState,
    pub cancellation_latched: bool,
    pub maximum_parallel: u16,
    pub deadline_ms: u64,
    pub pause_latched: bool,
    pub cancellation_targets: Vec<String>,
    pub remaining_reservations: u32,
    pub activities: BTreeMap<String, ActivityRecord>,
    pub controls: BTreeMap<String, ControlReceipt>,
    pub receipt: Option<ArtifactBinding>,
    pub admitted_at_ms: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ActivityRecord {
    pub selection: critx_protocol::Selection,
    pub role: critx_protocol::Role,
    pub dispatch_basis: Option<critx_wire::RecordRef>,
    pub cell_id: String,
    pub run_id: String,
    pub target: String,
    pub check: String,
    pub activity: String,
    pub effect: String,
    pub definition: ArtifactBinding,
    pub capability: ArtifactBinding,
    pub dependencies: Vec<String>,
    pub effect_class: EffectClass,
    pub retry: RetryPolicy,
    pub limits: ExecutionLimits,
    pub capability_parallel: u16,
    pub state: ExecutionState,
    pub delivery: u32,
    pub fence: u64,
    pub owner: Option<String>,
    pub request: Option<String>,
    pub admitted_fence: u64,
    pub authority_binding: Option<Digest>,
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
    pub atomic_deadline_ms: Option<u64>,
    pub lease_expires_at_ms: Option<u64>,
    pub reconciliation: ReconciliationState,
    pub result: Option<ArtifactBinding>,
    pub last_observation: Option<ArtifactBinding>,
    pub observer: Option<checks::ActorObservation>,
    pub reconciliation_observations: u16,
    pub stop_observed: bool,
}
fn check(result: checks::Result<()>) -> state::Result<()> {
    result.map_err(|_| state::StateError::Invalid("execution ledger contract"))
}
impl Record for LedgerSnapshot {
    fn validate(&self) -> state::Result<()> {
        if self.format != FORMAT
            || self.revision == 0
            || (self.revision == 1) != self.parent.is_none()
            || self.operations.len() > MAX_OPERATIONS
        {
            return Err(state::StateError::Invalid("execution ledger header/bounds"));
        }
        state::id(&self.store)?;
        state::id(&self.mission)?;
        check(self.provider.validate())?;
        state::id(&self.last_request)?;
        self.last_scope.validate()?;
        let label = self
            .last_scope
            .destination
            .as_deref()
            .and_then(|value| value.strip_prefix(self.provider.binding.as_str()))
            .and_then(|value| value.strip_prefix(':'));
        let permission = match label {
            Some("manage") => Permission::Manage,
            Some("admit") => Permission::Admit,
            Some("execute") => Permission::Execute,
            Some("observe") => Permission::Observe,
            Some("pause") => Permission::Pause,
            Some("resume") => Permission::Resume,
            Some("cancel") => Permission::Cancel,
            _ => {
                return Err(state::StateError::Invalid(
                    "execution request scope permission",
                ));
            }
        };
        if self.last_scope.mission != self.mission
            || self.last_scope.resource != self.store
            || self.last_scope.action != permission.action()
            || (permission == Permission::Manage) != (self.revision == 1)
            || (permission == Permission::Manage) != self.last_scope.artifact.is_none()
            || self.last_scope.artifact.as_ref().is_some_and(|plan| {
                !self
                    .operations
                    .values()
                    .any(|operation| &operation.plan.digest == plan)
            })
        {
            return Err(state::StateError::Invalid(
                "execution request scope identity",
            ));
        }
        let mut activities = 0usize;
        let mut reserved = 0u64;
        let mut operations = std::collections::BTreeSet::new();
        let mut effects = std::collections::BTreeSet::new();
        for (key, operation) in &self.operations {
            check(checks::id(key))?;
            if key != &operation.attempt
                || !operations.insert(&operation.operation_id)
                || operation.authority.mission != self.mission
                || operation.maximum_parallel == 0
                || operation.maximum_parallel > 64
                || operation.admitted_at_ms >= operation.deadline_ms
                || operation.controls.len() > 1024
            {
                return Err(state::StateError::Invalid("execution operation binding"));
            }
            reserved = reserved
                .checked_add(u64::from(operation.remaining_reservations))
                .ok_or(state::StateError::Invalid("reservation overflow"))?;
            if reserved > state::MAX_ENTITIES as u64 || operation.controls.len() > MAX_CONTROLS {
                return Err(state::StateError::Invalid(
                    "execution reservation/control bound",
                ));
            }
            for value in [
                &operation.request,
                &operation.operation_id,
                &operation.authority.principal,
                &operation.authority.issuer,
            ] {
                check(checks::id(value))?;
            }
            check(checks::unique(
                operation.authority.delegates.iter().map(String::as_str),
                256,
            ))?;
            if operation
                .authority
                .delegates
                .contains(&operation.authority.principal)
            {
                return Err(state::StateError::Invalid(
                    "requester duplicated as delegate",
                ));
            }
            if operation.actor.principal != operation.authority.principal
                || operation.actor.issuer != operation.authority.issuer
            {
                return Err(state::StateError::Invalid("requester observation binding"));
            }
            for reference in [
                &operation.plan,
                &operation.registry,
                &operation.authority.policy,
            ] {
                check(reference.validate())?;
            }
            if operation.plan.format != critx_protocol::Plan::FORMAT
                || operation.activities.is_empty()
                || operation.activities.len() > checks::MAX_CHECKS
            {
                return Err(state::StateError::Invalid("execution plan population"));
            }
            check(checks::unique(
                operation.cancellation_targets.iter().map(String::as_str),
                checks::MAX_CHECKS,
            ))?;
            if !operation.cancellation_latched && !operation.cancellation_targets.is_empty()
                || operation
                    .cancellation_targets
                    .iter()
                    .any(|id| !operation.activities.contains_key(id))
            {
                return Err(state::StateError::Invalid("cancellation target population"));
            }
            for reference in operation
                .authority
                .gates
                .iter()
                .chain(operation.receipt.iter())
            {
                check(reference.validate())?;
            }
            activities = activities
                .checked_add(operation.activities.len())
                .ok_or(state::StateError::Invalid("activity overflow"))?;
            if activities > MAX_ACTIVITIES {
                return Err(state::StateError::Invalid("activity population bound"));
            }
            for (id, activity) in &operation.activities {
                if id != &activity.activity
                    || !effects.insert((&operation.operation_id, &activity.effect))
                    || activity.delivery > activity.retry.maximum_deliveries
                    || activity.fence > self.next_fence
                {
                    return Err(state::StateError::Invalid("activity identity/fence"));
                }
                if activity.capability_parallel == 0 || activity.capability_parallel > 64 {
                    return Err(state::StateError::Invalid("capability parallel bound"));
                }
                if activity.admitted_fence > activity.fence
                    || (activity.delivery == 0) != (activity.admitted_fence == 0)
                {
                    return Err(state::StateError::Invalid(
                        "admitted execution fence binding",
                    ));
                }
                check(checks::id(&activity.check))?;
                for value in [&activity.cell_id, &activity.run_id, &activity.target] {
                    check(checks::id(value))?;
                }
                check(checks::unique(
                    activity.selection.features.iter().map(String::as_str),
                    256,
                ))?;
                check(checks::id(id))?;
                check(checks::id(&activity.effect))?;
                check(activity.definition.validate())?;
                check(activity.capability.validate())?;
                check(activity.limits.validate())?;
                check(activity.retry.validate(activity.effect_class))?;
                check(checks::unique(
                    activity.dependencies.iter().map(String::as_str),
                    checks::MAX_CHECKS,
                ))?;
                for dependency in &activity.dependencies {
                    if dependency == id || !operation.activities.contains_key(dependency) {
                        return Err(state::StateError::Invalid("activity dependency"));
                    }
                }
                for value in activity.owner.iter().chain(activity.request.iter()) {
                    check(checks::id(value))?;
                }
                for reference in activity
                    .result
                    .iter()
                    .chain(activity.last_observation.iter())
                {
                    check(reference.validate())?;
                }
                if activity.reconciliation_observations > MAX_RECONCILIATION_OBSERVATIONS
                    || activity.stop_observed && activity.state != ExecutionState::Cancelled
                {
                    return Err(state::StateError::Invalid(
                        "reconciliation observation/stop state",
                    ));
                }
                if let Some(observer) = &activity.observer {
                    check(checks::id(&observer.principal))?;
                    check(checks::id(&observer.issuer))?;
                }
                if activity.last_observation.is_some() != activity.observer.is_some() {
                    return Err(state::StateError::Invalid("observation authority missing"));
                }
                if activity
                    .completed_at_ms
                    .zip(activity.started_at_ms)
                    .is_some_and(|(end, start)| end < start)
                    || activity.completed_at_ms.is_some() && !activity.state.terminal()
                {
                    return Err(state::StateError::Invalid("activity completion time/state"));
                }
                if activity.delivery == 0
                    && (activity.fence != 0
                        || activity.owner.is_some()
                        || activity.started_at_ms.is_some()
                        || activity.authority_binding.is_some())
                {
                    return Err(state::StateError::Invalid(
                        "unadmitted activity claims effects",
                    ));
                }
                if activity.delivery > 0
                    && (activity.fence == 0
                        || activity.started_at_ms.is_none()
                        || activity.atomic_deadline_ms.is_none()
                        || activity.authority_binding.is_none())
                {
                    return Err(state::StateError::Invalid(
                        "admitted activity identity missing",
                    ));
                }
                if activity
                    .atomic_deadline_ms
                    .zip(activity.started_at_ms)
                    .is_some_and(|(end, start)| end <= start || end > operation.deadline_ms)
                {
                    return Err(state::StateError::Invalid("atomic deadline binding"));
                }
                if activity.state == ExecutionState::Succeeded
                    && (activity.result.is_none()
                        || !matches!(
                            activity.reconciliation,
                            ReconciliationState::NotRequired | ReconciliationState::Resolved
                        ))
                {
                    return Err(state::StateError::Invalid(
                        "success missing reconciled result",
                    ));
                }
            }
            for (request, control) in &operation.controls {
                if request != &control.request
                    || control.applied && !control.requested
                    || control.reconciled && !control.applied
                {
                    return Err(state::StateError::Invalid("control receipt binding"));
                }
                check(checks::id(request))?;
            }
            if operation.state == ExecutionState::Succeeded
                && operation
                    .activities
                    .values()
                    .any(|activity| activity.state != ExecutionState::Succeeded)
            {
                return Err(state::StateError::Invalid(
                    "operation success hides unfinished activity",
                ));
            }
        }
        Ok(())
    }
}
