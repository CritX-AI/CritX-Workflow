//! Authenticated declaration persistence. Pure B12 analysis never issues this handle.
pub mod coupling;
use crate::records::*;
use crate::{
    Error, Result,
    governance::{AuthenticatedPrincipal, Capability, Governance, HostTrust},
    store::{FileStore, PreparedCommit, Publication, StateStore, StoreKind, hex},
};
use critx_protocol::review::{self, Review};
use critx_wire::{Digest, Limits};
use std::collections::BTreeMap;

/// Explicit host admission attestation, not serializable proof or a pure evaluator token.
/// Its host constructor is used only after the selected B12 analysis/native policy.
#[derive(Debug)]
pub struct SemanticReviewAdmission {
    actor: AuthenticatedPrincipal,
    record: Digest,
    binding: DecisionBinding,
    context: BTreeMap<String, Digest>,
    evaluator: Digest,
    configuration: Digest,
    admitted: u64,
    expires: u64,
}
impl HostTrust {
    /// Separately attest a typed AI-evidence prerequisite for this exact stored
    /// gate after checking its policy. Merely recording a declaration never does so.
    pub fn attest_gate_evidence(
        &self,
        g: &Governance,
        source: &SemanticReviewAdmission,
        gate: &Gate,
        now: u64,
        expires: u64,
    ) -> Result<crate::governance::GateEvidence> {
        g.check_host(self, &source.actor, now)?;
        check_binding(g, &source.binding)?;
        if g.mission().gates.get(&gate.id) != Some(gate)
            || now < source.admitted
            || now >= source.expires
            || expires <= now
            || expires > source.expires
        {
            return Err(Error::Denied);
        }
        g.authorize(
            &source.actor,
            &Scope {
                mission: g.mission().id.clone(),
                resource: gate.id.clone(),
                action: Action::Review,
                destination: None,
                artifact: Some(gate.binding.artifact.clone()),
            },
            now,
        )?;
        Ok(crate::governance::GateEvidence {
            actor: source.actor.clone(),
            binding: gate.binding.clone(),
            source: source.record.clone(),
            evaluator: source.evaluator.clone(),
            configuration: source.configuration.clone(),
            admitted: now,
            expires,
        })
    }
    /// Host attests that it actually evaluated these exact bytes/context using this
    /// selected evaluator/configuration. This method does not run B12 or infer success.
    ///
    /// # Errors
    /// Refuses invalid records, untrusted or expired attestations, and mismatched bindings.
    #[allow(clippy::too_many_arguments)]
    pub fn attest_semantic_review(
        &self,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        policy: &impl ReviewContext,
        bytes: &[u8],
        binding: DecisionBinding,
        evaluator: Digest,
        configuration: Digest,
        now: u64,
        expires: u64,
    ) -> Result<SemanticReviewAdmission> {
        g.check_host(self, actor, now)?;
        if expires <= now {
            return Err(Error::Denied);
        }
        let review = review::decode(
            bytes,
            &Limits {
                json: limits(),
                ..Limits::default()
            },
        )?;
        let context = policy.check(&review, bytes, actor.principal(), &g.mission().id)?;
        check_binding(g, &binding)?;
        let record = Digest::from_bytes(bytes);
        if binding.artifact != record {
            return Err(Error::Invalid("review binding mismatch"));
        }
        Ok(SemanticReviewAdmission {
            actor: actor.clone(),
            record,
            binding,
            context,
            evaluator,
            configuration,
            admitted: now,
            expires,
        })
    }
}
/// Host policy for a structurally validated review and its original bytes.
pub trait ReviewContext {
    /// Return the evaluated context bindings for this principal and mission.
    ///
    /// # Errors
    /// Refuse a review that does not match the host evaluation, principal or mission.
    fn check(
        &self,
        review: &Review,
        bytes: &[u8],
        principal: &str,
        mission: &str,
    ) -> Result<BTreeMap<String, Digest>>;
}
fn check_binding(g: &Governance, b: &DecisionBinding) -> Result<()> {
    if b.action != Action::Review
        || b.mission_revision != g.mission().revision
        || b.policy_generation != g.mission().policy_generation
        || b.entity_generation != g.mission().entity_generation
    {
        return Err(Error::StaleAuthorization);
    }
    Ok(())
}
#[derive(Debug)]
pub struct ReviewStore {
    files: FileStore,
    id: String,
}
impl ReviewStore {
    pub fn open(root: impl AsRef<std::path::Path>, id_value: &str) -> Result<Self> {
        Ok(Self {
            files: FileStore::open(root, id_value, StoreKind::Review)?,
            id: id_value.into(),
        })
    }
    pub fn head(&self) -> Result<Option<Head>> {
        self.files.head()
    }
    pub fn read(&self, h: &Head) -> Result<ReviewState> {
        Ok(decode(&self.files.read(h)?)?)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn commit_decision(
        &mut self,
        request: &str,
        expected: Option<&Head>,
        bytes: &[u8],
        admission: &SemanticReviewAdmission,
        capability: &Capability,
        g: &Governance,
        now: u64,
    ) -> Result<Publication> {
        let prepared =
            self.prepare_decision(request, expected, bytes, admission, capability, g, now)?;
        self.files.commit(prepared.request(g, now))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_decision(
        &self,
        request: &str,
        expected: Option<&Head>,
        bytes: &[u8],
        admission: &SemanticReviewAdmission,
        capability: &Capability,
        g: &Governance,
        now: u64,
    ) -> Result<PreparedCommit> {
        id(request)?;
        check_binding(g, &admission.binding)?;
        if now < admission.admitted || now >= admission.expires {
            return Err(Error::Denied);
        }
        let scope = Scope {
            mission: g.mission().id.clone(),
            resource: self.id.clone(),
            action: Action::Review,
            destination: admission.binding.destination.clone(),
            artifact: Some(admission.binding.artifact.clone()),
        };
        g.recheck(capability, &scope, now)?;
        if capability.principal() != admission.actor.principal() {
            return Err(Error::Denied);
        }
        // Recheck the same host-authenticated actor, including credential revocation.
        g.authorize(&admission.actor, &scope, now)?;
        if Digest::from_bytes(bytes) != admission.record {
            return Err(Error::Invalid("semantic admission byte/context mismatch"));
        }
        let mut state = match expected {
            Some(h) => self.read(h)?,
            None => ReviewState {
                format: "critx-native-review-state/2".into(),
                id: self.id.clone(),
                revision: 0,
                parent: None,
                policy_generation: g.mission().policy_generation,
                entity_generation: g.mission().entity_generation,
                decisions: BTreeMap::new(),
            },
        };
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("review revision overflow"))?;
        state.parent = expected.map(|h| h.digest.clone());
        state.policy_generation = g.mission().policy_generation;
        state.entity_generation = g.mission().entity_generation;
        if state.decisions.contains_key(request) {
            return Err(Error::RequestConflict);
        }
        state.decisions.insert(
            request.into(),
            ReviewDecision {
                request: request.into(),
                actor: admission.actor.principal().into(),
                kind: review::FORMAT.into(),
                record: admission.record.clone(),
                binding: admission.binding.clone(),
                context: admission.context.clone(),
                evaluator: admission.evaluator.clone(),
                configuration: admission.configuration.clone(),
                admitted: admission.admitted,
                expires: admission.expires,
            },
        );
        self.files
            .put_immutable(&format!("records/{}.json", hex(&admission.record)), bytes)?;
        let bytes = encode(&state)?;
        self.files.put_immutable(
            &format!("snapshots/{}.json", hex(&Digest::from_bytes(&bytes))),
            &bytes,
        )?;
        Ok(PreparedCommit::new(
            StoreKind::Review,
            request,
            expected,
            bytes,
            capability.clone(),
        )
        .with_validity(admission.admitted, admission.expires))
    }
    pub fn reconcile(&self, request: &str, binding: &Digest) -> Result<crate::store::Readback> {
        self.files.reconcile(request, binding)
    }
}
