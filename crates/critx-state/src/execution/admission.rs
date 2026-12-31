//! Native selection for a round, distinct from its portable lifecycle plan.
use super::RoundInputs;
use crate::{
    Error, Result,
    governance::Capability,
    ledger::{self, ActivityRecord, OperationRecord},
    lifecycle::ValidatedRecord,
    runtime::*,
};
use critx_protocol::{Outcome, Plan, Record, Role, Run, ViewId};
use critx_wire::{Bytes, Digest};
use critx_wire::{Key, Limits, RecordRef};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One catalog-selected stage. Record identities do not designate an executable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Stage {
    pub activity: String,
    pub effect: String,
    pub cell_id: String,
    pub stage_id: String,
    pub run_id: String,
    pub target: String,
    pub operation: Operation,
    pub class: ActivityClass,
    pub role: Role,
    pub dispatch_basis: Option<RecordRef>,
    pub selection: critx_protocol::Selection,
    pub definition: Bytes,
    pub capability: ArtifactBinding,
    pub dependencies: Vec<String>,
    pub effect_class: EffectClass,
    pub limits: ExecutionLimits,
    pub retry: RetryPolicy,
    pub capability_parallel: u16,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Dispatch {
    pub attempt: String,
    pub request: String,
    pub operation_id: String,
    pub ledger: String,
    pub provider: ProviderIdentity,
    pub registry: ArtifactBinding,
    pub authority: AuthorityRequirements,
    pub semantic_preferences: Digest,
    pub executor: String,
    pub profile: String,
    pub maximum_parallel: u16,
    pub limits: ExecutionLimits,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub stages: Vec<Stage>,
}
// Serde's derived struct reader also accepts positional arrays. Admit maps only.
macro_rules! object_codec {
    ($ty:ty) => {
        impl Serialize for $ty {
            fn serialize<S: serde::Serializer>(
                &self,
                s: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                Self::serialize(self, s)
            }
        }
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(
                d: D,
            ) -> std::result::Result<Self, D::Error> {
                struct Object;
                impl<'de> serde::de::Visitor<'de> for Object {
                    type Value = $ty;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a named dispatch object")
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        map: A,
                    ) -> std::result::Result<$ty, A::Error> {
                        <$ty>::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                d.deserialize_map(Object)
            }
        }
    };
}
object_codec!(Stage);
object_codec!(Dispatch);
#[derive(Debug)]
pub struct Admission {
    plan: ValidatedRecord,
    spec: Dispatch,
    binding: ArtifactBinding,
    intent: Digest,
    journal: Vec<u8>,
    object_bindings: Vec<ArtifactBinding>,
    originals: RoundInputs,
    inputs: Vec<ArtifactBinding>,
}
impl Admission {
    pub fn read(
        key: &Key,
        originals: RoundInputs,
        limits: &Limits,
        spec: Dispatch,
    ) -> Result<Self> {
        if spec.stages.is_empty() || spec.stages.len() > MAX_CHECKS {
            return Err(Error::Capacity("stage population"));
        }
        let views = &originals.views(limits)?;
        let view = ViewId::Baseline(key.clone());
        let plan = ValidatedRecord::read(Plan::FORMAT, view.clone(), key, views, limits)?;
        let Record::Plan(p) = plan.record() else {
            return Err(Error::Invalid("expected a validated plan"));
        };
        let mut inputs = BTreeMap::new();
        let baseline = views.sets.get(&view).ok_or(Error::Unavailable)?;

        for id in [
            &spec.attempt,
            &spec.request,
            &spec.operation_id,
            &spec.ledger,
            &spec.authority.principal,
            &spec.authority.issuer,
            &spec.profile,
            &spec.executor,
        ] {
            crate::runtime::id(id)?;
        }
        spec.provider.validate()?;
        spec.limits.validate()?;
        spec.registry.validate()?;
        spec.authority.policy.validate()?;
        if !(1..=64).contains(&spec.maximum_parallel)
            || spec.created_at_ms >= spec.expires_at_ms
            || spec.stages.is_empty()
            || spec.stages.len() > MAX_CHECKS
        {
            return Err(Error::Invalid("dispatch scope, limits or lifetime"));
        }
        let mut ids = BTreeSet::new();
        let mut effects = BTreeSet::new();
        let mut slots = BTreeSet::new();
        let mut runs = BTreeSet::new();
        for stage in &spec.stages {
            for id in [
                &stage.activity,
                &stage.effect,
                &stage.run_id,
                &stage.stage_id,
                &stage.cell_id,
            ] {
                crate::runtime::id(id)?;
            }
            if stage.role == Role::Delegate {
                return Err(Error::Invalid(
                    "native tool stage needs a build or verify role",
                ));
            }
            let mut stage_inputs = BTreeSet::new();
            for k in stage
                .selection
                .inputs
                .values()
                .chain(stage.selection.subjects.values())
                .flatten()
                .chain([&stage.selection.catalog_entry, &stage.selection.policy])
                .chain(stage.selection.mapping.iter())
                .chain(stage.selection.expected_members.iter().flatten())
                .chain(stage.selection.scan_subjects.iter().flatten())
            {
                stage_inputs.insert(k);
                if !inputs.contains_key(k) {
                    let bytes = Bytes::of(k.clone(), baseline.get(k)?);
                    let binding = if p.context.catalog.contains(&bytes) {
                        ArtifactBinding::catalog(&bytes)
                    } else {
                        ArtifactBinding::raw_bytes(&bytes)
                    };
                    inputs.insert(k, binding);
                }
            }
            if stage.role == Role::Build || stage.dispatch_basis.is_some() {
                let rows = stage_inputs
                    .into_iter()
                    .map(|k| Ok(Bytes::of(k.clone(), baseline.get(k)?)))
                    .collect::<Result<Vec<_>>>()?;
                preflight_run(&plan, stage, &rows, &originals, limits)?;
            }
            let cell = p
                .cells
                .iter()
                .flatten()
                .find(|c| c.id == stage.cell_id)
                .ok_or(Error::Invalid("stage cell absent from plan"))?;
            if stage.selection.catalog_entry != stage.definition.key
                || cell.target != stage.target
                || cell.features != stage.selection.features
                || !p.context.catalog.contains(&stage.definition)
                || !ids.insert(&stage.activity)
                || !effects.insert(&stage.effect)
                || !slots.insert((&stage.cell_id, &stage.stage_id))
                || !runs.insert(&stage.run_id)
                || !stage.limits.within(&spec.limits)
                || !(1..=64).contains(&stage.capability_parallel)
            {
                return Err(Error::Invalid("stage identity, catalog, target or limits"));
            }
            stage.capability.validate()?;
            stage.retry.validate(stage.effect_class)?;
            unique(stage.dependencies.iter().map(String::as_str), MAX_CHECKS)?;
        }
        // Bounded topological admission: even a self-dependency must not wedge a durable round.
        let mut done = BTreeSet::new();
        while done.len() != spec.stages.len() {
            let before = done.len();
            for s in &spec.stages {
                if s.dependencies.iter().all(|d| done.contains(d)) {
                    done.insert(s.activity.clone());
                }
            }
            if done.len() == before {
                return Err(Error::Invalid("dangling or cyclic stage dependencies"));
            }
        }
        if inputs.len() > MAX_ARTIFACTS {
            return Err(Error::Capacity("retained stage input population"));
        }
        let binding = ArtifactBinding::record(plan.reference());
        let (journal, object_bindings) = Self::journal(&binding, &spec, &originals)?;
        let intent = Digest::from_bytes(&journal);
        let inputs = inputs.into_values().collect();
        Ok(Self {
            plan,
            journal,
            object_bindings,
            originals,
            spec,
            binding,
            intent,
            inputs,
        })
    }
    pub fn originals(&self) -> &RoundInputs {
        &self.originals
    }
    pub fn journal_objects(&self) -> impl Iterator<Item = (ArtifactBinding, &[u8])> {
        let record = ArtifactBinding {
            id: "dispatch".into(),
            format: crate::records::DISPATCH_SCHEMA_ID.into(),
            bytes: self.journal.len() as u64,
            digest: self.intent.clone(),
        };
        std::iter::once((record, self.journal.as_slice())).chain(
            self.object_bindings.iter().cloned().zip(
                self.originals
                    .sets
                    .values()
                    .flat_map(|rows| rows.values().map(AsRef::as_ref)),
            ),
        )
    }
    pub fn plan(&self) -> &ValidatedRecord {
        &self.plan
    }
    pub fn inputs(&self) -> &[ArtifactBinding] {
        &self.inputs
    }
    pub fn spec(&self) -> &Dispatch {
        &self.spec
    }
    pub fn binding(&self) -> &ArtifactBinding {
        &self.binding
    }
    pub fn intent(&self) -> &Digest {
        &self.intent
    }
    pub fn initial(&self, cap: &Capability, now: u64) -> Result<OperationRecord> {
        let p = &self.spec;
        if now < p.created_at_ms
            || now >= p.expires_at_ms.min(p.authority.expires_at_ms)
            || cap.principal() != p.authority.principal
        {
            return Err(Error::Denied);
        }
        let mut activities = BTreeMap::new();
        let mut remaining_reservations = ledger::MAX_CONTROLS as u32 + 3;
        for s in &p.stages {
            remaining_reservations = remaining_reservations
                .checked_add(reservation_cost(s.retry.maximum_deliveries)?)
                .ok_or(Error::Capacity("stage reservation overflow"))?;
            activities.insert(
                s.activity.clone(),
                ActivityRecord {
                    check: s.stage_id.clone(),
                    activity: s.activity.clone(),
                    effect: s.effect.clone(),
                    definition: ArtifactBinding::catalog(&s.definition),
                    capability: s.capability.clone(),
                    dependencies: s.dependencies.clone(),
                    effect_class: s.effect_class,
                    retry: s.retry.clone(),
                    limits: s.limits.clone(),
                    capability_parallel: s.capability_parallel,
                    cell_id: s.cell_id.clone(),
                    run_id: s.run_id.clone(),
                    target: s.target.clone(),
                    selection: s.selection.clone(),
                    role: s.role,
                    dispatch_basis: s.dispatch_basis.clone(),
                    state: ExecutionState::Reserved,
                    delivery: 0,
                    fence: 0,
                    owner: None,
                    request: None,
                    admitted_fence: 0,
                    authority_binding: None,
                    started_at_ms: None,
                    completed_at_ms: None,
                    atomic_deadline_ms: None,
                    lease_expires_at_ms: None,
                    reconciliation: ReconciliationState::NotRequired,
                    result: None,
                    last_observation: None,
                    observer: None,
                    reconciliation_observations: 0,
                    stop_observed: false,
                },
            );
        }
        Ok(OperationRecord {
            dispatch: self.intent.clone(),
            retained_inputs: self.inputs.clone(),
            attempt: p.attempt.clone(),
            request: p.request.clone(),
            operation_id: p.operation_id.clone(),
            plan: self.binding.clone(),
            semantic_preferences: p.semantic_preferences.clone(),
            registry: p.registry.clone(),
            authority: p.authority.clone(),
            actor: cap.observation(&p.authority.issuer)?,
            state: ExecutionState::Admitted,
            cancellation_latched: false,
            maximum_parallel: p.maximum_parallel,
            deadline_ms: now
                .checked_add(p.limits.wall_ms)
                .ok_or(Error::Capacity("operation deadline"))?,
            pause_latched: false,
            cancellation_targets: vec![],
            remaining_reservations,
            activities,
            controls: BTreeMap::new(),
            receipt: None,
            admitted_at_ms: now,
        })
    }
}
fn reservation_cost(deliveries: u32) -> Result<u32> {
    deliveries
        .checked_mul(4 + u32::from(ledger::MAX_RECONCILIATION_OBSERVATIONS))
        .ok_or(Error::Capacity("stage reservation overflow"))
}
#[cfg(test)]
mod tests {
    #[test]
    fn reservation_product_refuses_overflow() {
        assert!(matches!(
            super::reservation_cost(u32::MAX),
            Err(super::Error::Capacity(_))
        ));
    }
}
/// Bind a checked stage run to the original admitted delivery, not just its plan.
pub fn check_run(
    record: &ValidatedRecord,
    operation: &OperationRecord,
    stage: &ActivityRecord,
) -> Result<ExecutionState> {
    let Record::Run(run) = record.record() else {
        return Err(Error::Invalid("expected stage run"));
    };
    if record.reference().format != Run::FORMAT
        || run.plan.as_ref().map(ArtifactBinding::record).as_ref() != Some(&operation.plan)
        || run.id != stage.run_id
        || run.activity != stage.activity
        || run.role != stage.role
        || run.dispatch_basis != stage.dispatch_basis
        || record.catalog().is_none_or(|b| !stage.definition.binds(b))
        || run.cell_id.as_deref() != Some(&stage.cell_id)
        || run.stage_id.as_deref() != Some(&stage.check)
        || run.target != stage.target
        || run.selection.as_ref() != Some(&stage.selection)
    {
        return Err(Error::Invalid("run differs from frozen stage"));
    }
    Ok(match run.outcome {
        Outcome::Completed => ExecutionState::Succeeded,
        Outcome::Failed => ExecutionState::Failed,
        Outcome::Uncertain => {
            return Err(Error::Invalid(
                "uncertainty requires typed unknown evidence",
            ));
        }
        _ => {
            return Err(Error::Invalid(
                "blocked or cancelled run is not observed stop",
            ));
        }
    })
}

/// Ask the foundation's run validator about the proposed dispatch. The scratch
/// entry has no completion, is never retained, and cannot be used as execution evidence.
fn preflight_run(
    plan: &ValidatedRecord,
    s: &Stage,
    rows: &[Bytes],
    originals: &RoundInputs,
    limits: &Limits,
) -> Result<()> {
    use critx_wire::{ArtifactSet, SealedArtifact};
    let Record::Plan(p) = plan.record() else {
        return Err(Error::Invalid("dispatch plan"));
    };
    let baseline = &originals.sets[plan.view()];
    let mut views = originals.views(limits)?;
    let mut n = 0;
    let (key, inventory_key) = loop {
        let key = Key::parse(&format!("dispatch-preflight-{n}.json"))?;
        let inventory = Key::parse(&format!("dispatch-inputs-{n}.json"))?;
        if !baseline.contains_key(&key)
            && !baseline.contains_key(&inventory)
            && !views.sets.contains_key(&ViewId::Attempt(key.clone()))
            && !views.sets.contains_key(&ViewId::AttemptInputs(key.clone()))
        {
            break (key, inventory);
        }
        n += 1;
    };
    let bytes = critx_wire::inventory_bytes(rows, limits)?;
    let inventory = RecordRef {
        key: inventory_key.clone(),
        format: critx_wire::INVENTORY_FORMAT.into(),
        byte_len: bytes.len() as u64,
        sha256: critx_wire::sha256_hex(&bytes),
    };
    let mut proposal = serde_json::json!({"format":Run::FORMAT,"work_id":p.work_id,"revision":1,"id":s.run_id,"plan":plan.reference(),"role":s.role,"activity":s.activity,"target":s.target,"cell_id":s.cell_id,"stage_id":s.stage_id,"selection":s.selection,"inputs":inventory,"outputs":[],"outcome":"blocked"});
    if let Some(r) = &s.dispatch_basis {
        proposal["dispatch_basis"] = serde_json::json!(r);
    }
    let proposed = critx_wire::canonical_json_bytes(&proposal)?;
    let mut items: Vec<_> = baseline
        .iter()
        .map(|(k, b)| SealedArtifact {
            key: k.as_str(),
            bytes: b,
        })
        .collect();
    items.extend([
        SealedArtifact {
            key: key.as_str(),
            bytes: &proposed,
        },
        SealedArtifact {
            key: inventory_key.as_str(),
            bytes: &bytes,
        },
    ]);
    let attempt = ViewId::Attempt(key.clone());
    views
        .sets
        .insert(attempt.clone(), ArtifactSet::new(&items, limits.artifacts)?);
    critx_protocol::validate(Run::FORMAT, (attempt, &key), &views, limits)?;
    Ok(())
}
