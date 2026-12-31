#![allow(clippy::unwrap_used, clippy::panic)]
#[cfg(unix)]
mod git_env;
#[cfg(all(unix, feature = "cli", feature = "mcp"))]
mod mcp_client;
use critx_state::{
    governance::*,
    records::{Action, Scope, Subject, Validity},
};
use critx_wire::{Digest, canonical_json_bytes};
use critx_workflow::agents::{records::*, *};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use critx_workflow::agents;
#[path = "support/admitted_role.rs"]
mod admitted_role;
use admitted_role::{binding, evidence, fixture, layer, protected_role};
fn setup() -> (HostTrust, Governance, AuthenticatedPrincipal) {
    let trust = HostTrust::default();
    trust
        .enroll("owner", Some("human-owner"), 10000, 1)
        .unwrap();
    let actor = trust.authenticate("owner", 1, 10, 1, 1).unwrap();
    let g = Governance::initialize("mission", &actor, trust.clone(), 10).unwrap();
    (trust, g, actor)
}
fn authenticate(trust: &HostTrust, g: &Governance) -> AuthenticatedPrincipal {
    trust
        .authenticate(
            "owner",
            1,
            10,
            g.mission().policy_generation,
            g.mission().entity_generation,
        )
        .unwrap()
}
fn empty() -> Value {
    serde_json::to_value(Config::empty()).unwrap()
}
fn override_model(name: &str) -> Value {
    let mut v = empty();
    v["role_overrides"] = json!({"worker":{"model_ref":name}});
    v
}
fn patch(value: Value) -> AssignmentPatch {
    serde_json::from_value(value).unwrap()
}
fn model(snapshot: &Snapshot) -> &str {
    &snapshot.role("worker").unwrap().assignment.model_ref
}

#[test]
fn ap01_all_five_layers_and_exact_origins() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let layers = [
        layer(LayerKind::Installation, install),
        layer(LayerKind::Repository, override_model("m1")),
        layer(LayerKind::Mission, override_model("m2")),
        layer(LayerKind::User, override_model("m3")),
        layer(LayerKind::Session, override_model("m4")),
    ];
    for count in (1..=5).rev() {
        let s = resolve(&layers[..count], &policy, &g, 10).unwrap();
        assert_eq!(model(&s), format!("m{}", count - 1));
        let o = s.explain("/roles/worker/assignment/model_ref").unwrap();
        assert_eq!(o.source, count - 1);
        assert_eq!(
            o.pointer,
            if count == 1 {
                "/profiles/A/worker/model_ref"
            } else {
                "/role_overrides/worker/model_ref"
            }
        );
        assert_eq!(s.digest(), &s.resolution().recompute_digest().unwrap());
        assert_eq!(
            s.resolution().sources[count - 1],
            *layers[count - 1].source()
        );
        let definition_origin = s.explain("/roles/worker/definition/purpose").unwrap();
        assert_eq!(definition_origin.pointer, "/purpose");
        assert!(definition_origin.binding.is_some());
    }
}

#[test]
fn ap02_switch_recomputes_defaults_preserves_user_override_and_old_snapshot() {
    let (_, g, actor) = setup();
    let (native, mut install) = fixture();
    install["profiles"]["A"]["worker"]["inference"] =
        json!({"temperature":0.7,"top_p":0.8,"max_output_tokens":777,"reasoning":"medium"});
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let mut session = Session::new(
        vec![
            layer(LayerKind::Installation, install),
            layer(LayerKind::User, override_model("m3")),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    let old = session.snapshot().clone();
    assert_eq!(
        old.role("worker")
            .unwrap()
            .assignment
            .inference
            .max_output_tokens,
        777
    );
    session
        .apply(Edit::Select("B".into()), &policy, &g, &actor, 10)
        .unwrap();
    assert_eq!(model(session.snapshot()), "m3");
    assert_eq!(
        session
            .snapshot()
            .role("worker")
            .unwrap()
            .assignment
            .inference
            .max_output_tokens,
        512
    );
    assert_eq!(old.resolution().selected_profile, "A");
    assert_eq!(
        old.role("worker")
            .unwrap()
            .assignment
            .inference
            .max_output_tokens,
        777
    );
    session
        .apply(
            Edit::Override {
                role: "worker".into(),
                patch: patch(json!({"model_ref":"m4"})),
            },
            &policy,
            &g,
            &actor,
            10,
        )
        .unwrap();
    assert_eq!(model(session.snapshot()), "m4");
    session
        .apply(Edit::ResetOverrides, &policy, &g, &actor, 10)
        .unwrap();
    assert_eq!(model(session.snapshot()), "m3");
}

#[test]
fn ap03_remove_mask_null_empty_array_missing_input_unknown_selection_and_references() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let mut session = Session::new(
        vec![layer(LayerKind::Installation, install.clone())],
        &policy,
        &g,
        10,
    )
    .unwrap();
    session
        .apply(
            Edit::Override {
                role: "worker".into(),
                patch: patch(json!({"model_ref":"m4"})),
            },
            &policy,
            &g,
            &actor,
            10,
        )
        .unwrap();
    session
        .apply(
            Edit::RemoveField {
                role: "worker".into(),
                field: AssignmentField::Model,
            },
            &policy,
            &g,
            &actor,
            10,
        )
        .unwrap();
    assert_eq!(model(session.snapshot()), "m0");
    let digest = session.snapshot().digest().clone();
    assert!(
        session
            .apply(
                Edit::MaskField {
                    role: "worker".into(),
                    field: AssignmentField::Model
                },
                &policy,
                &g,
                &actor,
                10
            )
            .is_err()
    );
    assert_eq!(session.snapshot().digest(), &digest);
    assert!(
        session
            .apply(
                Edit::Mask {
                    role: "worker".into()
                },
                &policy,
                &g,
                &actor,
                10
            )
            .is_err()
    );
    assert!(
        session
            .apply(Edit::Select("typo".into()), &policy, &g, &actor, 10)
            .is_err()
    );
    assert!(Layer::supplied(LayerKind::User, "user.json", None, true).is_err());
    assert!(
        Layer::supplied(LayerKind::User, "user.json", None, false)
            .unwrap()
            .is_none()
    );
    for value in [
        json!({"selection":null}),
        json!({"role_overrides":{"worker":{"model_ref":null}}}),
        json!({"selection":{"$delete":false}}),
    ] {
        let mut v = empty();
        for (k, value) in value.as_object().unwrap() {
            v[k] = value.clone();
        }
        assert!(Config::parse(&canonical_json_bytes(&v).unwrap()).is_err());
    }
    let mut unknown = override_model("missing");
    unknown["selection"] = json!("A");
    assert!(
        resolve(
            &[
                layer(LayerKind::Installation, install.clone()),
                layer(LayerKind::User, unknown)
            ],
            &policy,
            &g,
            10
        )
        .is_err()
    );
    let mut replace = empty();
    replace["contexts"] = json!({"ctx":{"tools":[]}});
    let s = resolve(
        &[
            layer(LayerKind::Installation, install),
            layer(LayerKind::User, replace),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert!(s.role("worker").unwrap().context.tools.is_empty());
    assert_eq!(s.explain("/roles/worker/context/tools").unwrap().source, 1);
}

#[test]
fn ap04_memory_none_replaces_attached_union_and_host_enforcement_is_required() {
    let (_, g, actor) = setup();
    let (native, mut install) = fixture();
    install["contexts"]["ctx"]["memory"] = json!({"mode":"attached","attachments":[{"binding":"knowledge","snapshot":binding("knowledge:snapshot"),"access":"read"}]});
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native.clone(), 10).unwrap();
    let mut user = empty();
    user["contexts"] = json!({"ctx":{"memory":{"mode":"none"}}});
    let s = resolve(
        &[
            layer(LayerKind::Installation, install.clone()),
            layer(LayerKind::User, user.clone()),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(s.role("worker").unwrap().context.memory, Memory::None);
    assert!(
        serde_json::to_value(&s.role("worker").unwrap().context.memory)
            .unwrap()
            .get("attachments")
            .is_none()
    );
    let mut no_enforcement = native;
    no_enforcement
        .runtimes
        .get_mut("runtime")
        .unwrap()
        .memory_off = false;
    let p = AdmittedPolicy::admit(&g, &actor, "mission", no_enforcement, 10).unwrap();
    assert!(
        resolve(
            &[
                layer(LayerKind::Installation, install),
                layer(LayerKind::User, user)
            ],
            &p,
            &g,
            10
        )
        .is_err()
    );
    let mut bad = empty();
    bad["contexts"] = json!({"ctx":{"memory":{"mode":"none","attachments":[]}}});
    assert!(Config::parse(&canonical_json_bytes(&bad).unwrap()).is_err());
}

fn protected_fixture() -> (NativePolicy, Value) {
    protected_role("worker")
}
fn grant_dispatch(
    trust: &HostTrust,
    g: &mut Governance,
    actor: &AuthenticatedPrincipal,
    snapshot: &Snapshot,
) -> AuthenticatedPrincipal {
    let scope = Scope {
        mission: "mission".into(),
        resource: "worker".into(),
        action: Action::RequestExecution,
        destination: Some("fresh-session".into()),
        artifact: Some(snapshot.digest().clone()),
    };
    let validity = Validity {
        not_before: 0,
        expires: 1000,
        revoked: false,
    };
    let authority = trust
        .attest_authority(g, actor, scope, validity, 10)
        .unwrap();
    g.issue_authority_grant(
        &authority,
        "dispatch-once",
        Subject::Principal("owner".into()),
        10,
    )
    .unwrap();
    authenticate(trust, g)
}

#[test]
fn ap04_separate_host_evidence_not_a_role_label_and_dispatch_pins_snapshot() {
    let (trust, mut g, actor) = setup();
    let (native, install) = protected_fixture();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native.clone(), 10).unwrap();
    let initial = resolve(
        &[layer(LayerKind::Installation, install.clone())],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert!(
        initial
            .admit_dispatch("worker", &policy, &g, &actor, evidence(&initial), 10)
            .is_err()
    );
    let actor = grant_dispatch(&trust, &mut g, &actor, &initial);
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let snapshot = resolve(
        &[layer(LayerKind::Installation, install.clone())],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(snapshot.digest(), initial.digest());
    let mut inherited = evidence(&snapshot);
    inherited.parent_snippets_absent = false;
    assert!(
        snapshot
            .admit_dispatch("worker", &policy, &g, &actor, inherited, 10)
            .is_err()
    );
    let mut same = evidence(&snapshot);
    same.separate_fresh_session = false;
    assert!(
        snapshot
            .admit_dispatch("worker", &policy, &g, &actor, same, 10)
            .is_err()
    );
    let mut not_independent = evidence(&snapshot);
    not_independent.independent_review = false;
    assert!(
        snapshot
            .admit_dispatch("worker", &policy, &g, &actor, not_independent, 10)
            .is_err()
    );
    let dispatch = snapshot
        .admit_dispatch("worker", &policy, &g, &actor, evidence(&snapshot), 10)
        .unwrap();
    assert!(dispatch.evidence().provider_reported_identity.is_none());
    let mut session = Session::new(
        vec![layer(LayerKind::Installation, install)],
        &policy,
        &g,
        10,
    )
    .unwrap();
    session
        .apply(Edit::Select("B".into()), &policy, &g, &actor, 10)
        .unwrap();
    assert_eq!(dispatch.role().assignment.model_ref, "m0");
    assert_eq!(model(session.snapshot()), "m1");
    dispatch.recheck(&g, &policy, 10).unwrap();
    trust.revoke("owner").unwrap();
    assert!(dispatch.recheck(&g, &policy, 10).is_err());
}

#[test]
fn ap08_layer_profile_beats_lower_override_tombstone_requires_recreation() {
    let (_, g, actor) = setup();
    let (native, mut install) = fixture();
    install["role_overrides"] = json!({"worker":{"model_ref":"m5"}});
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let mut repo = empty();
    repo["profiles"] = json!({"A":{"worker":{"model_ref":"m1"}}});
    let s = resolve(
        &[
            layer(LayerKind::Installation, install.clone()),
            layer(LayerKind::Repository, repo.clone()),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(model(&s), "m1");
    let mut deletion = empty();
    deletion["profiles"] = json!({"A":{"$delete":true}});
    deletion["role_overrides"] = json!({"worker":{"model_ref":"m3","context_ref":"ctx"}});
    assert!(
        resolve(
            &[
                layer(LayerKind::Installation, install.clone()),
                layer(LayerKind::Repository, deletion.clone())
            ],
            &policy,
            &g,
            10
        )
        .is_err()
    );
    let mut recreate = empty();
    recreate["profiles"] = json!({"A":{"worker":{"model_ref":"m2","context_ref":"ctx"}}});
    let s = resolve(
        &[
            layer(LayerKind::Installation, install),
            layer(LayerKind::Repository, deletion),
            layer(LayerKind::User, recreate),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(model(&s), "m2");
}

#[test]
fn ap08_protected_role_cannot_be_deleted_rebound_or_relaxed() {
    let (_, g, actor) = setup();
    let (native, install) = protected_fixture();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native.clone(), 10).unwrap();
    let ordinary = native
        .definitions
        .values()
        .find(|d| d.definition().class == "implementer")
        .unwrap();
    let reference = ordinary.reference().clone();
    for change in [
        json!({"roles":{"worker":{"$delete":true}}}),
        json!({"roles":{"worker":reference}}),
        json!({"contexts":{"ctx":{"isolation":"in_process"}}}),
        json!({"contexts":{"ctx":{"memory":{"mode":"attached","attachments":[{"binding":"knowledge","snapshot":binding("knowledge:snapshot"),"access":"read"}]}}}}),
        json!({"role_overrides":{"worker":{"model_ref":"m5"}}}),
    ] {
        let mut user = empty();
        for (k, v) in change.as_object().unwrap() {
            user[k] = v.clone();
        }
        assert!(
            resolve(
                &[
                    layer(LayerKind::Installation, install.clone()),
                    layer(LayerKind::User, user)
                ],
                &policy,
                &g,
                10
            )
            .is_err()
        );
    }
}

#[test]
fn ap05_ap06_directory_stable_subject_freshness_and_no_fake_verifier() {
    let observation = DirectoryObservation {
        issuer: "directory:one".into(),
        immutable_subject: "objectGUID:123".into(),
        sid: Some("S-1-5-21-123".into()),
        groups: vec!["groupGUID:456".into()],
        mapping_revision: binding("mapping:r1"),
        observation: binding("directory:authenticated-observation"),
        fetched_at: 10,
        expires_at: 310,
        complete_groups: true,
        revocation_current: true,
        authenticated_subject: true,
        verified_tls: true,
        referral_policy_satisfied: true,
        deployment_security_satisfied: true,
    };
    assert_eq!(
        observation.usable(10, true).unwrap(),
        ("directory:one", "objectGUID:123")
    );
    let mut renamed = observation.clone();
    renamed.sid = Some("S-1-5-21-999".into());
    assert_eq!(
        renamed.usable(10, true).unwrap(),
        observation.usable(10, true).unwrap()
    );
    let mut recreated = observation.clone();
    recreated.immutable_subject = "objectGUID:999".into();
    assert_ne!(
        recreated.usable(10, true).unwrap(),
        observation.usable(10, true).unwrap()
    );
    let mut other_issuer = observation.clone();
    other_issuer.issuer = "directory:two".into();
    assert_ne!(
        other_issuer.usable(10, true).unwrap(),
        observation.usable(10, true).unwrap()
    );
    assert!(observation.usable(11, true).is_err());
    assert!(observation.usable(309, false).is_ok());
    assert!(observation.usable(310, false).is_err());
    for field in 0..6 {
        let mut bad = observation.clone();
        match field {
            0 => bad.verified_tls = false,
            1 => bad.referral_policy_satisfied = false,
            2 => bad.complete_groups = false,
            3 => bad.revocation_current = false,
            4 => bad.authenticated_subject = false,
            _ => bad.deployment_security_satisfied = false,
        }
        assert!(bad.usable(10, true).is_err());
    }
}

#[test]
fn ap07_owner_only_multiple_roles_never_creates_dispatch_grants() {
    let (_, g, actor) = setup();
    let (mut native, mut install) = fixture();
    let mut definition = native
        .definitions
        .values()
        .next()
        .unwrap()
        .definition()
        .clone();
    definition.id = "expert".into();
    definition.class = "domain-expert".into();
    let b = canonical_json_bytes(&definition).unwrap();
    let r = RawRef {
        path: "roles/expert.json".into(),
        sha256: Digest::from_bytes(&b),
        bytes: b.len() as u64,
    };
    native.register_definition(&r, &b).unwrap();
    install["roles"]["expert"] = json!(r);
    install["profiles"]["A"]["expert"] = json!({"model_ref":"m0","context_ref":"ctx"});
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let s = resolve(&[layer(LayerKind::Installation, install)], &p, &g, 10).unwrap();
    assert_eq!(s.resolution().roles.len(), 2);
    assert!(
        g.authorize(
            &actor,
            &Scope {
                mission: "mission".into(),
                resource: "mission".into(),
                action: Action::DomainAccept,
                destination: None,
                artifact: None
            },
            10
        )
        .is_err()
    );
}

#[cfg(not(windows))]
#[test]
fn explicit_save_preview_files_cas_and_current_authorization() {
    let (trust, g, actor) = setup();
    let (native, install) = fixture();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let session = Session::new(
        vec![layer(LayerKind::Installation, install)],
        &policy,
        &g,
        10,
    )
    .unwrap();
    let target = SaveTarget {
        kind: LayerKind::User,
        path: "agents.json".into(),
        expected: None,
    };
    let prepared = session
        .prepare_save(
            target,
            &[Edit::Override {
                role: "worker".into(),
                patch: patch(json!({"model_ref":"m3"})),
            }],
            &policy,
            &g,
            10,
        )
        .unwrap();
    assert_eq!(prepared.preview().affected_future_roles, vec!["worker"]);
    assert!(prepared.preview().in_flight_unchanged);
    assert_eq!(model(session.snapshot()), "m0");
    let path = std::env::temp_dir().join(format!("critx-agents-cas-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let mut files = FilesConfigStore::open(&path).unwrap();
    assert!(!path.join("agents.json").exists());
    let saved = prepared
        .commit(&mut files, &policy, &g, &actor, 10)
        .unwrap();
    assert_eq!(
        saved.sha256,
        Digest::from_bytes(&std::fs::read(path.join("agents.json")).unwrap())
    );
    assert!(
        prepared
            .commit(&mut files, &policy, &g, &actor, 10)
            .is_err()
    );
    trust.revoke("owner").unwrap();
    assert!(
        prepared
            .commit(&mut files, &policy, &g, &actor, 10)
            .is_err()
    );
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn bounded_closed_config_schema_and_layer_inventory() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    assert!(
        Config::parse(br#"{"format":"critx-agent-config/1","format":"critx-agent-config/1"}"#)
            .is_err()
    );
    let mut bad = install.clone();
    bad["contexts"]["ctx"]["unknown"] = json!(true);
    assert!(Config::parse(&canonical_json_bytes(&bad).unwrap()).is_err());
    let mut bad = install.clone();
    bad["profiles"]["unused"] = json!({"worker":{"inference":{"temperature":9}}});
    assert!(Config::parse(&canonical_json_bytes(&bad).unwrap()).is_err());
    let layers = vec![
        layer(LayerKind::Installation, install.clone()),
        layer(LayerKind::User, empty()),
        layer(LayerKind::User, empty()),
    ];
    assert!(resolve(&layers, &p, &g, 10).is_err());
    let mut oversized = empty();
    for i in 0..257 {
        oversized["profiles"][format!("p{i}")] = json!({});
    }
    assert!(Config::parse(&canonical_json_bytes(&oversized).unwrap()).is_err());
    let s = resolve(&[layer(LayerKind::Installation, install)], &p, &g, 10).unwrap();
    for (kind, valid) in [
        (
            AgentRecordKind::Config,
            serde_json::to_value(layers[0].config()).unwrap(),
        ),
        (
            AgentRecordKind::Role,
            serde_json::to_value(&s.resolution().roles.values().next().unwrap().definition)
                .unwrap(),
        ),
        (
            AgentRecordKind::Resolution,
            serde_json::to_value(s.resolution()).unwrap(),
        ),
    ] {
        let schema: Value = serde_json::from_slice(kind.schema().1).unwrap();
        let checker = jsonschema::draft202012::new(&schema).unwrap();
        assert!(
            checker.is_valid(&valid),
            "{:?}: {:?}",
            kind,
            checker.iter_errors(&valid).next()
        );
        let mut extra = valid.clone();
        extra["extra"] = json!(true);
        for value in [valid, extra, json!([]), json!({})] {
            assert_eq!(
                kind.validate_payload(&value).is_ok(),
                checker.is_valid(&value)
            );
        }
    }
    AgentRecordKind::Resolution
        .validate_payload(&serde_json::to_value(s.resolution()).unwrap())
        .unwrap();
    for (_, bytes, digest) in [
        AgentRecordKind::Config.schema(),
        AgentRecordKind::Role.schema(),
        AgentRecordKind::Resolution.schema(),
    ] {
        assert_eq!(digest, Digest::from_bytes(bytes));
    }
}

#[test]
fn ap01_ap08_final_selection_once_and_each_layers_own_profile_contribution() {
    let (_, g, actor) = setup();
    let (native, mut install) = fixture();
    install["role_overrides"] = json!({"worker":{"model_ref":"m5"}});
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let mut layers = vec![layer(LayerKind::Installation, install)];
    for (kind, model) in [
        (LayerKind::Repository, "m1"),
        (LayerKind::Mission, "m2"),
        (LayerKind::User, "m3"),
        (LayerKind::Session, "m4"),
    ] {
        let mut source = empty();
        source["profiles"] = json!({"B":{"worker":{"model_ref":model}}});
        if kind == LayerKind::Session {
            source["selection"] = json!("B");
        }
        layers.push(layer(kind, source));
    }
    let snapshot = resolve(&layers, &p, &g, 10).unwrap();
    assert_eq!(model(&snapshot), "m4");
    assert_eq!(
        snapshot
            .explain("/roles/worker/assignment/model_ref")
            .unwrap()
            .pointer,
        "/profiles/B/worker/model_ref"
    );
    // Source precedence, not a global replay of installation override m5.
    for count in 2..5 {
        let mut selected = layers[..count].to_vec();
        let mut session = empty();
        session["selection"] = json!("B");
        selected.push(layer(LayerKind::Session, session));
        assert_eq!(
            model(&resolve(&selected, &p, &g, 10).unwrap()),
            format!("m{}", count - 1)
        );
    }
}

#[test]
fn fail_closed_resources_provider_tools_fallback_raw_role_binding_and_isolation() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native.clone(), 10).unwrap();
    for change in [
        json!({"contexts":{"ctx":{"resources":{"context_tokens":999999}}}}),
        json!({"contexts":{"ctx":{"tools":["unregistered"]}}}),
        json!({"models":{"m0":{"provider":"unregistered"}}}),
        json!({"models":{"m0":{"fallback_models":["missing"]}}}),
        json!({"role_overrides":{"worker":{"context_ref":"missing"}}}),
        json!({"role_overrides":{"worker":{"inference":{"max_output_tokens":999999}}}}),
    ] {
        let mut user = empty();
        for (key, value) in change.as_object().unwrap() {
            user[key] = value.clone();
        }
        assert!(
            resolve(
                &[
                    layer(LayerKind::Installation, install.clone()),
                    layer(LayerKind::User, user)
                ],
                &p,
                &g,
                10
            )
            .is_err()
        );
    }
    let mut wrong_raw = install.clone();
    wrong_raw["roles"]["worker"]["bytes"] = json!(1);
    assert!(resolve(&[layer(LayerKind::Installation, wrong_raw)], &p, &g, 10).is_err());
    let mut separate = install.clone();
    separate["contexts"]["ctx"]["isolation"] = json!("separate_session");
    let mut unsupported = native;
    unsupported
        .runtimes
        .get_mut("runtime")
        .unwrap()
        .separate_sessions = false;
    let p = AdmittedPolicy::admit(&g, &actor, "mission", unsupported, 10).unwrap();
    assert!(resolve(&[layer(LayerKind::Installation, separate)], &p, &g, 10).is_err());
}

#[cfg(not(windows))]
#[test]
fn is01_candidate_save_never_discovers_or_mutates_old_installation() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let s = Session::new(vec![layer(LayerKind::Installation, install)], &p, &g, 10).unwrap();
    let root = std::env::temp_dir().join(format!("critx-agents-coexist-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let old = root.join("old-installation");
    let candidate = root.join("candidate");
    std::fs::create_dir(&old).unwrap();
    std::fs::create_dir(&candidate).unwrap();
    let old_bytes = b"old release and pinned session configuration";
    std::fs::write(old.join("agents.json"), old_bytes).unwrap();
    let save = s
        .prepare_save(
            SaveTarget {
                kind: LayerKind::User,
                path: "agents.json".into(),
                expected: None,
            },
            &[Edit::Select("B".into())],
            &p,
            &g,
            10,
        )
        .unwrap();
    let mut store = FilesConfigStore::open(&candidate).unwrap();
    save.commit(&mut store, &p, &g, &actor, 10).unwrap();
    assert_eq!(
        std::fs::read(old.join("agents.json")).unwrap().as_slice(),
        old_bytes
    );
    assert_eq!(s.snapshot().resolution().selected_profile, "A");
    assert!(candidate.join("agents.json").is_file());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn raw_source_identity_is_not_replaced_by_canonical_config_digest() {
    let (_, g, actor) = setup();
    let (native, install) = fixture();
    let p = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let compact = canonical_json_bytes(&install).unwrap();
    let pretty = serde_json::to_vec_pretty(&install).unwrap();
    let a = resolve(
        &[Layer::parse(LayerKind::Installation, "agents.json", &compact).unwrap()],
        &p,
        &g,
        10,
    )
    .unwrap();
    let b = resolve(
        &[Layer::parse(LayerKind::Installation, "agents.json", &pretty).unwrap()],
        &p,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(a.resolution().roles, b.resolution().roles);
    assert_ne!(
        a.resolution().sources[0].sha256,
        b.resolution().sources[0].sha256
    );
    assert_ne!(a.digest(), b.digest());
}

#[test]
fn native_v2_agent_schema_kind_digest_and_capabilities_are_pinned() {
    let (_, payload) = fixture();
    let spec = AgentRecordKind::Config.native_spec(&[]);
    let mut envelope = critx_wire::NativeEnvelope {
        format: critx_wire::NativeFormat::V2,
        kind: spec.kind.into(),
        record_id: "agents-r1".into(),
        schema: critx_wire::SchemaBinding {
            id: spec.schema_id.into(),
            sha256: spec.schema_sha256.clone(),
        },
        producer: critx_wire::Producer {
            package: "critx-state".into(),
            version: "0.2.0".into(),
        },
        canonical_release: Some("Hephaestus".into()),
        required_capabilities: vec![],
        payload,
    };
    let bytes = canonical_json_bytes(&envelope).unwrap();
    let checked = validate_agent_record(AgentRecordKind::Config, &bytes, &[]).unwrap();
    assert_eq!(checked.raw_sha256, Digest::from_bytes(&bytes));
    assert!(validate_agent_record(AgentRecordKind::Role, &bytes, &[]).is_err());
    envelope.required_capabilities = vec!["unregistered".into()];
    assert!(
        validate_agent_record(
            AgentRecordKind::Config,
            &canonical_json_bytes(&envelope).unwrap(),
            &[]
        )
        .is_err()
    );
    envelope.required_capabilities.clear();
    envelope.schema.sha256 = critx_wire::sha256_hex(b"wrong schema");
    assert!(
        validate_agent_record(
            AgentRecordKind::Config,
            &canonical_json_bytes(&envelope).unwrap(),
            &[]
        )
        .is_err()
    );
}

#[test]
fn a_role_named_mode_does_not_erase_other_profile_assignments() {
    let (_, g, actor) = setup();
    let (mut native, mut install) = fixture();
    let mut definition = native
        .definitions
        .values()
        .next()
        .unwrap()
        .definition()
        .clone();
    definition.id = "mode".into();
    let bytes = canonical_json_bytes(&definition).unwrap();
    let reference = RawRef {
        path: "roles/mode.json".into(),
        sha256: Digest::from_bytes(&bytes),
        bytes: bytes.len() as u64,
    };
    native.register_definition(&reference, &bytes).unwrap();
    install["roles"]["mode"] = serde_json::to_value(reference).unwrap();
    install["profiles"]["A"]["mode"] = install["profiles"]["A"]["worker"].clone();
    let policy = AdmittedPolicy::admit(&g, &actor, "mission", native, 10).unwrap();
    let mut repository = empty();
    repository["role_overrides"] = json!({"mode":{"model_ref":"m1","context_ref":"ctx"}});
    let snapshot = resolve(
        &[
            layer(LayerKind::Installation, install),
            layer(LayerKind::Repository, repository),
        ],
        &policy,
        &g,
        10,
    )
    .unwrap();
    assert_eq!(model(&snapshot), "m0");
    assert_eq!(snapshot.role("mode").unwrap().assignment.model_ref, "m1");
    assert_eq!(
        snapshot
            .explain("/roles/worker/assignment/model_ref")
            .unwrap()
            .source,
        0
    );
}

#[test]
fn configuration_rejects_identifiers_that_its_resolution_cannot_represent() {
    let (_, install) = fixture();
    for pointer in [
        "/contexts/ctx/runtime",
        "/contexts/ctx/environment",
        "/contexts/ctx/retention",
        "/contexts/ctx/export_policy",
        "/models/m0/adapter",
        "/models/m0/tokenizer",
    ] {
        let mut source = install.clone();
        *source.pointer_mut(pointer).unwrap() = json!("not:a-native-id");
        assert!(
            Config::parse(&canonical_json_bytes(&source).unwrap()).is_err(),
            "{pointer}"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn a_retained_interrupted_save_stage_does_not_wedge_new_saves() {
    let path = std::env::temp_dir().join(format!(
        "critx-agents-retained-stage-{}",
        std::process::id()
    ));
    std::fs::create_dir(&path).unwrap();
    std::fs::write(
        path.join(".agents-save.stage"),
        b"retained interrupted source",
    )
    .unwrap();
    let mut store = FilesConfigStore::open(&path).unwrap();
    let target = SaveTarget {
        kind: LayerKind::User,
        path: "agents.json".into(),
        expected: None,
    };
    let bytes = canonical_json_bytes(&Config::empty()).unwrap();
    store.compare_exchange(&target, &bytes).unwrap();
    assert_eq!(std::fs::read(path.join("agents.json")).unwrap(), bytes);
    assert_eq!(
        std::fs::read(path.join(".agents-save.stage")).unwrap(),
        b"retained interrupted source"
    );
    std::fs::remove_dir_all(path).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_profile_publication_refuses_before_any_lock_or_stage() {
    let root =
        std::env::temp_dir().join(format!("critx-agents-unsupported-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let original = canonical_json_bytes(&Config::empty()).unwrap();
    std::fs::write(root.join("agents.json"), &original).unwrap();
    assert!(matches!(
        FilesConfigStore::open(&root),
        Err(AgentError::Invalid(
            "unsupported Windows native profile persistence"
        ))
    ));
    assert_eq!(std::fs::read(root.join("agents.json")).unwrap(), original);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(all(unix, feature = "review"))]
fn cli_studio_fixture(mode: &str) -> critx_workflow::lifecycle::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut cmd = std::process::Command::new("python3");
    cmd.args([
        "-B",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/studio_session.py"),
        env!("CARGO_BIN_EXE_critx-workflow"),
    ])
    .arg(dir.path())
    .args(["reviewer", mode]);
    if cfg!(feature = "mutate") {
        cmd.arg("--mutate");
    }
    assert!(cmd.status()?.success());
    Ok(())
}

/// Verifies: AC-02-1 (unplanned CLI studio).
#[cfg(all(unix, feature = "review"))]
#[test]
fn unplanned_draft_studio_saves_annotations_separately_from_edits()
-> critx_workflow::lifecycle::Result<()> {
    cli_studio_fixture("--draft-session")
}

#[cfg(all(unix, feature = "review"))]
#[test]
fn earlier_delivery_keeps_stated_person_judgement() -> critx_workflow::lifecycle::Result<()> {
    cli_studio_fixture("--earlier-delivery")
}

#[cfg(all(unix, feature = "review"))]
#[test]
fn studio_judgement_counts_in_either_waiver_order() -> critx_workflow::lifecycle::Result<()> {
    cli_studio_fixture("--waiver-orders")
}

/// Verifies: AC-01-3 (fixture verdicts and build basis; planning conflicts in `planning_freezes_only_locked_classes_and_bound_exceptions`).
#[cfg(unix)]
#[test]
fn ac_01_3_admitted_fixture_launcher_binds_critic_approval_and_delivery_judgement()
-> critx_workflow::lifecycle::Result<()> {
    admitted_fixture(RouteCase::Recover)
}

/// Verifies: AC-02-4 (outstanding finding).
#[cfg(unix)]
#[test]
fn admitted_delivery_preserves_published_remarks_and_ignores_claimed_closures()
-> critx_workflow::lifecycle::Result<()> {
    admitted_fixture(RouteCase::Finding)
}

/// Verifies: AC-02-4 (clean answer first).
#[cfg(unix)]
#[test]
fn route_package_clean_first() -> critx_workflow::lifecycle::Result<()> {
    admitted_fixture(RouteCase::Package { clean_first: true })
}

/// Verifies: AC-02-4 (blocking finding first).
#[cfg(unix)]
#[test]
fn route_package_finding_first() -> critx_workflow::lifecycle::Result<()> {
    admitted_fixture(RouteCase::Package { clean_first: false })
}

#[cfg(unix)]
#[test]
fn decide_dispatch_controls() -> critx_workflow::lifecycle::Result<()> {
    admitted_fixture(RouteCase::Controls)
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteCase {
    Recover,
    Finding,
    Package { clean_first: bool },
    Controls,
}

#[cfg(unix)]
trait FixtureField {
    fn at(&self, path: &str) -> critx_workflow::lifecycle::Result<&Value>;
    fn at_mut(&mut self, path: &str) -> critx_workflow::lifecycle::Result<&mut Value>;
}

#[cfg(unix)]
impl FixtureField for Value {
    fn at(&self, path: &str) -> critx_workflow::lifecycle::Result<&Value> {
        self.pointer(path)
            .ok_or_else(|| format!("missing fixture field {path}").into())
    }

    fn at_mut(&mut self, path: &str) -> critx_workflow::lifecycle::Result<&mut Value> {
        self.pointer_mut(path)
            .ok_or_else(|| format!("missing fixture field {path}").into())
    }
}

#[cfg(unix)]
fn decision_credit(
    root: &critx_workflow::RepositoryRoot,
    d: &Value,
) -> critx_workflow::lifecycle::Result<Value> {
    assert_eq!(*d.at("/ok")?, true, "{d}");
    let snapshot = serde_json::from_value(d.at("/result/snapshot")?.clone())?;
    let package = critx_workflow::lifecycle::open(root, "mission")?.view(&snapshot)?;
    Ok(serde_json::from_slice(
        package
            .iter()
            .find(|(k, _)| k.as_str().contains("/review-credit/"))
            .ok_or("missing fixture field")?
            .1,
    )?)
}

#[cfg(all(unix, feature = "review"))]
fn studio_issues(
    root: &critx_workflow::RepositoryRoot,
) -> critx_workflow::lifecycle::Result<Value> {
    route_studio(root, &[])
}

#[cfg(all(unix, feature = "review"))]
fn route_studio(
    root: &critx_workflow::RepositoryRoot,
    args: &[&str],
) -> critx_workflow::lifecycle::Result<Value> {
    let reply = std::process::Command::new("python3")
        .args([
            "-c",
            include_str!("route_studio.py"),
            env!("CARGO_BIN_EXE_critx-workflow"),
        ])
        .args(args)
        .current_dir(root.canonical_path())
        .output()?;
    assert!(
        reply.status.success(),
        "{}",
        String::from_utf8_lossy(&reply.stderr)
    );
    Ok(serde_json::from_slice(&reply.stdout)?)
}

#[cfg(unix)]
fn check_denied(
    root: &critx_workflow::RepositoryRoot,
    d: &Value,
    code: &str,
) -> critx_workflow::lifecycle::Result<()> {
    let credit = decision_credit(root, d)?;
    assert_eq!(*credit.at("/independent_route_met")?, false, "{credit}");
    assert!(
        credit
            .at("/acts")?
            .as_array()
            .ok_or("missing fixture field")?
            .is_empty(),
        "{credit}"
    );
    let issues = d
        .at("/result/no_witness")?
        .as_array()
        .ok_or("missing fixture field")?;
    issues.first().ok_or("no judgement reason")?;
    for issue in issues {
        assert_eq!(issue.get("code"), Some(&json!(code)));
        assert!(
            d.at("/result/reason")?
                .as_str()
                .ok_or("missing reason")?
                .contains(issue.at("/item")?.as_str().ok_or("missing item")?)
        );
    }
    Ok(())
}

#[cfg(unix)]
fn check_pins(
    root: &critx_workflow::RepositoryRoot,
    journal: &critx_state::store::FileStore,
    review: &critx_protocol::review::Review,
    attached: &impl Fn() -> Value,
) -> critx_workflow::lifecycle::Result<(std::path::PathBuf, Value)> {
    use critx_workflow::lifecycle::decide_local;
    use std::{fs, path::PathBuf};

    let origin = review.origins.first().ok_or("missing fixture origin")?;
    let receipt = origin
        .agent
        .as_ref()
        .ok_or("missing agent")?
        .route_receipt
        .as_ref()
        .ok_or("missing receipt")?;
    let receipt_path = root.canonical_path().join(receipt.key.as_str());
    let bytes = fs::read(&receipt_path)?;
    fs::remove_file(&receipt_path)?;
    let host = decide_local(root, "mission");
    check_denied(root, &host, "no_admission")?;
    fs::write(receipt_path, bytes)?;
    let name = format!("review-dispatch/{}.json", receipt.sha256);
    let external = journal.root().join(&name);
    let original = fs::read(&external)?;
    fs::remove_file(&external)?;
    check_denied(root, &attached(), "session_index_missing")?;
    fs::write(&external, &original)?;

    let local = fs::read_dir(
        PathBuf::from(std::env::var_os("XDG_STATE_HOME").ok_or("missing fixture field")?)
            .join("critx-workflow"),
    )?
    .filter_map(Result::ok)
    .map(|e| e.path())
    .find(|p| p.join(&name).is_file())
    .ok_or("missing fixture field")?;
    let index = local.join(&name);
    let mut pins: Value = serde_json::from_slice(&original)?;
    let work = root.canonical_path().join(".critx/work/mission");
    let publications = local.join("review-saves");
    fs::rename(&publications, local.join("aside"))?;
    let unconfirmed = decide_local(root, "mission");
    assert!(
        unconfirmed
            .pointer("/result/reason")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("review_unconfirmed")),
        "{unconfirmed}"
    );
    fs::rename(local.join("aside"), publications)?;
    // Select a different actual admission from this fixture's planner dispatch.
    let other = fs::read_dir(work.join("native"))?
        .filter_map(Result::ok)
        .filter_map(|e| serde_json::from_slice::<Value>(&fs::read(e.path()).ok()?).ok())
        .find(|r| r.get("role").and_then(Value::as_str) == Some("critic"))
        .ok_or("missing fixture field")?;
    *pins.at_mut("/0")? = other.at("/admission")?.clone();
    let other_pin: critx_wire::RecordRef = serde_json::from_value(pins.at("/0")?.clone())?;
    let admitted = journal.get_immutable(
        &format!("admissions/{}.json", other_pin.sha256),
        &other_pin.sha256.to_artifact_digest(),
    )?;
    fs::write(root.canonical_path().join(other_pin.key.as_str()), admitted)?;
    fs::write(&index, canonical_json_bytes(&pins)?)?;
    check_denied(root, &decide_local(root, "mission"), "no_admission")?;
    fs::write(&index, &original)?;
    Ok((index, host))
}

#[cfg(unix)]
fn anchored_history(
    r: &mut Value,
    other: &critx_wire::Bytes,
) -> critx_workflow::lifecycle::Result<()> {
    let origin = r.at("/origins/0/id")?.clone();
    let actor = r.at("/actors/0/id")?.clone();
    let anchor = json!({"document":"chapter.md","revision":other,"target":{"kind":"span","span":{"start":0,"end":1}}});
    let mut unit = r.at("/units/0")?.clone();
    *unit.at_mut("/id")? = json!("historical-unit");
    *unit.at_mut("/anchor")? = anchor.clone();
    *unit.at_mut("/subject")? = json!("chapter.md");
    r.at_mut("/units")?
        .as_array_mut()
        .ok_or("missing units")?
        .push(unit);
    *r.at_mut("/remarks")? = json!([{"id":"old-finding","origin":origin,"unit":"historical-unit","kind":"finding","severity":"blocking","text":"Historical passage","anchor":anchor,"evidence":[]}]);
    *r.at_mut("/comments")? =
        json!([{"id":"note","actor":actor,"target":{"anchor":anchor},"text":"Historical comment"}]);
    *r.at_mut("/proposals")? = json!([{"id":"edit","origin":origin,"target":anchor,"expected_sha256":other.sha256,"suggestion":{"replacement":"new"}}]);
    Ok(())
}

#[cfg(unix)]
fn alternate_draft(
    code: &str,
    r: &mut Value,
    alternate: &[u8],
    evidence: &critx_wire::Bytes,
    work: &std::path::Path,
    index: &std::path::Path,
) -> critx_workflow::lifecycle::Result<()> {
    use std::fs;
    match code {
        "claim_first" | "claim_last" => {
            let mut claim = r.at("/judgements/0")?.clone();
            claim
                .as_object_mut()
                .ok_or("missing judgement")?
                .insert("note".into(), json!("imported note"));
            let rows = r
                .at_mut("/judgements")?
                .as_array_mut()
                .ok_or("missing judgements")?;
            let i = if code == "claim_first" { 0 } else { rows.len() };
            rows.insert(i, claim);
        }
        "another_run" => *r.at_mut("/origins/0/run_id")? = json!("separate-acp-turn"),
        "source_mismatch" => {
            *r.at_mut("/origins/0/source")? = json!(critx_cert::reference(
                &critx_wire::Bytes::of(critx_wire::Key::parse("other.json")?, alternate),
                critx_wire::INVENTORY_FORMAT
            ));
        }
        "unstated_alias" | "alias_claim" => alias_draft(r, code == "alias_claim")?,
        "unsupported_claim" | "occupied_key" | "occupied_source" | "folded_key"
        | "directory_key" | "folded_anchors" | "directory_anchors" | "folded_source" => {
            r.at_mut("/origins/0")?
                .as_object_mut()
                .ok_or("missing fixture field")?
                .remove("agent");
            *r.at_mut("/evidence")? = json!([evidence]);
            if code == "folded_anchors" {
                historical_revisions(r, evidence)?;
            }
            if code == "folded_source" {
                *r.at_mut("/origins/0/source/key")? = json!("source.json");
                let mut other = r.at("/origins/0")?.clone();
                *other.at_mut("/id")? = json!("other-source");
                *other.at_mut("/run_id")? = json!("other-source-run");
                let digest = other
                    .at("/source/sha256")?
                    .as_str()
                    .ok_or("missing digest")?;
                let key = format!(".critx/work/mission/originals/{digest}/SOURCE.json");
                *other.at_mut("/source/key")? = json!(key);
                r.at_mut("/origins")?
                    .as_array_mut()
                    .ok_or("missing origins")?
                    .push(other);
                return Ok(());
            }
            if matches!(
                code,
                "folded_key" | "directory_key" | "folded_anchors" | "directory_anchors"
            ) {
                let suffix = if code.starts_with("folded_") {
                    "CHAPTER.md"
                } else {
                    "chapter.md/detail"
                };
                let key = critx_wire::Key::parse(&format!(
                    ".critx/work/mission/originals/{}/{suffix}",
                    evidence.sha256
                ))?;
                let mut other = evidence.clone();
                other.key = key;
                if code.ends_with("_anchors") {
                    anchored_history(r, &other)?;
                } else {
                    *r.at_mut("/evidence")? = json!([evidence, other]);
                }
            } else if matches!(code, "occupied_key" | "occupied_source") {
                let key = critx_wire::Key::parse(&format!(
                    ".critx/work/mission/originals/{}/chapter.md",
                    evidence.sha256
                ))?;
                if code == "occupied_source" {
                    *r.at_mut("/origins/0/source/key")? = json!(key);
                    return Ok(());
                }
                let other = critx_wire::Bytes::of(key, b"other");
                fs::write(work.join("blobs").join(other.sha256.as_str()), b"other")?;
                anchored_history(r, &other)?;
                *r.at_mut("/remarks/0/evidence")? = json!([other.key]);
                *r.at_mut("/evidence")? = json!([evidence, other]);
            }
        }
        _ => {
            r.at_mut("/origins/0/agent")?
                .as_object_mut()
                .ok_or("missing fixture field")?
                .remove("run");
            fs::remove_file(index)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn historical_revisions(
    r: &mut Value,
    evidence: &critx_wire::Bytes,
) -> critx_workflow::lifecycle::Result<()> {
    let actor = r.at("/actors/0/id")?.clone();
    let unit = r.at("/units/0/id")?.clone();
    let source: critx_wire::RecordRef = serde_json::from_value(r.at("/origins/0/source")?.clone())?;
    let mut baseline: critx_wire::Bytes =
        serde_json::from_value(r.at("/baselines/0/original")?.clone())?;
    baseline.key = serde_json::from_value(r.at("/baselines/0/path")?.clone())?;
    // These two observations concern the unit's document, not the source
    // inventory's filename or the logical document whose baseline is cited.
    *r.at_mut("/observations")? = json!([
        {"actor":actor,"unit":unit,"view":"text","observed":"opened","revision":critx_cert::raw(&source)},
        {"actor":actor,"unit":unit,"view":"text","observed":"opened","revision":baseline}
    ]);
    *r.at_mut("/evidence")? = json!([baseline]);
    let unknown = critx_wire::Bytes::of(evidence.key.clone(), b"absent endpoint");
    let before = r.at("/units/0/anchor/revision")?.clone();
    let document = r.at("/units/0/subject")?.clone();
    *r.at_mut("/edits")? = json!([{"id":"missing-endpoint","actor":actor,"document":document,
        "before":before,"after":unknown,"replacements":[{"target":{"kind":"span","span":{"start":0,"end":1}},"replacement":"X"}]}]);
    Ok(())
}

#[cfg(unix)]
fn check_historical(
    root: &critx_workflow::RepositoryRoot,
    d: &Value,
    host: &Value,
    evidence: &critx_wire::Bytes,
    old: &[u8],
) -> critx_workflow::lifecycle::Result<()> {
    use std::{fs, path::PathBuf};
    let view = critx_workflow::lifecycle::open(root, "mission")?
        .view(&serde_json::from_value(d.at("/result/snapshot")?.clone())?)?;
    assert_eq!(
        view.get(&evidence.key).ok_or("missing delivered chapter")?,
        &fs::read(root.canonical_path().join("chapter.md"))?
    );
    assert_eq!(
        view.get(&critx_wire::Key::parse(&format!(
            ".critx/work/mission/review-context/{}/{}",
            critx_wire::sha256_hex(evidence.key.as_str().as_bytes()),
            evidence.sha256
        ))?)
        .ok_or("missing historical chapter")?,
        old
    );
    let limits = critx_wire::Limits::default();
    let files = view
        .iter()
        .map(|(k, b)| critx_wire::SealedArtifact {
            key: k.as_str(),
            bytes: b,
        })
        .collect::<Vec<_>>();
    let set = critx_wire::ArtifactSet::new(&files, limits.artifacts)?;
    let reference = |name: &str| {
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(serde_json::from_value::<
            critx_wire::RecordRef,
        >(
            d.at(&format!("/result/{name}"))?.clone(),
        )?)
    };
    let examined =
        critx_protocol::review::decode(set.bind(&reference("examined_review")?)?, &limits)?;
    let requirements = critx_protocol::review::Requirements::decode(
        set.bind(&reference("requirements")?)?,
        &limits,
    )?;
    critx_protocol::review::check(&examined, &set, &requirements)?;
    if let Some(out) = std::env::var_os("WORKFLOW_REVIEW_FIXTURES") {
        let out = PathBuf::from(out).join("historical");
        fs::create_dir_all(&out)?;
        for (key, bytes) in &view {
            let path = out.join(key.as_str());
            fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
            fs::write(path, bytes)?;
        }
        let key = reference("snapshot")?.key;
        fs::write(
            out.join(
                std::path::Path::new(key.as_str())
                    .file_name()
                    .ok_or("missing inventory name")?,
            ),
            fs::read(root.canonical_path().join(key.as_str()))?,
        )?;
        fs::write(out.with_extension("decide.json"), serde_json::to_vec(d)?)?;
        fs::write(
            out.with_extension("dispatch.json"),
            serde_json::to_vec(host)?,
        )?;
    }
    #[cfg(feature = "review")]
    assert_eq!(studio_issues(root)?, *d.at("/result/no_witness")?);
    Ok(())
}

#[cfg(unix)]
fn check_occupied(
    root: &critx_workflow::RepositoryRoot,
    d: &Value,
    code: &str,
) -> critx_workflow::lifecycle::Result<()> {
    let credit = decision_credit(root, d)?;
    let snapshot = serde_json::from_value(d.at("/result/snapshot")?.clone())?;
    let bodies = critx_workflow::lifecycle::open(root, "mission")?.view(&snapshot)?;
    let input =
        serde_json::from_value::<critx_wire::RecordRef>(d.at("/result/examined_review")?.clone())?;
    let examined = critx_protocol::review::decode(
        bodies.get(&input.key).ok_or("missing examination input")?,
        &critx_wire::Limits::default(),
    )?;
    let reference: critx_wire::RecordRef = serde_json::from_value(credit.at("/review")?.clone())?;
    let published = critx_protocol::review::decode(
        bodies.get(&reference.key).ok_or("missing publication")?,
        &critx_wire::Limits::default(),
    )?;
    assert_eq!(published.evidence.len(), examined.evidence.len());
    assert_eq!(published.origins.len(), examined.origins.len());
    assert_eq!(published.remarks.len(), examined.remarks.len());
    let files = bodies
        .iter()
        .map(|(key, bytes)| critx_wire::SealedArtifact {
            key: key.as_str(),
            bytes,
        })
        .collect::<Vec<_>>();
    let limits = critx_wire::Limits::default();
    let set = critx_wire::ArtifactSet::new(&files, limits.artifacts)?;
    let requirements = serde_json::from_value(credit.at("/requirements")?.clone())?;
    let req = critx_protocol::review::Requirements::decode(set.bind(&requirements)?, &limits)?;
    let coverage = critx_protocol::review::check(&examined, &set, &req)?;
    if code == "folded_anchors" {
        assert!(coverage.unsupported_edits.contains("missing-endpoint"));
        #[cfg(feature = "review")]
        assert_eq!(studio_issues(root)?, *d.at("/result/no_witness")?);
    }
    if code == "occupied_key" || code.ends_with("_anchors") {
        check_retained_finding(&published, &examined, &bodies, &input, code)?;
    }
    if code == "occupied_source" {
        let pin = &published.origins.first().ok_or("missing source")?.source;
        let expected = critx_wire::Key::parse(&format!(
            ".critx/work/mission/review-context/{}/{}",
            critx_wire::sha256_hex(pin.key.as_str().as_bytes()),
            pin.sha256
        ))?;
        assert_eq!(
            examined.origins.first().ok_or("missing origin")?.source.key,
            expected
        );
    }
    check_denied(root, d, "unsupported_claim")
}

#[cfg(unix)]
fn check_retained_finding(
    published: &critx_protocol::review::Review,
    examined: &critx_protocol::review::Review,
    bodies: &BTreeMap<critx_wire::Key, Vec<u8>>,
    input: &critx_wire::RecordRef,
    code: &str,
) -> critx_workflow::lifecycle::Result<()> {
    let finding = examined
        .remarks
        .first()
        .ok_or("missing historical finding")?;
    assert_eq!(finding.id, "old-finding");
    let before = &published
        .remarks
        .first()
        .ok_or("missing publication finding")?
        .anchor
        .revision;
    let expected = critx_wire::Key::parse(&format!(
        ".critx/work/mission/review-context/{}/{}",
        critx_wire::sha256_hex(before.key.as_str().as_bytes()),
        before.sha256
    ))?;
    if code == "occupied_key" {
        assert_eq!(finding.evidence.as_slice(), std::slice::from_ref(&expected));
    }
    assert_eq!(finding.anchor.revision.key, expected);
    assert_eq!(
        bodies.get(&expected).map(Vec::as_slice),
        Some(if code == "occupied_key" {
            b"other".as_slice()
        } else {
            b"# Previous chapter\n".as_slice()
        })
    );
    assert!(
        examined
            .units
            .iter()
            .any(|u| u.id == "historical-unit" && u.anchor.revision.key == expected)
    );
    assert!(examined.comments.iter().any(
        |c| matches!(&c.target,critx_protocol::review::CommentTarget::Anchor(a) if a.revision.key==expected)
    ));
    assert!(
        examined
            .proposals
            .iter()
            .any(|p| p.target.revision.key == expected)
    );
    assert!(
        bodies
            .iter()
            .filter(|(k, _)| k.as_str().contains("/examination/review-"))
            .any(|(_, bytes)| {
                serde_json::from_slice::<critx_cert::Examination>(bytes).is_ok_and(|exam| {
                    exam.subjects == [critx_cert::raw(input)]
                        && exam.obligations.iter().any(|o| {
                            o.target == "old-finding"
                                && o.reason == "finding_open"
                                && o.outcome == critx_cert::Outcome::Fail
                        })
                })
            }),
        "missing open blocking obligation"
    );
    Ok(())
}

#[cfg(unix)]
fn alias_draft(r: &mut Value, judgement: bool) -> critx_workflow::lifecycle::Result<()> {
    let mut alias = r.at("/origins/0")?.clone();
    *alias.at_mut("/id")? = json!("alias");
    let mut actor = r.at("/actors/0")?.clone();
    *actor.at_mut("/id")? = json!("second-agent");
    r.at_mut("/actors")?
        .as_array_mut()
        .ok_or("missing actors")?
        .push(actor);
    *alias.at_mut("/actor")? = json!("second-agent");
    r.at_mut("/origins")?
        .as_array_mut()
        .ok_or("missing origins")?
        .push(alias);
    if judgement {
        let mut claim = r.at("/judgements/0")?.clone();
        *claim.at_mut("/origin")? = json!("alias");
        r.at_mut("/judgements")?
            .as_array_mut()
            .ok_or("missing judgements")?
            .push(claim);
        let anchor = r.at("/units/0/anchor")?.clone();
        *r.at_mut("/remarks")? = json!([{"id":"alias-finding","origin":"alias","kind":"finding","severity":"blocking","text":"Alias finding remains open","anchor":anchor,"evidence":[]}]);
    }
    Ok(())
}

#[cfg(unix)]
fn dispatch_controls(
    root: &critx_workflow::RepositoryRoot,
    journal: &critx_state::store::FileStore,
    review: &critx_protocol::review::Review,
    dispatch: &impl Fn() -> critx_workflow::lifecycle::Result<critx_wire::RecordRef>,
    draft: &impl Fn(&Value) -> critx_workflow::lifecycle::Result<Value>,
) -> critx_workflow::lifecycle::Result<()> {
    use critx_workflow::lifecycle::{
        Operation, ReviewSession, decide_local, execute, execute_in_session,
    };
    use std::fs;
    let decide = || Operation::Decide {
        work: "mission".into(),
        owner: None,
    };
    let attached =
        || execute_in_session(root, decide(), None, None, Some(&ReviewSession { journal }));
    let check = |decision: &Value, code: &str| check_denied(root, decision, code);
    check(&execute(root, decide()), "route_not_checked")?;
    let (index, host) = check_pins(root, journal, review, &attached)?;
    let local = index
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("missing host index root")?;
    let original = fs::read(&index)?;
    let work = root.canonical_path().join(".critx/work/mission");

    // Restore the fixture's pre-dispatch publication head for each alternative import.
    // Keep the actual receipt, answer, run and host statements throughout.
    let publication = work.join(format!("review/review-r{}.json", review.revision));
    let head = local.join(format!("review-saves/{}.json", review.revision));
    let originals: Vec<_> = review
        .subjects
        .iter()
        .chain(&review.baselines)
        .map(|s| s.original.clone())
        .collect();
    let alternate = critx_wire::inventory_bytes(&originals, &critx_wire::Limits::default())?;
    fs::write(root.canonical_path().join("other.json"), &alternate)?;
    let old = b"# Previous chapter\n";
    let evidence = critx_wire::Bytes::of(critx_wire::Key::parse("chapter.md")?, old);
    fs::write(work.join("blobs").join(evidence.sha256.as_str()), old)?;
    for code in [
        "claim_first",
        "claim_last",
        "another_run",
        "source_mismatch",
        "unstated_alias",
        "alias_claim",
        "no_retained_run",
        "occupied_key",
        "occupied_source",
        "folded_key",
        "directory_key",
        "folded_anchors",
        "directory_anchors",
        "folded_source",
        "unsupported_claim",
    ] {
        fs::remove_file(&publication)?;
        fs::remove_file(&head)?;
        let mut r = json!(review);
        *r.at_mut("/revision")? = json!(review.revision - 1);
        alternate_draft(code, &mut r, &alternate, &evidence, &work, &index)?;
        let saved = draft(&r)?;
        assert_eq!(*saved.at("/ok")?, true, "{code}: {saved}");
        if matches!(
            code,
            "claim_first" | "claim_last" | "unstated_alias" | "alias_claim"
        ) {
            check_claim_credit(root, &ReviewSession { journal }, &saved, code)?;
            continue;
        }
        let d = decide_local(root, "mission");
        if matches!(
            code,
            "occupied_key"
                | "occupied_source"
                | "folded_key"
                | "directory_key"
                | "folded_anchors"
                | "directory_anchors"
                | "folded_source"
        ) {
            check_occupied(root, &d, code)?;
            if code == "folded_anchors" {
                append_to_published_finding(root, &saved, &evidence, draft, local)?;
            }
            continue;
        }
        check(&d, "unsupported_claim")?;
        if code == "no_retained_run" {
            fs::write(&index, &original)?;
        }
        if code == "unsupported_claim" {
            check_historical(root, &d, &host, &evidence, old)?;
            dispatch()?;
            assert_recovered_claim(&attached())?;
        }
    }

    moved_checkout(root)
}

#[cfg(unix)]
fn append_to_published_finding(
    root: &critx_workflow::RepositoryRoot,
    saved: &Value,
    evidence: &critx_wire::Bytes,
    draft: &impl Fn(&Value) -> critx_workflow::lifecycle::Result<Value>,
    journal: &std::path::Path,
) -> critx_workflow::lifecycle::Result<()> {
    let pin: critx_wire::RecordRef = serde_json::from_value(saved.at("/result/review")?.clone())?;
    let mut next = critx_protocol::review::decode(
        &std::fs::read(root.canonical_path().join(pin.key.as_str()))?,
        &critx_wire::Limits::default(),
    )?;
    next.evidence
        .push(critx_protocol::review::Evidence::Raw(evidence.clone()));
    let appended = draft(&json!(next))?;
    assert_eq!(appended.at("/ok")?, true, "{appended}");
    let d = critx_workflow::lifecycle::decide_local(root, "mission");
    check_occupied(root, &d, "folded_anchors")?;
    // This fixture tests independent alternative successors of the same save.
    let pin: critx_wire::RecordRef =
        serde_json::from_value(appended.at("/result/review")?.clone())?;
    std::fs::remove_file(root.canonical_path().join(pin.key.as_str()))?;
    std::fs::remove_file(journal.join(format!(
        "review-saves/{}.json",
        appended.at("/result/revision")?
    )))?;
    Ok(())
}

#[cfg(unix)]
fn assert_recovered_claim(recovered: &Value) -> critx_workflow::lifecycle::Result<()> {
    assert_eq!(
        *recovered.at("/result/state")?,
        "awaiting_acceptance",
        "{recovered}"
    );
    assert!(
        recovered
            .at("/result/no_witness")?
            .as_array()
            .ok_or("missing claim history")?
            .iter()
            .all(
                |issue| issue.get("code").and_then(Value::as_str) == Some("unsupported_claim")
                    && issue.get("superseded_by").is_some_and(Value::is_string)
            )
    );
    Ok(())
}

#[cfg(unix)]
fn check_claim_credit(
    root: &critx_workflow::RepositoryRoot,
    session: &critx_workflow::lifecycle::ReviewSession<'_>,
    saved: &Value,
    code: &str,
) -> critx_workflow::lifecycle::Result<()> {
    let reference = serde_json::from_value(saved.at("/result/review")?.clone())?;
    assert!(session.credited(root, "mission", &reference)?, "{code}");
    if code == "alias_claim" {
        let decision = critx_workflow::lifecycle::decide_local(root, "mission");
        let credit = decision_credit(root, &decision)?;
        assert_eq!(credit.at("/independent_route_met")?, true);
        assert_eq!(decision.at("/result/state")?, "unfulfilled");
        assert_eq!(
            credit.at("/selected_routes")?.as_array().map(Vec::len),
            Some(1)
        );
        let snapshot = serde_json::from_value(decision.at("/result/snapshot")?.clone())?;
        let bodies = critx_workflow::lifecycle::open(root, "mission")?.view(&snapshot)?;
        let files = bodies
            .iter()
            .map(|(k, b)| critx_wire::SealedArtifact {
                key: k.as_str(),
                bytes: b,
            })
            .collect::<Vec<_>>();
        let limits = critx_wire::Limits::default();
        let set = critx_wire::ArtifactSet::new(&files, limits.artifacts)?;
        let pin = |path| -> critx_workflow::lifecycle::Result<critx_wire::RecordRef> {
            Ok(serde_json::from_value(credit.at(path)?.clone())?)
        };
        let units = critx_protocol::review::Requirements::decode(
            set.bind(&pin("/requirements")?)?,
            &limits,
        )?;
        let admission = pin("/selected_routes/0/admission")?;
        let receipt = pin("/selected_routes/0/receipt")?;
        // If both origins had selected rows, this actual dispatch would be ambiguous.
        let both = critx_protocol::review::route::route_witnesses_for(
            &reference,
            &units,
            &set,
            &admission,
            &receipt,
            &limits,
            |_| true,
        )?;
        assert!(both.values().all(|row| matches!(
            row,
            Err(critx_protocol::review::route::NoWitness::AmbiguousOrigin)
        )));
        let portable = critx_protocol::review::route::route_witnesses(
            &pin("/examined_review")?,
            &units,
            &set,
            &admission,
            &receipt,
            &limits,
        )?;
        assert!(!portable.is_empty() && portable.values().all(Result::is_ok));
    }
    Ok(())
}

#[cfg(unix)]
fn moved_checkout(root: &critx_workflow::RepositoryRoot) -> critx_workflow::lifecycle::Result<()> {
    use critx_workflow::lifecycle::decide_local;
    use std::fs;
    // A moved checkout has review files but no publication journal at its new path.
    let destination = tempfile::tempdir()?;
    let moved = destination.path().join("renamed");
    fs::rename(root.canonical_path(), &moved)?;
    let moved = critx_workflow::RepositoryRoot::open_absolute(&moved)?;
    let d = decide_local(&moved, "mission");
    assert_eq!(*d.at("/ok")?, false, "{d}");
    assert_eq!(*d.at("/error/code")?, "checkout_plan_unconfirmed");
    assert!(
        d.at("/error/message")?
            .as_str()
            .ok_or("missing fixture field")?
            .contains("original path")
    );
    assert!(d.pointer("/result/selected_routes").is_none());
    Ok(())
}

#[cfg(unix)]
use admitted::run as admitted_fixture;

#[cfg(unix)]
mod admitted {
    #[cfg(feature = "review")]
    use super::studio_issues;
    use super::{
        Action, Capability, FixtureField, RouteCase, Scope, Subject, Validity, decision_credit,
        dispatch_controls,
    };
    use critx_state::store::{CommitRequest, FileStore, StateStore, StoreKind};
    use critx_workflow::{
        RepositoryRoot,
        lifecycle::{
            Bodies, NativeCritic, Operation, Result, ReviewSession, Work, decide_local, execute,
            execute_in_session, open, owner,
        },
    };
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };
    struct Files {
        root: RepositoryRoot,
        private: tempfile::TempDir,
    }
    use super::admitted_role::Host;
    pub(super) fn run(case: RouteCase) -> Result<()> {
        // These fixtures call the library in-process. Give that process its own user directories.
        if std::env::var_os("WORKFLOW_ISOLATED_FIXTURE").is_none() {
            let config = tempfile::tempdir()?;
            let thread = std::thread::current();
            let test = thread.name().ok_or("missing fixture test name")?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .envs(crate::git_env::ENV)
                .args(["--exact", test, "--nocapture"])
                .env("WORKFLOW_ISOLATED_FIXTURE", "1")
                .env("XDG_CONFIG_HOME", config.path())
                .env("XDG_STATE_HOME", config.path().join("state"))
                .status()?;
            assert!(status.success(), "{test}: {status}");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let files = Files::prepare(
            RepositoryRoot::open_absolute(dir.path())?,
            tempfile::tempdir()?,
        )?;
        let mut host = Host::new(files.private.path(), "mission")?;
        let result = execute(&files.root, work());
        assert_eq!(*result.at("/ok")?, true, "{result}");
        host.exercise(&files, "critic", case)?;
        host.exercise(&files, "review", case)
    }

    fn work() -> Operation {
        Operation::Work(Work {
            profile: Some("release".into()),
            source: Some("plan.json".into()),
            ..Work::default()
        })
    }

    fn program(reply: &Value) -> String {
        let event = json!({"type":"message_end","message":{"role":"assistant","provider":"provider","model":"m0","stopReason":"stop","content":[{"type":"text","text":reply.to_string()}]}});
        format!(
            "#!/bin/sh\n[ -z \"${{HOME+x}}\" ] && [ \"$FIXTURE\" = selected ] || exit 19\nprintf '%s\\n' '{event}'\n"
        )
    }

    impl Files {
        fn prepare(root: RepositoryRoot, private: tempfile::TempDir) -> Result<Self> {
            let fixture = Self { root, private };
            fixture.write_plan()?;
            fixture.commit_baseline();
            Ok(fixture)
        }

        fn write_plan(&self) -> Result<()> {
            fs::create_dir(self.root.canonical_path().join(".critx"))?;
            let map = b"{\"provider/m0\":\"fixture\"}";
            let mut plan: Value =
                serde_json::from_slice(include_bytes!("fixtures/lifecycle/plan.json"))?;
            *plan.at_mut("/work_id")? = json!("mission");
            *plan.at_mut("/domain_owner")? = json!("owner");
            plan.as_object_mut().ok_or("missing plan")?.insert(
                "release".into(),
                json!({"scope":"product","candidate":"candidate.json","argument":"argument.json"}),
            );
            for key in ["candidate.json", "argument.json"] {
                plan.at_mut("/scope/outputs")?
                    .as_array_mut()
                    .ok_or("missing fixture field")?
                    .push(json!(key));
            }
            fs::write(
                self.root.canonical_path().join("candidate.json"),
                critx_wire::inventory_bytes(&[], &critx_wire::Limits::default())?,
            )?;
            fs::write(
                self.root.canonical_path().join("argument.json"),
                br#"{"format":"critx.assurance-case/2"}"#,
            )?;
            let suite = critx_runners::catalog::suite("json-syntax")?;
            let target = critx_runners::HOST;
            let cell = critx_runners::catalog::cell_id(&suite, target);
            plan.as_object_mut().ok_or("missing plan")?.insert("cells".into(), json!([{"id":cell,"units":["document"],"suite":suite.id,"features":[],"target":target}]));
            let def = "tools/json-syntax.toml";
            let pol = "tools/no-error-findings.policy.json";

            plan.at_mut("/scope/outputs")?
                .as_array_mut()
                .ok_or("missing fixture field")?
                .push(json!(pol));
            fs::create_dir(self.root.canonical_path().join("tools"))?;
            let bound = |k: &str| -> Result<critx_wire::Bytes> {
                let bytes = critx_runners::catalog::entry(k)?;
                fs::write(self.root.canonical_path().join(k), bytes)?;
                Ok(critx_wire::Bytes::of(critx_wire::Key::parse(k)?, bytes))
            };
            plan.at_mut("/criteria")?.as_array_mut().ok_or("missing fixture field")?.push(json!({"id":"AC-2","subject":"subject.json","condition":"Valid JSON.","basis":"evidence","claim":{"property":"syntax","domain":"document","strength":"V2","targets":[target]},"checks":[{"id":"syntax","definition":bound(def)?,"policy":critx_cert::reference(&bound(pol)?,"critx-cert-policy/1"),"predicate":"no-error-findings"}]}));
            plan.at_mut("/scope/outputs")?
                .as_array_mut()
                .ok_or("missing fixture field")?
                .push(json!("subject.json"));
            fs::write(self.root.canonical_path().join("subject.json"), b"{}")?;
            *plan.at_mut("/scope/subjects")? = json!([critx_wire::Bytes::of(
                critx_wire::Key::parse("subject.json")?,
                b"{}"
            )]);
            let reviewer = json!({"provider":"provider","model":"m0","family":"fixture","family_map":critx_wire::Bytes::of(critx_wire::Key::parse("families.json")?,map)});
            for row in plan
                .at_mut("/routes")?
                .as_array_mut()
                .ok_or("missing fixture field")?
            {
                *row.at_mut("/reviewer")? = reviewer.clone();
            }
            for (k, b) in [
                (
                    ".critx/workflow.json",
                    br#"{"family_map":"families.json","catalog":["tools/json-syntax.toml"]}"#
                        .as_slice(),
                ),
                ("families.json", map),
                (
                    "critx-guidelines.lock",
                    include_bytes!("../../../critx-guidelines.lock"),
                ),
                ("chapter.md", b"# Chapter\nThis chapter.\n"),
            ] {
                fs::write(self.root.canonical_path().join(k), b)?;
            }
            fs::write(
                self.root.canonical_path().join("plan.json"),
                plan.to_string(),
            )?;
            Ok(())
        }

        fn commit_baseline(&self) {
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["add", "."],
                vec![
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=f@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "base",
                ],
                vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
            ] {
                assert!(
                    crate::git_env::run(|git| git
                        .current_dir(self.root.canonical_path())
                        .args(args)
                        .status())
                    .success()
                );
            }
        }

        fn read_review(&self, rr: &Value) -> Result<critx_protocol::review::Review> {
            Ok(critx_protocol::review::decode(
                &fs::read(self.root.resolve(Path::new(
                    rr.at("/key")?.as_str().ok_or("missing fixture field")?,
                ))?)?,
                &critx_wire::Limits::default(),
            )?)
        }

        fn examined(&self, decision: &Value) -> Result<critx_protocol::review::Review> {
            let input: critx_wire::RecordRef =
                serde_json::from_value(decision.at("/result/examined_review")?.clone())?;
            let snapshot = serde_json::from_value(decision.at("/result/snapshot")?.clone())?;
            let view = open(&self.root, "mission")?.view(&snapshot)?;
            Ok(critx_protocol::review::decode(
                view.get(&input.key).ok_or("missing examined review")?,
                &critx_wire::Limits::default(),
            )?)
        }

        fn draft(&self, r: &Value) -> Result<Value> {
            fs::write(
                self.root.canonical_path().join("notes.json"),
                serde_json::to_vec(r)?,
            )?;
            Ok(execute(
                &self.root,
                Operation::Review {
                    work: "mission".into(),
                    draft: Some("notes.json".into()),
                },
            ))
        }

        fn person_draft(&self, r: &critx_protocol::review::Review, finding: bool) -> Result<Value> {
            let u = r.units.first().ok_or("missing unit")?;
            let mut notes = json!(r);
            let source = critx_wire::inventory_bytes(
                std::slice::from_ref(&u.anchor.revision),
                &critx_wire::Limits::default(),
            )?;
            fs::write(self.root.canonical_path().join("source.json"), &source)?;
            notes
                .at_mut("/actors")?
                .as_array_mut()
                .ok_or("missing fixture field")?
                .push(json!({"id":"reader","kind":"person","user":"Reader"}));
            notes.at_mut("/origins")?.as_array_mut().ok_or("missing fixture field")?.push(json!({"id":"other","actor":"reader","run_id":"notes","source":
            critx_cert::reference(&critx_wire::Bytes::of(critx_wire::Key::parse("source.json")?,&source),critx_wire::INVENTORY_FORMAT)}));
            if finding {
                for id in ["deferred", "blocker"] {
                    let mut n = json!({"id":id,"origin":"other","kind":"finding","severity":"blocking","text":id,"unit":u.id,"anchor":u.anchor,"evidence":[]});
                    if id == "blocker" {
                        *n.at_mut("/kind")? = json!("review finding");
                        n.as_object_mut()
                            .ok_or("missing finding")?
                            .insert("cites".into(), json!(["deferred"]));
                    }
                    notes
                        .at_mut("/remarks")?
                        .as_array_mut()
                        .ok_or("missing fixture field")?
                        .push(n);
                }
                *notes.at_mut("/dispositions")? = json!([{"id":"later","remark":"deferred","actor":"reader","action":{"defer":{"reason":"still open","to":"next"}}}]);
            } else {
                *notes.at_mut("/waivers")? = json!([{"actor":"reader","unit":u.id,"revision":u.anchor.revision,"item_sha256":critx_wire::sha256_hex(b"previous item"),"class":"mechanical","reason":"Imported claim"}]);
            }
            notes
                .at_mut("/judgements")?
                .as_array_mut()
                .ok_or("missing fixture field")?
                .push(
                    json!({"unit":u.id,"origin":"other","revision":u.anchor.revision,
            "item_sha256":u.item_sha256,"verdict":if finding {"finding"} else {"clean"},"remarks":if finding {vec!["blocker"]} else {vec![]}}),
                );
            let saved = self.draft(&notes)?;
            assert_eq!(*saved.at("/ok")?, true, "{saved}");
            Ok(saved.at("/result/review")?.clone())
        }

        fn check_bound_plan(&self, journal: &FileStore) -> Result<()> {
            let mut handle = open(&self.root, "mission")?;
            handle.attach_journal(journal)?;
            assert!(handle.dispatch_basis()?.is_some());
            Ok(())
        }

        fn install(&self, image: &str, correct: bool) -> Result<()> {
            let launcher = self.private.path().join("fixture");
            let config = self.private.path().join("launcher.json");
            fs::write(&launcher, image)?;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
            let digest = critx_wire::sha256_hex(if correct { image.as_bytes() } else { b"wrong" });
            fs::write(
                &config,
                json!({"executable":launcher,"sha256":digest,"environment":{"FIXTURE":"selected"}})
                    .to_string(),
            )?;
            Ok(())
        }

        fn check_critic(&self, native: &NativeCritic<'_>) -> Result<Value> {
            let revise = program(
                &json!({"verdict":"revise","findings":[{"id":"plan-scope","target":"scope","issue":"Name the output.","action":"revise"}]}),
            );
            self.install(&revise, true)?;
            let answer = execute_in_session(&self.root, work(), None, Some(native), None);
            assert_eq!(answer.at("/result/critic/state")?, "revise", "{answer}");
            let path = self.root.resolve(Path::new(
                answer
                    .at("/result/critic/verdict/key")?
                    .as_str()
                    .ok_or("missing revise verdict")?,
            ))?;
            let original = fs::read(&path)?;
            {
                let mut h = open(&self.root, "mission")?;
                h.attach_journal(native.journal)?;
                assert!(
                    h.dispatch_basis()
                        .is_err_and(|e| e.to_string() == "revise: new planning revision required")
                );
                let mut forged: Value = serde_json::from_slice(&original)?;
                *forged.at_mut("/verdict")? = json!("approve");
                *forged.at_mut("/findings")? = json!([]);
                fs::write(&path, serde_json::to_vec(&forged)?)?;
                assert!(h.dispatch_basis().is_err_and(
                    |e| e.to_string() == "no approving verdict on the current revision"
                ));
                fs::write(&path, &original)?;
            }
            let image = program(&json!({"verdict":"approve","findings":[]}));
            let mut response = Value::Null;
            for correct in [false, true] {
                self.install(&image, correct)?;
                response = execute_in_session(&self.root, work(), None, Some(native), None);
                assert_eq!(
                    *response.at("/result/critic/state")?,
                    if correct { "approve" } else { "failed" },
                    "{response}"
                );
            }
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(path)?)?.at("/verdict")?,
                "revise"
            );
            Ok(response)
        }

        fn delivery_answer(&self, case: RouteCase) -> Result<(Value, Option<PathBuf>)> {
            let mut occupied = None;
            let saved = execute(
                &self.root,
                Operation::Review {
                    work: "mission".into(),
                    draft: None,
                },
            );
            assert_eq!(*saved.at("/ok")?, true, "{saved}");
            let r = self.read_review(saved.at("/result/review")?)?;
            if case == (RouteCase::Package { clean_first: false }) {
                self.person_draft(&r, true)?;
                let decision = decide_local(&self.root, "mission");
                let reason = decision
                    .at("/result/reason")?
                    .as_str()
                    .ok_or("missing reason")?;
                assert!(
                    reason.contains("Reader’s judgement 0 has no host statement")
                        && reason.contains("Dispatch the planned reviewer: provider/m0."),
                    "{reason}"
                );
            }
            if case == RouteCase::Finding {
                let mut notes = json!(r);
                let unit = r.units.first().ok_or("missing first unit")?;
                let source = critx_wire::inventory_bytes(
                    std::slice::from_ref(&unit.anchor.revision),
                    &critx_wire::Limits::default(),
                )?;
                fs::write(self.root.canonical_path().join("source.json"), &source)?;
                *notes.at_mut("/actors")? =
                    json!([{"id":"reader","user":"Reader","kind":"person"}]);
                *notes.at_mut("/origins")? = json!([{"id":"import","actor":"reader","run_id":"notes","source":
                critx_cert::reference(&critx_wire::Bytes::of(critx_wire::Key::parse("source.json")?,&source),critx_wire::INVENTORY_FORMAT)}]);
                *notes.at_mut("/remarks")? = json!(["one","second"].map(|id| json!({"id":id,"origin":"import","kind":"finding","severity":"blocking","text":id,"anchor":unit.anchor,"evidence":[]})));
                let published = self.draft(&notes)?;
                assert_eq!(*published.at("/ok")?, true, "{published}");
                let reference = published.at("/result/review")?;
                let mut stray = self.read_review(reference)?;
                stray.revision += 1;
                stray.remarks.pop();
                let file = self
                    .root
                    .canonical_path()
                    .join(
                        reference
                            .at("/key")?
                            .as_str()
                            .ok_or("missing fixture field")?,
                    )
                    .with_file_name(format!("review-r{}.json", stray.revision));
                fs::write(&file, critx_protocol::review::canonical_bytes(&stray)?)?;
                occupied = Some(file);
            }
            let mut rows: Vec<_> = r.units.iter().map(|u| json!({"unit":u.id,
            "revision":u.anchor.revision,"item_sha256":u.item_sha256,"verdict":"clean","remarks":[]})).collect();
            if case == RouteCase::Recover {
                rows.push(rows.first().ok_or("missing judgement")?.clone());
            }
            Ok((json!(rows), occupied))
        }

        fn check_delivery(&self, native: &NativeCritic<'_>, case: RouteCase) -> Result<()> {
            let (answer, mut occupied) = self.delivery_answer(case)?;
            let image = program(&answer);
            self.install(&image, false)?;
            let error = native
                .review_delivery(&self.root, "mission")
                .unwrap_err()
                .to_string();
            assert!(if occupied.is_some() {
                error.contains("occupies the next review name")
            } else {
                error.contains("digest mismatch")
            });
            assert!(
                !self
                    .root
                    .canonical_path()
                    .join(".critx/work/mission/review-run")
                    .exists()
            );
            self.install(&image, true)?;
            if let Some(path) = occupied.take() {
                // No publisher owns an occupied immutable name. Moving the foreign file
                // aside frees the slot without making those bytes the next input.
                let before = fs::read_dir(
                    self.root
                        .canonical_path()
                        .join(".critx/work/mission/native"),
                )?
                .count();
                let refused = native
                    .review_delivery(&self.root, "mission")
                    .unwrap_err()
                    .to_string();
                assert!(
                    refused.contains(
                        path.file_name()
                            .ok_or("missing fixture field")?
                            .to_str()
                            .ok_or("missing fixture field")?
                    ) && refused.contains("Move it aside")
                );
                assert_eq!(
                    fs::read_dir(
                        self.root
                            .canonical_path()
                            .join(".critx/work/mission/native")
                    )?
                    .count(),
                    before
                );
                fs::rename(&path, path.with_file_name("unpublished.json"))?;
            }
            if case == RouteCase::Recover {
                self.stale_answer(native, &answer, &image)?;
            }
            let rr = native.review_delivery(&self.root, "mission")?;
            let review = self.read_review(&json!(rr))?;
            assert_ne!(review.judgements.len(), 0);
            let session = ReviewSession {
                journal: native.journal,
            };
            match case {
                RouteCase::Controls => dispatch_controls(
                    &self.root,
                    native.journal,
                    &review,
                    &|| native.review_delivery(&self.root, "mission"),
                    &|r| self.draft(r),
                ),
                RouteCase::Package { clean_first } => {
                    self.check_package(&rr, &review, &answer, native.journal, clean_first)
                }
                RouteCase::Finding => {
                    assert!(session.credited(&self.root, "mission", &rr)?);
                    self.check_findings(&session, &review)
                }
                RouteCase::Recover => {
                    assert!(session.credited(&self.root, "mission", &rr)?);
                    self.person_draft(&review, false)?;
                    let no_journal = tempfile::tempdir()?;
                    let foreign =
                        FileStore::open_objects(no_journal.path(), "mission", StoreKind::Mission)?;
                    assert!(
                        !ReviewSession { journal: &foreign }
                            .credited(&self.root, "mission", &rr)?
                    );
                    Ok(())
                }
            }
        }

        fn stale_answer(
            &self,
            native: &NativeCritic<'_>,
            answer: &Value,
            image: &str,
        ) -> Result<()> {
            let mut stale = answer.clone();
            *stale.at_mut("/1/item_sha256")? = json!(critx_wire::sha256_hex(b"mis-copied item"));
            self.install(&program(&stale), true)?;
            native.review_delivery(&self.root, "mission")?;
            let d = decide_local(&self.root, "mission");
            let c = decision_credit(&self.root, &d)?;
            assert_eq!(*c.at("/independent_route_met")?, false, "{c}");
            assert_eq!(*c.at("/no_witness/0/code")?, "stale_unit");
            assert!(
                c.at("/acts")?
                    .as_array()
                    .ok_or("missing fixture field")?
                    .iter()
                    .all(|act| act.get("judgement").and_then(Value::as_u64) != Some(1))
            );
            self.install(image, true)
        }

        fn check_package(
            &self,
            rr: &critx_wire::RecordRef,
            review: &critx_protocol::review::Review,
            answer: &Value,
            journal: &FileStore,
            first: bool,
        ) -> Result<()> {
            let reference = if first {
                self.person_draft(review, true)?
            } else {
                json!(rr)
            };
            let both = self.read_review(&reference)?;
            // Re-importing the publication does not invent an additional reviewer.
            let again = self.draft(&json!(both))?;
            assert_eq!(*again.at("/ok")?, true, "{again}");
            let published = again.at("/result/review")?;
            assert_eq!(self.read_review(published)?.judgements, both.judgements);
            let decide = || decide_local(&self.root, "mission");
            let d = decide();
            assert_eq!(*d.at("/ok")?, true, "{d}");
            assert_eq!(*d.at("/result/state")?, "unfulfilled");
            let snapshot = serde_json::from_value(d.at("/result/snapshot")?.clone())?;
            let package = open(&self.root, "mission")?.view(&snapshot)?;
            let credit: Value = serde_json::from_slice(
                package
                    .iter()
                    .find(|(k, _)| k.as_str().contains("/review-credit/"))
                    .ok_or("missing fixture field")?
                    .1,
            )?;
            assert_eq!(*credit.at("/independent_route_met")?, true, "{credit}");
            assert_eq!(*credit.at("/review")?, *published);
            assert_eq!(credit.at("/no_witness")?, &json!([]));
            let pins = d.at("/result/selected_routes")?;
            assert_eq!(*pins, *credit.at("/selected_routes")?);
            assert_eq!(
                *d.at("/result/examined_review")?,
                *credit.at("/examined_review")?
            );
            assert_eq!(*d.at("/result/requirements")?, *credit.at("/requirements")?);
            assert_eq!(
                pins.at("/0/witnessed")?.as_array().map(Vec::len),
                Some(both.units.len())
            );
            assert_eq!(*pins.at("/0/confirmed_by")?, "checkout-local");
            assert!(
                credit
                    .at("/acts")?
                    .as_array()
                    .ok_or("missing fixture field")?
                    .iter()
                    .all(|act| act.get("confirmed_by").and_then(Value::as_str)
                        == Some("checkout-local"))
            );
            let run = both
                .origins
                .iter()
                .find_map(|o| o.agent.as_ref())
                .ok_or("missing dispatch")?;
            let receipt = run.route_receipt.as_ref().ok_or("missing receipt")?;
            let admission = Self::check_receipts(&package, run, pins, receipt, answer, journal)?;
            self.export_package(first,&d,&package,&snapshot,published, &json!({"review":published,"requirements":credit.at("/requirements")?,"admission":admission,"receipt":receipt}))?;
            #[cfg(all(feature = "review", feature = "mcp"))]
            if !first {
                let closed = super::route_studio(&self.root, &["--close"])?;
                self.check_mcp_decision(Some(&closed))?;
            }
            // A lost run is not independent credit, even with its original journal statement.
            fs::remove_file(
                self.root.canonical_path().join(
                    run.run
                        .as_ref()
                        .ok_or("missing fixture field")?
                        .key
                        .as_str(),
                ),
            )?;
            let denied = decide();
            assert_eq!(
                *denied.at("/result/no_witness/0/code")?,
                "another_run",
                "{denied}"
            );
            Ok(())
        }

        fn check_receipts(
            package: &Bodies,
            run: &critx_protocol::review::AgentRun,
            pins: &Value,
            receipt: &critx_wire::RecordRef,
            answer: &Value,
            journal: &FileStore,
        ) -> Result<critx_wire::RecordRef> {
            let native: Value =
                serde_json::from_slice(package.get(&receipt.key).ok_or("missing receipt")?)?;
            let admission: critx_wire::RecordRef =
                serde_json::from_value(native.at("/admission")?.clone())?;
            let answer_ref: critx_wire::Bytes =
                serde_json::from_value(native.at("/answer")?.clone())?;
            let retained: Value = serde_json::from_slice(
                package
                    .get(&run.run.as_ref().ok_or("missing run")?.key)
                    .ok_or("missing retained run")?,
            )?;
            assert_eq!(*retained.at("/inputs")?, *native.at("/inputs")?);
            assert_eq!(*retained.at("/outputs")?, json!([answer_ref]));
            assert_eq!(*retained.at("/native")?, json!([receipt]));
            assert_eq!(*pins.at("/0/admission")?, json!(admission));
            assert_eq!(*pins.at("/0/receipt")?, json!(receipt));
            assert_eq!(*pins.at("/0/run")?, json!(run.run));
            assert_eq!(
                package.get(&answer_ref.key).ok_or("missing answer")?,
                answer.to_string().as_bytes()
            );
            assert_eq!(
                *package.get(&admission.key).ok_or("missing admission")?,
                journal.get_immutable(
                    &format!("admissions/{}.json", admission.sha256),
                    &admission.sha256.to_artifact_digest()
                )?
            );
            assert_eq!(
                *package.get(&receipt.key).ok_or("missing receipt")?,
                journal.get_immutable(
                    &format!("delegations/{}.json", receipt.sha256),
                    &receipt.sha256.to_artifact_digest()
                )?
            );
            Ok(admission)
        }

        fn write_package(
            &self,
            out: &Path,
            d: &Value,
            package: &Bodies,
            snapshot: &critx_wire::RecordRef,
        ) -> Result<()> {
            fs::create_dir_all(out.parent().ok_or("missing fixture field")?)?;
            fs::create_dir(out)?;
            // Host output travels separately from the examiner's package.
            fs::write(out.with_extension("decide.json"), serde_json::to_vec(d)?)?;
            for (key, bytes) in package {
                let path = out.join(key.as_str());
                fs::create_dir_all(path.parent().ok_or("missing fixture field")?)?;
                fs::write(path, bytes)?;
            }
            fs::write(
                out.join(
                    Path::new(snapshot.key.as_str())
                        .file_name()
                        .ok_or("missing inventory name")?,
                ),
                fs::read(self.root.canonical_path().join(snapshot.key.as_str()))?,
            )?;
            Ok(())
        }

        fn export_package(
            &self,
            first: bool,
            d: &Value,
            package: &Bodies,
            snapshot: &critx_wire::RecordRef,
            published: &Value,
            selection: &Value,
        ) -> Result<()> {
            if let Some(out) = std::env::var_os("WORKFLOW_REVIEW_FIXTURES") {
                let out = Path::new(&out).join(if first {
                    "clean-first"
                } else {
                    "finding-first"
                });
                self.write_package(&out, d, package, snapshot)?;
                fs::write(
                    out.join("inventory.json"),
                    fs::read(self.root.canonical_path().join(snapshot.key.as_str()))?,
                )?;
                // Counterexample for an examiner: only the claimed run changes. Keep
                // the genuine dispatch, answer, actor and selected pins untouched.
                // The publication uses its original citation keys; restore their bodies
                // only in the separate control inventory, never in the decision snapshot.
                let mut separate = self.read_review(published)?;
                let o = separate
                    .origins
                    .iter_mut()
                    .find(|o| o.agent.is_some())
                    .ok_or("missing fixture field")?;
                o.run_id = "separate-acp-turn".into();
                let bytes = critx_protocol::review::canonical_bytes(&separate)?;
                fs::write(out.join("separate.json"), &bytes)?;
                let mut entries = package
                    .iter()
                    .map(|(k, b)| critx_wire::Bytes::of(k.clone(), b))
                    .collect::<Vec<_>>();
                for origin in &separate.origins {
                    if !package.contains_key(&origin.source.key) {
                        let bytes =
                            fs::read(self.root.canonical_path().join(origin.source.key.as_str()))?;
                        fs::write(out.join(origin.source.key.as_str()), &bytes)?;
                        entries.push(critx_wire::Bytes::of(origin.source.key.clone(), &bytes));
                    }
                }
                entries.push(critx_wire::Bytes::of(
                    critx_wire::Key::parse("separate.json")?,
                    &bytes,
                ));
                fs::write(
                    out.join("separate-inventory.json"),
                    critx_wire::inventory_bytes(&entries, &critx_wire::Limits::default())?,
                )?;
                fs::write(out.join("selection.json"), serde_json::to_vec(selection)?)?;
            }
            Ok(())
        }

        fn check_findings(
            &self,
            session: &ReviewSession<'_>,
            review: &critx_protocol::review::Review,
        ) -> Result<()> {
            assert!(review.remarks.iter().any(|r| r.id == "second"));
            let decide = || {
                execute_in_session(
                    &self.root,
                    Operation::Decide {
                        work: "mission".into(),
                        owner: None,
                    },
                    None,
                    None,
                    Some(session),
                )
            };
            let open = |d: &Value, revision: u64| -> Result<()> {
                assert_eq!(*d.at("/result/state")?, "unfulfilled", "{d}");
                let path = self
                    .root
                    .canonical_path()
                    .join(".critx/work/mission/examination")
                    .join(format!(
                        "review-{}-{revision}-r1.json",
                        d.at("/result/id")?
                            .as_str()
                            .ok_or("missing fixture field")?
                    ));
                let exam: Value = serde_json::from_slice(&fs::read(path)?)?;
                assert!(
                    exam.at("/obligations")?
                        .as_array()
                        .ok_or("missing fixture field")?
                        .iter()
                        .any(
                            |o| o.get("target").and_then(Value::as_str) == Some("second")
                                && o.get("outcome").and_then(Value::as_str) == Some("fail")
                        ),
                    "{exam}"
                );
                Ok(())
            };
            let d = decide();
            open(&d, review.revision)?;
            let ignored = d
                .at("/result/ignored_review_files/0")?
                .as_str()
                .ok_or("missing fixture field")?;
            fs::remove_file(self.root.canonical_path().join(ignored))?;
            for change in ["omit", "text", "severity"] {
                let mut row = json!(review);
                match change {
                    "omit" => {
                        row.at_mut("/remarks")?
                            .as_array_mut()
                            .ok_or("missing fixture field")?
                            .pop();
                    }
                    "text" => *row.at_mut("/remarks/1/text")? = json!("changed"),
                    _ => *row.at_mut("/remarks/1/severity")? = json!("minor"),
                }
                let refused = self.draft(&row)?;
                assert_eq!(*refused.at("/ok")?, false);
                assert!(
                    refused
                        .at("/error/message")?
                        .as_str()
                        .ok_or("missing fixture field")?
                        .contains("second"),
                    "{refused}"
                );
            }
            let mut row = json!(review);
            *row.at_mut("/dispositions")? = json!([
                {"id":"prior","remark":"one","actor":"reader","action":{"reject":{"reason":"checked"}}},
                {"id":"closing","remark":"second","actor":"reader","action":{"resolve":{"reason":"checked","support":{"disposition":"prior"}}}}
            ]);
            let saved = self.draft(&row)?;
            assert_eq!(*saved.at("/ok")?, true, "{saved}");
            let decision = decide();
            let examined = self.examined(&decision)?;
            assert_eq!(examined.dispositions.len(), 0);
            assert_eq!(
                self.read_review(saved.at("/result/review")?)?
                    .dispositions
                    .len(),
                2
            );
            self.export_decision("claimed-closure", &decision)?;
            open(
                &decision,
                saved
                    .at("/result/revision")?
                    .as_u64()
                    .ok_or("missing fixture field")?,
            )
        }

        fn export_decision(&self, name: &str, decision: &Value) -> Result<()> {
            if let Some(out) = std::env::var_os("WORKFLOW_REVIEW_FIXTURES") {
                let snapshot = serde_json::from_value(decision.at("/result/snapshot")?.clone())?;
                let package = open(&self.root, "mission")?.view(&snapshot)?;
                self.write_package(&Path::new(&out).join(name), decision, &package, &snapshot)?;
            }
            Ok(())
        }

        fn check_build_basis(&self, native: &NativeCritic<'_>, response: &Value) -> Result<()> {
            let first: critx_wire::RecordRef =
                serde_json::from_value(response.at("/result/critic/verdict")?.clone())?;
            let promoted = execute_in_session(
                &self.root,
                Operation::Work(Work {
                    profile: Some("release".into()),
                    source: Some("mission".into()),
                    promote: true,
                    ..Work::default()
                }),
                None,
                Some(native),
                None,
            );
            assert_eq!(*promoted.at("/ok")?, true, "{promoted}");
            let again = execute_in_session(
                &self.root,
                Operation::Work(Work {
                    profile: Some("release".into()),
                    work_id: Some("mission".into()),
                    ..Work::default()
                }),
                None,
                Some(native),
                None,
            );
            let selected: critx_wire::RecordRef =
                serde_json::from_value(again.at("/result/critic/verdict")?.clone())?;
            assert_ne!(first, selected);
            let other = serde_json::from_value(promoted.at("/result/critic/verdict")?.clone())?;
            assert_eq!(promoted.at("/result/plan")?, again.at("/result/plan")?);
            assert_eq!(promoted.at("/result/critic/state")?, "approve");
            assert_eq!(again.at("/result/critic/state")?, "approve");
            assert_ne!(other, selected);
            self.check_frozen_head(native, &selected, &other)
        }

        fn check_frozen_head(
            &self,
            native: &NativeCritic<'_>,
            selected: &critx_wire::RecordRef,
            other: &critx_wire::RecordRef,
        ) -> Result<()> {
            let mut h = open(&self.root, "mission")?;
            h.attach_journal(native.journal)?;
            let (pr, _) = h.plan()?;
            let k = critx_wire::Key::parse("catalog.json")?;
            let pol = critx_wire::Key::parse("policy.json")?;
            let inputs = Bodies::from([
                (k.clone(), b"check".to_vec()),
                (
                    critx_wire::Key::parse("chapter.md")?,
                    fs::read(self.root.canonical_path().join("chapter.md"))?,
                ),
                (pol.clone(), b"policy".to_vec()),
            ]);
            let entries = inputs
                .iter()
                .map(|(k, b)| critx_wire::Bytes::of(k.clone(), b))
                .collect::<Vec<_>>();
            let bytes = critx_wire::inventory_bytes(&entries, &critx_wire::Limits::default())?;
            let digest = critx_wire::sha256_hex(&bytes);
            let input = critx_cert::reference(
                &critx_wire::Bytes::of(
                    critx_wire::Key::parse(&format!(
                        ".critx/work/mission/manifests/{digest}.json"
                    ))?,
                    &bytes,
                ),
                critx_wire::INVENTORY_FORMAT,
            );
            let nk = critx_wire::Key::parse("runner.json")?;
            let nr = critx_cert::reference(
                &critx_wire::Bytes::of(nk.clone(), b"receipt"),
                "fixture.runner/1",
            );
            let run = serde_json::from_value(
                json!({"work_id":"mission","id":"build","revision":1,"plan":pr,"dispatch_basis":selected,"activity":"build","role":"build","target":"fixture","inputs":input,"outputs":[],"outcome":"blocked","native":[nr],"selection":{"catalog_entry":k,"policy":pol,"parameters":{},"reader":{"id":"fixture","version":"1","build":"1"},"features":[],"subjects":{},"inputs":{},"required_outputs":[]}}),
            )?;
            let mut run: critx_protocol::Run = run;
            run.observed_commits = h.plan()?.1.observed_commits;
            assert_eq!(
                h.append_run(
                    run.clone(),
                    Bodies::from([(nk.clone(), b"receipt".to_vec())]),
                    inputs.clone()
                )
                .unwrap_err()
                .to_string(),
                "dispatch basis was not consumed before the build"
            );
            let approvals = [selected, other];
            let selected = h.dispatch_basis()?.ok_or("missing qualifying approval")?;
            assert!(approvals.contains(&&selected));
            run.dispatch_basis = Some(selected.clone());
            let git = |args: &[&str]| -> Result<()> {
                let ok = crate::git_env::run(|git| {
                    git.args(args)
                        .current_dir(self.root.canonical_path())
                        .status()
                });
                if !ok.success() {
                    return Err("fixture git command failed".into());
                }
                Ok(())
            };
            git(&["switch", "--detach", "-q"])?;
            git(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "new observed head",
            ])?;
            assert_eq!(
                h.append_run(
                    run.clone(),
                    Bodies::from([(nk.clone(), b"receipt".to_vec())]),
                    inputs.clone()
                )
                .unwrap_err()
                .to_string(),
                "checkout commit changed after the dispatch basis"
            );
            git(&["switch", "-q", "main"])?;
            self.dispatch_fixture_build(&h, run, nk, inputs, &selected)?;
            drop(h);
            self.check_later_approval(native, approvals)
        }

        fn dispatch_fixture_build(
            &self,
            h: &critx_workflow::lifecycle::WorkHandle<'_>,
            mut run: critx_protocol::Run,
            nk: critx_wire::Key,
            inputs: Bodies,
            selected: &critx_wire::RecordRef,
        ) -> Result<()> {
            let archive = crate::git_env::run(|git| {
                git.args(["archive", "HEAD", "chapter.md"])
                    .current_dir(self.root.canonical_path())
                    .output()
            });
            assert!(archive.status.success() && !archive.stdout.is_empty());
            let output = critx_wire::Key::parse("chapter.tar")?;
            run.outcome = critx_protocol::Outcome::Completed;
            run.outputs
                .push(critx_wire::Bytes::of(output.clone(), &archive.stdout));
            run.tool_receipt = Some(serde_json::from_value(
                json!({"tool":{"id":"git-archive","version":"fixture","sha256":critx_wire::sha256_hex(b"git archive HEAD chapter.md")},"argv":["archive","HEAD","chapter.md"],"configuration":{},"inputs":{},"outputs":{"archive":[output]},"termination":{"code":archive.status.code()},"coverage":[],"omissions":[]}),
            )?);
            let built = h.append_run(
                run,
                Bodies::from([(nk, b"receipt".to_vec()), (output, archive.stdout)]),
                inputs,
            )?;
            let record: Value = serde_json::from_slice(&fs::read(
                self.root.resolve(Path::new(built.key.as_str()))?,
            )?)?;
            assert_eq!(*record.at("/dispatch_basis")?, json!(selected));
            Ok(())
        }

        fn check_later_approval(
            &self,
            native: &NativeCritic<'_>,
            approvals: [&critx_wire::RecordRef; 2],
        ) -> Result<()> {
            let build = self
                .root
                .resolve(Path::new(".critx/work/mission/run/build-r1.json"))?;
            let record: Value = serde_json::from_slice(&fs::read(build)?)?;
            let later = execute_in_session(
                &self.root,
                Operation::Work(Work {
                    profile: Some("release".into()),
                    work_id: Some("mission".into()),
                    ..Work::default()
                }),
                None,
                Some(native),
                None,
            );
            assert_eq!(later.at("/result/critic/state")?, "approve", "{later}");
            let later = later.at("/result/critic/verdict")?;
            assert!(!approvals.iter().any(|v| json!(v) == *later));
            let mut earlier = record;
            *earlier.at_mut("/dispatch_basis")? = later.clone();
            earlier
                .as_object_mut()
                .ok_or("missing build")?
                .remove("format");
            let mut h = open(&self.root, "mission")?;
            h.attach_journal(native.journal)?;
            let Err(error) = h.append_run(
                serde_json::from_value(earlier)?,
                Bodies::new(),
                Bodies::new(),
            ) else {
                return Err("a later approval credited the earlier build".into());
            };
            assert_eq!(
                error.to_string(),
                "dispatch basis was not consumed before the build"
            );
            Ok(())
        }

        fn check_catalog(&self, journal: &FileStore) -> Result<()> {
            let dispatch = || -> Result<Value> {
                #[cfg(feature = "cli")]
                {
                    let out = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
                        .args(["run", "mission"])
                        .current_dir(self.root.canonical_path())
                        .output()?;
                    Ok(serde_json::from_slice(&out.stdout)?)
                }
                #[cfg(not(feature = "cli"))]
                {
                    Ok(execute(&self.root, Operation::Run("mission".into())))
                }
            };
            let subject = self.root.canonical_path().join("subject.json");
            fs::write(&subject, b"not JSON")?;
            let failed = dispatch()?;
            assert_eq!(*failed.at("/result/exit")?, 1, "{failed}");
            assert_eq!(
                failed.at("/result/runs")?.as_array().map(Vec::len),
                Some(1),
                "{failed}"
            );
            let before = execute_in_session(
                &self.root,
                Operation::Decide {
                    work: "mission".into(),
                    owner: None,
                },
                None,
                None,
                Some(&ReviewSession { journal }),
            );
            assert_eq!(
                *before.at("/result/results/AC-2/status")?,
                "unmet",
                "{before}"
            );
            {
                // A later pass must not clear a failure on the bytes delivered.
                // The assessment fixture also supplies conflicting runs on identical input.
                fs::write(&subject, b"{}")?;
                let retry = dispatch()?;
                assert_eq!(*retry.at("/result/exit")?, 0, "{retry}");
                fs::write(&subject, b"not JSON")?;
                let unchanged = execute_in_session(
                    &self.root,
                    Operation::Decide {
                        work: "mission".into(),
                        owner: None,
                    },
                    None,
                    None,
                    Some(&ReviewSession { journal }),
                );
                assert_eq!(
                    *unchanged.at("/result/results/AC-2/status")?,
                    "unmet",
                    "{unchanged}"
                );
            }
            fs::write(&subject, br#"{"changed":true}"#)?;
            let ran = dispatch()?;
            assert_eq!(*ran.at("/result/exit")?, 0, "{ran}");
            assert_eq!(
                ran.at("/result/runs")?.as_array().map(Vec::len),
                Some(1),
                "{ran}"
            );
            // The installed policy is both a base input and an unchanged deliverable.
            let file = self
                .root
                .canonical_path()
                .join("tools/no-error-findings.policy.json");
            let saved = fs::read(&file)?;
            fs::remove_file(&file)?;
            let absent = execute_in_session(
                &self.root,
                Operation::Decide {
                    work: "mission".into(),
                    owner: None,
                },
                None,
                None,
                Some(&ReviewSession { journal }),
            );
            assert_eq!(
                *absent.at("/result/missing_outputs")?,
                json!(["tools/no-error-findings.policy.json"]),
                "{absent}"
            );
            assert_eq!(
                *absent.at("/result/results/AC-2/status")?,
                "unmet",
                "{absent}"
            );
            fs::write(file, saved)?;
            Ok(())
        }

        fn check_recovery(&self, journal: &FileStore) -> Result<Value> {
            let decision = execute_in_session(
                &self.root,
                Operation::Decide {
                    work: "mission".into(),
                    owner: None,
                },
                None,
                None,
                Some(&ReviewSession { journal }),
            );
            assert_eq!(
                *decision.at("/result/state")?,
                "awaiting_acceptance",
                "{decision}"
            );
            let credit = decision_credit(&self.root, &decision)?;
            let reason = decision
                .at("/result/reason")?
                .as_str()
                .ok_or("missing reason")?;
            assert!(!reason.contains("earns no credit"), "{reason}");
            let examined = self.examined(&decision)?;
            assert!(
                examined.waivers.is_empty()
                    && examined.judgements.iter().all(|j| j.origin != "other")
            );
            let published = self.read_review(credit.at("/review")?)?;
            assert!(
                published.judgements.iter().any(|j| j.origin == "other")
                    && published.waivers.len() == 1
            );
            assert_eq!(*credit.at("/independent_route_met")?, true, "{credit}");
            assert_eq!(*credit.at("/no_witness/0/code")?, "stale_unit");
            let stale = credit.at("/no_witness/0")?;
            assert!(stale.at("/superseded_by")?.is_string());
            assert!(
                stale
                    .at("/message")?
                    .as_str()
                    .is_some_and(|s| s.contains("no action needed"))
            );
            assert!(
                !decision
                    .at("/result/reason")?
                    .as_str()
                    .ok_or("missing reason")?
                    .contains("stale_unit")
            );
            #[cfg(feature = "review")]
            assert_eq!(studio_issues(&self.root)?, *credit.at("/no_witness")?);
            assert!(
                credit
                    .at("/selected_routes")?
                    .as_array()
                    .ok_or("missing fixture field")?
                    .iter()
                    .all(|p| p.get("confirmed_by").and_then(Value::as_str)
                        == Some("attached-session"))
            );
            assert_eq!(
                *decision.at("/result/results/AC-2/status")?,
                "accepted_on_evidence"
            );
            self.export_decision("recovery", &decision)?;
            Ok(decision)
        }

        // The same delivery has a published verification run and an approving critic.
        // The stdio decision cannot count either; the checkout decision can.
        #[cfg(all(feature = "cli", feature = "mcp"))]
        #[tokio::main(flavor = "current_thread")]
        async fn check_mcp_decision(&self, closed: Option<&Value>) -> Result<()> {
            let config = std::env::var_os("XDG_CONFIG_HOME").ok_or("missing private config")?;
            let (client, child) = crate::mcp_client::connect(
                &["--root".as_ref(), self.root.canonical_path().as_os_str()],
                Path::new(&config),
            )
            .await
            .map_err(|e| e.to_string())?;
            let (text, err) = crate::mcp_client::called(
                &client,
                "critx_workflow_decide",
                json!({"work":"mission"}),
            )
            .await
            .map_err(|e| e.to_string())?;
            client.cancel().await?;
            assert!(
                tokio::time::timeout(std::time::Duration::from_secs(5), child.wait_with_output())
                    .await??
                    .status
                    .success()
            );
            let decision: Value = serde_json::from_str(&text)?;
            assert!(!err, "{decision}");
            assert_eq!(*decision.at("/result/state")?, "blocked");
            assert_eq!(
                *decision.at("/result/results/AC-2/reason")?,
                "no journal attached to confirm a critic approval"
            );
            assert_eq!(*decision.at("/result/results/AC-2/support")?, json!([]));
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
                .args(["decide", "mission"])
                .current_dir(self.root.canonical_path())
                .output()?;
            let local: Value = serde_json::from_slice(&output.stdout)?;
            assert_eq!(local.at("/result/plan")?, decision.at("/result/plan")?);
            assert_eq!(
                *local.at("/result/results/AC-2/status")?,
                "accepted_on_evidence"
            );
            assert!(local.at("/result/results/AC-2/support/1")?.is_object());
            if let Some(closed) = closed {
                assert_eq!(
                    *decision.at("/result/unreceipted_closures")?,
                    json!([closed])
                );
                assert!(local.pointer("/result/unreceipted_closures").is_none());
                for (record, counted) in [(&local, true), (&decision, false)] {
                    assert_eq!(
                        self.examined(record)?.dispositions.iter().any(|d| {
                            Some(d.id.as_str()) == closed.get("decision").and_then(Value::as_str)
                        }),
                        counted
                    );
                }
                let reason = decision
                    .at("/result/reason")?
                    .as_str()
                    .ok_or("missing reason")?;
                assert!(reason.contains("Closing decisions are not counted without a review session; run critx-workflow decide WORK in the checkout that saved the review."));
                assert!(!reason.contains("Decide it in the studio"));
            }
            Ok(())
        }

        fn decision_reference(&self, decision: &Value) -> Result<critx_wire::RecordRef> {
            let key = critx_wire::Key::parse(&format!(
                ".critx/work/mission/decision/{}-r{}.json",
                decision
                    .at("/id")?
                    .as_str()
                    .ok_or("missing fixture field")?,
                *decision.at("/revision")?
            ))?;
            Ok(critx_cert::reference(
                &critx_wire::Bytes::of(
                    key.clone(),
                    &fs::read(self.root.canonical_path().join(key.as_str()))?,
                ),
                critx_protocol::Decision::FORMAT,
            ))
        }
    }
    impl Host {
        fn exercise(&mut self, files: &Files, role: &str, case: RouteCase) -> Result<()> {
            let (dispatch, policy) = self.admit(role)?;
            let config = files.private.path().join("launcher.json");
            let native = NativeCritic {
                dispatch: &dispatch,
                policy: &policy,
                governance: &self.gov,
                journal: &self.journal,
                launcher_config: &config,
            };
            if role == "critic" {
                let response = files.check_critic(&native)?;
                files.check_build_basis(&native, &response)?;
                files.check_bound_plan(&self.journal)?;
                files.check_catalog(&self.journal)
            } else {
                #[cfg(all(feature = "cli", feature = "mcp"))]
                if case == RouteCase::Recover {
                    files.check_mcp_decision(None)?;
                }
                files.check_delivery(&native, case)?;
                if case == RouteCase::Recover {
                    files.check_bound_plan(&self.journal)?;
                    let decision = files.check_recovery(&self.journal)?;
                    self.check_owner(files, &decision)?;
                }
                Ok(())
            }
        }

        fn grant(
            &mut self,
            source: &[u8],
            rr: &critx_wire::RecordRef,
            action: Action,
        ) -> Result<Capability> {
            let scope = Scope {
                mission: "mission".into(),
                resource: rr.sha256.to_string(),
                action,
                destination: Some("owner".into()),
                artifact: Some(critx_wire::Digest::from_bytes(source)),
            };
            let id = format!("instruction-{}", critx_wire::sha256_hex(source));
            let a = self.trust.attest_authority(
                &self.gov,
                &self.actor,
                scope.clone(),
                Validity {
                    not_before: self.time,
                    expires: self.time + 600_000,
                    revoked: false,
                },
                self.time,
            )?;
            self.gov.issue_authority_grant(
                &a,
                &id,
                Subject::Principal("owner".into()),
                self.time,
            )?;
            self.actor = self.trust.authenticate(
                "owner",
                1,
                self.time,
                self.gov.mission().policy_generation,
                self.gov.mission().entity_generation,
            )?;
            let control = self.gov.authorize(&self.actor, &self.manage, self.time)?;
            let head = self.journal.head()?;
            self.journal.commit(CommitRequest::mission(
                &id,
                head.as_ref(),
                &critx_state::records::encode(self.gov.mission())?,
                &control,
                &self.gov,
                self.time,
            ))?;
            Ok(self.gov.authorize(&self.actor, &scope, self.time)?)
        }

        fn check_owner(&mut self, files: &Files, decision: &Value) -> Result<()> {
            let pending = files.decision_reference(decision.at("/result")?)?;
            let input = critx_wire::canonical_json_bytes(
                &json!({"owner":"owner","decision":pending,"answers":{"AC-1":true}}),
            )?;
            let cap = self.grant(&input, &pending, Action::DomainAccept)?;
            let owner = owner::NativeOwner {
                mission: &self.journal,
                trust: &self.trust,
                capability: &cap,
                now: self.time,
            };
            let accepted = owner::accept(&files.root, "mission", &input, Some(&owner))?;
            assert_eq!(*accepted.at("/state")?, "fulfilled");
            assert!(owner::accept(&files.root, "mission", &input, Some(&owner)).is_err());
            // The recorder can bind this journaled successor. No answer is recorded here.
            let basis = owner::judged(
                &files.root,
                "mission",
                &files.root,
                &files.root.canonical_path().join("out"),
            )?;
            assert_eq!(basis.decision, files.decision_reference(&accepted)?);
            Ok(())
        }
    }
}
