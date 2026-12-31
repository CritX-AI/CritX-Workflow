use super::{ActivityClass, Operation, ParameterSchema};
use super::{EngineError, Result};
use critx_state::runtime::{
    self as checks, ArtifactBinding, ControlAction, EffectClass, ExecutionLimits, RetryPolicy,
};
use critx_state::{
    governance::{AuthenticatedPrincipal, Capability, Governance},
    records::{Action, Scope},
};
use critx_wire::{Digest, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorClass {
    LocalSandbox,
    TrustedNative,
    RemoteService,
    Agent,
    Physical,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDescriptor {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub registration: String,
    pub implementation: ArtifactBinding,
    pub operations: Vec<Operation>,
    pub classes: Vec<ActivityClass>,
    pub parameter_schema: ArtifactBinding,
    pub environment: ArtifactBinding,
    pub result_schema: ArtifactBinding,
    pub resources: Vec<ArtifactBinding>,
    pub profiles: Vec<String>,
    pub effect: EffectClass,
    pub limits: ExecutionLimits,
    pub retry: RetryPolicy,
    pub maximum_parallel: u16,
    pub controls: Vec<ControlAction>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryManifest {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub capabilities: Vec<ArtifactBinding>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilePolicy {
    pub class: ExecutorClass,
    pub runtime: String,
    pub target: String,
    pub limits: ExecutionLimits,
    pub permitted_effects: Vec<EffectClass>,
    pub maximum_parallel: u16,
    pub required_controls: Vec<ControlAction>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRequirement {
    pub gate_id: String,
    pub requirement: ArtifactBinding,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRequirement {
    pub kind: NativeKind,
    pub entry: critx_wire::RecordRef,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeKind {
    Plan,
    Run,
    Decision,
    Verdict,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDefinition {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub mission: String,
    pub issuer: String,
    /// Nonrecursive authority requirement identity, not a hash of a scope containing this plan's own digest.
    pub scope_requirements: Digest,
    #[serde(deserialize_with = "unique_digest_set")]
    pub permitted_descriptors: BTreeSet<Digest>,
    pub profiles: BTreeMap<String, ProfilePolicy>,
    pub required_gates: Vec<GateRequirement>,
    pub required_native: Vec<NativeRequirement>,
    pub limits: ExecutionLimits,
    pub maximum_parallel: u16,
}
fn unique_digest_set<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeSet<Digest>, D::Error> {
    let values = Vec::<Digest>::deserialize(deserializer)?;
    let mut result = BTreeSet::new();
    for value in values {
        if !result.insert(value) || result.len() > 256 {
            return Err(serde::de::Error::custom(
                "duplicate/excessive descriptor identity",
            ));
        }
    }
    Ok(result)
}
/// Host attestation after separately qualifying an installed implementation and
/// its isolation/control profile. Artifact JSON cannot deserialize this value.
#[derive(Debug, Clone)]
pub struct Qualification {
    pub capability: ArtifactBinding,
    pub implementation: ArtifactBinding,
    pub environment: ArtifactBinding,
    pub profile: String,
    pub runtime: String,
    pub target: String,
    pub class: ExecutorClass,
    pub evidence: ArtifactBinding,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
    pub limits: ExecutionLimits,
    pub controls: Vec<ControlAction>,
    pub maximum_parallel: u16,
}
#[derive(Debug)]
pub struct RegisteredCapability {
    pub(crate) binding: ArtifactBinding,
    pub(crate) descriptor: CapabilityDescriptor,
    pub(crate) parameters: ParameterSchema,
    pub(crate) qualifications: BTreeMap<String, Qualification>,
}
impl RegisteredCapability {
    pub fn binding(&self) -> &ArtifactBinding {
        &self.binding
    }
    pub fn descriptor(&self) -> &CapabilityDescriptor {
        &self.descriptor
    }
    pub fn parameters(&self) -> &ParameterSchema {
        &self.parameters
    }
}
#[derive(Debug)]
pub struct Registry {
    pub(crate) binding: ArtifactBinding,
    pub(crate) policy_binding: ArtifactBinding,
    pub(crate) policy: PolicyDefinition,
    capabilities: BTreeMap<String, Arc<RegisteredCapability>>,
    configuration: Capability,
    scope: Scope,
}
fn validate_ids<'a>(ids: impl IntoIterator<Item = &'a str>, maximum: usize) -> Result<()> {
    let mut seen = BTreeSet::new();
    for id in ids {
        checks::id(id)?;
        if !seen.insert(id) || seen.len() > maximum {
            return Err(EngineError::Invalid(
                "duplicate/excessive registry identity",
            ));
        }
    }
    Ok(())
}
fn validate_bindings(bindings: &[ArtifactBinding]) -> Result<()> {
    validate_ids(
        bindings.iter().map(|b| b.id.as_str()),
        checks::MAX_ARTIFACTS,
    )?;
    for binding in bindings {
        binding.validate()?;
    }
    Ok(())
}
fn decode<T: serde::de::DeserializeOwned>(
    reference: &ArtifactBinding,
    bytes: &[u8],
    format: &str,
) -> Result<T> {
    if reference.format != format || !reference.matches(bytes) {
        return Err(EngineError::Binding);
    }
    Ok(serde_json::from_value(parse_bounded_json(
        bytes,
        checks::limits(),
    )?)?)
}
fn header(format: &str, wanted: &str, id: &str, revision: u64) -> Result<()> {
    checks::id(id)?;
    if format != wanted || revision == 0 || revision > 9_007_199_254_740_991 {
        return Err(EngineError::Invalid("registry format/revision"));
    }
    Ok(())
}
impl NativeKind {
    pub fn format(self) -> &'static str {
        match self {
            Self::Plan => critx_protocol::Plan::FORMAT,
            Self::Run => critx_protocol::Run::FORMAT,
            Self::Decision => critx_protocol::Decision::FORMAT,
            Self::Verdict => critx_protocol::CriticVerdict::FORMAT,
        }
    }
}
impl CapabilityDescriptor {
    pub const FORMAT: &'static str = "critx-check-capability/1";
    fn validate(&self) -> Result<()> {
        header(&self.format, Self::FORMAT, &self.id, self.revision)?;
        checks::id(&self.registration)?;
        for binding in [
            &self.implementation,
            &self.parameter_schema,
            &self.environment,
            &self.result_schema,
        ] {
            binding.validate()?;
        }
        validate_bindings(&self.resources)?;
        validate_ids(self.profiles.iter().map(String::as_str), 64)?;
        if self.profiles.is_empty()
            || self.operations.is_empty()
            || self.classes.is_empty()
            || self.operations.len() > 4
            || self.classes.len() > 10
            || self.maximum_parallel == 0
            || self.maximum_parallel > 64
        {
            return Err(EngineError::Invalid("capability population/concurrency"));
        }
        if self.operations.iter().collect::<BTreeSet<_>>().len() != self.operations.len()
            || self
                .classes
                .iter()
                .map(|v| *v as u8)
                .collect::<BTreeSet<_>>()
                .len()
                != self.classes.len()
            || self
                .controls
                .iter()
                .map(|v| *v as u8)
                .collect::<BTreeSet<_>>()
                .len()
                != self.controls.len()
        {
            return Err(EngineError::Invalid("duplicate capability declaration"));
        }
        self.limits.validate()?;
        self.retry.validate(self.effect)?;
        if self.classes.contains(&ActivityClass::Physical) && self.effect != EffectClass::Physical {
            return Err(EngineError::Invalid("physical capability effect"));
        }
        Ok(())
    }
}
impl PolicyDefinition {
    pub const FORMAT: &'static str = "critx-execution-policy/2";
    fn validate(&self) -> Result<()> {
        header(&self.format, Self::FORMAT, &self.id, self.revision)?;
        checks::id(&self.mission)?;
        checks::id(&self.issuer)?;
        if self.permitted_descriptors.is_empty()
            || self.permitted_descriptors.len() > 256
            || self.profiles.is_empty()
            || self.profiles.len() > 64
            || self.required_native.len() > 64
            || self.maximum_parallel == 0
            || self.maximum_parallel > 64
        {
            return Err(EngineError::Invalid("engine policy bounds"));
        }
        self.limits.validate()?;
        validate_ids(
            self.required_gates.iter().map(|gate| gate.gate_id.as_str()),
            64,
        )?;
        for gate in &self.required_gates {
            gate.requirement.validate()?;
        }
        for (id, profile) in &self.profiles {
            checks::id(id)?;
            checks::id(&profile.runtime)?;
            checks::id(&profile.target)?;
            profile.limits.validate()?;
            if !profile.limits.within(&self.limits)
                || profile.maximum_parallel == 0
                || profile.maximum_parallel > self.maximum_parallel
                || profile.permitted_effects.is_empty()
                || profile.permitted_effects.len() > 4
            {
                return Err(EngineError::Invalid("registered profile bounds"));
            }
            if profile
                .permitted_effects
                .iter()
                .map(|effect| *effect as u8)
                .collect::<BTreeSet<_>>()
                .len()
                != profile.permitted_effects.len()
                || profile
                    .required_controls
                    .iter()
                    .map(|control| *control as u8)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != profile.required_controls.len()
            {
                return Err(EngineError::Invalid("duplicate profile effect/control"));
            }
            if profile.class != ExecutorClass::Physical
                && profile.permitted_effects.contains(&EffectClass::Physical)
            {
                return Err(EngineError::Invalid(
                    "physical profile requires facility adapter",
                ));
            }
            if profile.class == ExecutorClass::LocalSandbox
                && profile.permitted_effects.iter().any(|effect| {
                    !matches!(effect, EffectClass::Pure | EffectClass::OwnedWorkspace)
                })
            {
                return Err(EngineError::Invalid(
                    "sandbox cannot grant external/physical effects",
                ));
            }
        }
        for requirement in &self.required_native {
            if requirement.entry.format != requirement.kind.format() {
                return Err(EngineError::Binding);
            }
        }
        Ok(())
    }
}
impl Registry {
    /// Native installation/configuration admission, never a CERT operator-file loader.
    #[allow(clippy::too_many_arguments)]
    pub fn admit(
        policy_binding: ArtifactBinding,
        policy_bytes: &[u8],
        binding: ArtifactBinding,
        registry_bytes: &[u8],
        sources: &critx_wire::ArtifactSet<'_>,
        qualifications: Vec<Qualification>,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Self> {
        let policy: PolicyDefinition =
            decode(&policy_binding, policy_bytes, PolicyDefinition::FORMAT)?;
        policy.validate()?;
        let manifest: RegistryManifest =
            decode(&binding, registry_bytes, "critx-check-registry/1")?;
        header(
            &manifest.format,
            "critx-check-registry/1",
            &manifest.id,
            manifest.revision,
        )?;
        validate_bindings(&manifest.capabilities)?;
        if manifest.capabilities.is_empty()
            || manifest.capabilities.len() > 256
            || qualifications.len() > 1024
            || g.mission().id != policy.mission
        {
            return Err(EngineError::Invalid("registry population/mission"));
        }
        let scope = Scope {
            mission: policy.mission.clone(),
            resource: "execution:registry".into(),
            action: Action::Govern,
            destination: None,
            artifact: Some(Digest::from_bytes(&canonical_json_bytes(&(
                &policy_binding,
                &binding,
            ))?)),
        };
        let configuration = g.authorize(actor, &scope, now)?;
        let mut capabilities = BTreeMap::new();
        let mut descriptor_ids = BTreeSet::new();
        for reference in &manifest.capabilities {
            if !policy.permitted_descriptors.contains(&reference.digest) {
                return Err(EngineError::Denied);
            }
            let descriptor: CapabilityDescriptor = decode(
                reference,
                super::bound(sources, reference)?,
                CapabilityDescriptor::FORMAT,
            )?;
            descriptor.validate()?;
            if !descriptor_ids.insert(descriptor.id.clone()) {
                return Err(EngineError::Invalid("duplicate native capability ID"));
            }
            for reference in descriptor.resources.iter().chain([
                &descriptor.implementation,
                &descriptor.environment,
                &descriptor.result_schema,
            ]) {
                super::bound(sources, reference)?;
            }
            let parameter_bytes = super::bound(sources, &descriptor.parameter_schema)?;
            let parameters: ParameterSchema =
                serde_json::from_value(parse_bounded_json(parameter_bytes, checks::limits())?)?;
            parameters.validate()?;
            let mut admitted = BTreeMap::new();
            for profile in &descriptor.profiles {
                if !policy.profiles.contains_key(profile) {
                    return Err(EngineError::Unsupported);
                }
            }
            for observation in qualifications
                .iter()
                .filter(|observation| observation.capability == *reference)
            {
                let profile = policy
                    .profiles
                    .get(&observation.profile)
                    .ok_or(EngineError::Unsupported)?;
                observation.evidence.validate()?;
                super::bound(sources, &observation.evidence)?;
                if observation.implementation != descriptor.implementation
                    || observation.environment != descriptor.environment
                    || !descriptor.profiles.contains(&observation.profile)
                    || observation.runtime != profile.runtime
                    || observation.target != profile.target
                    || observation.class != profile.class
                    || observation.observed_at_ms > now
                    || observation.expires_at_ms <= now
                    || !descriptor.limits.within(&observation.limits)
                    || !observation.limits.within(&profile.limits)
                    || observation.maximum_parallel < descriptor.maximum_parallel
                    || observation.maximum_parallel > profile.maximum_parallel
                    || !profile.permitted_effects.contains(&descriptor.effect)
                    || !descriptor
                        .controls
                        .iter()
                        .chain(&profile.required_controls)
                        .all(|control| observation.controls.contains(control))
                {
                    return Err(EngineError::Invalid("native qualification binding/bounds"));
                }
                if admitted
                    .insert(observation.profile.clone(), observation.clone())
                    .is_some()
                {
                    return Err(EngineError::Invalid("duplicate native qualification"));
                }
            }
            if admitted.is_empty() {
                return Err(EngineError::Unsupported);
            }
            if capabilities
                .insert(
                    reference.id.clone(),
                    Arc::new(RegisteredCapability {
                        binding: reference.clone(),
                        descriptor,
                        parameters,
                        qualifications: admitted,
                    }),
                )
                .is_some()
            {
                return Err(EngineError::Invalid("duplicate capability registration"));
            }
        }
        if qualifications
            .iter()
            .any(|qualification| !manifest.capabilities.contains(&qualification.capability))
        {
            return Err(EngineError::Invalid(
                "qualification outside selected registry",
            ));
        }
        for registered in capabilities.values() {
            if let Some(reference) = &registered.descriptor.retry.reconciliation_capability {
                let reconciler = capabilities
                    .get(&reference.id)
                    .filter(|candidate| candidate.binding == *reference)
                    .ok_or(EngineError::Unsupported)?;
                if registered
                    .qualifications
                    .keys()
                    .any(|profile| !reconciler.qualifications.contains_key(profile))
                {
                    return Err(EngineError::Unsupported);
                }
            }
        }
        Ok(Self {
            binding,
            policy_binding,
            policy,
            capabilities,
            configuration,
            scope,
        })
    }
    pub fn binding(&self) -> &ArtifactBinding {
        &self.binding
    }
    pub fn policy_binding(&self) -> &ArtifactBinding {
        &self.policy_binding
    }
    pub fn policy(&self) -> &PolicyDefinition {
        &self.policy
    }
    pub fn recheck(&self, g: &Governance, now: u64) -> Result<()> {
        g.recheck(&self.configuration, &self.scope, now)?;
        Ok(())
    }
    /// Refresh native configuration permission only; no descriptor/profile changes.
    pub fn refresh(
        &mut self,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<()> {
        self.configuration = g.authorize(actor, &self.scope, now)?;
        Ok(())
    }
    pub fn capability(
        &self,
        reference: &ArtifactBinding,
        profile: &str,
        now: u64,
    ) -> Result<Arc<RegisteredCapability>> {
        let registered = self
            .capabilities
            .get(&reference.id)
            .filter(|registered| registered.binding == *reference)
            .ok_or(EngineError::Unsupported)?;
        let qualification = registered
            .qualifications
            .get(profile)
            .ok_or(EngineError::Unsupported)?;
        if now < qualification.observed_at_ms || now >= qualification.expires_at_ms {
            return Err(EngineError::Stale);
        }
        if let Some(reconciler) = &registered.descriptor.retry.reconciliation_capability {
            let qualification = self
                .capabilities
                .get(&reconciler.id)
                .filter(|candidate| candidate.binding == *reconciler)
                .and_then(|candidate| candidate.qualifications.get(profile))
                .ok_or(EngineError::Unsupported)?;
            if now < qualification.observed_at_ms || now >= qualification.expires_at_ms {
                return Err(EngineError::Stale);
            }
        }
        Ok(Arc::clone(registered))
    }
}
