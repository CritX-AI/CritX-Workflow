//! Native host inputs, never deserialized from agent configuration.
use super::records::*;
use critx_state::governance::{AuthenticatedPrincipal, Capability, Governance};
use critx_state::records::{Action, Scope};
use critx_wire::{Digest, canonical_json_bytes};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelRegistration {
    pub provider: String,
    pub model: String,
    pub adapter: String,
    pub tokenizer: String,
    pub budget_policy: String,
    pub allowed_revisions: BTreeSet<String>,
    pub reasoning: BTreeSet<String>,
    pub max_temperature: f64,
    pub max_output_tokens: u64,
    pub max_context_tokens: u64,
    pub capabilities: BTreeSet<String>,
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct RuntimeRegistration {
    pub environment: String,
    pub tools: BTreeSet<String>,
    pub memory_tools: BTreeSet<String>,
    pub capabilities: BTreeSet<String>,
    pub read_scopes: BTreeSet<String>,
    pub write_scopes: BTreeSet<String>,
    pub memory_bindings: BTreeMap<String, BTreeSet<RawRef>>,
    pub retention: BTreeSet<String>,
    pub export_policies: BTreeSet<String>,
    pub sensitivities: BTreeSet<String>,
    pub separate_sessions: bool,
    pub memory_off: bool,
    pub resources: Resources,
}
/// Obligations are independent of all editable role/profile registries.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProtectedObligation {
    pub id: String,
    pub role: String,
    pub class: String,
    pub allowed_definitions: BTreeSet<Digest>,
    pub required_capabilities: BTreeSet<String>,
    pub allowed_models: BTreeSet<String>,
    pub memory_off: bool,
    pub separate_session: bool,
    pub independent_review: bool,
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct RegisteredDefinition {
    reference: RawRef,
    definition: RoleDefinition,
}
impl RegisteredDefinition {
    pub fn reference(&self) -> &RawRef {
        &self.reference
    }
    pub fn definition(&self) -> &RoleDefinition {
        &self.definition
    }
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct NativePolicy {
    pub bindings: Vec<RawRef>,
    pub models: BTreeMap<String, ModelRegistration>,
    pub runtimes: BTreeMap<String, RuntimeRegistration>,
    pub definitions: BTreeMap<Digest, RegisteredDefinition>,
    pub required_roles: BTreeSet<String>,
    pub obligations: Vec<ProtectedObligation>,
    pub resources: Resources,
}
impl NativePolicy {
    /// The caller supplies already selected raw role bytes, not filesystem discovery.
    pub fn register_definition(&mut self, reference: &RawRef, bytes: &[u8]) -> Result<()> {
        reference.validate()?;
        if reference.bytes != bytes.len() as u64 || reference.sha256 != Digest::from_bytes(bytes) {
            return Err(AgentError::Invalid("role raw binding"));
        }
        let def = RoleDefinition::parse(bytes)?;
        if self.definitions.len() >= MAX_ENTRIES
            && !self.definitions.contains_key(&reference.sha256)
        {
            return Err(AgentError::Invalid("definition bound"));
        }
        self.definitions.insert(
            reference.sha256.clone(),
            RegisteredDefinition {
                reference: reference.clone(),
                definition: def,
            },
        );
        Ok(())
    }
}
#[derive(Debug)]
pub struct AdmittedPolicy {
    pub(super) mission: String,
    pub(super) policy: NativePolicy,
    capability: Capability,
    scope: Scope,
    digest: Digest,
}
impl AdmittedPolicy {
    /// Explicit native policy admission. The host must verify each policy source and
    /// registration before this call. This does not infer trust from JSON labels.
    pub fn admit(
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        mission: &str,
        policy: NativePolicy,
        now: u64,
    ) -> Result<Self> {
        if policy.bindings.is_empty()
            || policy.bindings.len() > 16
            || policy.models.len() > MAX_ENTRIES
            || policy.runtimes.len() > MAX_ENTRIES
            || policy.required_roles.len() > MAX_ENTRIES
            || policy.obligations.len() > MAX_ENTRIES
            || !policy.resources.within(&policy.resources)
        {
            return Err(AgentError::Policy("policy bounds/bindings"));
        }
        for b in &policy.bindings {
            b.validate()?;
        }
        if policy.definitions.len() > MAX_ENTRIES {
            return Err(AgentError::Policy("definition registry bound"));
        }
        for (digest, definition) in &policy.definitions {
            if digest != &definition.reference.sha256 {
                return Err(AgentError::Policy("definition registry key"));
            }
        }
        for (id, m) in &policy.models {
            critx_wire::validate_identifier(id, "registered model")?;
            if m.allowed_revisions.is_empty()
                || m.allowed_revisions.len() > MAX_ENTRIES
                || m.reasoning.is_empty()
                || m.reasoning.len() > MAX_ENTRIES
                || m.capabilities.len() > MAX_ENTRIES
                || !m.max_temperature.is_finite()
                || !(0.0..=2.0).contains(&m.max_temperature)
                || m.max_output_tokens == 0
                || m.max_context_tokens == 0
            {
                return Err(AgentError::Policy("model registration bounds"));
            }
        }
        for host in policy.runtimes.values() {
            if !host.resources.within(&host.resources)
                || host.memory_bindings.len() > MAX_ENTRIES
                || host.memory_bindings.values().any(|s| s.len() > MAX_ENTRIES)
                || [
                    host.tools.len(),
                    host.memory_tools.len(),
                    host.capabilities.len(),
                    host.read_scopes.len(),
                    host.write_scopes.len(),
                    host.retention.len(),
                    host.export_policies.len(),
                    host.sensitivities.len(),
                ]
                .into_iter()
                .any(|n| n > MAX_ENTRIES)
            {
                return Err(AgentError::Policy("runtime registration bounds"));
            }
        }
        let mut obligation_ids = BTreeSet::new();
        for o in &policy.obligations {
            critx_wire::validate_identifier(&o.id, "obligation")?;
            critx_wire::validate_identifier(&o.role, "protected role")?;
            if !obligation_ids.insert(&o.id)
                || o.allowed_definitions.is_empty()
                || o.allowed_models.is_empty()
                || o.allowed_definitions.len() > MAX_ENTRIES
                || o.allowed_models.len() > MAX_ENTRIES
                || o.required_capabilities.len() > MAX_ENTRIES
            {
                return Err(AgentError::Policy("protected obligation binding"));
            }
        }
        let policy_bytes = canonical_json_bytes(&(mission, &policy))?;
        if policy_bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(AgentError::Policy("native policy byte bound"));
        }
        let digest = Digest::from_bytes(&policy_bytes);
        let scope = Scope {
            mission: mission.into(),
            resource: "agents:policy".into(),
            action: Action::Govern,
            destination: None,
            artifact: Some(digest.clone()),
        };
        let capability = g.authorize(actor, &scope, now).map_err(auth)?;
        Ok(Self {
            mission: mission.into(),
            policy,
            capability,
            scope,
            digest,
        })
    }
    pub fn recheck(&self, g: &Governance, now: u64) -> Result<()> {
        g.recheck(&self.capability, &self.scope, now).map_err(auth)
    }
    pub fn bindings(&self) -> &[RawRef] {
        &self.policy.bindings
    }
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
    pub(super) fn validate_role(&self, id: &str, r: &ResolvedRole) -> Result<()> {
        if r.definition.id != id {
            return Err(AgentError::Policy("role definition ID substitution"));
        }
        let m = &r.model;
        let registration = self
            .policy
            .models
            .get(&r.assignment.model_ref)
            .ok_or_else(|| AgentError::Unknown(r.assignment.model_ref.clone()))?;
        if r.context.resources.context_tokens > registration.max_context_tokens
            || !subset(
                &r.definition.required_capabilities,
                &registration.capabilities,
            )
        {
            return Err(AgentError::Policy("model context/capability bounds"));
        }
        if m.provider != registration.provider
            || m.model != registration.model
            || m.adapter != registration.adapter
            || m.tokenizer != registration.tokenizer
            || m.budget_policy != registration.budget_policy
            || !registration
                .allowed_revisions
                .contains(&m.requested_revision)
        {
            return Err(AgentError::Policy(
                "unregistered provider/model/adapter/revision",
            ));
        }
        m.inference.validate()?;
        r.assignment.inference.validate()?;
        for inf in [&m.inference, &r.assignment.inference] {
            if !registration.max_temperature.is_finite()
                || inf.temperature > registration.max_temperature
                || inf.max_output_tokens > registration.max_output_tokens
                || !registration.reasoning.contains(&inf.reasoning)
                || inf.max_output_tokens > r.context.resources.output_tokens
            {
                return Err(AgentError::Policy("model inference bounds"));
            }
        }
        ids(&m.fallback_models)?;
        for fallback in &m.fallback_models {
            if !self.policy.models.contains_key(fallback) {
                return Err(AgentError::Policy("unregistered fallback"));
            }
        }
        let c = &r.context;
        let host = self
            .policy
            .runtimes
            .get(&c.runtime)
            .ok_or_else(|| AgentError::Unknown(c.runtime.clone()))?;
        for values in [&c.tools, &c.capabilities, &c.read_scopes, &c.write_scopes] {
            ids(values)?;
        }
        if c.environment != host.environment
            || !subset(&c.tools, &host.tools)
            || !subset(&c.capabilities, &host.capabilities)
            || !subset(&c.read_scopes, &host.read_scopes)
            || !subset(&c.write_scopes, &host.write_scopes)
            || !host.retention.contains(&c.retention)
            || !host.export_policies.contains(&c.export_policy)
            || !host.sensitivities.contains(&c.sensitivity)
            || !c.resources.within(&host.resources)
            || !c.resources.within(&self.policy.resources)
        {
            return Err(AgentError::Policy(
                "context registration/scope/resource bounds",
            ));
        }
        if !r
            .definition
            .required_capabilities
            .iter()
            .all(|cap| c.capabilities.contains(cap))
        {
            return Err(AgentError::Policy("role capabilities missing"));
        }
        if (c.isolation == Isolation::SeparateSession
            || r.definition.isolation == Isolation::SeparateSession)
            && (!host.separate_sessions || c.isolation != Isolation::SeparateSession)
        {
            return Err(AgentError::Isolation("separate session required"));
        }
        if r.definition.memory_off && c.memory != Memory::None {
            return Err(AgentError::Isolation("role memory-off required"));
        }
        match &c.memory {
            Memory::None => {
                if !host.memory_off || c.tools.iter().any(|t| host.memory_tools.contains(t)) {
                    return Err(AgentError::Isolation("memory-off enforcement unsupported"));
                }
            }
            Memory::Attached { attachments } => {
                if attachments.is_empty() || attachments.len() > MAX_ENTRIES {
                    return Err(AgentError::Invalid("memory attachment bounds"));
                }
                let mut seen = BTreeSet::new();
                for a in attachments {
                    a.snapshot.validate()?;
                    let key = format!(
                        "{}:{}",
                        a.binding,
                        match a.access {
                            Access::Read => "read",
                            Access::ReadWrite => "read_write",
                        }
                    );
                    if !seen.insert(&a.binding)
                        || !host
                            .memory_bindings
                            .get(&key)
                            .is_some_and(|s| s.contains(&a.snapshot))
                    {
                        return Err(AgentError::Policy("memory snapshot/access not admitted"));
                    }
                }
            }
        }
        for o in self.policy.obligations.iter().filter(|o| o.role == id) {
            if r.definition.class != o.class
                || !o.allowed_definitions.contains(&r.definition_ref.sha256)
                || !o.allowed_models.contains(&r.assignment.model_ref)
                || m.fallback_models
                    .iter()
                    .any(|f| !o.allowed_models.contains(f))
                || !o
                    .required_capabilities
                    .iter()
                    .all(|cap| c.capabilities.contains(cap))
                || !o
                    .required_capabilities
                    .is_subset(&registration.capabilities)
            {
                return Err(AgentError::Policy("protected role binding"));
            }
            if o.memory_off && c.memory != Memory::None {
                return Err(AgentError::Isolation("protected memory-off"));
            }
            if o.separate_session && c.isolation != Isolation::SeparateSession {
                return Err(AgentError::Isolation("protected separate session"));
            }
        }
        Ok(())
    }
}
fn subset(values: &[String], allowed: &BTreeSet<String>) -> bool {
    values.iter().all(|s| allowed.contains(s))
}
pub(super) fn auth(e: critx_state::Error) -> AgentError {
    AgentError::Authorization(e.to_string())
}

/// Actual per-dispatch host observation; no Deserialize/Serialize or default.
/// The host attests these channels after creating the new isolated session.
#[derive(Debug)]
pub struct IsolationEvidence {
    pub session_id: String,
    pub parent_session_id: String,
    pub runtime: String,
    pub snapshot: Digest,
    pub review_packet: RawRef,
    pub observation: RawRef,
    pub separate_fresh_session: bool,
    pub automatic_recall_disabled: bool,
    pub knowledge_retrieval_disabled: bool,
    pub parent_snippets_absent: bool,
    pub hidden_summaries_absent: bool,
    pub memory_tools_disabled: bool,
    pub writeback_disabled: bool,
    pub evidence_capture: Capture,
    pub capture_feedback_disabled: bool,
    pub independent_review: bool,
    pub observed_at: u64,
    pub provider_reported_identity: Option<String>,
    pub provider_reported_revision: Option<String>,
}
impl IsolationEvidence {
    pub(super) fn validate(
        &self,
        role: &ResolvedRole,
        snapshot: &Digest,
        policy: &AdmittedPolicy,
        now: u64,
    ) -> Result<()> {
        critx_wire::validate_identifier(&self.session_id, "session")?;
        critx_wire::validate_identifier(&self.parent_session_id, "parent session")?;
        self.review_packet.validate()?;
        self.observation.validate()?;
        for identity in [
            &self.provider_reported_identity,
            &self.provider_reported_revision,
        ]
        .into_iter()
        .flatten()
        {
            critx_wire::validate_reference(identity, "provider observation")?;
        }
        if self.snapshot != *snapshot
            || self.runtime != role.context.runtime
            || self.observed_at != now
            || self.evidence_capture != role.context.evidence_capture
        {
            return Err(AgentError::Isolation(
                "stale or mismatched host observation",
            ));
        }
        let mut separate = role.context.isolation == Isolation::SeparateSession;
        let mut independent = false;
        for obligation in policy
            .policy
            .obligations
            .iter()
            .filter(|o| o.role == role.definition.id)
        {
            separate |= obligation.separate_session;
            independent |= obligation.independent_review;
        }
        if separate && (!self.separate_fresh_session || self.session_id == self.parent_session_id) {
            return Err(AgentError::Isolation(
                "actual fresh separate session absent",
            ));
        }
        if role.context.memory == Memory::None
            && !(self.automatic_recall_disabled
                && self.knowledge_retrieval_disabled
                && self.parent_snippets_absent
                && self.hidden_summaries_absent
                && self.memory_tools_disabled
                && self.writeback_disabled
                && self.capture_feedback_disabled)
        {
            return Err(AgentError::Isolation("actual memory channels not disabled"));
        }
        if independent && !self.independent_review {
            return Err(AgentError::Isolation("host independence evidence absent"));
        }
        Ok(())
    }
}
