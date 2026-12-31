use crate::{Error, OpenProvider, Result};
use critx_runners::engine::{CompiledCheck, CompiledPlan, GateSupport, Registry, RuntimeSelection};
use critx_state::{
    execution::StepPermit,
    governance::{AuthenticatedVote, Capability, GateEvidence, Governance},
    records::Gate,
};
use critx_state::{ledger::Permission, runtime::ArtifactBinding};
use critx_wire::Digest;
use duroxide::runtime::{Runtime, RuntimeOptions, registry::ActivityRegistry};
use duroxide::{ActivityContext, Client, OrchestrationContext, OrchestrationRegistry};
use serde::{Deserialize, Serialize};
use std::{pin::Pin, sync::Arc};

pub type NativeFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub(crate) const ORCHESTRATION: &str = "critx.duroxide.plan/1";
pub(crate) const FRONTIER: &str = "critx.duroxide.frontier/1";
pub(crate) const STEP: &str = "critx.duroxide.step/1";
pub(crate) const WAKE: &str = "critx.duroxide.wake/1";
const TAG: &str = "critx-duroxide-v1";

fn decode_native<T: serde::de::DeserializeOwned>(input: &str) -> Result<T> {
    if input.len() > 16 * 1024 {
        return Err(Error::Invalid("provider message bound"));
    }
    let value = critx_wire::parse_bounded_json(input.as_bytes(), critx_state::runtime::limits())
        .map_err(|_error| Error::Invalid("provider message JSON"))?;
    serde_json::from_value(value).map_err(Error::from)
}

#[derive(Debug)]
pub struct NativeGate {
    pub gate: Gate,
    pub votes: Vec<AuthenticatedVote>,
    pub evidence: Option<GateEvidence>,
}
/// Fresh native admission material. A host resolves this from protected native
/// state on every delivery/control, not from workflow JSON. No serde authority.
#[derive(Debug)]
pub struct RunContext {
    pub plan: Arc<CompiledPlan>,
    pub registry: Arc<Registry>,
    pub runtime: Arc<RuntimeSelection>,
    pub preferences: Digest,
    pub governance: Arc<Governance>,
    pub gates: Arc<[NativeGate]>,
    pub admit: Capability,
    pub execute: Capability,
    pub observe: Capability,
    pub read: Capability,
    pub sources: Arc<[(ArtifactBinding, Arc<[u8]>)]>,
}
impl RunContext {
    pub(crate) fn recheck(&self, permission: Permission, cap: &Capability, now: u64) -> Result<()> {
        if matches!(
            permission,
            Permission::Admit | Permission::Execute | Permission::Resume
        ) {
            self.plan.recheck(
                &self.registry,
                &self.runtime,
                &self.preferences,
                &self.governance,
                now,
            )?;
            let gates: Vec<_> = self
                .gates
                .iter()
                .map(|g| GateSupport {
                    gate: &g.gate,
                    votes: &g.votes,
                    evidence: g.evidence.as_ref(),
                })
                .collect();
            self.plan
                .validate_gates(&self.registry, &gates, &self.governance, now)?;
        }
        self.plan
            .validate_authority(&self.governance, cap, permission, now)?;
        Ok(())
    }
}
/// Native registration binds code to the exact already-qualified implementation.
/// Implementations must honor original deadline/fence and reconcile descendants;
/// these callbacks are host attestations, not a sandbox or qualification verifier.
pub trait NativeActivity: Send + Sync {
    fn implementation(&self) -> &ArtifactBinding;
    /// Complete immutable evidence for one run/stop/reconcile observation.
    /// Native source code supplies this bound before reservation; workflow JSON
    /// cannot construct a registration or increase the admitted agreement.
    /// # Errors
    /// Refuses a check with no finite evidence agreement.
    fn evidence_requirements(
        &self,
        check: &CompiledCheck,
    ) -> Result<critx_runners::engine::EvidenceRequirements>;
    fn run<'a>(
        &'a self,
        permit: StepPermit,
        check: &'a CompiledCheck,
        runtime: &'a ActivityContext,
        evidence: critx_runners::engine::EvidenceRequirements,
    ) -> NativeFuture<'a, ActivityOutcome>;
    fn stop<'a>(
        &'a self,
        context: &'a RunContext,
        activity: &'a str,
        fence: u64,
    ) -> NativeFuture<'a, ActivityOutcome>;
    fn reconcile<'a>(
        &'a self,
        context: &'a RunContext,
        activity: &'a str,
        fence: u64,
    ) -> NativeFuture<'a, ActivityOutcome>;
}
/// A fixed source-owned registry and current native context loader. No JSON may
/// add a registration or replace an implementation. `now_ms` is a trusted clock.
pub trait NativeActivities: Send + Sync {
    /// # Errors
    /// Refuses an unknown or unauthorized native attempt.
    fn context(&self, attempt: &str) -> Result<RunContext>;
    fn activity(&self, registration: &str) -> Option<Arc<dyn NativeActivity>>;
    /// Only a native release host installs the delivery registry.
    fn train(&self) -> Option<&dyn crate::round::NativeActivities> {
        None
    }
    fn now_ms(&self) -> u64;
}
#[derive(Debug)]
pub enum ActivityOutcome {
    Run {
        record: critx_state::lifecycle::ValidatedRecord,
        completed_at_ms: Option<u64>,
        artifacts: Vec<(ArtifactBinding, Vec<u8>)>,
    },
    /// Typed native non-success/no-effect evidence plus its exact raw sources.
    Effect {
        binding: ArtifactBinding,
        bytes: Vec<u8>,
        artifacts: Vec<(ArtifactBinding, Vec<u8>)>,
    },
}
impl ActivityOutcome {
    pub(crate) fn artifacts(&self) -> &[(ArtifactBinding, Vec<u8>)] {
        match self {
            Self::Run { artifacts, .. } | Self::Effect { artifacts, .. } => artifacts,
        }
    }
    pub(crate) fn evidence(&self) -> (ArtifactBinding, &[u8]) {
        match self {
            Self::Run { record, .. } => {
                (ArtifactBinding::record(record.reference()), record.bytes())
            }
            Self::Effect { binding, bytes, .. } => (binding.clone(), bytes),
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pub attempt: String,
    pub plan: Digest,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delivery {
    pub identity: Identity,
    pub activity: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Frontier {
    pub ready: Vec<String>,
    pub terminal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_ms: Option<u64>,
    #[serde(default)]
    pub revision: u64,
}

pub struct DurableExecutor {
    pub(crate) store: Arc<OpenProvider>,
    pub(crate) host: Arc<dyn NativeActivities>,
    pub(crate) node: String,
    runtime: Arc<Runtime>,
    pub(crate) client: Client,
}
impl std::fmt::Debug for DurableExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableExecutor")
            .field("store", &self.store)
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}
impl DurableExecutor {
    /// Starts only after explicit verify-only open. Worker routing/concurrency
    /// and all orchestration/activity names are fixed native registrations.
    /// # Errors
    /// Refuses a malformed worker identity or concurrency outside 1..64.
    pub async fn start(
        store: Arc<OpenProvider>,
        host: Arc<dyn NativeActivities>,
        node: String,
        workers: u16,
    ) -> Result<Self> {
        critx_state::runtime::id(&node).map_err(|_error| Error::Invalid("worker node identity"))?;
        if workers == 0 || workers > 64 {
            return Err(Error::Invalid("worker concurrency"));
        }
        let frontier_store = Arc::clone(&store);
        let frontier_host = Arc::clone(&host);
        let step_store = Arc::clone(&store);
        let step_host = Arc::clone(&host);
        let step_node = node.clone();
        let activities = ActivityRegistry::builder()
            .register(FRONTIER, move |ctx: ActivityContext, input: String| {
                let store = Arc::clone(&frontier_store);
                let host = Arc::clone(&frontier_host);
                async move {
                    frontier(&store, host.as_ref(), &ctx, &input)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .register(STEP, move |ctx: ActivityContext, input: String| {
                let store = Arc::clone(&step_store);
                let host = Arc::clone(&step_host);
                let node = step_node.clone();
                async move {
                    step(&store, host.as_ref(), &node, &ctx, &input)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .build();
        let orchestrations = OrchestrationRegistry::builder()
            .register(ORCHESTRATION, run_plan)
            .build();
        let options = RuntimeOptions {
            worker_node_id: Some(node.clone()),
            worker_concurrency: usize::from(workers),
            orchestration_concurrency: 2,
            worker_tag_filter: duroxide::providers::TagFilter::DefaultAnd(
                [TAG.into()].into_iter().collect(),
            ),
            max_attempts: 8,
            ..RuntimeOptions::default()
        };
        let runtime = Runtime::start_with_options(
            store.provider.clone(),
            activities,
            orchestrations,
            options,
        )
        .await;
        let client = Client::new(store.provider.clone());
        Ok(Self {
            store,
            host,
            node,
            runtime,
            client,
        })
    }
    /// # Errors
    /// Refuses a grace period longer than ten minutes.
    pub async fn shutdown(self, grace_ms: u64) -> Result<()> {
        if grace_ms > 600_000 {
            return Err(Error::Invalid("shutdown grace bound"));
        }
        self.runtime.shutdown(Some(grace_ms)).await;
        Ok(())
    }
    pub(crate) fn context(&self, attempt: &str, digest: &Digest) -> Result<RunContext> {
        selected_context(&self.store, self.host.as_ref(), attempt, digest)
    }
    /// # Errors
    /// Refuses a changed plan, stale read authority or unavailable history.
    pub async fn status(
        &self,
        attempt: &str,
        digest: &Digest,
    ) -> Result<duroxide::OrchestrationStatus> {
        let context = self.context(attempt, digest)?;
        context.recheck(Permission::Read, &context.read, self.host.now_ms())?;
        self.client
            .get_orchestration_status(&instance(&context))
            .await
            .map_err(|_error| Error::Storage)
    }
}
pub(crate) fn instance(context: &RunContext) -> String {
    format!(
        "critx-{}",
        &Digest::from_bytes(context.plan.plan().attempt.as_bytes()).as_str()[7..]
    )
}
pub(crate) fn selected_context(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    attempt: &str,
    digest: &Digest,
) -> Result<RunContext> {
    let context = host.context(attempt)?;
    if context.plan.plan().attempt != attempt
        || &context.plan.binding().digest != digest
        || context.plan.plan().provider != store.selection.identity
        || context.plan.plan().ledger != store.selection.store
        || context.plan.plan().authority.mission != store.selection.mission
    {
        return Err(Error::Conflict);
    }
    Ok(context)
}
/// A queued event only wakes the reader. The activity must check the
/// authoritative predicate again before dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitKey {
    Native,
    Governance(Digest),
}
impl WaitKey {
    pub(crate) fn queue(&self, revision: u64) -> String {
        match self {
            Self::Native => WAKE.into(),
            Self::Governance(binding) => format!("gate-{}-{revision}", binding.as_str()),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontierDecision {
    Ready(Vec<String>),
    Park {
        key: WaitKey,
        revision: u64,
        until_ms: Option<u64>,
    },
    Terminal,
}
impl Frontier {
    fn decision(self) -> FrontierDecision {
        if self.terminal {
            FrontierDecision::Terminal
        } else if self.ready.is_empty() {
            FrontierDecision::Park {
                key: WaitKey::Native,
                revision: self.revision,
                until_ms: self.until_ms,
            }
        } else {
            FrontierDecision::Ready(self.ready)
        }
    }
}
pub(crate) async fn park(
    ctx: &OrchestrationContext,
    key: &WaitKey,
    revision: u64,
    until_ms: Option<u64>,
) -> Result<(), String> {
    let queue = key.queue(revision);
    if let Some(deadline) = until_ms {
        let now = ctx
            .utc_now()
            .await?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        let delay = std::time::Duration::from_millis(deadline).saturating_sub(now);
        if !delay.is_zero() {
            let _ = ctx
                .select2(ctx.dequeue_event(queue), ctx.schedule_timer(delay))
                .await;
        }
    } else {
        let _ = ctx.dequeue_event(queue).await;
    }
    Ok(())
}
pub(crate) async fn run_plan(ctx: OrchestrationContext, input: String) -> Result<String, String> {
    let identity: Identity =
        decode_native(&input).map_err(|_error| "invalid native identity".to_owned())?;
    // Scheduling decisions come exclusively from CompiledPlan::ready_in
    // in the registered frontier activity. Replay consumes its recorded
    // results, never a mutable native graph or nondeterministic clock.
    for _ in 0..4096 {
        let Ok(encoded) = ctx
            .schedule_activity(FRONTIER, input.clone())
            .with_tag(TAG)
            .await
        else {
            let _ = ctx.dequeue_event(WAKE).await;
            continue;
        };
        let frontier: Frontier =
            decode_native(&encoded).map_err(|_error| "invalid native frontier".to_owned())?;
        // Replay the relative retry deadlines already recorded by release trains.
        if let Some(ms) = frontier.retry_ms
            && ctx.instance_id().starts_with("train-")
            && frontier.ready.is_empty()
        {
            let _ = ctx
                .select2(
                    ctx.dequeue_event(WAKE),
                    ctx.schedule_timer(std::time::Duration::from_millis(ms)),
                )
                .await;
            continue;
        }
        let ready = match frontier.decision() {
            FrontierDecision::Terminal => {
                return Ok("native execution terminal; inspect sealed results".into());
            }
            FrontierDecision::Park {
                key,
                revision,
                until_ms,
            } => {
                park(&ctx, &key, revision, until_ms).await?;
                continue;
            }
            FrontierDecision::Ready(ready) => ready,
        };
        if ready.len() > 64 {
            return Err("native frontier exceeds bound".into());
        }
        let mut futures = Vec::with_capacity(ready.len());
        for activity in ready {
            let delivery = Delivery {
                identity: Identity {
                    attempt: identity.attempt.clone(),
                    plan: identity.plan.clone(),
                },
                activity,
            };
            let encoded = serde_json::to_string(&delivery)
                .map_err(|_error| "native delivery encoding".to_owned())?;
            futures.push(ctx.schedule_activity(STEP, encoded).with_tag(TAG));
        }
        // At-least-once delivery converges in the transactional ledger.
        // A transport error does not authorize a replacement effect.
        let results = ctx.join(futures).await;
        if results.iter().all(Result::is_err) {
            let _ = ctx.dequeue_event(WAKE).await;
        }
    }
    Err("native orchestration turn budget exhausted; reconcile original identity".into())
}
pub(crate) async fn train_frontier(
    host: &dyn crate::round::NativeActivities,
    activity: &ActivityContext,
    input: &str,
    now_ms: impl FnOnce() -> Result<u64>,
) -> Result<String> {
    let identity: Identity = decode_native(input)?;
    if activity.instance_id() != crate::round::instance(&identity.attempt) {
        return Err(Error::Conflict);
    }
    let ready = host.ready(&identity.attempt, &identity.plan).await?;
    let until_ms = match ready.retry_ms {
        Some(ms) => Some(
            now_ms()?
                .checked_add(ms)
                .ok_or(Error::Invalid("round retry deadline"))?,
        ),
        None => None,
    };
    Ok(serde_json::to_string(&Frontier {
        ready: ready.members,
        terminal: false,
        revision: 0,
        until_ms,
        retry_ms: None,
    })?)
}
pub(crate) async fn train_step(
    host: &dyn crate::round::NativeActivities,
    runtime: &ActivityContext,
    input: &str,
) -> Result<String> {
    let delivery: Delivery = decode_native(input)?;
    if runtime.instance_id() != crate::round::instance(&delivery.identity.attempt) {
        return Err(Error::Conflict);
    }
    host.deliver(
        &delivery.identity.attempt,
        &delivery.identity.plan,
        &delivery.activity,
        runtime,
    )
    .await?;
    Ok("release delivery observed; inspect original journal".into())
}
async fn frontier(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    activity: &ActivityContext,
    input: &str,
) -> Result<String> {
    if activity.instance_id().starts_with("train-") {
        return train_frontier(host.train().ok_or(Error::Denied)?, activity, input, || {
            Ok(host.now_ms())
        })
        .await;
    }
    let identity: Identity = decode_native(input)?;
    let context = selected_context(store, host, &identity.attempt, &identity.plan)?;
    if activity.instance_id() != instance(&context) {
        return Err(Error::Conflict);
    }
    context.recheck(Permission::Read, &context.read, host.now_ms())?;
    let snapshot = store.current_snapshot().await?;
    let expired = snapshot
        .operations
        .get(&identity.attempt)
        .is_some_and(|operation| {
            (host.now_ms() >= operation.deadline_ms
                || host.now_ms() >= operation.authority.expires_at_ms)
                && operation.activities.values().any(|activity| {
                    activity.state == critx_state::runtime::ExecutionState::Reserved
                })
        });
    let snapshot = if expired {
        crate::execution::retire_expired(store, host, &context).await?;
        store.current_snapshot().await?
    } else {
        snapshot
    };
    let now = host.now_ms();
    let due = snapshot
        .operations
        .get(&identity.attempt)
        .is_some_and(|operation| {
            operation.activities.values().any(|activity| {
                activity.state == critx_state::runtime::ExecutionState::Unknown
                    || matches!(
                        activity.state,
                        critx_state::runtime::ExecutionState::Running
                            | critx_state::runtime::ExecutionState::Paused
                            | critx_state::runtime::ExecutionState::Settling
                    ) && activity.lease_expires_at_ms.is_some_and(|end| now >= end)
            })
        });
    let snapshot = if due {
        crate::execution::reconcile_active(store, host, &context, None).await?;
        store.current_snapshot().await?
    } else {
        snapshot
    };
    let operation = snapshot
        .operations
        .get(&identity.attempt)
        .ok_or(Error::Conflict)?;
    let ready = context
        .plan
        .ready_in(&snapshot, 64)?
        .into_iter()
        .map(str::to_owned)
        .collect();
    serde_json::to_string(&Frontier {
        ready,
        terminal: operation.state.terminal(),
        revision: snapshot.revision,
        retry_ms: None,
        until_ms: operation
            .activities
            .values()
            .filter_map(|a| {
                use critx_state::runtime::ExecutionState;
                match a.state {
                    ExecutionState::Reserved => {
                        Some(operation.deadline_ms.min(operation.authority.expires_at_ms))
                    }
                    ExecutionState::Running | ExecutionState::Settling | ExecutionState::Paused => {
                        a.lease_expires_at_ms
                    }
                    _ => None,
                }
            })
            .filter(|at| *at > now)
            .min(),
    })
    .map_err(Error::from)
}
async fn step(
    store: &OpenProvider,
    host: &dyn NativeActivities,
    node: &str,
    runtime: &ActivityContext,
    input: &str,
) -> Result<String> {
    if runtime.instance_id().starts_with("train-") {
        return train_step(host.train().ok_or(Error::Denied)?, runtime, input).await;
    }
    let delivery: Delivery = decode_native(input)?;
    let context = selected_context(
        store,
        host,
        &delivery.identity.attempt,
        &delivery.identity.plan,
    )?;
    if runtime.instance_id() != instance(&context) {
        return Err(Error::Conflict);
    }
    let check = context.plan.check(&delivery.activity)?;
    let implementation = host
        .activity(&check.registered().descriptor().registration)
        .ok_or(Error::Denied)?;
    if implementation.implementation() != &check.registered().descriptor().implementation {
        return Err(Error::Conflict);
    }
    crate::execution::run_step(
        store,
        host,
        node,
        runtime,
        &context,
        &delivery.activity,
        implementation.as_ref(),
    )
    .await?;
    Ok("native delivery observed; inspect ledger".into())
}

#[cfg(test)]
mod tests {
    use super::{Identity, decode_native};
    #[test]
    fn dormant_frontier_only_installs_an_explicit_deadline() {
        use super::{Frontier, FrontierDecision, WaitKey};
        assert_eq!(WaitKey::Native.queue(42), super::WAKE);
        let gate = WaitKey::Governance(critx_wire::Digest::from_bytes(b"review"));
        assert_ne!(gate.queue(41), gate.queue(42));
        assert_ne!(gate.queue(42), super::WAKE);
        for until_ms in [None, Some(604_800_000)] {
            let frontier = Frontier {
                ready: vec![],
                terminal: false,
                revision: 42,
                until_ms,
                retry_ms: None,
            };
            assert_eq!(
                frontier.decision(),
                FrontierDecision::Park {
                    key: WaitKey::Native,
                    revision: 42,
                    until_ms
                }
            );
        }
    }
    #[test]
    fn provider_messages_are_bounded_data_without_registration_or_url_fields() {
        let digest = critx_wire::Digest::from_bytes(b"plan");
        let valid = serde_json::json!({"attempt":"attempt","plan":digest});
        assert!(decode_native::<Identity>(&valid.to_string()).is_ok());
        let untrusted = serde_json::json!({"attempt":"attempt","plan":digest,"url":"postgres://artifact-selected"});
        assert!(decode_native::<Identity>(&untrusted.to_string()).is_err());
        assert!(decode_native::<Identity>(&" ".repeat(16 * 1024 + 1)).is_err());
        assert!(decode_native::<Identity>("{\"attempt\":\"one\",\"attempt\":\"two\"}").is_err());
    }
}
