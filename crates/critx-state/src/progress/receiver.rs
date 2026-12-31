//! Files-only native progress receiver. Serialized receipts never grant authority.
use super::{custody, source};
use crate::{
    Error, Result,
    governance::{Capability, Governance},
    records::{self, Action, Head, Scope},
    store::{FileStore, PreparedCommit, Publication, StateStore, StoreKind},
};
use crate::{
    progress::{
        self, GateCheck, GateOutcome, GateReceipt, NonAuthority, NotRecorded, Observation,
        PacketBinding, ProducerAnchor, ReceiverState,
        producer::{
            self, CoveredComponent, InterfaceBinding, QualificationCheck,
            QualificationCheckDisposition, RepositoryBinding, TargetBinding,
        },
    },
    runtime::ArtifactBinding,
};
use critx_wire::{Digest, canonical_json_bytes};
use serde::Serialize;
pub use source::{Repositories, SourceRoot};
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const FRESH_NS: u64 = 5_000_000_000;
const RECORD_BYTES: u64 = 128 * 1024;
const CHAIN_BYTES: usize = 8 * 1024 * 1024;
const CHAIN_LINKS: usize = 256;

/// Native packet configuration, maintained independently of ingested artifacts.
/// Every transitive selected component needs an exact native target/feature contract.
#[derive(Debug, Clone, Serialize)]
pub struct ComponentRequirement {
    pub target: TargetBinding,
    /// Exact canonical identity of the complete selected component, including
    /// source/build, compatibility, original evidence and dependency edges.
    pub component: Digest,
    pub checks: BTreeSet<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct PacketRequirements {
    pub packet: String,
    pub revision: u64,
    pub interfaces: Vec<InterfaceBinding>,
    pub roots: BTreeSet<String>,
    pub components: BTreeMap<String, ComponentRequirement>,
    pub qualification_verifier: Digest,
    pub maximum_object_bytes: u64,
    pub maximum_total_bytes: u64,
    pub maximum_objects: usize,
}
impl PacketRequirements {
    pub fn binding(&self) -> Result<PacketBinding> {
        records::id(&self.packet)?;
        if self.revision == 0
            || self.interfaces.is_empty()
            || self.roots.is_empty()
            || self.components.is_empty()
            || self.components.len() > 256
            || self.components.values().any(|item| item.checks.is_empty())
            || self.maximum_object_bytes == 0
            || self.maximum_object_bytes > 1024 * 1024 * 1024
            || self.maximum_total_bytes < self.maximum_object_bytes
            || self.maximum_total_bytes > 4 * 1024 * 1024 * 1024
            || self.maximum_objects == 0
            || self.maximum_objects > 4096
        {
            return Err(Error::Invalid("native packet requirement bounds"));
        }
        Ok(PacketBinding {
            packet: self.packet.clone(),
            revision: self.revision,
            gate_configuration: Digest::from_bytes(&canonical_json_bytes(self)?),
        })
    }
}
/// Registered native interpretation of exact evidence/population bytes. This is a
/// trusted host seam, not a producer-supplied boolean or an automatic tool runner.
pub trait QualificationVerifier {
    fn binding(&self) -> &Digest;
    fn verify(
        &self,
        component: &CoveredComponent,
        check: &QualificationCheck,
        evidence: &[u8],
        population: &[u8],
    ) -> Result<bool>;
}
pub struct GateContext<'a> {
    pub requirements: &'a PacketRequirements,
    pub producer: &'a SourceRoot,
    pub repositories: &'a Repositories,
    pub qualification: &'a dyn QualificationVerifier,
    pub governance: &'a Governance,
    pub authorization: &'a Capability,
    pub now: u64,
}
impl std::fmt::Debug for GateContext<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GateContext")
            .field("packet", &self.requirements.packet)
            .field("qualification", self.qualification.binding())
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}
/// Non-deserializable explicit administrative resynchronization, bound to the
/// current native head. It never disguises an unverified historical chain.
#[derive(Debug)]
pub struct Resynchronization {
    expected: Head,
    target: ProducerAnchor,
    reason: Digest,
    authorization: Capability,
}
#[derive(Debug)]
pub struct PreparedGate {
    receipt: GateReceipt,
    mutation: PreparedCommit,
    observation: Observation,
    source_identity: (u64, u64),
    resynchronization: Option<Resynchronization>,
}
impl PreparedGate {
    pub fn receipt(&self) -> &GateReceipt {
        &self.receipt
    }
}
#[derive(Debug)]
pub struct NativeReadiness {
    head: Head,
    gate: Digest,
    packet: PacketBinding,
    producer: ProducerAnchor,
    observation: Observation,
    source_identity: (u64, u64),
}
/// Consumed packet readiness only. Actual execution/publication still requires
/// independently scoped native operation authority and a qualified adapter.
#[derive(Debug)]
pub struct StartEligibility {
    packet: PacketBinding,
    gate: Digest,
    producer: ProducerAnchor,
}
impl StartEligibility {
    pub fn packet(&self) -> &PacketBinding {
        &self.packet
    }
    pub fn receipt_digest(&self) -> &Digest {
        &self.gate
    }
    pub fn producer(&self) -> &ProducerAnchor {
        &self.producer
    }
}
#[derive(Debug)]
pub struct GatePublication {
    pub publication: Publication,
    pub receipt: GateReceipt,
    pub readiness: Option<NativeReadiness>,
}
#[derive(Debug)]
pub struct Receiver {
    store: FileStore,
    custody: custody::Custody,
    mission: String,
}
impl Receiver {
    pub fn open(
        root: impl AsRef<Path>,
        continuity: impl AsRef<Path>,
        store: &str,
        mission: &str,
    ) -> Result<Self> {
        // Refuse unsupported platforms before FileStore::open can create anything.
        let _ = stamp()?;
        records::id(mission)?;
        if root.as_ref() == continuity.as_ref()
            || continuity.as_ref().starts_with(root.as_ref())
            || root.as_ref().starts_with(continuity.as_ref())
        {
            return Err(Error::Invalid(
                "receiver and continuity roots must be independently selected",
            ));
        }
        let store = FileStore::open(root, store, StoreKind::Progress)?;
        let custody = custody::Custody::open(
            continuity.as_ref(),
            store.store_id(),
            mission,
            store.head()?.is_some(),
        )?;
        custody.head(&store)?;
        Ok(Self {
            store,
            custody,
            mission: mission.into(),
        })
    }
    fn scope(&self, action: Action) -> Scope {
        Scope {
            mission: self.mission.clone(),
            resource: self.store.store_id().into(),
            action,
            destination: None,
            artifact: None,
        }
    }
    fn authorize(
        &self,
        governance: &Governance,
        authorization: &Capability,
        now: u64,
    ) -> Result<()> {
        if governance.mission().id != self.mission {
            return Err(Error::Denied);
        }
        governance.recheck(authorization, &self.scope(Action::Review), now)
    }
    pub fn initialize(
        &mut self,
        request: &str,
        governance: &Governance,
        authorization: &Capability,
        now: u64,
    ) -> Result<Publication> {
        self.authorize(governance, authorization, now)?;
        if self.custody.head(&self.store)?.is_some() {
            return Err(Error::StaleHead);
        }
        let state = self.next_state(None, None, governance, now)?;
        let bytes = progress::encode_receiver_state(&state)
            .map_err(|_| Error::Invalid("receiver initialization"))?;
        let prepared = PreparedCommit::new(
            StoreKind::Progress,
            request,
            None,
            bytes,
            authorization.clone(),
        );
        self.custody
            .publish(&mut self.store, &prepared, governance, now)
    }
    pub fn state(
        &self,
        governance: &Governance,
        authorization: &Capability,
        now: u64,
    ) -> Result<(Head, ReceiverState)> {
        governance.recheck(authorization, &self.scope(Action::Read), now)?;
        self.current()
    }
    fn current(&self) -> Result<(Head, ReceiverState)> {
        let head = self.custody.head(&self.store)?.ok_or(Error::Unavailable)?;
        let state = progress::decode_receiver_state(&self.store.read(&head)?)
            .map_err(|_| Error::Invalid("receiver snapshot"))?;
        if state.store != self.store.store_id() || state.mission != self.mission {
            return Err(Error::Denied);
        }
        if let Some(binding) = &state.last_gate {
            let bytes = self.store.read_relative(
                &format!("gates/{}.json", &binding.digest.as_str()[7..]),
                1024 * 1024,
            )?;
            if !binding.matches(&bytes) {
                return Err(Error::Invalid("receiver receipt custody"));
            }
            progress::decode_gate_receipt(&bytes)
                .map_err(|_| Error::Invalid("receiver gate receipt"))?;
        }
        Ok((head, state))
    }
    pub fn resynchronization_scope(
        &self,
        target: &ProducerAnchor,
        reason: &Digest,
    ) -> Result<Scope> {
        let (head, _) = self.current()?;
        self.resync_scope(&head, target, reason)
    }
    pub fn resynchronization(
        &self,
        governance: &Governance,
        authorization: &Capability,
        now: u64,
        reason: Digest,
        target: ProducerAnchor,
    ) -> Result<Resynchronization> {
        let (head, _) = self.current()?;
        self.authorize_resync(governance, authorization, now, &head, &target, &reason)?;
        Ok(Resynchronization {
            expected: head,
            target,
            reason,
            authorization: authorization.clone(),
        })
    }
    fn resync_scope(&self, head: &Head, target: &ProducerAnchor, reason: &Digest) -> Result<Scope> {
        let binding = Digest::from_bytes(&canonical_json_bytes(&(head, target, reason))?);
        Ok(Scope {
            destination: Some("progress-resynchronization".into()),
            artifact: Some(binding),
            ..self.scope(Action::Govern)
        })
    }
    fn authorize_resync(
        &self,
        governance: &Governance,
        authorization: &Capability,
        now: u64,
        head: &Head,
        target: &ProducerAnchor,
        reason: &Digest,
    ) -> Result<()> {
        if !governance
            .mission()
            .owners(now)
            .any(|owner| owner.id == authorization.principal())
        {
            return Err(Error::Denied);
        }
        governance.recheck(
            authorization,
            &self.resync_scope(head, target, reason)?,
            now,
        )
    }
    pub fn inspect(&self, context: &GateContext<'_>, request: &str) -> Result<PreparedGate> {
        self.inspect_inner(context, request, None)
    }
    pub fn inspect_resynchronized(
        &self,
        context: &GateContext<'_>,
        request: &str,
        permission: Resynchronization,
    ) -> Result<PreparedGate> {
        self.inspect_inner(context, request, Some(permission))
    }
    fn inspect_inner(
        &self,
        context: &GateContext<'_>,
        request: &str,
        resync: Option<Resynchronization>,
    ) -> Result<PreparedGate> {
        records::id(request)?;
        self.authorize(context.governance, context.authorization, context.now)?;
        let packet = context.requirements.binding()?;
        let (head, prior) = self.current()?;
        if let Some(permission) = &resync {
            if permission.expected != head {
                return Err(Error::StaleHead);
            }
            self.authorize_resync(
                context.governance,
                &permission.authorization,
                context.now,
                &head,
                &permission.target,
                &permission.reason,
            )?;
            recheck_pointer(context.producer, &permission.target)?;
        }
        let observation = stamp()?;
        let mut receipt = GateReceipt {
            format: GateReceipt::FORMAT.into(),
            id: request.into(),
            revision: 1,
            packet,
            producer: None,
            offer: None,
            observation: Some(observation.clone()),
            checks: Vec::new(),
            outcome: GateOutcome::Blocked,
            continuity_gap_not_verified: prior.continuity_gap_not_verified || resync.is_some(),
            prior_anchor: prior.anchor.clone(),
            authority: NonAuthority::NotAuthorized,
            implementation_acceptance: NotRecorded::NotRecorded,
            domain_acceptance: NotRecorded::NotRecorded,
        };
        let evaluated = evaluate(context, prior.anchor.as_ref(), resync.is_some());
        let mut accepted_anchor = prior.anchor.clone();
        match evaluated {
            Ok((anchor, offer)) => {
                accepted_anchor = Some(anchor.clone());
                receipt.producer = Some(anchor);
                receipt.outcome = if offer.is_some() && resync.is_none() {
                    GateOutcome::Eligible
                } else {
                    GateOutcome::Waiting
                };
                receipt.offer = offer;
                receipt.checks.push(GateCheck {
                    id: "native-observation".into(),
                    passed: true,
                    detail: if receipt.offer.is_some() {
                        "exact bounded producer bytes and required native qualification checked"
                    } else {
                        "exact bounded producer bytes checked; no offer or component qualification"
                    }
                    .into(),
                });
                if receipt.offer.is_none() {
                    receipt.checks.push(GateCheck {
                        id: "finalized-offer".into(),
                        passed: false,
                        detail: "no current finalized offer; no older offer union".into(),
                    });
                }
            }
            Err(error) => receipt.checks.push(GateCheck {
                id: "native-observation".into(),
                passed: false,
                detail: error.to_string(),
            }),
        }
        if let Some(permission) = &resync {
            receipt.checks.push(GateCheck {
                id: "explicit-resynchronization".into(),
                passed: true,
                detail: format!(
                    "historical continuity NOT verified; native reason {}",
                    permission.reason
                ),
            });
        }
        if !fresh(&observation, &stamp()?) {
            receipt.outcome = GateOutcome::Blocked;
            accepted_anchor = prior.anchor.clone();
            receipt.checks.push(GateCheck {
                id: "native-freshness".into(),
                passed: false,
                detail: "native observation exceeded five seconds".into(),
            });
        }
        let receipt_bytes = progress::encode_gate_receipt(&receipt)
            .map_err(|_| Error::Invalid("gate receipt encoding"))?;
        let gate_binding = ArtifactBinding {
            id: request.into(),
            format: GateReceipt::FORMAT.into(),
            digest: Digest::from_bytes(&receipt_bytes),
            bytes: receipt_bytes.len() as u64,
        };
        self.store.put_immutable(
            &format!("gates/{}.json", &gate_binding.digest.as_str()[7..]),
            &receipt_bytes,
        )?;
        let mut next =
            self.next_state(Some(&head), Some(&prior), context.governance, context.now)?;
        next.anchor = accepted_anchor;
        next.last_gate = Some(gate_binding);
        next.continuity_gap_not_verified = receipt.continuity_gap_not_verified;
        let bytes = progress::encode_receiver_state(&next)
            .map_err(|_| Error::Invalid("receiver next state"))?;
        Ok(PreparedGate {
            receipt,
            mutation: PreparedCommit::new(
                StoreKind::Progress,
                request,
                Some(&head),
                bytes,
                context.authorization.clone(),
            ),
            observation,
            source_identity: context.producer.identity(),
            resynchronization: resync,
        })
    }
    fn next_state(
        &self,
        head: Option<&Head>,
        prior: Option<&ReceiverState>,
        governance: &Governance,
        now: u64,
    ) -> Result<ReceiverState> {
        Ok(ReceiverState {
            format: ReceiverState::FORMAT.into(),
            store: self.store.store_id().into(),
            mission: self.mission.clone(),
            revision: head.map_or(Ok(1), |h| {
                h.revision
                    .checked_add(1)
                    .ok_or(Error::Capacity("receiver revision"))
            })?,
            parent: head.map(|h| h.digest.clone()),
            owners: governance
                .mission()
                .owners(now)
                .map(|owner| owner.id.clone())
                .collect(),
            policy_generation: governance.mission().policy_generation,
            policy_binding: records::binding(governance.mission())?,
            anchor: prior.and_then(|p| p.anchor.clone()),
            last_gate: prior.and_then(|p| p.last_gate.clone()),
            continuity_gap_not_verified: prior.is_some_and(|p| p.continuity_gap_not_verified),
        })
    }
    pub fn publish(
        &mut self,
        prepared: PreparedGate,
        context: &GateContext<'_>,
    ) -> Result<GatePublication> {
        self.authorize(context.governance, context.authorization, context.now)?;
        if prepared.receipt.packet != context.requirements.binding()?
            || prepared.source_identity != context.producer.identity()
        {
            return Err(Error::Invalid("gate native context changed"));
        }
        if let Some(permission) = &prepared.resynchronization {
            self.authorize_resync(
                context.governance,
                &permission.authorization,
                context.now,
                &permission.expected,
                &permission.target,
                &permission.reason,
            )?;
        }
        if !fresh(&prepared.observation, &stamp()?) {
            return Err(Error::Invalid("native gate observation expired"));
        }
        if let Some(anchor) = &prepared.receipt.producer {
            recheck_pointer(context.producer, anchor)?;
        }
        let publication = self.custody.publish(
            &mut self.store,
            &prepared.mutation,
            context.governance,
            context.now,
        )?;
        let readiness = match &publication {
            Publication::Published(receipt)
                if prepared.receipt.outcome == GateOutcome::Eligible
                    && fresh(&prepared.observation, &stamp()?) =>
            {
                Some(NativeReadiness {
                    head: receipt.head.clone(),
                    gate: Digest::from_bytes(
                        &progress::encode_gate_receipt(&prepared.receipt)
                            .map_err(|_| Error::Invalid("gate receipt"))?,
                    ),
                    packet: prepared.receipt.packet.clone(),
                    producer: prepared
                        .receipt
                        .producer
                        .clone()
                        .ok_or(Error::Invalid("eligible producer anchor"))?,
                    observation: prepared.observation,
                    source_identity: prepared.source_identity,
                })
            }
            _ => None,
        };
        Ok(GatePublication {
            publication,
            receipt: prepared.receipt,
            readiness,
        })
    }
    pub fn consume(
        &self,
        readiness: NativeReadiness,
        context: &GateContext<'_>,
    ) -> Result<StartEligibility> {
        self.authorize(context.governance, context.authorization, context.now)?;
        if readiness.packet != context.requirements.binding()?
            || readiness.source_identity != context.producer.identity()
            || !fresh(&readiness.observation, &stamp()?)
            || self.custody.head(&self.store)?.as_ref() != Some(&readiness.head)
        {
            return Err(Error::Invalid("stale native packet readiness"));
        }
        // Recheck exact selected source/evidence bytes and native qualification
        // at consumption, not just the unchanged producer pointer. An attacker
        // cannot replace an artifact beneath an otherwise current offer.
        let (anchor, offer) = evaluate(context, Some(&readiness.producer), false)?;
        if anchor != readiness.producer || offer.is_none() {
            return Err(Error::Invalid("native packet closure no longer eligible"));
        }
        if !fresh(&readiness.observation, &stamp()?) {
            return Err(Error::Invalid("native packet readiness expired"));
        }
        Ok(StartEligibility {
            packet: readiness.packet,
            gate: readiness.gate,
            producer: readiness.producer,
        })
    }
}
fn recheck_pointer(root: &SourceRoot, anchor: &ProducerAnchor) -> Result<()> {
    let pointer = progress::decode_pointer(&root.read("current.json", RECORD_BYTES)?)
        .map_err(|_| Error::Invalid("current producer pointer"))?;
    if pointer.stream_id != anchor.stream_id
        || pointer.sequence != anchor.sequence
        || pointer.sha256.to_artifact_digest() != anchor.record_sha256
    {
        return Err(Error::Invalid("producer observation superseded"));
    }
    pointer
        .verify_progress(&root.read(&pointer.record, RECORD_BYTES)?)
        .map_err(|_| Error::Invalid("current producer record"))?;
    Ok(())
}
fn evaluate(
    context: &GateContext<'_>,
    prior: Option<&ProducerAnchor>,
    resync: bool,
) -> Result<(ProducerAnchor, Option<producer::FinalizedBuild>)> {
    let pointer_bytes = context.producer.read("current.json", RECORD_BYTES)?;
    let pointer = progress::decode_pointer(&pointer_bytes)
        .map_err(|_| Error::Invalid("producer pointer decoding"))?;
    let bytes = context.producer.read(&pointer.record, RECORD_BYTES)?;
    let record = pointer
        .verify_progress(&bytes)
        .map_err(|_| Error::Invalid("producer record raw binding/schema"))?;
    let anchor = ProducerAnchor {
        stream_id: pointer.stream_id.clone(),
        sequence: pointer.sequence,
        record_sha256: pointer.sha256.to_artifact_digest(),
    };
    if let Some(prior) = prior
        && (prior.stream_id != anchor.stream_id
            || anchor.sequence < prior.sequence
            || (anchor.sequence == prior.sequence && anchor != *prior))
    {
        return Err(Error::Invalid(
            "producer stream restart, rollback or same-sequence equivocation",
        ));
    }
    if !resync {
        let mut sequence = record.sequence;
        let mut predecessor = record.predecessor.clone();
        let mut raw_digest = anchor.record_sha256.clone();
        let mut total = bytes.len();
        let mut links = 1;
        loop {
            if prior.is_some_and(|p| p.sequence == sequence) {
                if prior.is_none_or(|p| p.record_sha256 != raw_digest) {
                    return Err(Error::Invalid("accepted predecessor digest differs"));
                }
                break;
            }
            if sequence == 1 {
                if prior.is_some() {
                    return Err(Error::Invalid("accepted predecessor absent"));
                }
                break;
            }
            if links >= CHAIN_LINKS {
                return Err(Error::Capacity(
                    "bounded predecessor walk; explicit resynchronization required",
                ));
            }
            let expected = predecessor
                .as_ref()
                .ok_or(Error::Invalid("missing predecessor"))?;
            let body = context
                .producer
                .read(&format!("records/{expected}.json"), RECORD_BYTES)?;
            total = total
                .checked_add(body.len())
                .ok_or(Error::Capacity("predecessor bytes"))?;
            if total > CHAIN_BYTES {
                return Err(Error::Capacity("predecessor byte budget"));
            }
            raw_digest = Digest::from_bytes(&body);
            if raw_digest != expected.to_artifact_digest() {
                return Err(Error::Invalid("predecessor raw digest"));
            }
            let previous = progress::decode_progress(&body)
                .map_err(|_| Error::Invalid("predecessor shape"))?;
            if previous.stream_id != anchor.stream_id
                || previous.sequence.checked_add(1) != Some(sequence)
            {
                return Err(Error::Invalid("predecessor stream/sequence continuity"));
            }
            sequence = previous.sequence;
            predecessor = previous.predecessor;
            links += 1;
        }
    }
    // No finalized offer is an observed wait, never an invitation to combine old offers.
    let Some(offer) = record.finalized_build else {
        recheck_pointer(context.producer, &anchor)?;
        return Ok((anchor, None));
    };
    if record.interfaces.frozen_bindings != context.requirements.interfaces
        || offer.interface_bindings != context.requirements.interfaces
    {
        return Err(Error::Invalid(
            "consumer's exact frozen interface contract differs",
        ));
    }
    if context.qualification.binding() != &context.requirements.qualification_verifier {
        return Err(Error::Invalid("native qualifier registration differs"));
    }
    let all: BTreeMap<_, _> = offer
        .covered_components
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let mut selected = BTreeSet::new();
    let mut pending: Vec<_> = context
        .requirements
        .roots
        .iter()
        .map(String::as_str)
        .collect();
    while let Some(id) = pending.pop() {
        if !selected.insert(id) {
            continue;
        }
        let component = all.get(id).ok_or(Error::Invalid(
            "required component absent from current offer",
        ))?;
        pending.extend(component.depends_on.iter().map(String::as_str));
    }
    if selected.len() != context.requirements.components.len()
        || selected
            .iter()
            .any(|id| !context.requirements.components.contains_key(*id))
    {
        return Err(Error::Invalid(
            "native requirements must cover exact current transitive closure",
        ));
    }
    let mut references: BTreeMap<(String, String), (RepositoryBinding, bool)> = BTreeMap::new();
    add_reference(&mut references, &offer.source_binding, false)?;
    add_reference(&mut references, &offer.artifact_inventory, false)?;
    for binding in &offer.interface_bindings {
        add_reference(&mut references, &binding.source, false)?;
    }
    for id in &selected {
        let component = all[id];
        let required = &context.requirements.components[*id];
        if Digest::from_bytes(&canonical_json_bytes(component)?) != required.component
            || component.target != required.target
            || component
                .unavailable_targets
                .contains(&required.target.target)
        {
            return Err(Error::Invalid(
                "component target/toolchain/features unavailable or unequal",
            ));
        }
        add_reference(&mut references, &component.source, false)?;
        add_reference(&mut references, &component.compatibility, false)?;
        for binding in &component.bindings {
            add_reference(&mut references, &binding.source, false)?;
        }
        for reference in component
            .artifacts
            .iter()
            .chain(&component.original_qualification)
        {
            add_reference(&mut references, reference, false)?;
        }
        for id in &required.checks {
            let check = component
                .checks
                .iter()
                .find(|check| &check.id == id)
                .ok_or(Error::Invalid("required qualification check absent"))?;
            if check.disposition != QualificationCheckDisposition::Passed {
                return Err(Error::Invalid("required producer qualification not passed"));
            }
            add_reference(&mut references, &check.evidence, true)?;
            add_reference(&mut references, &check.population, true)?;
        }
    }
    if references.len() > context.requirements.maximum_objects {
        return Err(Error::Capacity("required source population"));
    }
    let mut total = 0u64;
    let mut held = BTreeMap::new();
    for (key, (reference, retain)) in references {
        total = total
            .checked_add(reference.bytes)
            .ok_or(Error::Capacity("required source bytes"))?;
        if reference.bytes > context.requirements.maximum_object_bytes
            || total > context.requirements.maximum_total_bytes
        {
            return Err(Error::Capacity("required source byte budget"));
        }
        if let Some(bytes) = context.repositories.verify(&reference, retain)? {
            held.insert(key, bytes);
        }
    }
    for id in selected {
        let component = all[id];
        for id in &context.requirements.components[id].checks {
            let check = component
                .checks
                .iter()
                .find(|check| &check.id == id)
                .ok_or(Error::Invalid("required check"))?;
            let evidence = held
                .get(&(
                    check.evidence.repository.clone(),
                    check.evidence.path.clone(),
                ))
                .ok_or(Error::Unavailable)?;
            let population = held
                .get(&(
                    check.population.repository.clone(),
                    check.population.path.clone(),
                ))
                .ok_or(Error::Unavailable)?;
            if !context
                .qualification
                .verify(component, check, evidence, population)?
            {
                return Err(Error::Invalid(
                    "independent native qualification not satisfied",
                ));
            }
        }
    }
    recheck_pointer(context.producer, &anchor)?;
    Ok((anchor, Some(offer)))
}
fn add_reference(
    all: &mut BTreeMap<(String, String), (RepositoryBinding, bool)>,
    reference: &RepositoryBinding,
    retain: bool,
) -> Result<()> {
    let key = (reference.repository.clone(), reference.path.clone());
    if let Some((existing, held)) = all.get_mut(&key) {
        if existing != reference {
            return Err(Error::Invalid(
                "same source locator has conflicting byte identity",
            ));
        }
        *held |= retain;
    } else {
        all.insert(key, (reference.clone(), retain));
    }
    Ok(())
}
fn stamp() -> Result<Observation> {
    #[cfg(target_os = "linux")]
    {
        static IDENTITY: OnceLock<(String, String, u32)> = OnceLock::new();
        let identity = if let Some(identity) = IDENTITY.get() {
            identity
        } else {
            use std::io::Read;
            let mut boot = String::new();
            std::fs::File::open("/proc/sys/kernel/random/boot_id")?
                .take(128)
                .read_to_string(&mut boot)?;
            let mut stat = String::new();
            std::fs::File::open("/proc/self/stat")?
                .take(8192)
                .read_to_string(&mut stat)?;
            let start = stat
                .rsplit_once(')')
                .and_then(|(_, tail)| tail.split_whitespace().nth(19))
                .ok_or(Error::Invalid("native process generation"))?;
            let _ = IDENTITY.set((
                boot.trim().into(),
                format!("pid-{}-start-{start}", std::process::id()),
                std::process::id(),
            ));
            IDENTITY.get().ok_or(Error::Unavailable)?
        };
        if identity.2 != std::process::id() {
            return Err(Error::Invalid(
                "native process generation changed after fork",
            ));
        }
        let resumes = resume_generation()?;
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        let monotonic_ns = u64::try_from(now.tv_sec)
            .ok()
            .and_then(|seconds| seconds.checked_mul(1_000_000_000))
            .and_then(|ns| {
                u64::try_from(now.tv_nsec)
                    .ok()
                    .and_then(|fraction| ns.checked_add(fraction))
            })
            .ok_or(Error::Invalid("native monotonic clock"))?;
        if resume_generation()? != resumes {
            return Err(Error::Invalid("native resume during clock observation"));
        }
        Ok(Observation {
            boot_id: identity.0.clone(),
            process_generation: format!("{}-resume-{resumes}", identity.1),
            monotonic_ns,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(Error::Invalid(
            "native progress receiver requires Linux custody and BOOTTIME",
        ))
    }
}
#[cfg(target_os = "linux")]
fn resume_generation() -> Result<u64> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    let mut file = std::fs::File::open("/sys/power/suspend_stats/success")?;
    let count = file.read(&mut bytes)?;
    if count == bytes.len() {
        return Err(Error::Invalid("native resume counter bound"));
    }
    std::str::from_utf8(&bytes[..count])
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .ok_or(Error::Invalid("native resume counter unavailable"))
}
fn fresh(observation: &Observation, now: &Observation) -> bool {
    observation.boot_id == now.boot_id
        && observation.process_generation == now.process_generation
        && now
            .monotonic_ns
            .checked_sub(observation.monotonic_ns)
            .is_some_and(|age| age <= FRESH_NS)
}

#[cfg(test)]
mod tests {
    use super::{FRESH_NS, Observation, fresh};
    #[test]
    fn readiness_expires_on_time_uncertainty_boot_process_or_resume_change() {
        let original = Observation {
            boot_id: "boot-a".into(),
            process_generation: "pid-1-start-1-resume-0".into(),
            monotonic_ns: 100,
        };
        let mut current = original.clone();
        current.monotonic_ns += FRESH_NS;
        assert!(fresh(&original, &current));
        current.monotonic_ns += 1;
        assert!(!fresh(&original, &current));
        current.monotonic_ns = 99;
        assert!(!fresh(&original, &current));
        current = original.clone();
        current.boot_id = "boot-b".into();
        assert!(!fresh(&original, &current));
        for generation in [
            "pid-2-start-1-resume-0",
            "pid-1-start-2-resume-0",
            "pid-1-start-1-resume-1",
        ] {
            current = original.clone();
            current.process_generation = generation.into();
            assert!(!fresh(&original, &current));
        }
    }
}
