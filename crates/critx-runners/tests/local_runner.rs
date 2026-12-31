#![forbid(unsafe_code)]
#![cfg(all(feature = "local-exec", target_os = "linux", target_arch = "x86_64"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "bounded isolated regression fixtures"
)]
mod support;
use critx_runners::engine::{
    AdmissionContext, CompiledPlan, EngineError, EvidenceLimits, EvidenceRequirements, local::*,
};
use critx_state::{
    execution::{ExecutionStore, FileAnchor, StepAdmission},
    store::Publication,
};
use critx_state::{
    ledger::Permission,
    runtime::{
        ArtifactBinding, ExecutionLimits, ExecutionState, MAX_ARTIFACTS, MAX_RECORD_BYTES,
        ReconciliationState,
    },
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use support::*;

struct PrivateRoot(PathBuf);
impl PrivateRoot {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "critx-local-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
    fn child(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        path
    }
}
impl Drop for PrivateRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[derive(Debug)]
struct FixtureReader(critx_protocol::Reader);
impl ReportReader for FixtureReader {
    fn identity(&self) -> &critx_protocol::Reader {
        &self.0
    }
    fn passed(
        &self,
        _: &critx_runners::engine::Stage,
        raw: &[u8],
        _: &ArtifactSet<'_>,
    ) -> Result<bool> {
        let v = critx_wire::parse_bounded_json(raw, critx_state::runtime::limits())?;
        Ok(v == serde_json::json!({"members":{"case":true},"scope":"original","complete":true}))
    }
}
fn registration(f: &Fixture, plan: &CompiledPlan) -> LocalRegistration {
    let check = plan.check("a").unwrap();
    let descriptor = check.registered().descriptor();
    let environment = ToolEnvironment {
        id: "native".into(),
        requested: vec![],
        observed: vec![],
        os: "linux".into(),
        architecture: "x86_64".into(),
        kernel: None,
        runtime: None,
        locale: "C".into(),
        timezone: "UTC".into(),
        clock: "synthetic".into(),
        seed: None,
        variables: vec![],
        inputs: vec![],
        configurations: vec![],
        mounts: vec![],
        network: vec![],
        devices: vec![],
        secret_bindings: vec![],
        isolation_profile: "fixture".into(),
        unknowns: vec![],
        limitations: vec![],
    };
    LocalRegistration {
        reader: std::sync::Arc::new(FixtureReader(check.definition().selection.reader.clone())),
        registration: descriptor.registration.clone(),
        capability: check.registered().binding().clone(),
        manifest: binding(
            "native-invocation",
            "critx-local-registration/2",
            b"unqualified",
        ),
        tool: HostFile {
            path: PathBuf::from("/native-test/tool"),
            binding: descriptor.implementation.clone(),
        },
        runtime: HostFile {
            path: PathBuf::from("/native-test/podman"),
            binding: binding("runtime", "native-elf/1", b"synthetic"),
        },
        mapping_helpers: MappingHelpers {
            directory: PathBuf::from("/native-test/mapping-helpers"),
            uidmap: HostFile {
                path: PathBuf::from("/native-test/newuidmap"),
                binding: binding("uidmap", "native-elf/1", b"unqualified uidmap"),
            },
            gidmap: HostFile {
                path: PathBuf::from("/native-test/newgidmap"),
                binding: binding("gidmap", "native-elf/1", b"unqualified gidmap"),
            },
        },
        runtime_dependencies: vec![],
        runtime_version_stdout: b"synthetic; never executed\n".to_vec(),
        runtime_arguments: BTreeMap::new(),
        runtime_environment: BTreeMap::new(),
        image: critx_wire::Digest::from_bytes(b"synthetic image").to_string(),
        arguments: vec![Argument::Literal("--result=/output/result.json".into())],
        outputs: vec![],
        result_file: "result.json".into(),
        result_id: "result:a".into(),
        observed_environment: environment,
        qualification: RuntimeQualification {
            evidence: f.qualifications[0].evidence.clone(),
            runtime: binding("runtime", "native-elf/1", b"synthetic"),
            capability: check.registered().binding().clone(),
            image: critx_wire::Digest::from_bytes(b"synthetic image").to_string(),
            profile: "fixture".into(),
            class: critx_runners::engine::ExecutorClass::TrustedNative,
            observed_at_ms: 1,
            expires_at_ms: 1000,
            limits: ExecutionLimits::reference(),
            cgroup_v2_cpu_memory_pids: false,
            read_only_mounts_and_root: false,
            no_network_devices_or_sockets: false,
            timeout_and_descendant_stop: false,
            fixed_runtime_dependency_closure: false,
        },
    }
}
#[test]
fn unsupported_profile_does_not_probe_or_discover_the_nonexistent_tool() {
    let f = Fixture::new();
    let registry = f.registry();
    let plan = f.compile(&registry).unwrap();
    assert!(matches!(
        LocalRunner::prepare(
            registration(&f, &plan),
            &plan,
            "a",
            10,
            EvidenceLimits::FILES,
            EvidenceRequirements {
                maximum_object_bytes: 1024,
                maximum_total_bytes: 4096,
                maximum_objects: 4
            }
        ),
        Err(LocalError::Unsupported(_))
    ));
}
#[test]
fn native_manifest_binds_argv_environment_and_output_mapping() {
    let f = Fixture::new();
    let registry = f.registry();
    let plan = f.compile(&registry).unwrap();
    let original = registration(&f, &plan);
    let original_bytes = original.manifest_bytes().unwrap();
    let mut changed = original.clone();
    changed
        .arguments
        .push(Argument::Literal("; this is one literal argument".into()));
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed
        .runtime_environment
        .insert("PATH".into(), "/untrusted".into());
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.result_file = "other.json".into();
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.mapping_helpers.directory = PathBuf::from("/different-private-scope");
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.mapping_helpers.uidmap.path = PathBuf::from("/different-selected-uidmap");
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.mapping_helpers.uidmap.binding.digest =
        critx_wire::Digest::from_bytes(b"changed uidmap");
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.mapping_helpers.gidmap.path = PathBuf::from("/different-selected-gidmap");
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let mut changed = original.clone();
    changed.mapping_helpers.gidmap.binding.bytes += 1;
    assert_ne!(original_bytes, changed.manifest_bytes().unwrap());
    let projection: serde_json::Value = serde_json::from_slice(&original_bytes).unwrap();
    assert_eq!(projection["format"], "critx-local-registration/2");
    assert_eq!(
        projection["mapping_helpers"]["directory"],
        "/native-test/mapping-helpers"
    );
    assert_eq!(
        projection["mapping_helpers"]["uidmap"]["binding"]["digest"],
        original.mapping_helpers.uidmap.binding.digest.as_str()
    );
    assert_eq!(
        projection["mapping_helpers"]["gidmap"]["binding"]["bytes"],
        original.mapping_helpers.gidmap.binding.bytes
    );
    assert_ne!(SANDBOX_PROFILE, TRUSTED_NATIVE_PROFILE);
}
#[test]
fn ordinary_directories_and_shared_or_linked_roots_cannot_assert_output_quotas() {
    let root = PrivateRoot::new();
    let work = root.child("work");
    let output = root.child("output");
    let scratch = root.child("scratch");
    assert!(OwnedRoots::claim(work.clone(), output.clone(), scratch.clone(), 4096, 4096).is_err());
    assert!(
        OwnedRoots::claim(
            work.clone(),
            work.clone(),
            scratch.clone(),
            u64::MAX,
            u64::MAX
        )
        .is_err()
    );
    let linked = root.0.join("linked");
    symlink(&output, &linked).unwrap();
    assert!(OwnedRoots::claim(work, linked, scratch, u64::MAX, u64::MAX).is_err());
}
#[test]
fn cpu_envelope_bounds_aggregate_quota_and_rejects_unenforceable_quantums() {
    for wall_ms in [1000, 10_000, 600_000] {
        let mut limits = ExecutionLimits::reference();
        limits.wall_ms = wall_ms;
        limits.cpu_ms = wall_ms;
        let quota = cpu_quota(&limits).unwrap();
        let periods = (limits.wall_ms + limits.cancel_grace_ms).div_ceil(100) + 2;
        assert!(quota >= 1000);
        assert!(quota * periods <= limits.cpu_ms * 1000);
    }
    let mut limits = ExecutionLimits::reference();
    limits.cpu_ms = 1;
    assert!(matches!(
        cpu_quota(&limits),
        Err(LocalError::Unsupported(_))
    ));
    limits = ExecutionLimits::reference();
    limits.wall_ms = 999;
    assert!(cpu_quota(&limits).is_err());
    limits = ExecutionLimits::reference();
    limits.log_bytes = 1;
    assert!(cpu_quota(&limits).is_err());
}
#[test]
fn cancellation_acknowledgment_is_not_observed_stop_or_successful_completion() {
    assert!(!observed_stop(true, true, true, Some(0)));
    assert!(!observed_stop(true, false, true, Some(137)));
    assert!(!observed_stop(true, true, false, Some(137)));
    assert!(!observed_stop(false, true, true, Some(137)));
    assert!(observed_stop(true, true, true, Some(137)));
}
#[test]
fn complete_native_evidence_reserves_declared_outputs_without_lowering_quotas() {
    let mut limits = ExecutionLimits::reference();
    limits.output_bytes = 512 * 1024 * 1024;
    let outputs = vec![OutputFile {
        name: "report.bin".into(),
        id: "report".into(),
        format: "report/1".into(),
        maximum_bytes: 512 * 1024 * 1024 - MAX_RECORD_BYTES as u64,
    }];
    let required =
        local_evidence_requirements(&limits, 1024 * 1024, 1024 * 1024, 10, &outputs).unwrap();
    assert_eq!(
        required.maximum_total_bytes,
        512 * 1024 * 1024
            + 1024 * 1024
            + limits.log_bytes
            + 3 * MAX_RECORD_BYTES as u64
            + 192 * 1024
    );
    assert_eq!(required.maximum_objects, 33);
    assert!(matches!(
        EvidenceLimits::FILES.admit(required),
        Err(EngineError::Capacity(_))
    ));
    assert!(matches!(
        EvidenceLimits::POSTGRES.admit(required),
        Err(EngineError::Capacity(_))
    ));
    assert!(local_evidence_requirements(&limits, u64::MAX, 1, 10, &outputs).is_err());
    assert!(local_evidence_requirements(&limits, 0, 0, MAX_ARTIFACTS, &outputs).is_err());
    assert!(local_evidence_requirements(&limits, 0, 0, usize::MAX, &outputs).is_err());
}
#[test]
fn enrolled_output_capacity_always_includes_the_protocol_result_record() {
    let result_bytes = MAX_RECORD_BYTES as u64;
    assert_eq!(enrolled_output_ceiling(&[]).unwrap(), result_bytes);
    let mut outputs = vec![OutputFile {
        name: "report.json".into(),
        id: "report".into(),
        format: "report/1".into(),
        maximum_bytes: 4096,
    }];
    assert_eq!(
        enrolled_output_ceiling(&outputs).unwrap(),
        result_bytes + 4096
    );
    outputs.push(OutputFile {
        name: "trace.bin".into(),
        id: "trace".into(),
        format: "trace/1".into(),
        maximum_bytes: 8192,
    });
    assert_eq!(
        enrolled_output_ceiling(&outputs).unwrap(),
        result_bytes + 4096 + 8192
    );
}
#[test]
fn enrolled_output_capacity_rejects_overflow_including_the_result_reservation() {
    let mut outputs = vec![OutputFile {
        name: "report.bin".into(),
        id: "report".into(),
        format: "report/1".into(),
        maximum_bytes: u64::MAX - MAX_RECORD_BYTES as u64,
    }];
    assert_eq!(enrolled_output_ceiling(&outputs).unwrap(), u64::MAX);
    outputs[0].maximum_bytes += 1;
    assert!(matches!(
        enrolled_output_ceiling(&outputs),
        Err(LocalError::Bound(_))
    ));
    outputs[0].maximum_bytes -= 1;
    outputs.push(OutputFile {
        name: "extra.bin".into(),
        id: "extra".into(),
        format: "extra/1".into(),
        maximum_bytes: 1,
    });
    assert!(matches!(
        enrolled_output_ceiling(&outputs),
        Err(LocalError::Bound(_))
    ));
}
#[test]
fn complete_evidence_agreement_exposes_exact_fit_and_each_backend_shortfall() {
    let mut limits = ExecutionLimits::reference();
    limits.output_bytes = 512 * 1024 * 1024;
    limits.log_bytes = 4096;
    let mut outputs = vec![OutputFile {
        name: "report.bin".into(),
        id: "report".into(),
        format: "report/1".into(),
        maximum_bytes: 4096,
    }];
    let required = local_evidence_requirements(&limits, 1024, 1024, 1, &outputs).unwrap();
    assert!(EvidenceLimits::POSTGRES.admit(required).is_ok());
    let exact = EvidenceLimits {
        maximum_object_bytes: required.maximum_object_bytes,
        maximum_total_bytes: required.maximum_total_bytes,
        maximum_objects: required.maximum_objects,
    };
    assert!(exact.admit(required).is_ok());
    assert!(matches!(
        EvidenceLimits {
            maximum_total_bytes: exact.maximum_total_bytes - 1,
            ..exact
        }
        .admit(required),
        Err(EngineError::Capacity(_))
    ));
    assert!(matches!(
        EvidenceLimits {
            maximum_object_bytes: exact.maximum_object_bytes - 1,
            ..exact
        }
        .admit(required),
        Err(EngineError::Capacity(_))
    ));
    assert!(matches!(
        EvidenceLimits {
            maximum_objects: exact.maximum_objects - 1,
            ..exact
        }
        .admit(required),
        Err(EngineError::Capacity(_))
    ));
    outputs[0].maximum_bytes = 8 * 1024 * 1024 + 1;
    assert!(
        EvidenceLimits::POSTGRES
            .admit(local_evidence_requirements(&limits, 0, 0, 0, &outputs).unwrap())
            .is_err()
    );
    outputs[0].maximum_bytes = 4096;
    limits.log_bytes = 32 * 1024 * 1024;
    assert!(
        EvidenceLimits::POSTGRES
            .admit(local_evidence_requirements(&limits, 0, 0, 0, &outputs).unwrap())
            .is_err()
    );
    limits.log_bytes = 4096;
    assert!(
        EvidenceLimits::POSTGRES
            .admit(
                local_evidence_requirements(&limits, 64 * 1024 * 1024, 4096, 1, &outputs).unwrap()
            )
            .is_err()
    );
}
#[test]
fn durable_replay_revocation_pause_cancel_and_original_deadline_remain_shared() {
    let root = PrivateRoot::new();
    let mut f = Fixture::new();
    f.grant(Permission::Admit, 1000);
    f.grant(Permission::Execute, 20);
    let registry = f.registry();
    let plan = f.compile(&registry).unwrap();
    let anchor = FileAnchor::open(
        root.0.join("anchor"),
        "ledger",
        "examination",
        &f.runtime.provider,
    )
    .unwrap();
    let mut store = ExecutionStore::open(
        root.0.join("ledger"),
        anchor,
        "ledger",
        "examination",
        f.runtime.provider.clone(),
    )
    .unwrap();
    let actor = f.actor();
    let read = f
        .governance
        .authorize(&actor, &store.scope(Permission::Read, None), 10)
        .unwrap();
    let admit = f
        .governance
        .authorize(&actor, &plan.required_scope(Permission::Admit), 10)
        .unwrap();
    let execute = f
        .governance
        .authorize(&actor, &plan.required_scope(Permission::Execute), 10)
        .unwrap();
    assert!(matches!(
        store.initialize(&actor, &f.governance, 10).unwrap(),
        Publication::Published(_)
    ));
    let supplied = f.supplied();
    let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
    let context = AdmissionContext {
        registry: &registry,
        runtime: &f.runtime,
        semantic_preferences: &f.plan.semantic_preferences,
        governance: &f.governance,
        gates: &[],
        now_ms: 10,
    };
    let head = store.head(&f.governance, &read, 10).unwrap();
    let reserved = plan
        .reserve_files(&mut store, &head, &sources, &admit, &context)
        .unwrap();
    let head = match reserved {
        Publication::Published(receipt) => receipt.head,
        _ => panic!("reservation not committed"),
    };
    let admission = plan
        .begin_files(
            &mut store,
            &head,
            "a",
            "local-delivery",
            "local-worker",
            1000,
            &execute,
            &context,
        )
        .unwrap();
    let permit = match admission {
        StepAdmission::Ready { permit, .. } => permit,
        _ => panic!("no durable permit"),
    };
    let identity = permit.read_identity();
    let native = store
        .observe_permit(&identity, &f.governance, &read, 10)
        .unwrap();
    assert_eq!(native.activities["a"].fence, permit.fence());
    let other_root = PrivateRoot::new();
    let other_anchor = FileAnchor::open(
        other_root.0.join("anchor"),
        "ledger",
        "examination",
        &f.runtime.provider,
    )
    .unwrap();
    let mut other = ExecutionStore::open(
        other_root.0.join("ledger"),
        other_anchor,
        "ledger",
        "examination",
        f.runtime.provider.clone(),
    )
    .unwrap();
    assert!(matches!(
        other.initialize(&actor, &f.governance, 10).unwrap(),
        Publication::Published(_)
    ));
    assert!(
        other
            .observe_permit(&identity, &f.governance, &read, 10)
            .is_err()
    );
    // Replaying the same native request yields no new permit, even with its original CAS head.
    assert!(matches!(
        plan.begin_files(
            &mut store,
            &head,
            "a",
            "local-delivery",
            "local-worker",
            1000,
            &execute,
            &context
        )
        .unwrap(),
        StepAdmission::Known(_)
    ));
    let (_, mut operation, _) = store
        .operation("attempt", &f.governance, &read, 10)
        .unwrap();
    assert_eq!(
        continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).unwrap(),
        LiveControl::Continue
    );
    // Natural expiry does not revoke this already admitted original step, but a
    // fresh admission with the expired grant is rejected before any new effect.
    assert!(
        plan.validate_authority(&f.governance, &execute, Permission::Execute, 30)
            .is_err()
    );
    operation.pause_latched = true;
    assert_eq!(
        continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).unwrap(),
        LiveControl::Pause
    );
    operation.pause_latched = false;
    assert_eq!(
        continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).unwrap(),
        LiveControl::Continue
    );
    operation.pause_latched = true;
    operation.cancellation_latched = true;
    assert_eq!(
        continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).unwrap(),
        LiveControl::Cancel
    );
    operation.cancellation_latched = false;
    assert!(
        continuation_control(
            &plan,
            &permit,
            &operation,
            &f.governance,
            &execute,
            permit.deadline_ms()
        )
        .is_err()
    );
    operation.activities.get_mut("a").unwrap().fence += 1;
    assert!(continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).is_err());
    operation.activities.get_mut("a").unwrap().fence -= 1;
    f.trust.revoke("owner").unwrap();
    assert!(continuation_control(&plan, &permit, &operation, &f.governance, &execute, 30).is_err());
    assert!(
        store
            .observe_permit(&identity, &f.governance, &read, 30)
            .is_err()
    );
}
#[test]
fn exit_zero_cannot_hide_missing_population_report_or_truncation() {
    let f = Fixture::new();
    let plan = f.compile(&f.registry()).unwrap();
    let stage = plan.check("a").unwrap().definition();
    let reg = registration(&f, &plan);
    let report = serde_json::json!({"members":{"case":true},"scope":"original","complete":true});
    for (value, missing, truncated, passes) in [
        (report.clone(), false, false, true),
        (report.clone(), true, false, false),
        (report, true, true, false),
        (
            serde_json::json!({"members":{},"scope":"original","complete":true}),
            false,
            false,
            false,
        ),
        (
            serde_json::json!({"members":{"case":true},"scope":"other","complete":true}),
            false,
            false,
            false,
        ),
        (
            serde_json::json!({"members":{"case":true},"scope":"original","complete":false}),
            false,
            false,
            false,
        ),
        (
            serde_json::json!({"members":{"case":false},"scope":"original","complete":true}),
            false,
            false,
            false,
        ),
    ] {
        let raw = critx_wire::canonical_json_bytes(&value).unwrap();
        let result = binding("report.json", "application/json", &raw);
        let env = binding("native.json", "application/json", b"{}");
        let artifacts = vec![
            RetainedArtifact {
                binding: result.clone(),
                bytes: raw,
                path: PathBuf::new(),
            },
            RetainedArtifact {
                binding: env.clone(),
                bytes: b"{}".to_vec(),
                path: PathBuf::new(),
            },
        ];
        let mut capture = ProcessCapture {
            check: stage.stage_id.clone(),
            activity: stage.activity.clone(),
            effect: stage.effect.clone(),
            delivery: 1,
            fence: 1,
            definition: ArtifactBinding::catalog(&stage.definition),
            environment_requested: env.clone(),
            environment_observed: Some(env),
            result: (!missing).then_some(result),
            result_schema: plan
                .check("a")
                .unwrap()
                .registered()
                .descriptor()
                .result_schema
                .clone(),
            process: ProcessObservation {
                exit_code: Some(0),
                signal: None,
                timed_out: false,
                stop_requested: false,
                stop_observed: false,
            },
            outputs: vec![],
            logs: vec![],
            missing: vec![],
            truncated,
            execution: ExecutionState::Succeeded,
            reconciliation: ReconciliationState::Resolved,
            atomic_deadline_ms: 1000,
            limitations: vec![],
            observer: None,
        };
        if !missing && !truncated {
            let checked = f.result("a", true);
            let critx_protocol::Record::Run(r) = checked.record() else {
                panic!("expected fixture run")
            };
            let mut r = (**r).clone();
            let output = critx_wire::Bytes::of(
                critx_wire::Key::parse("generated").unwrap(),
                b"actual output",
            );
            capture.outputs.push(ArtifactBinding::raw_bytes(&output));
            r.outputs = vec![output];
            let held = || artifacts.iter().map(|a| &a.binding);
            assert!(capture.check_run_evidence(&r, held()).is_err());
            r.native = Some(
                held()
                    .map(|a| critx_wire::RecordRef {
                        key: critx_wire::Key::parse(&a.id).unwrap(),
                        format: a.format.clone(),
                        byte_len: a.bytes,
                        sha256: critx_wire::Sha256Hex::parse(&a.digest.as_str()[7..]).unwrap(),
                    })
                    .collect(),
            );
            capture.check_run_evidence(&r, held()).unwrap();
            r.outputs.clear();
            assert!(capture.check_run_evidence(&r, held()).is_err());
            capture.outputs.clear();
        }
        let assessment = assess(&plan, "a", &mut capture, &artifacts, reg.reader.as_ref()).unwrap();
        assert_eq!(assessment.satisfied, passes);
        assert_eq!(capture.process.exit_code, Some(0));
        assert_eq!(
            assessment.execution_observation,
            if passes {
                ExecutionState::Succeeded
            } else {
                ExecutionState::Failed
            }
        );
    }
}
