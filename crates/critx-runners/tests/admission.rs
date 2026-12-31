#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, reason = "isolated synthetic fixtures")]
mod support;
use critx_runners::engine::*;
use critx_state::{
    ledger::Permission,
    runtime::{RetryPolicy, RetryStrategy},
};
use critx_wire::Digest;
use support::*;

#[test]
fn compilation_preserves_original_subject_and_is_not_execution_authority() {
    let f = Fixture::new();
    let registry = f.registry();
    let compiled = f.compile(&registry).unwrap();
    assert_eq!(
        compiled
            .check("a")
            .unwrap()
            .definition()
            .definition
            .key
            .as_str(),
        "catalog/a.toml"
    );
    assert_eq!(compiled.plan().authority.mission, "examination");
    assert!(
        f.governance
            .authorize(
                &f.actor(),
                &compiled.required_scope(Permission::Execute),
                10
            )
            .is_err()
    );
    let read = f
        .governance
        .authorize(&f.actor(), &compiled.required_scope(Permission::Read), 10)
        .unwrap();
    assert!(
        compiled
            .validate_authority(&f.governance, &read, Permission::Execute, 10)
            .is_err()
    );
}
#[test]
fn plan_cannot_widen_runtime_preferences_or_graph_dependencies() {
    let mut f = Fixture::new();
    let registry = f.registry();
    f.plan.stages[0].dependencies.push("b".into());
    assert!(f.compile(&registry).is_err());
    f.plan.stages[0].dependencies.clear();
    f.plan.stages[0].dependencies.push("missing".into());
    assert!(f.compile(&registry).is_err());
    f.plan.stages[0].dependencies.clear();
    f.plan.maximum_parallel = 3;
    assert!(f.compile(&registry).is_err());
    f.plan.maximum_parallel = 2;
    f.plan.ledger = "another-ledger".into();
    assert!(f.compile(&registry).is_err());
    f.plan.ledger = "ledger".into();
    f.runtime.profile = "unregistered".into();
    assert!(f.compile(&registry).is_err());
    f.runtime.profile = "fixture".into();
    assert!(
        CompiledPlan::compile(
            &critx_wire::Key::parse("plan.json").unwrap(),
            f.originals(),
            &f.sources(),
            &Default::default(),
            f.plan.clone(),
            &registry,
            &f.runtime,
            &Digest::from_bytes(b"changed semantics"),
            &f.governance,
            10
        )
        .is_err()
    );
}
#[test]
fn qualification_must_bind_present_evidence_exact_controls_and_live_profile() {
    for variant in 0..4 {
        let mut f = Fixture::new();
        match variant {
            0 => f.qualifications[0].controls.clear(),
            1 => f.qualifications[0].expires_at_ms = 10,
            2 => {
                f.qualifications[0].implementation.digest = Digest::from_bytes(b"different binary")
            }
            _ => {
                let evidence = f.qualifications[0].evidence.clone();
                f.held.retain(|(binding, _)| binding != &evidence);
            }
        }
        let supplied = f.supplied();
        let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
        assert!(
            Registry::admit(
                f.policy.clone(),
                f.bytes(&f.policy),
                f.registry.clone(),
                f.bytes(&f.registry),
                &sources,
                f.qualifications.clone(),
                &f.governance,
                &f.actor(),
                10
            )
            .is_err()
        );
    }
}
#[test]
fn fresh_compilation_requires_both_dispatch_and_authority_windows() {
    let mut f = Fixture::new();
    let registry = f.registry();
    for (created, expires, authority_expires) in [(11, 20, 20), (1, 10, 20), (1, 20, 10)] {
        f.plan.created_at_ms = created;
        f.plan.expires_at_ms = expires;
        f.plan.authority.expires_at_ms = authority_expires;
        assert!(matches!(f.compile(&registry), Err(EngineError::Binding)));
    }
}

#[test]
fn expired_admission_stops_new_effects_but_revocation_also_stops_continuation() {
    let mut f = Fixture::new();
    f.grant(Permission::Execute, 20);
    let registry = f.registry();
    let compiled = f.compile(&registry).unwrap();
    let scope = compiled.required_scope(Permission::Execute);
    let cap = f.governance.authorize(&f.actor(), &scope, 10).unwrap();
    assert!(f.governance.recheck(&cap, &scope, 21).is_err());
    f.governance.recheck_continuation(&cap, &scope).unwrap();
    f.trust.revoke("owner").unwrap();
    assert!(f.governance.recheck_continuation(&cap, &scope).is_err());
}
#[test]
fn registry_and_plan_snapshots_require_reauthorization_after_policy_changes() {
    let mut f = Fixture::new();
    let mut registry = f.registry();
    let compiled = f.compile(&registry).unwrap();
    f.grant(Permission::Execute, 1000);
    assert!(
        compiled
            .recheck(
                &registry,
                &f.runtime,
                &f.plan.semantic_preferences,
                &f.governance,
                10
            )
            .is_err()
    );
    registry.refresh(&f.governance, &f.actor(), 10).unwrap();
    compiled
        .recheck(
            &registry,
            &f.runtime,
            &f.plan.semantic_preferences,
            &f.governance,
            10,
        )
        .unwrap();
}

#[test]
fn retry_cannot_name_an_unregistered_reconciler() {
    let mut f = Fixture::new();
    let old = f.qualifications[0].capability.clone();
    let mut descriptor: CapabilityDescriptor = serde_json::from_slice(f.bytes(&old)).unwrap();
    descriptor.retry = RetryPolicy {
        maximum_deliveries: 2,
        strategy: RetryStrategy::ReconcileFirst,
        reconciliation_capability: Some(binding(
            "unregistered-reconciler",
            CapabilityDescriptor::FORMAT,
            b"absent",
        )),
    };
    let raw = critx_wire::canonical_json_bytes(&descriptor).unwrap();
    let capability = binding("capability", CapabilityDescriptor::FORMAT, &raw);
    f.held.retain(|(r, _)| r.id != capability.id);
    f.held.push((capability.clone(), raw));
    f.qualifications[0].capability = capability.clone();
    let mut policy: PolicyDefinition = serde_json::from_slice(f.bytes(&f.policy)).unwrap();
    policy.permitted_descriptors = std::collections::BTreeSet::from([capability.digest.clone()]);
    let raw = critx_wire::canonical_json_bytes(&policy).unwrap();
    f.policy = binding("policy", PolicyDefinition::FORMAT, &raw);
    f.held.retain(|(r, _)| r.id != f.policy.id);
    f.held.push((f.policy.clone(), raw));
    let manifest = RegistryManifest {
        format: "critx-check-registry/1".into(),
        id: "registry".into(),
        revision: 1,
        capabilities: vec![capability],
    };
    let raw = critx_wire::canonical_json_bytes(&manifest).unwrap();
    f.registry = binding("registry", "critx-check-registry/1", &raw);
    f.held.retain(|(r, _)| r.id != f.registry.id);
    f.held.push((f.registry.clone(), raw));
    let supplied = f.supplied();
    let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
    assert!(matches!(
        Registry::admit(
            f.policy.clone(),
            f.bytes(&f.policy),
            f.registry.clone(),
            f.bytes(&f.registry),
            &sources,
            f.qualifications.clone(),
            &f.governance,
            &f.actor(),
            10
        ),
        Err(EngineError::Unsupported)
    ));
}

#[test]
fn compiler_enforces_registered_environment_before_any_executor_is_selected() {
    for i in 0..5 {
        let f = Fixture::environment_fixture(2, ExecutorClass::LocalSandbox, |env| match i {
            0 => env.isolation_profile = "other".into(),
            1 => env.requested[0].version = None,
            2 => env.requested.clear(),
            3 => env.network.push("host".into()),
            _ => env.devices.push("gpu".into()),
        });
        assert!(matches!(
            f.compile(&f.registry()),
            Err(EngineError::Invalid(_))
        ));
    }
}

#[test]
fn foundation_preflight_consumes_exact_approval_and_rejects_revise_sibling() {
    use critx_protocol::{Plan, ViewId};
    use critx_wire::{Bytes, Key, RecordRef};
    use std::{collections::BTreeMap, sync::Arc};
    let k = |s: &str| Key::parse(s).unwrap();
    let mut files: BTreeMap<Key, Arc<[u8]>> = std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../critx-state/tests/fixtures/lifecycle"
    ))
    .unwrap()
    .map(|e| {
        let e = e.unwrap();
        (
            k(e.file_name().to_str().unwrap()),
            Arc::from(std::fs::read(e.path()).unwrap()),
        )
    })
    .collect();
    for &(id, b) in critx_protocol::BUILTIN_PROFILES {
        files.insert(k(id), Arc::from(b));
    }
    files.insert(k("repo/src/lib.rs"), Arc::from(b"A".as_slice()));
    let plan = k("plan.json");
    let mut f = Fixture::new();
    f.plan.stages.truncate(1);
    let s = &mut f.plan.stages[0];
    s.role = critx_protocol::Role::Build;
    s.cell_id = "cell-1".into();
    s.target = "linux".into();
    s.definition = Bytes::of(k("tool.toml"), &files[&k("tool.toml")]);
    s.selection.catalog_entry = k("tool.toml");
    s.selection.policy = k("policy.json");
    let approve = k("critic-verdict.json");
    let r = |key: Key, b: &[u8]| RecordRef {
        key,
        byte_len: b.len() as u64,
        sha256: critx_wire::sha256_hex(b),
        format: critx_protocol::CriticVerdict::FORMAT.into(),
    };
    let mut revise: serde_json::Value = serde_json::from_slice(&files[&approve]).unwrap();
    revise["id"] = "revise".into();
    revise["verdict"] = "revise".into();
    revise["findings"] =
        serde_json::json!([{"id":"F-1","issue":"incorrect","action":"revise","target":"plan"}]);
    let raw = critx_wire::canonical_json_bytes(&revise).unwrap();
    let sibling = r(k("revise.json"), &raw);
    let inputs = |conflict| {
        let mut inputs = RoundInputs::default();
        inputs
            .sets
            .insert(ViewId::Baseline(plan.clone()), files.clone());
        inputs
            .sets
            .insert(ViewId::Attempt(k("critic-run.json")), files.clone());
        if conflict {
            inputs.sets.insert(
                ViewId::Delivery,
                BTreeMap::from([(sibling.key.clone(), Arc::from(raw.as_slice()))]),
            );
            inputs.other_verdicts.push(sibling.clone());
        }
        inputs
    };
    let read = |spec, conflict| Admission::read(&plan, inputs(conflict), &Default::default(), spec);
    assert!(
        matches!(read(f.plan.clone(),false),Err(critx_state::Error::Refusal(e)) if e.pointer=="/dispatch_basis")
    );
    f.plan.stages[0].dispatch_basis = Some(r(approve.clone(), &files[&approve]));
    assert_eq!(
        read(f.plan.clone(), false)
            .unwrap()
            .plan()
            .reference()
            .format,
        Plan::FORMAT
    );
    assert!(
        matches!(read(f.plan,true),Err(critx_state::Error::Refusal(e)) if e.code==critx_protocol::Code::InvalidRelationship)
    );
}

#[test]
fn dispatch_and_stage_require_named_closed_objects() {
    let d = Fixture::new().plan;
    let mut value = serde_json::to_value(&d).unwrap();
    value["extra"] = true.into();
    assert!(serde_json::from_value::<Dispatch>(value).is_err());
    let mut stage = serde_json::to_value(&d.stages[0]).unwrap();
    stage["extra"] = false.into();
    assert!(serde_json::from_value::<Stage>(stage).is_err());
    // JSON arrays in declaration order would otherwise pass derive(Deserialize).
    let v = serde_json::json!([
        d.attempt,
        d.request,
        d.operation_id,
        d.ledger,
        d.provider,
        d.registry,
        d.authority,
        d.semantic_preferences,
        d.executor,
        d.profile,
        d.maximum_parallel,
        d.limits,
        d.created_at_ms,
        d.expires_at_ms,
        d.stages
    ]);
    assert!(serde_json::from_value::<Dispatch>(v).is_err());
}

#[test]
fn native_registry_is_not_resolved_in_the_repository_view() {
    let f = Fixture::new();
    let registry = f.registry();
    let k = critx_wire::Key::parse("plan.json").unwrap();
    let mut originals = f.originals();
    originals
        .sets
        .get_mut(&critx_protocol::ViewId::Baseline(k.clone()))
        .unwrap()
        .insert(
            critx_wire::Key::parse("registry").unwrap(),
            std::sync::Arc::from(b"repository content".as_slice()),
        );
    let plan = CompiledPlan::compile(
        &k,
        originals,
        &f.sources(),
        &Default::default(),
        f.plan.clone(),
        &registry,
        &f.runtime,
        &f.plan.semantic_preferences,
        &f.governance,
        10,
    )
    .unwrap();
    assert_eq!(plan.plan().registry, f.registry);
}
