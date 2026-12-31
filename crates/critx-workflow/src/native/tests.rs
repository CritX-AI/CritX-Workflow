//! Synthetic registrations are confined to this test binary. These tests exercise
//! actual disposable native files/anchors/CAS; they do not qualify any executable.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "isolated native ledger behavior regressions"
)]
use super::*;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    sync::atomic::{AtomicU64, Ordering},
};
#[path = "../../../critx-runners/tests/support/mod.rs"]
mod engine_fixture;
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "critx-facade-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn decoded_helper_metadata_is_closed_and_does_not_create_native_scope() {
    let root = Root::new();
    let file = InstalledFile {
        path: root.0.join("selected-helper"),
        binding: binding("helper", "native-file/1", b"inert"),
    };
    let metadata = InstalledMappingHelpers {
        directory: root.0.join("mapping-helpers"),
        uidmap: file.clone(),
        gidmap: file,
    };
    let mut value = serde_json::to_value(&metadata).unwrap();
    let decoded: InstalledMappingHelpers = serde_json::from_value(value.clone()).unwrap();
    assert!(!decoded.directory.exists());
    assert!(decoded.native().validate().is_err());
    assert!(!decoded.directory.exists());
    value.as_object_mut().unwrap().remove("uidmap");
    assert!(serde_json::from_value::<InstalledMappingHelpers>(value).is_err());
    let mut value = serde_json::to_value(metadata).unwrap();
    value["path"] = Value::String("/usr/bin".into());
    assert!(serde_json::from_value::<InstalledMappingHelpers>(value).is_err());
}
#[test]
fn prior_installation_format_is_not_an_enrollment_alias() {
    let (_root, host, _prepared) = installed();
    let mut installation = host.installation().clone();
    installation.format = "critx-workflow-installation/1".into();
    let rejected = Root::new();
    assert!(matches!(
        NativeProvider::install(&rejected.0, &installation),
        Err(Error::Invalid)
    ));
    assert!(!rejected.0.join("enrollment.json").exists());
}
fn journal(
    originals: &critx_runners::engine::RoundInputs,
    dispatch: critx_runners::engine::Dispatch,
) -> Vec<u8> {
    let mut round = critx_runners::engine::RoundInputs::default();
    round.sets = originals.sets.clone();
    let admission = critx_runners::engine::Admission::read(
        &critx_wire::Key::parse("plan.json").unwrap(),
        round,
        &Default::default(),
        dispatch,
    )
    .unwrap();
    admission.journal_objects().next().unwrap().1.to_vec()
}
fn installed() -> (Root, NativeProvider, PreparedPlan) {
    let root = Root::new();
    let mut fixture = engine_fixture::Fixture::new();
    let time = now().unwrap();
    let principal = principal(rustix::process::geteuid().as_raw());
    let mut policy: critx_runners::engine::PolicyDefinition = decode(
        &fixture
            .held
            .iter()
            .find(|(r, _)| r == &fixture.policy)
            .unwrap()
            .1,
        1024 * 1024,
    )
    .unwrap();
    policy.issuer = principal.clone();
    let bytes = critx_wire::canonical_json_bytes(&policy).unwrap();
    let reference = binding(
        "policy",
        critx_runners::engine::PolicyDefinition::FORMAT,
        &bytes,
    );
    let held = fixture
        .held
        .iter_mut()
        .find(|(r, _)| r == &fixture.policy)
        .unwrap();
    *held = (reference.clone(), bytes);
    fixture.policy = reference;
    fixture.plan.authority.principal = principal.clone();
    fixture.plan.authority.issuer = principal;
    fixture.plan.authority.policy = fixture.policy.clone();
    fixture.plan.created_at_ms = time;
    fixture.plan.expires_at_ms = time + 60_000;
    fixture.plan.authority.expires_at_ms = time + 60_000;
    let qualifications = fixture
        .qualifications
        .iter()
        .map(|q| QualificationRecord {
            capability: q.capability.clone(),
            implementation: q.implementation.clone(),
            environment: q.environment.clone(),
            profile: q.profile.clone(),
            runtime: q.runtime.clone(),
            target: q.target.clone(),
            class: q.class,
            evidence: q.evidence.clone(),
            observed_at_ms: time,
            expires_at_ms: time + 60_000,
            limits: q.limits.clone(),
            controls: q.controls.clone(),
            maximum_parallel: q.maximum_parallel,
        })
        .collect();
    let bytes = journal(&fixture.originals(), fixture.plan.clone());
    for &(k, b) in critx_protocol::BUILTIN_PROFILES {
        fixture
            .held
            .push((binding(k, critx_protocol::Profile::FORMAT, b), b.to_vec()));
    }
    let installation = Installation {
        format: "critx-workflow-installation/2".into(),
        mission: "examination".into(),
        executor: fixture.runtime.executor,
        profile: fixture.runtime.profile,
        ledger: fixture.runtime.ledger,
        provider: fixture.runtime.provider,
        policy: fixture.policy,
        registry: fixture.registry,
        artifacts: fixture
            .held
            .iter()
            .map(|(r, b)| CapturedArtifact::capture(r.id.clone(), r.format.clone(), b).unwrap())
            .collect(),
        definitions: fixture
            .plan
            .stages
            .iter()
            .map(|c| ArtifactBinding::catalog(&c.definition))
            .collect(),
        qualifications,
        local: vec![],
        remote: None,
        plan_ttl_ms: 60_000,
    };
    #[cfg(feature = "engine-bridge")]
    let installation = {
        let mut installation = installation;
        installation.artifacts.push(
            CapturedArtifact::capture(
                "native-dependency-inventory".into(),
                "cargo-lock/1".into(),
                include_bytes!("../../../../Cargo.lock"),
            )
            .unwrap(),
        );
        installation
    };
    NativeProvider::install(&root.0, &installation).unwrap();
    let mut host = NativeProvider::load(&root.0).unwrap();
    host.authorize_plan(
        &bytes,
        time + 60_000,
        &[
            Permission::Admit,
            Permission::Execute,
            Permission::Pause,
            Permission::Resume,
            Permission::Cancel,
        ],
    )
    .unwrap();
    host.refresh().unwrap();
    let artifacts = installation
        .artifacts
        .iter()
        .map(CapturedArtifact::open)
        .collect::<Result<Vec<_>>>()
        .unwrap();
    let plan = host
        .compile(bytes.into_boxed_slice(), &artifacts, now().unwrap())
        .unwrap();
    (root, host, PreparedPlan { plan, artifacts })
}
fn reserve_fixture(
    host: &mut NativeProvider,
    prepared: &PreparedPlan,
) -> Result<AdmissionDisposition> {
    // The fixture deliberately cannot pass the production runnable-host gate.
    // Exercise the real engine/files reducer directly, then the facade's actual
    // read/control/recovery APIs. No executor or successful process is mocked.
    host.refresh()?;
    let time = now()?;
    let read = host.capability(Permission::Read, None, time)?;
    let admit = host.capability(
        Permission::Admit,
        Some(&prepared.plan.binding().digest),
        time,
    )?;
    let mut store = host.store()?;
    let head = store.head(&host.governance, &read, time)?;
    let supplied = supplied(&prepared.artifacts);
    let sources = ArtifactSet::new(&supplied, evidence_limits().artifact_limits()).unwrap();
    let context = critx_runners::engine::AdmissionContext {
        registry: &host.registry,
        runtime: &host.runtime,
        semantic_preferences: &prepared.plan.plan().semantic_preferences,
        governance: &host.governance,
        gates: &[],
        now_ms: time,
    };
    #[cfg(feature = "engine-bridge")]
    host.retain_compiled_mapping(&prepared.plan)?;
    match prepared
        .plan
        .reserve_files(&mut store, &head, &sources, &admit, &context)?
    {
        Publication::Published(_) => Ok(AdmissionDisposition::Admitted),
        Publication::Replayed(_) => Ok(AdmissionDisposition::AlreadyKnown),
        _ => Err(Error::Unresolved),
    }
}
#[test]
fn original_reserved_job_retains_identity_without_a_terminal_receipt() {
    let (_root, mut host, prepared) = installed();
    assert!(host.admit_local(&prepared, Delivery::SubmitOnly).is_err());
    assert!(host.project_job("attempt").is_err());
    assert_eq!(
        reserve_fixture(&mut host, &prepared).unwrap(),
        AdmissionDisposition::Admitted
    );
    let first = host.observation("attempt").unwrap();
    assert!(!first.execution.terminal());
    assert!(host.terminal("attempt").unwrap().is_none());
    assert_eq!(
        host.admit_local(&prepared, Delivery::SubmitOnly)
            .unwrap()
            .admission,
        AdmissionDisposition::AlreadyKnown
    );
    let repeated = host.observation("attempt").unwrap();
    assert_eq!(first.operation_id, repeated.operation_id);
    assert_eq!(first.plan, repeated.plan);
    assert!(host.terminal("attempt").unwrap().is_none());
}
#[test]
fn controls_use_current_cas_and_retained_replay_receipts_on_original_ledger() {
    let (root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let initial = host.project_job("attempt").unwrap();
    let pause = NativeJobIntent {
        attempt: "attempt".into(),
        request: "pause-original".into(),
        action: ControlAction::Pause,
        expected_state_sha256: initial.state_sha256,
    };
    let first = host.apply_intent(&pause).unwrap();
    assert!(first.requested && first.applied && first.reconciled);
    assert!(!first.observed_stop);
    assert_eq!(first, host.apply_intent(&pause).unwrap());
    let stale = NativeJobIntent {
        attempt: "attempt".into(),
        request: "stale-cancel".into(),
        action: ControlAction::Cancel,
        expected_state_sha256: pause.expected_state_sha256.clone(),
    };
    assert!(matches!(host.apply_intent(&stale), Err(Error::Conflict)));
    drop(host);
    let mut reopened = NativeProvider::load(&root.0).unwrap();
    assert_eq!(first, reopened.apply_intent(&pause).unwrap());
    let projected = reopened.project_job("attempt").unwrap();
    assert_eq!(projected.operation.operation_id, "operation");
    assert!(projected.operation.pause_latched);
    assert!(projected.operation.receipt.is_none());
}
#[test]
fn changed_request_action_cannot_replace_original_control() {
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let projected = host.project_job("attempt").unwrap();
    let mut intent = NativeJobIntent {
        attempt: "attempt".into(),
        request: "same-request".into(),
        action: ControlAction::Pause,
        expected_state_sha256: projected.state_sha256,
    };
    host.apply_intent(&intent).unwrap();
    intent.action = ControlAction::Cancel;
    assert!(matches!(host.apply_intent(&intent), Err(Error::Conflict)));
    assert_eq!(
        host.project_job("attempt").unwrap().operation.controls["same-request"].action,
        ControlAction::Pause
    );
}
#[test]
fn revocation_blocks_new_controls_but_not_original_status_or_results() {
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let grant = format!(
        "grant-{}-pause",
        &prepared.plan.binding().digest.as_str()[7..39]
    );
    host.revoke_grant(&grant).unwrap();
    let projection = host.project_job("attempt").unwrap();
    let intent = NativeJobIntent {
        attempt: "attempt".into(),
        request: "revoked-pause".into(),
        action: ControlAction::Pause,
        expected_state_sha256: projection.state_sha256,
    };
    assert!(matches!(host.apply_intent(&intent), Err(Error::Denied)));
    assert!(host.project_job("attempt").is_ok());
    assert!(host.terminal("attempt").unwrap().is_none());
}
#[test]
fn replayed_original_plan_cannot_change_attempt_or_payload() {
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let mut plan = prepared.plan.plan().clone();
    plan.request = "different-request".into();
    let mut value: Value = serde_json::from_slice(
        prepared
            .plan
            .admission()
            .journal_objects()
            .next()
            .unwrap()
            .1,
    )
    .unwrap();
    value["dispatch"] = serde_json::to_value(plan).unwrap();
    let bytes = critx_wire::canonical_json_bytes(&value).unwrap();
    assert!(matches!(
        host.authorize_plan(
            &bytes,
            prepared.plan.plan().authority.expires_at_ms,
            &[Permission::Admit, Permission::Execute]
        ),
        Err(Error::Denied)
    ));
    assert_eq!(
        host.project_job("attempt").unwrap().operation.request,
        "reserve"
    );
}

#[test]
fn admission_retains_original_complete_sources_without_preparation_buffers() {
    let (_root, mut host, mut prepared) = installed();
    let input = prepared
        .plan
        .admission()
        .inputs()
        .iter()
        .find(|r| r.id == "policy")
        .unwrap()
        .clone();
    reserve_fixture(&mut host, &prepared).unwrap();
    host.artifacts.clear();
    prepared.artifacts.clear();
    let projection = host.project_job(&prepared.plan.plan().attempt).unwrap();
    let read = host
        .capability(Permission::Read, None, now().unwrap())
        .unwrap();
    let store = host.store().unwrap();
    let original = store
        .body(&input, &host.governance, &read, now().unwrap())
        .unwrap();
    assert!(input.matches(&original));
    let closure = host
        .original_artifacts(&store, &projection.operation, &read, now().unwrap())
        .unwrap();
    assert!(
        closure
            .iter()
            .any(|a| a.binding == input && input.matches(&a.bytes))
    );
}

#[test]
fn missing_original_source_prevents_native_admission_publication() {
    let (_root, mut host, prepared) = installed();
    let input = prepared
        .plan
        .admission()
        .inputs()
        .iter()
        .find(|r| r.id == "policy")
        .unwrap();
    let filtered = prepared
        .artifacts
        .iter()
        .filter(|a| a.binding.id != input.id)
        .map(|a| OwnedArtifact {
            binding: a.binding.clone(),
            bytes: a.bytes.clone(),
        })
        .collect::<Vec<_>>();
    let bytes = prepared
        .plan
        .admission()
        .journal_objects()
        .next()
        .unwrap()
        .1;
    assert!(
        host.compile(bytes.into(), &filtered, now().unwrap())
            .is_err()
    );
    let time = now().unwrap();
    let read = host.capability(Permission::Read, None, time).unwrap();
    let store = host.store().unwrap();
    let (_, found) = store
        .find_operation(&prepared.plan.plan().attempt, &host.governance, &read, time)
        .unwrap();
    assert!(found.is_none());
}

#[test]
fn matching_original_submission_is_lookup_and_changed_plan_conflicts() {
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let original = host.project_job(&prepared.plan.plan().attempt).unwrap();
    let matching = host.admit_local(&prepared, Delivery::SubmitOnly).unwrap();
    assert_eq!(matching.admission, AdmissionDisposition::AlreadyKnown);
    assert!(matching.terminal.is_none());
    assert_eq!(
        original.state_sha256,
        host.project_job(&original.operation.attempt)
            .unwrap()
            .state_sha256
    );
    let key = critx_wire::Key::parse("plan.json").unwrap();
    let mut round = critx_runners::engine::RoundInputs::default();
    round.sets = prepared.plan.admission().originals().sets.clone();
    let baseline = round
        .sets
        .get_mut(&critx_protocol::ViewId::Baseline(key.clone()))
        .unwrap();
    let mut revised: Value = serde_json::from_slice(&baseline[&key]).unwrap();
    revised["objective"] = "Changed fixture objective".into();
    let body = critx_wire::canonical_json_bytes(&revised).unwrap();
    baseline.insert(key.clone(), body.clone().into());
    let bytes = journal(&round, prepared.plan.plan().clone());
    let mut artifacts = prepared.artifacts;
    let plan = artifacts
        .iter_mut()
        .find(|a| a.binding.id == key.as_str())
        .unwrap();
    plan.binding = binding(key.as_str(), critx_protocol::Plan::FORMAT, &body);
    plan.bytes = body.into();
    let changed = PreparedPlan {
        plan: host
            .compile(bytes.into_boxed_slice(), &artifacts, now().unwrap())
            .unwrap(),
        artifacts,
    };
    host.authorize_compiled(
        &changed.plan,
        changed.plan.plan().authority.expires_at_ms,
        &[Permission::Admit, Permission::Execute],
    )
    .unwrap();
    assert!(matches!(
        host.admit_local(&changed, Delivery::SubmitOnly),
        Err(Error::Conflict)
    ));
    assert_eq!(
        original.state_sha256,
        host.project_job(&original.operation.attempt)
            .unwrap()
            .state_sha256
    );
}

#[cfg(feature = "engine-bridge")]
fn engine_binding(host: NativeProvider) -> engine_bridge::NativeEngineBinding {
    use engine_bridge::*;
    use regen_core::BindingStorage;
    use regen_host::engine::Binding;
    use regen_state::wire::BytesIdentity;
    let implementation = BindingStorage::new(
        "critx-workflow",
        env!("CARGO_PKG_VERSION"),
        &host.enrollment.binary.as_str()[7..],
    )
    .unwrap();
    let descriptor = NativeDescriptor {
        format: "critx-workflow.engine-binding/1".into(),
        implementation: implementation.clone(),
        package: BytesIdentity {
            sha256: host.enrollment.binary.as_str()[7..].into(),
            bytes: fs::metadata(std::env::current_exe().unwrap())
                .unwrap()
                .len(),
        },
        dependency_inventory: host
            .artifacts
            .iter()
            .find(|a| a.binding.id == "native-dependency-inventory")
            .unwrap()
            .binding
            .clone(),
        license: env!("CARGO_PKG_LICENSE").into(),
        notices: vec![],
        control_payload: control_intent_profile().unwrap(),
        control_receipt: control_receipt_profile().unwrap(),
        capabilities: vec!["pause".into(), "resume".into(), "cancel".into()],
        maximum_intent_bytes: 65536,
    };
    let descriptor_bytes = critx_wire::canonical_json_bytes(&descriptor).unwrap();
    let common = |name: &str| {
        let schema = regen_core::CommonContract::V1;
        BindingStorage::new(name, schema.version(), schema.digest()).unwrap()
    };
    let binding = Binding {
        descriptor: BindingStorage::new(
            "critx-native-engine",
            "1.0.0",
            &regen_core::sha256(&descriptor_bytes),
        )
        .unwrap(),
        projection_schema: common("regen.engine-projection"),
        intent_schema: common("regen.engine-intent"),
        receipt_schema: common("regen.engine-receipt"),
        subscription_schema: common("regen.engine-subscription"),
        implementation,
    };
    NativeEngineBinding::new(host, binding, descriptor_bytes).unwrap()
}

#[cfg(feature = "engine-bridge")]
#[test]
fn frozen_generic_bridge_preserves_native_control_bytes_and_same_id_reconciliation() {
    use regen_core::{ArtifactStorage, NeverCancel};
    use regen_host::engine::{self, Bounds, Bridge};
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let original = host.project_job(&prepared.plan.plan().attempt).unwrap();
    let native = engine_binding(host);
    let read = native.read_authority(&original.operation.attempt).unwrap();
    let source = &prepared
        .artifacts
        .iter()
        .find(|a| a.binding.id == prepared.plan.plan().stages[0].definition.key.as_str())
        .unwrap();
    let profile = regen_core::BindingStorage::new(
        "critx-workflow.engine-view",
        "1.0.0",
        regen_core::sha256(engine_bridge::VIEW_PROFILE),
    )
    .unwrap();
    let source_ref = ArtifactStorage::capture(
        &source.binding.id,
        &source.binding.format,
        "application/octet-stream",
        profile.clone(),
        &source.bytes,
    )
    .unwrap();
    assert_eq!(
        native
            .artifact_bytes(&original.operation.attempt, &source_ref, &read)
            .unwrap(),
        source.bytes.as_ref()
    );
    let relabeled = ArtifactStorage::capture(
        "different-occurrence",
        &source.binding.format,
        "application/octet-stream",
        profile,
        &source.bytes,
    )
    .unwrap();
    assert!(
        native
            .artifact_bytes(&original.operation.attempt, &relabeled, &read)
            .is_err()
    );
    let pause = native
        .action_authority(&original.operation.attempt, ControlAction::Pause)
        .unwrap();
    let bounds = Bounds::default();
    let bridge = Bridge::new(native, bounds, &NeverCancel).unwrap();
    let first = bridge
        .snapshot(
            &original.operation.attempt,
            &read,
            now().unwrap() / 1000,
            &NeverCancel,
        )
        .unwrap();
    let second = bridge
        .snapshot(
            &original.operation.attempt,
            &read,
            now().unwrap() / 1000,
            &NeverCancel,
        )
        .unwrap();
    let projection = engine::Projection::decode(
        &first.bytes,
        &Bounds::default(),
        now().unwrap() / 1000,
        &NeverCancel,
    )
    .unwrap();
    let repeated = engine::Projection::decode(
        &second.bytes,
        &Bounds::default(),
        now().unwrap() / 1000,
        &NeverCancel,
    )
    .unwrap();
    if projection.epoch == repeated.epoch && projection.revision == repeated.revision {
        assert_eq!(first.bytes, second.bytes);
    }
    let payload = critx_wire::canonical_json_bytes(&NativeJobIntent {
        attempt: original.operation.attempt.clone(),
        request: "engine-pause".into(),
        action: ControlAction::Pause,
        expected_state_sha256: original.state_sha256,
    })
    .unwrap();
    let schema = engine_bridge::control_intent_profile().unwrap();
    let intent = engine::Intent {
        format: "regen.engine-intent/1".into(),
        engine: bridge.binding().clone(),
        request_id: "engine-pause".into(),
        actor_correlation: "test-operator".into(),
        session_correlation: "test-session".into(),
        target_id: original.operation.attempt.clone(),
        action_id: "pause".into(),
        payload: engine::BoundDocument {
            artifact: ArtifactStorage::capture(
                "pause-payload",
                "native-control",
                "application/json",
                schema.clone(),
                &payload,
            )
            .unwrap(),
            schema,
        },
        expected_epoch: repeated.epoch,
        expected_revision: repeated.revision,
        expected_projection_sha256: regen_core::sha256(&second.bytes),
    };
    let bytes = critx_wire::canonical_json_bytes(&intent).unwrap();
    let response = bridge
        .submit(&bytes, &payload, &pause, &NeverCancel)
        .unwrap();
    let receipt =
        engine::Receipt::decode(&response.bytes, &Bounds::default(), &NeverCancel).unwrap();
    let applied = receipt.applied.as_ref().unwrap();
    let body = response
        .artifacts
        .iter()
        .find(|a| a.identity.with_view(|v| applied.artifact.matches(v)))
        .unwrap();
    let actual: ControlReceipt = decode(&body.bytes, 1024 * 1024).unwrap();
    assert!(actual.requested && actual.applied && actual.reconciled);
    assert_eq!(actual.action, ControlAction::Pause);
    let retained = bridge
        .reconcile(
            "engine-pause",
            &regen_core::sha256(&bytes),
            &original.operation.attempt,
            &read,
            &NeverCancel,
        )
        .unwrap();
    assert_eq!(response.bytes, retained.bytes);
    let mut changed = intent;
    changed.actor_correlation = "different-actor".into();
    let changed = critx_wire::canonical_json_bytes(&changed).unwrap();
    assert!(
        bridge
            .submit(&changed, &payload, &pause, &NeverCancel)
            .is_err()
    );
    assert!(
        bridge
            .reconcile(
                "engine-pause",
                &regen_core::sha256(&changed),
                &original.operation.attempt,
                &read,
                &NeverCancel
            )
            .is_err()
    );
}

#[test]
fn neutral_job_reads_keep_original_identity_and_control_still_requires_native_lookup() {
    let (_root, mut host, prepared) = installed();
    reserve_fixture(&mut host, &prepared).unwrap();
    let original = host.project_job("attempt").unwrap();
    match host
        .job(JobRequest {
            id: "attempt",
            result: false,
            control: None,
        })
        .unwrap()
    {
        JobOutcome::Status(observation) => {
            assert_eq!(observation.plan, original.operation.plan);
            assert_eq!(observation.provider, original.provider);
            assert_eq!(observation.ledger, original.ledger);
            assert_eq!(observation.state_sha256, original.state_sha256);
        }
        _ => panic!("status changed response kind"),
    }
    match host
        .job(JobRequest {
            id: "attempt",
            result: true,
            control: None,
        })
        .unwrap()
    {
        JobOutcome::Result {
            observation,
            terminal,
        } => {
            assert_eq!(observation.operation_id, original.operation.operation_id);
            assert!(terminal.is_none());
        }
        _ => panic!("result changed response kind"),
    }
    assert!(matches!(
        host.job(JobRequest {
            id: "attempt",
            result: false,
            control: Some(JobControl {
                action: ControlAction::Pause,
                request_id: "untrusted".into(),
                expected_state_sha256: original.state_sha256.clone(),
                authority_binding: "evidence-asserted-authority"
            })
        }),
        Err(Error::Denied)
    ));
    assert_eq!(
        host.project_job("attempt").unwrap().state_sha256,
        original.state_sha256
    );
}
