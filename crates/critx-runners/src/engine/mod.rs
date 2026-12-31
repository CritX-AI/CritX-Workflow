//! Provider-neutral, pre-effect compilation and native admission.
//! With only the engine feature, compilation and admission have no host effects.
mod environment;
pub use environment::{ComponentIdentity, EnvironmentVariable, ToolEnvironment};
mod evidence;
pub use evidence::{EvidenceLimits, EvidenceRequirements};
#[cfg(feature = "files-ledger")]
mod files;
#[cfg(feature = "local-exec")]
pub mod local;
mod parameters;
pub mod provider;
pub use critx_state::runtime::{ActivityClass, Operation};
pub use parameters::{Parameter, ParameterRule, ParameterSchema, ParameterType, TypedValue};
pub mod registry;
pub mod stage_executor;
pub use stage_executor::{StageAttemptId, StageExecutor, StageReceipt, StageReconciliation};
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: rustc honors this libtest-only expectation for the downstream release API but diagnoses its scope"
    )
)]
pub mod release;
pub use critx_state::execution::{Admission, Dispatch, RoundInputs, Stage};
use critx_state::{
    governance::{AuthenticatedVote, Capability, GateEvidence, Governance},
    records::{Action, Gate, Scope},
};
use critx_state::{
    ledger::{OperationRecord, Permission, permission_scope},
    runtime::{ArtifactBinding, ExecutionState, ProviderIdentity},
};
use critx_wire::Digest;
#[cfg(feature = "files-ledger")]
pub use files::AdmissionContext;
use petgraph::{Direction, graph::DiGraph};
pub use registry::{
    CapabilityDescriptor, ExecutorClass, GateRequirement, NativeKind, NativeRequirement,
    PolicyDefinition, ProfilePolicy, Qualification, RegisteredCapability, Registry,
    RegistryManifest,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Native(#[from] critx_state::records::StateError),
    #[error(transparent)]
    Refusal(#[from] critx_protocol::Refusal),
    #[error(transparent)]
    State(#[from] critx_state::Error),
    #[error(transparent)]
    Wire(#[from] critx_wire::WireError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid execution contract: {0}")]
    Invalid(&'static str),
    #[error("execution evidence capacity exceeded: {0}")]
    Capacity(&'static str),
    #[error("execution binding mismatch")]
    Binding,
    #[error("required execution input is not supplied")]
    Missing,
    #[error("execution profile/capability unavailable or unqualified")]
    Unsupported,
    #[error("native execution admission denied")]
    Denied,
    #[error("execution configuration/evidence is stale")]
    Stale,
}
pub type Result<T, E = EngineError> = std::result::Result<T, E>;

/// Selected native endpoint/provider binding, not an artifact endpoint or URL.
#[derive(Debug)]
pub struct RuntimeSelection {
    pub executor: String,
    pub profile: String,
    pub ledger: String,
    pub provider: ProviderIdentity,
}
#[derive(Debug)]
pub struct GateSupport<'a> {
    pub gate: &'a Gate,
    pub votes: &'a [AuthenticatedVote],
    pub evidence: Option<&'a GateEvidence>,
}
fn bound<'a>(set: &critx_wire::ArtifactSet<'a>, r: &ArtifactBinding) -> Result<&'a [u8]> {
    Ok(r.bound(set)?)
}
#[derive(Debug)]
pub struct CompiledCheck {
    registered: Arc<RegisteredCapability>,
    definition: Stage,
    parameters: Vec<Parameter>,
    inputs: Vec<ArtifactBinding>,
}
impl CompiledCheck {
    pub fn definition(&self) -> &Stage {
        &self.definition
    }
    pub fn registered(&self) -> &RegisteredCapability {
        &self.registered
    }
    pub fn inputs(&self) -> &[ArtifactBinding] {
        &self.inputs
    }
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }
}
#[derive(Debug)]
pub struct CompiledPlan {
    admission: Admission,
    checks: Vec<CompiledCheck>,
    graph: DiGraph<usize, ()>,
    indices: BTreeMap<String, petgraph::graph::NodeIndex>,
}
impl CompiledPlan {
    /// The runner supplies registered native stages. Only the frozen plan, not a catalog entry,
    /// selects the baseline, and neither the plan nor the registry supplies a shell command.
    #[expect(
        clippy::too_many_arguments,
        reason = "contract: native authority, configuration and supplied originals are independent"
    )]
    pub fn compile(
        key: &critx_wire::Key,
        originals: RoundInputs,
        native: &critx_wire::ArtifactSet<'_>,
        limits: &critx_wire::Limits,
        spec: Dispatch,
        registry: &Registry,
        runtime: &RuntimeSelection,
        semantic_preferences: &Digest,
        g: &Governance,
        now: u64,
    ) -> Result<Self> {
        if now < spec.created_at_ms
            || now >= spec.expires_at_ms
            || now >= spec.authority.expires_at_ms
        {
            return Err(EngineError::Binding);
        }
        let admission = Admission::read(key, originals, limits, spec)?;
        Self::compile_admission(
            admission,
            limits,
            native,
            registry,
            runtime,
            semantic_preferences,
            g,
            now,
        )
    }
    /// Compile a reopened admission against the currently qualified native registry.
    #[allow(clippy::too_many_arguments)]
    pub fn compile_admission(
        admission: Admission,
        limits: &critx_wire::Limits,
        native: &critx_wire::ArtifactSet<'_>,
        registry: &Registry,
        runtime: &RuntimeSelection,
        semantic_preferences: &Digest,
        g: &Governance,
        now: u64,
    ) -> Result<Self> {
        registry.recheck(g, now)?;
        let views = &admission.originals().views(limits)?;
        let key = &admission.plan().reference().key;
        let sources = views
            .sets
            .get(&critx_protocol::ViewId::Baseline(key.clone()))
            .ok_or(EngineError::Missing)?;
        let plan = admission.spec();
        if plan.registry != *registry.binding()
            || plan.authority.policy != *registry.policy_binding()
            || plan.authority.mission != g.mission().id
            || plan.authority.issuer != registry.policy.issuer
            || plan.authority.scope != registry.policy.scope_requirements
            || plan.semantic_preferences != *semantic_preferences
            || plan.executor != runtime.executor
            || plan.profile != runtime.profile
            || plan.ledger != runtime.ledger
            || plan.provider != runtime.provider
        {
            return Err(EngineError::Binding);
        }
        let profile = registry
            .policy
            .profiles
            .get(&plan.profile)
            .ok_or(EngineError::Unsupported)?;
        if plan.executor != profile.runtime
            || !plan.limits.within(&profile.limits)
            || plan.maximum_parallel > profile.maximum_parallel
        {
            return Err(EngineError::Invalid("plan exceeds selected native profile"));
        }
        if plan.authority.gates.len() != registry.policy.required_gates.len()
            || registry
                .policy
                .required_gates
                .iter()
                .any(|gate| !plan.authority.gates.contains(&gate.requirement))
        {
            return Err(EngineError::Binding);
        }
        for reference in plan
            .authority
            .gates
            .iter()
            .chain([&plan.registry, &plan.authority.policy])
        {
            bound(native, reference)?;
        }
        for requirement in &registry.policy.required_native {
            let id = match requirement.kind {
                NativeKind::Plan => critx_protocol::ViewId::Baseline(requirement.entry.key.clone()),
                NativeKind::Run => critx_protocol::ViewId::Attempt(requirement.entry.key.clone()),
                _ => critx_protocol::ViewId::Delivery,
            };
            views
                .sets
                .get(&id)
                .ok_or(EngineError::Missing)?
                .bind(&requirement.entry)?;
            critx_protocol::validate(
                requirement.kind.format(),
                (id, &requirement.entry.key),
                views,
                limits,
            )?;
        }
        let mut checks = Vec::with_capacity(plan.stages.len());
        let mut indices = BTreeMap::new();
        let mut graph = DiGraph::new();
        for stage in &plan.stages {
            let registered = registry.capability(&stage.capability, &plan.profile, now)?;
            let descriptor = registered.descriptor();
            sources.bind_bytes(&stage.definition)?;
            if !descriptor.operations.contains(&stage.operation)
                || !descriptor.classes.contains(&stage.class)
                || stage.effect_class != descriptor.effect
                || stage.retry != descriptor.retry
                || !stage.limits.within(&descriptor.limits)
                || stage.capability_parallel != descriptor.maximum_parallel
                || stage.target != profile.target
                || !profile.permitted_effects.contains(&stage.effect_class)
            {
                return Err(EngineError::Binding);
            }
            let environment: ToolEnvironment =
                serde_json::from_value(critx_wire::parse_bounded_json(
                    bound(native, &descriptor.environment)?,
                    critx_state::runtime::limits(),
                )?)?;
            environment.validate()?;
            if environment.isolation_profile != plan.profile
                || !environment
                    .requested
                    .iter()
                    .any(|c| c.artifact.as_ref() == Some(&descriptor.implementation))
                || environment
                    .requested
                    .iter()
                    .any(|c| c.version.as_deref().is_none_or(str::is_empty) || c.artifact.is_none())
            {
                return Err(EngineError::Invalid(
                    "environment must pin selected profile and versioned implementation",
                ));
            }
            if profile.class == ExecutorClass::LocalSandbox
                && (!environment.network.is_empty() || !environment.devices.is_empty())
            {
                return Err(EngineError::Invalid(
                    "sandbox cannot widen network/device scope",
                ));
            }
            for r in environment
                .requested
                .iter()
                .filter_map(|c| c.artifact.as_ref())
                .chain(environment.runtime.iter())
            {
                bound(native, r)?;
            }
            // The caller supplies the frozen selection, not parameters reconstructed from output.
            let parameters = stage
                .selection
                .parameters
                .iter()
                .map(|(name, v)| {
                    let rule = registered
                        .parameters()
                        .rules
                        .iter()
                        .find(|r| &r.name == name)
                        .ok_or(EngineError::Unsupported)?;
                    let value = match rule.kind {
                        ParameterType::Boolean => {
                            TypedValue::Boolean(v.as_bool().ok_or(EngineError::Binding)?)
                        }
                        ParameterType::Integer => {
                            TypedValue::Integer(v.as_i64().ok_or(EngineError::Binding)?.to_string())
                        }
                        ParameterType::Decimal => TypedValue::Decimal(v.to_string()),
                        ParameterType::String => {
                            TypedValue::String(v.as_str().ok_or(EngineError::Binding)?.into())
                        }
                        ParameterType::Artifact => {
                            let k =
                                critx_wire::Key::parse(v.as_str().ok_or(EngineError::Binding)?)?;
                            sources.get(&k)?;
                            if !stage
                                .selection
                                .inputs
                                .values()
                                .flatten()
                                .any(|key| key == &k)
                            {
                                return Err(EngineError::Binding);
                            }
                            TypedValue::Artifact(k.as_str().into())
                        }
                        ParameterType::Binding => {
                            TypedValue::Binding(v.as_str().ok_or(EngineError::Binding)?.into())
                        }
                    };
                    Ok(Parameter {
                        check: stage.stage_id.clone(),
                        name: name.clone(),
                        value,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            registered
                .parameters()
                .validate_values(&stage.stage_id, &parameters)?;
            let mut inputs = BTreeMap::new();
            for key in stage
                .selection
                .inputs
                .values()
                .chain(stage.selection.subjects.values())
                .flatten()
            {
                if !inputs.contains_key(key) {
                    inputs.insert(
                        key,
                        ArtifactBinding::raw_bytes(&critx_wire::Bytes::of(
                            key.clone(),
                            sources.get(key)?,
                        )),
                    );
                }
            }
            for r in &descriptor.resources {
                bound(native, r)?;
            }
            let inputs = inputs
                .into_values()
                .chain(descriptor.resources.iter().cloned())
                .collect();
            indices.insert(stage.activity.clone(), graph.add_node(checks.len()));
            checks.push(CompiledCheck {
                registered,
                definition: stage.clone(),
                parameters,
                inputs,
            });
        }
        for s in &plan.stages {
            for d in &s.dependencies {
                graph.add_edge(
                    *indices.get(d).ok_or(EngineError::Binding)?,
                    indices[&s.activity],
                    (),
                );
            }
        }
        Ok(Self {
            admission,
            checks,
            indices,
            graph,
        })
    }
    pub fn admission(&self) -> &Admission {
        &self.admission
    }
    pub fn binding(&self) -> &ArtifactBinding {
        self.admission.binding()
    }
    pub fn bytes(&self) -> &[u8] {
        self.admission.plan().bytes()
    }
    pub fn plan(&self) -> &Dispatch {
        self.admission.spec()
    }
    pub fn checks(&self) -> &[CompiledCheck] {
        &self.checks
    }
    pub fn check(&self, activity: &str) -> Result<&CompiledCheck> {
        let ix = self.indices.get(activity).ok_or(EngineError::Binding)?;
        Ok(&self.checks[self.graph[*ix]])
    }
    pub fn mapping_bytes(&self) -> Result<Vec<u8>> {
        Ok(critx_wire::canonical_json_bytes(&(
            self.admission.plan().reference(),
            self.plan(),
        ))?)
    }
    pub fn recheck(
        &self,
        registry: &Registry,
        runtime: &RuntimeSelection,
        semantic_preferences: &Digest,
        g: &Governance,
        now: u64,
    ) -> Result<()> {
        registry.recheck(g, now)?;
        if self.plan().registry != *registry.binding()
            || self.plan().authority.policy != *registry.policy_binding()
            || self.plan().provider != runtime.provider
            || self.plan().executor != runtime.executor
            || self.plan().profile != runtime.profile
            || self.plan().ledger != runtime.ledger
            || self.plan().semantic_preferences != *semantic_preferences
            || self.plan().authority.mission != g.mission().id
            || now >= self.plan().expires_at_ms
            || now >= self.plan().authority.expires_at_ms
        {
            return Err(EngineError::Stale);
        }
        for check in &self.checks {
            registry.capability(&check.definition.capability, &self.plan().profile, now)?;
        }
        Ok(())
    }
    pub fn required_scope(&self, permission: Permission) -> Scope {
        permission_scope(
            &self.plan().authority.mission,
            &self.plan().ledger,
            &self.plan().provider,
            Some(&self.binding().digest),
            permission,
        )
    }
    pub fn validate_authority(
        &self,
        g: &Governance,
        capability: &Capability,
        permission: Permission,
        now: u64,
    ) -> Result<()> {
        let principal = capability.principal();
        let requester = principal == self.plan().authority.principal;
        let delegate = self
            .plan()
            .authority
            .delegates
            .iter()
            .any(|id| id == principal);
        let eligible = match permission {
            Permission::Admit => requester,
            Permission::Execute => requester || delegate,
            Permission::Pause | Permission::Resume | Permission::Cancel => true,
            Permission::Read | Permission::Observe => true,
            Permission::Manage => false,
        };
        if !eligible {
            return Err(EngineError::Denied);
        }
        g.recheck(capability, &self.required_scope(permission), now)?;
        Ok(())
    }
    pub fn validate_gates(
        &self,
        registry: &Registry,
        support: &[GateSupport<'_>],
        g: &Governance,
        now: u64,
    ) -> Result<()> {
        registry.recheck(g, now)?;
        if registry.binding() != &self.plan().registry
            || registry.policy_binding() != &self.plan().authority.policy
        {
            return Err(EngineError::Stale);
        }
        let effect_scope = self.required_scope(Permission::Execute);
        if support.len() != registry.policy.required_gates.len() {
            return Err(EngineError::Denied);
        }
        let mut seen = BTreeSet::new();
        for requirement in &registry.policy.required_gates {
            let item = support
                .iter()
                .find(|item| item.gate.id == requirement.gate_id)
                .ok_or(EngineError::Denied)?;
            if !seen.insert(&item.gate.id)
                || item.gate.binding.artifact != self.binding().digest
                || item.gate.binding.action != Action::ExternalOperation
                || item.gate.binding.destination != effect_scope.destination
                || !g.evaluate_gate(item.gate, item.votes, item.evidence, now)?
            {
                return Err(EngineError::Denied);
            }
        }
        Ok(())
    }
    /// Deterministic eligible frontier only, not a scheduler or dispatch receipt.
    pub fn ready<'a>(
        &'a self,
        operation: &OperationRecord,
        maximum: usize,
    ) -> Result<Vec<&'a str>> {
        self.ready_with_population(operation, maximum, operation.activities.values())
    }
    /// Shared provider frontier including already-active work in every operation.
    pub fn ready_in<'a>(
        &'a self,
        snapshot: &critx_state::ledger::LedgerSnapshot,
        maximum: usize,
    ) -> Result<Vec<&'a str>> {
        if snapshot.store != self.plan().ledger
            || snapshot.mission != self.plan().authority.mission
            || snapshot.provider != self.plan().provider
        {
            return Err(EngineError::Binding);
        }
        let operation = snapshot
            .operations
            .get(&self.plan().attempt)
            .ok_or(EngineError::Binding)?;
        self.ready_with_population(
            operation,
            maximum,
            snapshot
                .operations
                .values()
                .flat_map(|operation| operation.activities.values()),
        )
    }
    fn ready_with_population<'a, 'b>(
        &'a self,
        operation: &OperationRecord,
        maximum: usize,
        population: impl Iterator<Item = &'b critx_state::ledger::ActivityRecord>,
    ) -> Result<Vec<&'a str>> {
        if &operation.dispatch != self.admission.intent()
            || &operation.plan != self.binding()
            || operation.activities.len() != self.plan().stages.len()
            || operation.attempt != self.plan().attempt
            || operation.maximum_parallel != self.plan().maximum_parallel
        {
            return Err(EngineError::Binding);
        }
        for selected in &self.plan().stages {
            let activity = operation
                .activities
                .get(&selected.activity)
                .ok_or(EngineError::Binding)?;
            if activity.activity != selected.activity
                || activity.check != selected.stage_id
                || activity.cell_id != selected.cell_id
                || activity.run_id != selected.run_id
                || activity.selection != selected.selection
                || activity.effect != selected.effect
                || !activity.definition.binds(&selected.definition)
                || activity.dependencies != selected.dependencies
            {
                return Err(EngineError::Binding);
            }
            let compiled = self.check(&selected.activity)?;
            if activity.capability != compiled.definition.capability
                || activity.effect_class != compiled.definition.effect_class
                || activity.retry != compiled.definition.retry
                || activity.limits != compiled.definition.limits
                || activity.capability_parallel != compiled.registered.descriptor().maximum_parallel
            {
                return Err(EngineError::Binding);
            }
        }
        if maximum == 0 || maximum > 64 {
            return Err(EngineError::Invalid("ready frontier bound"));
        }
        if operation.cancellation_latched || operation.pause_latched || operation.state.terminal() {
            return Ok(Vec::new());
        }
        let active = operation
            .activities
            .values()
            .filter(|activity| {
                matches!(
                    activity.state,
                    ExecutionState::Running
                        | ExecutionState::Paused
                        | ExecutionState::Settling
                        | ExecutionState::Unknown
                )
            })
            .count();
        let remaining = usize::from(operation.maximum_parallel)
            .saturating_sub(active)
            .min(maximum);
        let mut occupied = BTreeMap::new();
        let mut global = 0usize;
        for activity in population {
            if matches!(
                activity.state,
                ExecutionState::Running
                    | ExecutionState::Paused
                    | ExecutionState::Settling
                    | ExecutionState::Unknown
            ) {
                *occupied
                    .entry((activity.capability.id.as_str(), &activity.capability.digest))
                    .or_insert(0usize) += 1;
                global += 1;
            }
        }
        let remaining = remaining.min(64usize.saturating_sub(global));
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let mut ready = Vec::with_capacity(remaining);
        for (id, index) in &self.indices {
            let activity = operation.activities.get(id).ok_or(EngineError::Binding)?;
            if activity.state != ExecutionState::Reserved {
                continue;
            }
            let capability = (activity.capability.id.as_str(), &activity.capability.digest);
            if occupied.get(&capability).copied().unwrap_or(0)
                >= usize::from(activity.capability_parallel)
            {
                continue;
            }
            if self
                .graph
                .neighbors_directed(*index, Direction::Incoming)
                .all(|dependency| {
                    operation.activities[&self.plan().stages[self.graph[dependency]].activity].state
                        == ExecutionState::Succeeded
                })
            {
                if ready.len() == remaining {
                    break;
                }
                ready.push(id.as_str());
                *occupied.entry(capability).or_insert(0usize) += 1;
            }
        }
        Ok(ready)
    }
}
