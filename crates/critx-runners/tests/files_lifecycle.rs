#![forbid(unsafe_code)]
#![cfg(all(feature = "files-ledger", target_os = "linux"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "isolated synthetic lifecycle assertions"
)]
mod support;
use critx_runners::engine::{AdmissionContext, CompiledPlan, Registry};
use critx_state::{
    execution::*,
    governance::Capability,
    store::{Publication, Readback},
};
use critx_state::{
    ledger::{
        Permission,
        effect::{
            self, EffectAdapter, EffectEvidence, EffectObservation, FailureKind,
            NoEffectJustification, ObserverMechanism, StopStatus, UncertaintyKind,
        },
    },
    records::Head,
    runtime::*,
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use support::*;

struct OwnedRoot(PathBuf);
impl OwnedRoot {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..32 {
            let path = std::env::temp_dir().join(format!(
                "critx-engine-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{error}"),
            }
        }
        panic!("owned test root collision limit")
    }
}
impl Drop for OwnedRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Harness {
    root: OwnedRoot,
    f: Fixture,
    registry: Registry,
    plan: CompiledPlan,
    store: ExecutionStore,
    read: Capability,
    observe: Capability,
    admit: Capability,
    execute: Capability,
}
fn published(publication: Publication) -> Head {
    match publication {
        Publication::Published(receipt) | Publication::Replayed(receipt) => receipt.head,
        Publication::Uncertain { .. } => panic!("unexpected uncertain publication"),
    }
}
impl Harness {
    fn new() -> Self {
        Self::with_fixture(Fixture::new())
    }
    fn with_fixture(mut f: Fixture) -> Self {
        for permission in [
            Permission::Admit,
            Permission::Execute,
            Permission::Pause,
            Permission::Resume,
            Permission::Cancel,
        ] {
            f.grant(permission, 1000);
        }
        let registry = f.registry();
        let plan = f.compile(&registry).unwrap();
        let root = OwnedRoot::new();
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
        let observe = f
            .governance
            .authorize(&actor, &plan.required_scope(Permission::Observe), 10)
            .unwrap();
        published(store.initialize(&actor, &f.governance, 10).unwrap());
        Self {
            root,
            f,
            registry,
            plan,
            store,
            read,
            observe,
            admit,
            execute,
        }
    }
    fn head(&self) -> Head {
        self.store.head(&self.f.governance, &self.read, 10).unwrap()
    }
    fn reserve(&mut self) -> Head {
        let head = self.head();
        let supplied = self.f.supplied();
        let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
        let context = AdmissionContext {
            registry: &self.registry,
            runtime: &self.f.runtime,
            semantic_preferences: &self.f.plan.semantic_preferences,
            governance: &self.f.governance,
            gates: &[],
            now_ms: 10,
        };
        published(
            self.plan
                .reserve_files(&mut self.store, &head, &sources, &self.admit, &context)
                .unwrap(),
        )
    }
    fn begin(
        &mut self,
        head: &Head,
        activity: &str,
        request: &str,
        now: u64,
    ) -> critx_runners::engine::Result<StepAdmission> {
        let context = AdmissionContext {
            registry: &self.registry,
            runtime: &self.f.runtime,
            semantic_preferences: &self.f.plan.semantic_preferences,
            governance: &self.f.governance,
            gates: &[],
            now_ms: now,
        };
        self.plan.begin_files(
            &mut self.store,
            head,
            activity,
            request,
            "worker",
            50,
            &self.execute,
            &context,
        )
    }
    fn ready(&self) -> Vec<String> {
        let (_, operation, _) = self
            .store
            .operation("attempt", &self.f.governance, &self.read, 10)
            .unwrap();
        self.plan
            .ready(&operation, 64)
            .unwrap()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
    fn native_observation(
        &self,
        activity: &str,
        evidence: EffectEvidence,
        now: u64,
    ) -> (ArtifactBinding, Vec<u8>) {
        let (_, operation, _) = self
            .store
            .operation("attempt", &self.f.governance, &self.read, now)
            .unwrap();
        let selected = &operation.activities[activity];
        let raw = b"synthetic native source attestation; no OS or physical qualification";
        let source = binding("native-source", "fixture-native-source/1", raw);
        let supplied = [SealedArtifact {
            key: &source.id,
            bytes: raw,
        }];
        let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
        self.store
            .stage_artifacts(
                &operation.plan.digest,
                std::slice::from_ref(&source),
                &sources,
                &self.f.governance,
                &self.observe,
                now,
            )
            .unwrap();
        let mechanism = match &selected.retry.reconciliation_capability {
            Some(capability) => ObserverMechanism::Reconciler {
                capability: capability.clone(),
            },
            None => ObserverMechanism::Handler {
                capability: selected.capability.clone(),
            },
        };
        let record = EffectObservation::new(
            &operation,
            selected,
            self.observe
                .observation(&operation.authority.issuer)
                .unwrap(),
            now,
            mechanism,
            evidence,
            vec![source],
        );
        let bytes = effect::encode(&record).unwrap();
        (binding("native-observation", effect::FORMAT, &bytes), bytes)
    }
    fn settle(
        &mut self,
        head: &Head,
        permit: &StepPermit,
        request: &str,
        now: u64,
    ) -> critx_state::Result<Publication> {
        let result = self.f.result(permit.activity(), true);
        self.store.settle(
            head,
            permit,
            request,
            Settlement::Run(&result),
            &self.f.governance,
            &self.observe,
            now,
        )
    }
}
fn started(admission: StepAdmission) -> (StepPermit, Head) {
    match admission {
        StepAdmission::Ready { permit, receipt } => (permit, receipt.head),
        other => panic!("unexpected admission: {other:?}"),
    }
}
#[test]
fn durable_reservation_frontier_and_same_request_never_duplicate_a_delivery_permit() {
    let mut h = Harness::new();
    let initial = h.head();
    let reserved = h.reserve();
    assert_eq!(h.ready(), ["a", "c"]);
    let supplied = h.f.supplied();
    let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
    let context = AdmissionContext {
        registry: &h.registry,
        runtime: &h.f.runtime,
        semantic_preferences: &h.f.plan.semantic_preferences,
        governance: &h.f.governance,
        gates: &[],
        now_ms: 11,
    };
    assert!(matches!(
        h.plan
            .reserve_files(&mut h.store, &initial, &sources, &h.admit, &context)
            .unwrap(),
        Publication::Replayed(_)
    ));
    drop(sources);
    drop(supplied);
    assert!(h.begin(&reserved, "b", "begin-b", 11).is_err());
    let (permit, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    assert!(matches!(
        h.begin(&reserved, "a", "begin-a", 12).unwrap(),
        StepAdmission::Known(_)
    ));
    assert!(
        h.store
            .begin(
                &reserved,
                h.plan.admission(),
                "a",
                "begin-a",
                "changed-worker",
                50,
                &h.f.governance,
                &h.execute,
                12
            )
            .is_err()
    );
    assert_eq!(h.head(), running);
    let settled = published(h.settle(&running, &permit, "settle-a", 12).unwrap());
    assert_eq!(h.ready(), ["b", "c"]);
    assert!(matches!(
        h.settle(&running, &permit, "settle-a", 100).unwrap(),
        Publication::Replayed(_)
    ));
    assert_eq!(h.head(), settled);
    let failed = h.f.result("a", false);
    assert!(
        h.store
            .settle(
                &running,
                &permit,
                "settle-a",
                Settlement::Run(&failed),
                &h.f.governance,
                &h.observe,
                13
            )
            .is_err()
    );
}
#[test]
fn lost_delivery_is_fenced_and_unknown_effect_does_not_block_unrelated_frontier() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (old, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    assert!(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "recover-early",
                &h.f.governance,
                &h.observe,
                20
            )
            .unwrap()
            .is_none()
    );
    let recovered = published(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "recover-a",
                &h.f.governance,
                &h.observe,
                61,
            )
            .unwrap()
            .unwrap(),
    );
    assert_eq!(h.ready(), ["c"]);
    assert!(h.settle(&recovered, &old, "late-old", 62).is_err());
    assert!(h.begin(&recovered, "a", "duplicate-a", 62).is_err());
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 62)
        .unwrap();
    let fence = operation.activities["a"].fence;
    assert!(fence > old.fence());
    let (reference, raw_bytes) = h.native_observation(
        "a",
        EffectEvidence::NoEffect {
            adapter: EffectAdapter::NativeTask {
                task: "original-task-a".into(),
            },
            justification: NoEffectJustification::OriginalTaskNeverStarted,
        },
        62,
    );
    let raw = raw_bytes.as_slice();
    let updated = h
        .store
        .reconcile_effect(
            &recovered,
            "attempt",
            "a",
            fence,
            "reconcile-a",
            Reconciliation::NoEffect {
                observation: &reference,
                bytes: raw,
            },
            &h.f.governance,
            &h.observe,
            62,
        )
        .unwrap();
    let head = published(updated);
    assert!(matches!(
        h.store
            .reconcile_effect(
                &recovered,
                "attempt",
                "a",
                fence,
                "reconcile-a",
                Reconciliation::NoEffect {
                    observation: &reference,
                    bytes: raw
                },
                &h.f.governance,
                &h.observe,
                63
            )
            .unwrap(),
        Publication::Replayed(_)
    ));
    let (retry, _) = started(h.begin(&head, "a", "retry-a", 63).unwrap());
    assert!(retry.fence() > fence);
    assert_eq!(retry.effect(), old.effect());
}
#[test]
fn pause_remains_latched_across_settlement_and_cancel_prevents_new_effects() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (permit, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    let (_, _, state) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    let pause =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Pause), 12)
            .unwrap();
    let paused = published(
        h.store
            .control(
                &state,
                "attempt",
                "pause",
                ControlAction::Pause,
                &h.f.governance,
                &pause,
                None,
                12,
            )
            .unwrap(),
    );
    assert_ne!(paused, running);
    assert!(h.ready().is_empty());
    let settled = published(h.settle(&paused, &permit, "settle-a", 13).unwrap());
    assert!(h.ready().is_empty());
    assert!(h.begin(&settled, "c", "while-paused", 14).is_err());
    let (_, _, state) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 14)
        .unwrap();
    let resume =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Resume), 14)
            .unwrap();
    assert!(
        h.store
            .control(
                &state,
                "attempt",
                "resume",
                ControlAction::Resume,
                &h.f.governance,
                &resume,
                None,
                14
            )
            .is_err()
    );
    published(
        h.store
            .control(
                &state,
                "attempt",
                "resume",
                ControlAction::Resume,
                &h.f.governance,
                &resume,
                Some(&h.execute),
                14,
            )
            .unwrap(),
    );
    assert_eq!(h.ready(), ["b", "c"]);
    let (_, _, state) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 15)
        .unwrap();
    let cancel =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Cancel), 15)
            .unwrap();
    let cancelled = published(
        h.store
            .control(
                &state,
                "attempt",
                "cancel",
                ControlAction::Cancel,
                &h.f.governance,
                &cancel,
                None,
                15,
            )
            .unwrap(),
    );
    assert!(h.ready().is_empty());
    assert!(h.begin(&cancelled, "b", "after-cancel", 16).is_err());
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 16)
        .unwrap();
    assert_eq!(operation.state, ExecutionState::Cancelled);
    assert!(operation.controls["cancel"].reconciled);
}
#[test]
fn terminal_success_rejects_failed_foreign_or_late_results() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (permit, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    let foreign = h.f.result("b", true);
    assert!(
        h.store
            .settle(
                &running,
                &permit,
                "bad-result",
                Settlement::Run(&foreign),
                &h.f.governance,
                &h.observe,
                12
            )
            .is_err()
    );
    assert_eq!(h.head(), running);
    assert!(h.settle(&running, &permit, "late-result", 62).is_err());
}
#[test]
fn continuity_anchor_rejects_rollback_and_reopen_does_not_invent_a_baseline() {
    let mut h = Harness::new();
    let initial_catalog = fs::read(h.root.0.join("ledger/.native/catalog.json")).unwrap();
    h.reserve();
    fs::write(
        h.root.0.join("ledger/.native/catalog.json"),
        initial_catalog,
    )
    .unwrap();
    assert!(h.store.head(&h.f.governance, &h.read, 10).is_err());
    let anchor = FileAnchor::open(
        h.root.0.join("anchor"),
        "ledger",
        "examination",
        &h.f.runtime.provider,
    )
    .unwrap();
    assert!(
        ExecutionStore::open(
            h.root.0.join("ledger"),
            anchor,
            "ledger",
            "examination",
            h.f.runtime.provider.clone()
        )
        .is_err()
    );
    fs::remove_file(h.root.0.join("anchor/anchor.json")).unwrap();
    let anchor = FileAnchor::open(
        h.root.0.join("anchor"),
        "ledger",
        "examination",
        &h.f.runtime.provider,
    )
    .unwrap();
    assert!(
        ExecutionStore::open(
            h.root.0.join("ledger"),
            anchor,
            "ledger",
            "examination",
            h.f.runtime.provider.clone()
        )
        .is_err()
    );
}
#[test]
fn genesis_pin_precedes_publication_and_survives_interrupted_initialization() {
    let f = Fixture::new();
    let root = OwnedRoot::new();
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
    fs::write(
        root.0.join("anchor/.anchor.lock"),
        b"owned failure injection",
    )
    .unwrap();
    assert!(store.initialize(&f.actor(), &f.governance, 10).is_err());
    let read = f
        .governance
        .authorize(&f.actor(), &store.scope(Permission::Read, None), 10)
        .unwrap();
    assert!(store.head(&f.governance, &read, 10).is_err());
    fs::remove_file(root.0.join("anchor/.anchor.lock")).unwrap();
    fs::write(
        root.0.join("ledger/.native/writer-lock"),
        b"owned publication failure",
    )
    .unwrap();
    assert!(store.initialize(&f.actor(), &f.governance, 10).is_err());
    let pin = FileAnchor::open(
        root.0.join("anchor"),
        "ledger",
        "examination",
        &f.runtime.provider,
    )
    .unwrap()
    .load()
    .unwrap()
    .unwrap();
    assert_eq!(pin.revision, 1);
    drop(store);
    fs::remove_file(root.0.join("ledger/.native/writer-lock")).unwrap();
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
    assert_eq!(
        published(store.initialize(&f.actor(), &f.governance, 11).unwrap()),
        pin
    );
    assert!(matches!(
        store.initialize(&f.actor(), &f.governance, 12).unwrap(),
        Publication::Replayed(_)
    ));
    fs::set_permissions(
        root.0.join("anchor/anchor.json"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(store.head(&f.governance, &read, 12).is_err());
}

#[test]
fn unknown_reconciliation_is_durable_idempotent_and_cannot_consume_settlement_capacity() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (_, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    let mut head = published(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "recover",
                &h.f.governance,
                &h.observe,
                61,
            )
            .unwrap()
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 62)
        .unwrap();
    let fence = operation.activities["a"].fence;
    let (reference, raw_bytes) = h.native_observation(
        "a",
        EffectEvidence::Unknown {
            adapter: EffectAdapter::NativeTask {
                task: "original-task-a".into(),
            },
            reason: UncertaintyKind::NativeStateUnavailable,
        },
        62,
    );
    let raw = raw_bytes.as_slice();
    for index in 0..critx_state::ledger::MAX_RECONCILIATION_OBSERVATIONS {
        let expected = head.clone();
        let request = format!("unknown-{index}");
        head = published(
            h.store
                .reconcile_effect(
                    &expected,
                    "attempt",
                    "a",
                    fence,
                    &request,
                    Reconciliation::Unknown {
                        observation: &reference,
                        bytes: raw,
                    },
                    &h.f.governance,
                    &h.observe,
                    62,
                )
                .unwrap(),
        );
        assert!(matches!(
            h.store
                .reconcile_effect(
                    &expected,
                    "attempt",
                    "a",
                    fence,
                    &request,
                    Reconciliation::Unknown {
                        observation: &reference,
                        bytes: raw
                    },
                    &h.f.governance,
                    &h.observe,
                    63
                )
                .unwrap(),
            Publication::Replayed(_)
        ));
    }
    assert!(
        h.store
            .reconcile_effect(
                &head,
                "attempt",
                "a",
                fence,
                "excess-unknown",
                Reconciliation::Unknown {
                    observation: &reference,
                    bytes: raw
                },
                &h.f.governance,
                &h.observe,
                63
            )
            .is_err()
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 63)
        .unwrap();
    assert_eq!(
        operation.activities["a"].last_observation.as_ref(),
        Some(&reference)
    );
    assert_eq!(
        operation.activities["a"]
            .observer
            .as_ref()
            .unwrap()
            .authority_binding,
        *h.observe.binding()
    );
    let scoped =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Read), 63)
            .unwrap();
    assert_eq!(
        h.store
            .body(&reference, &h.f.governance, &scoped, 63)
            .unwrap(),
        raw
    );
    let (stop_ref, stopped_bytes) = h.native_observation(
        "a",
        EffectEvidence::Stopped {
            adapter: EffectAdapter::NativeTask {
                task: "original-task-a".into(),
            },
            status: StopStatus::OriginalEffectTerminated,
        },
        63,
    );
    let stopped = stopped_bytes.as_slice();
    published(
        h.store
            .reconcile_effect(
                &head,
                "attempt",
                "a",
                fence,
                "resolved-stop",
                Reconciliation::Stopped {
                    observation: &stop_ref,
                    bytes: stopped,
                },
                &h.f.governance,
                &h.observe,
                63,
            )
            .unwrap(),
    );
}
#[test]
fn cancellation_cannot_claim_a_stop_when_admitted_effect_finishes_successfully() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (permit, _) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    let (_, _, state) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    let cancel =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Cancel), 12)
            .unwrap();
    let head = published(
        h.store
            .control(
                &state,
                "attempt",
                "cancel",
                ControlAction::Cancel,
                &h.f.governance,
                &cancel,
                None,
                12,
            )
            .unwrap(),
    );
    published(
        h.settle(&head, &permit, "finished-before-stop", 13)
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 13)
        .unwrap();
    assert_eq!(operation.activities["a"].state, ExecutionState::Succeeded);
    let control = &operation.controls["cancel"];
    assert!(control.requested);
    assert!(!control.applied);
    assert!(!control.reconciled);
    assert!(!control.observed_stop);
}
#[test]
fn corrupted_frontier_population_returns_binding_error_instead_of_panicking() {
    let mut h = Harness::new();
    h.reserve();
    let (_, mut operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 10)
        .unwrap();
    let activity = operation.activities.remove("a").unwrap();
    operation.activities.insert("unknown".into(), activity);
    assert!(matches!(
        h.plan.ready(&operation, 64),
        Err(critx_runners::engine::EngineError::Binding)
    ));
}

#[test]
fn terminal_inventory_binds_plan_and_observed_stage_results_and_replays_exact_publication() {
    let mut h = Harness::new();
    let mut head = h.reserve();
    for (index, activity) in ["a", "b", "c"].into_iter().enumerate() {
        let now = 11 + index as u64 * 2;
        let (permit, running) = started(
            h.begin(&head, activity, &format!("begin-{activity}"), now)
                .unwrap(),
        );
        head = if activity == "c" {
            let (r, b) = h.native_observation(
                "c",
                EffectEvidence::Stopped {
                    adapter: EffectAdapter::NativeTask { task: "c".into() },
                    status: StopStatus::OriginalEffectTerminated,
                },
                now + 1,
            );
            published(
                h.store
                    .settle(
                        &running,
                        &permit,
                        "stop-c",
                        Settlement::Stopped {
                            observation: &r,
                            bytes: &b,
                        },
                        &h.f.governance,
                        &h.observe,
                        now + 1,
                    )
                    .unwrap(),
            )
        } else {
            published(
                h.settle(&running, &permit, &format!("settle-{activity}"), now + 1)
                    .unwrap(),
            )
        };
    }
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 20)
        .unwrap();
    assert_eq!(operation.state, ExecutionState::Failed);
    assert!(operation.activities["c"].result.is_none());
    assert_eq!(operation.actor.principal, "owner");
    let mut entries = vec![critx_wire::Bytes::of(
        critx_wire::Key::parse(&operation.plan.id).unwrap(),
        h.plan.bytes(),
    )];
    for a in operation.activities.values() {
        assert_eq!(a.observer.as_ref().unwrap().principal, "owner");
        let r = a.last_observation.as_ref().unwrap();
        entries.push(critx_wire::Bytes {
            key: critx_wire::Key::parse(&r.id).unwrap(),
            byte_len: r.bytes,
            sha256: critx_wire::Sha256Hex::parse(&r.digest.as_str()[7..]).unwrap(),
        });
    }
    let bytes =
        critx_wire::inventory_bytes(&entries[..entries.len() - 1], &Default::default()).unwrap();
    let reference = binding("receipt", critx_wire::INVENTORY_FORMAT, &bytes);
    assert!(
        h.store
            .publish_receipt(
                &head,
                "attempt",
                "publish",
                &reference,
                &bytes,
                &h.f.governance,
                &h.observe,
                20
            )
            .is_err()
    );
    let bytes = critx_wire::inventory_bytes(&entries, &Default::default()).unwrap();
    let reference = binding("receipt", critx_wire::INVENTORY_FORMAT, &bytes);
    let published_receipt = match h
        .store
        .publish_receipt(
            &head,
            "attempt",
            "publish",
            &reference,
            &bytes,
            &h.f.governance,
            &h.observe,
            20,
        )
        .unwrap()
    {
        Publication::Published(receipt) => receipt,
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        h.store
            .publish_receipt(
                &head,
                "attempt",
                "publish",
                &reference,
                &bytes,
                &h.f.governance,
                &h.observe,
                21
            )
            .unwrap(),
        Publication::Replayed(_)
    ));
    assert!(matches!(
        h.store
            .reconcile_commit(
                &published_receipt.request,
                &published_receipt.binding,
                &h.f.governance,
                &h.read,
                21
            )
            .unwrap(),
        Readback::Published(_)
    ));
    let scoped =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Read), 21)
            .unwrap();
    assert_eq!(
        h.store
            .body(&reference, &h.f.governance, &scoped, 21)
            .unwrap(),
        bytes
    );
}

#[test]
fn delivery_permit_is_bound_to_the_actual_native_ledger_roots() {
    let mut left = Harness::new();
    let left_head = left.reserve();
    let (left_permit, _) = started(left.begin(&left_head, "a", "begin-a", 11).unwrap());
    let mut right = Harness::new();
    let right_head = right.reserve();
    let (right_permit, _) = started(right.begin(&right_head, "a", "begin-a", 11).unwrap());
    assert_eq!(left_permit.plan(), right_permit.plan());
    assert_eq!(left_permit.fence(), right_permit.fence());
    right
        .store
        .validate_permit(&right_permit, &right.f.governance, &right.read, 12)
        .unwrap();
    assert!(
        right
            .store
            .validate_permit(&left_permit, &right.f.governance, &right.read, 12)
            .is_err()
    );
}

#[test]
fn bounded_execution_outputs_are_not_limited_to_state_record_size_or_visible_before_acceptance() {
    let mut h = Harness::new();
    let head = h.reserve();
    let body = vec![0x5a; 9 * 1024 * 1024];
    let output = binding("large-output", "octets/1", &body);
    let supplied = [SealedArtifact {
        key: &output.id,
        bytes: &body,
    }];
    let sources = ArtifactSet::new(
        &supplied,
        ArtifactLimits {
            max_files: 1,
            max_file_bytes: 16 * 1024 * 1024,
            max_total_bytes: 16 * 1024 * 1024,
            ..Default::default()
        },
    )
    .unwrap();
    h.store
        .stage_artifacts(
            &h.plan.binding().digest,
            std::slice::from_ref(&output),
            &sources,
            &h.f.governance,
            &h.observe,
            10,
        )
        .unwrap();
    let scoped =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Read), 10)
            .unwrap();
    assert!(h.store.body(&output, &h.f.governance, &scoped, 10).is_err());
    let (permit, running) = started(h.begin(&head, "a", "begin-a", 11).unwrap());
    let run = h.f.run_outputs("a", true, &[(&output.id, &body)]);
    published(
        h.store
            .settle(
                &running,
                &permit,
                "settle-a",
                Settlement::Run(&run),
                &h.f.governance,
                &h.observe,
                12,
            )
            .unwrap(),
    );
    assert_eq!(
        h.store.body(&output, &h.f.governance, &scoped, 12).unwrap(),
        body
    );
}

fn native_transaction_input(h: &Harness) -> transaction::TransactionInput {
    use std::collections::BTreeMap;
    let head = h.head();
    let snapshot = fs::read(
        h.root
            .0
            .join("ledger/snapshots")
            .join(format!("{}.json", &head.digest.as_str()[7..])),
    )
    .unwrap();
    // This fresh fixture has only successful publications. Load their retained
    // receipt artifacts, not the backend's private catalog representation.
    let mut receipts = BTreeMap::new();
    for entry in fs::read_dir(h.root.0.join("ledger/events")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        let receipt: critx_state::records::Receipt = critx_state::records::decode(&bytes).unwrap();
        receipts.insert(receipt.request.clone(), receipt);
    }
    let mut snapshots = BTreeMap::new();
    for entry in fs::read_dir(h.root.0.join("ledger/snapshots")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        snapshots.insert(critx_wire::Digest::from_bytes(&bytes), bytes);
    }
    let objects =
        h.f.held
            .iter()
            .map(|(binding, bytes)| (binding.digest.clone(), bytes.clone()))
            .chain(std::iter::once({
                let (binding, bytes) = h.f.plan_bytes();
                (binding.digest, bytes.into_vec())
            }))
            .collect();
    transaction::TransactionInput {
        store: "ledger".into(),
        mission: "examination".into(),
        provider: h.f.runtime.provider.clone(),
        head: Some(head),
        snapshot: Some(snapshot),
        receipts,
        snapshots,
        objects,
    }
}

#[test]
fn provider_transaction_cannot_retarget_an_admitted_definition_or_invent_a_delivery() {
    use critx_state::execution::transaction::PreparedTransaction;
    let mut h = Harness::new();
    let head = h.reserve();
    for fake_delivery in [false, true] {
        let input = native_transaction_input(&h);
        let mut next: critx_state::ledger::LedgerSnapshot =
            critx_state::records::decode(input.snapshot.as_ref().unwrap()).unwrap();
        next.revision += 1;
        next.parent = Some(head.digest.clone());
        let operation = next.operations.get_mut("attempt").unwrap();
        operation.remaining_reservations -= 1;
        if fake_delivery {
            let activity = operation.activities.get_mut("a").unwrap();
            activity.delivery = 1;
            activity.fence = 1;
            activity.admitted_fence = 1;
            activity.started_at_ms = Some(11);
            activity.atomic_deadline_ms = Some(600011);
            activity.authority_binding = Some(h.observe.binding().clone());
            activity.owner = Some("invented-worker".into());
            activity.request = Some("invented-start".into());
            activity.state = ExecutionState::Running;
            activity.lease_expires_at_ms = Some(61);
            activity.reconciliation = ReconciliationState::Required;
            next.next_fence = 1;
            operation.state = ExecutionState::Running;
        } else {
            operation.activities.get_mut("a").unwrap().definition =
                operation.activities["b"].definition.clone();
        }
        assert!(
            PreparedTransaction::prepare(
                input,
                "invalid-transition",
                critx_wire::Digest::from_bytes(b"invalid native intent"),
                next,
                Permission::Observe,
                Some(&h.plan.binding().digest),
                &h.f.governance,
                &h.observe,
                11
            )
            .is_err()
        );
    }
    assert_eq!(h.head(), head);
}

#[test]
fn original_request_replay_requires_its_original_permission_and_plan_scope() {
    use critx_state::execution::transaction::PreparedTransaction;
    let mut h = Harness::new();
    h.reserve();
    let input = native_transaction_input(&h);
    let receipt = input.receipts.get("initialize").unwrap();
    let original: critx_state::ledger::LedgerSnapshot =
        critx_state::records::decode(&input.snapshots[&receipt.head.digest]).unwrap();
    let next: critx_state::ledger::LedgerSnapshot =
        critx_state::records::decode(input.snapshot.as_ref().unwrap()).unwrap();
    assert!(matches!(
        PreparedTransaction::prepare(
            input,
            "initialize",
            original.intent,
            next,
            Permission::Observe,
            Some(&h.plan.binding().digest),
            &h.f.governance,
            &h.observe,
            11
        ),
        Err(critx_state::Error::RequestConflict)
    ));
}

#[test]
fn complete_failed_observation_preserves_exit_zero_result_and_logs_before_terminal_receipt() {
    let mut h = Harness::new();
    let head = h.reserve();
    let (permit, running) = started(h.begin(&head, "a", "begin-a", 11).unwrap());
    let unobserved_bytes = b"unobserved private staging must not become a producer-granted read";
    let unobserved = binding("unobserved", "octets/1", unobserved_bytes);
    let log = b"synthetic failed case; this fixture does not execute a process";
    let log_ref = binding("log:a", "text/1", log);
    let supplied = [
        SealedArtifact {
            key: &log_ref.id,
            bytes: log,
        },
        SealedArtifact {
            key: &unobserved.id,
            bytes: unobserved_bytes,
        },
    ];
    let sources = ArtifactSet::new(&supplied, Default::default()).unwrap();
    h.store
        .stage_artifacts(
            &h.plan.binding().digest,
            &[log_ref.clone(), unobserved.clone()],
            &sources,
            &h.f.governance,
            &h.observe,
            12,
        )
        .unwrap();
    let run = h.f.run_outputs("a", false, &[(&log_ref.id, log)]);
    let result = ArtifactBinding::record(run.reference());
    published(
        h.store
            .settle(
                &running,
                &permit,
                "settle-a",
                Settlement::Run(&run),
                &h.f.governance,
                &h.observe,
                12,
            )
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    assert_eq!(operation.activities["a"].state, ExecutionState::Failed);
    assert_eq!(operation.activities["a"].result.as_ref(), Some(&result));
    assert_eq!(
        operation.activities["a"].last_observation.as_ref(),
        Some(&result)
    );
    assert_eq!(h.ready(), ["c"]);
    let scoped =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Read), 12)
            .unwrap();
    assert_eq!(
        h.store
            .body(&log_ref, &h.f.governance, &scoped, 12)
            .unwrap(),
        log
    );
    assert!(
        h.store
            .body(&unobserved, &h.f.governance, &scoped, 12)
            .is_err()
    );
    let retained = h.store.body(&result, &h.f.governance, &scoped, 12).unwrap();
    assert_eq!(retained, run.bytes());
    let critx_protocol::Record::Run(r) = run.record() else {
        panic!("expected run")
    };
    assert_eq!(
        r.tool_receipt.as_ref().unwrap().termination,
        critx_protocol::Termination::Code(0)
    );
}

#[test]
fn shared_frontier_honors_capability_slots_in_this_and_other_operations() {
    let mut h = Harness::with_fixture(Fixture::with_capability_parallel(1));
    let head = h.reserve();
    assert_eq!(h.ready(), ["a"]);
    let (permit, running) = started(h.begin(&head, "a", "begin-a", 11).unwrap());
    assert!(h.ready().is_empty());
    let (_, mut other, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    let settled = published(h.settle(&running, &permit, "settle-a", 12).unwrap());
    assert_eq!(h.ready(), ["b"]);
    let raw = fs::read(
        h.root
            .0
            .join("ledger/snapshots")
            .join(format!("{}.json", &settled.digest.as_str()[7..])),
    )
    .unwrap();
    let mut snapshot: critx_state::ledger::LedgerSnapshot =
        critx_state::records::decode(&raw).unwrap();
    other.attempt = "other".into();
    other.operation_id = "other-operation".into();
    other.request = "other-request".into();
    snapshot.operations.insert(other.attempt.clone(), other);
    assert!(h.plan.ready_in(&snapshot, 64).unwrap().is_empty());
}

#[test]
fn expired_unstarted_population_can_retire_without_claiming_execution_or_stop() {
    let mut h = Harness::new();
    let head = h.reserve();
    let now = 100_000;
    h.f.trust
        .enroll("owner", Some("human-owner"), 1_000_000, 2)
        .unwrap();
    let actor =
        h.f.trust
            .authenticate(
                "owner",
                2,
                now,
                h.f.governance.mission().policy_generation,
                h.f.governance.mission().entity_generation,
            )
            .unwrap();
    let observe =
        h.f.governance
            .authorize(&actor, &h.plan.required_scope(Permission::Observe), now)
            .unwrap();
    let read =
        h.f.governance
            .authorize(&actor, &h.plan.required_scope(Permission::Read), now)
            .unwrap();
    let retired = published(
        h.store
            .retire_expired(&head, "attempt", "expire", &h.f.governance, &observe, now)
            .unwrap()
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &read, now)
        .unwrap();
    assert_eq!(operation.state, ExecutionState::Failed);
    assert!(!operation.cancellation_latched);
    for activity in operation.activities.values() {
        assert_eq!(activity.state, ExecutionState::Skipped);
        assert_eq!(activity.delivery, 0);
        assert_eq!(activity.fence, 0);
        assert!(!activity.stop_observed);
        assert!(activity.result.is_none());
        assert!(activity.started_at_ms.is_none());
        assert_eq!(
            activity.last_observation.as_ref().unwrap().format,
            EXPIRY_OBSERVATION_FORMAT
        );
    }
    assert!(matches!(
        h.store
            .retire_expired(
                &head,
                "attempt",
                "expire",
                &h.f.governance,
                &observe,
                now + 1
            )
            .unwrap(),
        Some(Publication::Replayed(_))
    ));
    assert_eq!(
        h.store
            .operation("attempt", &h.f.governance, &read, now + 1)
            .unwrap()
            .0,
        retired
    );
}

#[test]
fn opaque_native_settlement_and_reconciliation_are_rejected() {
    for mode in 0..3 {
        let mut h = Harness::new();
        let reserved = h.reserve();
        let (permit, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
        let raw = b"opaque observer asserted a terminal disposition";
        let reference = binding("opaque", "observation/1", raw);
        let settlement = match mode {
            0 => Settlement::Failed {
                observation: &reference,
                bytes: raw,
            },
            1 => Settlement::Stopped {
                observation: &reference,
                bytes: raw,
            },
            _ => Settlement::Unknown {
                observation: &reference,
                bytes: raw,
            },
        };
        assert!(
            h.store
                .settle(
                    &running,
                    &permit,
                    "opaque-settle",
                    settlement,
                    &h.f.governance,
                    &h.observe,
                    12,
                )
                .is_err()
        );
        assert_eq!(h.head(), running);
        let recovered = published(
            h.store
                .recover_pending(
                    &running,
                    "attempt",
                    "recover",
                    &h.f.governance,
                    &h.observe,
                    61,
                )
                .unwrap()
                .unwrap(),
        );
        let (_, operation, _) = h
            .store
            .operation("attempt", &h.f.governance, &h.read, 62)
            .unwrap();
        let evidence = match mode {
            0 => Reconciliation::NoEffect {
                observation: &reference,
                bytes: raw,
            },
            1 => Reconciliation::Stopped {
                observation: &reference,
                bytes: raw,
            },
            _ => Reconciliation::Unknown {
                observation: &reference,
                bytes: raw,
            },
        };
        assert!(
            h.store
                .reconcile_effect(
                    &recovered,
                    "attempt",
                    "a",
                    operation.activities["a"].fence,
                    "opaque-reconcile",
                    evidence,
                    &h.f.governance,
                    &h.observe,
                    62,
                )
                .is_err()
        );
        assert_eq!(h.head(), recovered);
    }
}

#[test]
fn typed_native_stop_rejects_foreign_stale_and_ack_only_observations() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (permit, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
    let (_, bytes) = h.native_observation(
        "a",
        EffectEvidence::Stopped {
            adapter: EffectAdapter::NativeTask {
                task: "task-a".into(),
            },
            status: StopStatus::OriginalEffectTerminated,
        },
        12,
    );
    let valid = effect::decode(&bytes).unwrap();
    let mutations: &[fn(&mut EffectObservation)] = &[
        |record| record.plan.id = "foreign-plan".into(),
        |record| record.attempt = "foreign-attempt".into(),
        |record| record.activity = "foreign-activity".into(),
        |record| record.effect = "foreign-effect".into(),
        |record| record.definition.id = "foreign-definition".into(),
        |record| record.capability.id = "foreign-capability".into(),
        |record| record.delivery += 1,
        |record| record.admitted_fence += 1,
        |record| record.current_fence += 1,
        |record| record.atomic_deadline_ms += 1,
        |record| record.observer.principal = "foreign-observer".into(),
        |record| record.observer.issuer = "foreign-issuer".into(),
        |record| {
            record.observer.authentication_binding = critx_wire::Digest::from_bytes(b"foreign")
        },
        |record| record.observer.authority_binding = critx_wire::Digest::from_bytes(b"foreign"),
        |record| record.observer.policy_generation += 1,
        |record| record.observed_at_ms = 10,
        |record| record.observed_at_ms = 13,
        |record| {
            record.mechanism = ObserverMechanism::Handler {
                capability: binding("foreign", "capability/1", b"foreign"),
            }
        },
        |record| {
            record.mechanism = ObserverMechanism::Reconciler {
                capability: record.capability.clone(),
            }
        },
        |record| {
            record.evidence = EffectEvidence::Stopped {
                adapter: EffectAdapter::NativeTask {
                    task: "task-a".into(),
                },
                status: StopStatus::CancellationRequested,
            }
        },
        |record| {
            record.evidence = EffectEvidence::Stopped {
                adapter: EffectAdapter::NativeTask {
                    task: "task-a".into(),
                },
                status: StopStatus::CancellationAcknowledged,
            }
        },
        |record| record.sources.clear(),
        |record| record.sources[0] = binding("missing-source", "source/1", b"not retained"),
    ];
    for (index, mutate) in mutations.iter().enumerate() {
        let mut record = valid.clone();
        mutate(&mut record);
        let bytes = critx_wire::canonical_json_bytes(&record).unwrap();
        let reference = binding("bad-native", effect::FORMAT, &bytes);
        assert!(
            h.store
                .settle(
                    &running,
                    &permit,
                    &format!("bad-native-{index}"),
                    Settlement::Stopped {
                        observation: &reference,
                        bytes: &bytes
                    },
                    &h.f.governance,
                    &h.observe,
                    12,
                )
                .is_err(),
            "mutation {index} admitted"
        );
        assert_eq!(h.head(), running);
    }
    let reference = binding("native-stop", effect::FORMAT, &bytes);
    published(
        h.store
            .settle(
                &running,
                &permit,
                "native-stop",
                Settlement::Stopped {
                    observation: &reference,
                    bytes: &bytes,
                },
                &h.f.governance,
                &h.observe,
                13,
            )
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 13)
        .unwrap();
    assert_eq!(operation.activities["a"].state, ExecutionState::Cancelled);
    assert!(operation.activities["a"].stop_observed);
    assert_eq!(operation.activities["a"].completed_at_ms, Some(12));
    let scoped =
        h.f.governance
            .authorize(&h.f.actor(), &h.plan.required_scope(Permission::Read), 13)
            .unwrap();
    assert_eq!(
        h.store
            .body(&reference, &h.f.governance, &scoped, 13)
            .unwrap(),
        bytes
    );
    for source in valid.sources() {
        let raw = h.store.body(source, &h.f.governance, &scoped, 13).unwrap();
        assert!(source.matches(&raw));
    }
}

#[test]
fn named_engine_admission_hold_is_not_an_observed_stop_or_recovery_reconciler() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (permit, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
    let (_, bytes) = h.native_observation(
        "a",
        EffectEvidence::Failed {
            adapter: EffectAdapter::NativeTask {
                task: "task-a".into(),
            },
            failure: FailureKind::EffectRejected,
        },
        12,
    );
    let sources = effect::decode(&bytes).unwrap().sources;
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    let record = EffectObservation::admission_hold(
        &operation,
        &operation.activities["a"],
        h.observe.observation(&operation.authority.issuer).unwrap(),
        12,
        sources,
    );
    let bytes = effect::encode(&record).unwrap();
    let reference = binding("engine-hold", effect::FORMAT, &bytes);
    published(
        h.store
            .settle(
                &running,
                &permit,
                "engine-hold",
                Settlement::NoEffect {
                    observation: &reference,
                    bytes: &bytes,
                },
                &h.f.governance,
                &h.observe,
                12,
            )
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    assert_eq!(operation.activities["a"].state, ExecutionState::Cancelled);
    assert!(!operation.activities["a"].stop_observed);

    let (permit, running) = started(h.begin(&h.head(), "c", "begin-c", 13).unwrap());
    let recovered = published(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "recover-c",
                &h.f.governance,
                &h.observe,
                63,
            )
            .unwrap()
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 64)
        .unwrap();
    let mut stale = record;
    let selected = &operation.activities["c"];
    stale.activity = selected.activity.clone();
    stale.check = selected.check.clone();
    stale.effect = selected.effect.clone();
    stale.definition = selected.definition.clone();
    stale.delivery = selected.delivery;
    stale.admitted_fence = permit.fence();
    stale.current_fence = selected.fence;
    stale.atomic_deadline_ms = selected.atomic_deadline_ms.unwrap();
    stale.observed_at_ms = 64;
    let bytes = effect::encode(&stale).unwrap();
    let reference = binding("stale-hold", effect::FORMAT, &bytes);
    assert!(
        h.store
            .reconcile_effect(
                &recovered,
                "attempt",
                "c",
                selected.fence,
                "stale-hold",
                Reconciliation::NoEffect {
                    observation: &reference,
                    bytes: &bytes
                },
                &h.f.governance,
                &h.observe,
                64,
            )
            .is_err()
    );
}

#[test]
fn retry_requires_bound_native_no_effect_not_unknown_or_foreign_reconciler() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (_, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
    let recovered = published(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "recover",
                &h.f.governance,
                &h.observe,
                61,
            )
            .unwrap()
            .unwrap(),
    );
    let (_, bytes) = h.native_observation(
        "a",
        EffectEvidence::Unknown {
            adapter: EffectAdapter::NativeTask {
                task: "task-a".into(),
            },
            reason: UncertaintyKind::AcknowledgementLost,
        },
        62,
    );
    let unknown = effect::decode(&bytes).unwrap();
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 62)
        .unwrap();
    let mut foreign = unknown.clone();
    foreign.evidence = EffectEvidence::NoEffect {
        adapter: EffectAdapter::NativeTask {
            task: "task-a".into(),
        },
        justification: NoEffectJustification::NativeEffectAbsent,
    };
    foreign.mechanism = ObserverMechanism::Reconciler {
        capability: foreign.capability.clone(),
    };
    for (index, record) in [unknown, foreign].iter().enumerate() {
        let bytes = effect::encode(record).unwrap();
        let reference = binding("unbound-no-effect", effect::FORMAT, &bytes);
        assert!(
            h.store
                .reconcile_effect(
                    &recovered,
                    "attempt",
                    "a",
                    operation.activities["a"].fence,
                    &format!("unbound-{index}"),
                    Reconciliation::NoEffect {
                        observation: &reference,
                        bytes: &bytes
                    },
                    &h.f.governance,
                    &h.observe,
                    62,
                )
                .is_err()
        );
        assert_eq!(h.head(), recovered);
    }
}

#[test]
fn native_failure_and_uncertainty_keep_typed_bodies_and_original_lifetime() {
    for failed in [false, true] {
        let mut h = Harness::new();
        let reserved = h.reserve();
        let (permit, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
        let adapter = EffectAdapter::NativeTask {
            task: "task-a".into(),
        };
        let evidence = if failed {
            EffectEvidence::Failed {
                adapter,
                failure: FailureKind::HandlerFailed,
            }
        } else {
            EffectEvidence::Unknown {
                adapter,
                reason: UncertaintyKind::AcknowledgementLost,
            }
        };
        let (reference, bytes) = h.native_observation("a", evidence, 12);
        let settlement = if failed {
            Settlement::Failed {
                observation: &reference,
                bytes: &bytes,
            }
        } else {
            Settlement::Unknown {
                observation: &reference,
                bytes: &bytes,
            }
        };
        published(
            h.store
                .settle(
                    &running,
                    &permit,
                    "typed-settle",
                    settlement,
                    &h.f.governance,
                    &h.observe,
                    13,
                )
                .unwrap(),
        );
        let (_, operation, _) = h
            .store
            .operation("attempt", &h.f.governance, &h.read, 13)
            .unwrap();
        let activity = &operation.activities["a"];
        assert_eq!(activity.last_observation.as_ref(), Some(&reference));
        assert_eq!(activity.admitted_fence, permit.fence());
        assert_eq!(activity.atomic_deadline_ms, Some(permit.deadline_ms()));
        assert!(!activity.stop_observed);
        assert_eq!(
            activity.state,
            if failed {
                ExecutionState::Failed
            } else {
                ExecutionState::Unknown
            }
        );
        assert_eq!(activity.completed_at_ms, failed.then_some(12));
        if !failed {
            assert!(h.begin(&h.head(), "a", "unsafe-retry", 14).is_err());
        }
    }
}

#[test]
fn no_effect_binding_requires_exact_expected_reconciler_for_nonpure_retry() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (_, running) = started(h.begin(&reserved, "a", "begin", 11).unwrap());
    let (_, mut operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 12)
        .unwrap();
    // Exercise the pure binding validator without claiming registry qualification
    // or executing an external effect with this synthetic expected capability.
    let reconciler = binding(
        "expected-reconciler",
        "capability/1",
        b"synthetic reconciler",
    );
    let selected = operation.activities.get_mut("a").unwrap();
    selected.effect_class = EffectClass::External;
    selected.retry.strategy = RetryStrategy::ReconcileFirst;
    selected.retry.reconciliation_capability = Some(reconciler.clone());
    let selected = &operation.activities["a"];
    let observer = h.observe.observation(&operation.authority.issuer).unwrap();
    let record = EffectObservation::new(
        &operation,
        selected,
        observer.clone(),
        12,
        ObserverMechanism::Reconciler {
            capability: reconciler,
        },
        EffectEvidence::NoEffect {
            adapter: EffectAdapter::NativeTask {
                task: "task-a".into(),
            },
            justification: NoEffectJustification::OriginalTaskNeverStarted,
        },
        vec![binding(
            "source",
            "source/1",
            b"synthetic source attestation",
        )],
    );
    record
        .validate_binding(&operation, selected, &observer, 13)
        .unwrap();
    let mut foreign = record.clone();
    foreign.mechanism = ObserverMechanism::Reconciler {
        capability: binding("foreign-reconciler", "capability/1", b"foreign"),
    };
    assert!(
        foreign
            .validate_binding(&operation, selected, &observer, 13)
            .is_err()
    );
    foreign.mechanism = ObserverMechanism::Handler {
        capability: selected.capability.clone(),
    };
    assert!(
        foreign
            .validate_binding(&operation, selected, &observer, 13)
            .is_err()
    );
    assert_eq!(h.head(), running);
}

#[test]
fn stopped_predecessor_after_authority_expiry_skips_dependent_without_invented_expiry_evidence() {
    let mut fixture = Fixture::new();
    fixture.plan.authority.expires_at_ms = 20;
    fixture.plan.expires_at_ms = 20;
    let mut h = Harness::with_fixture(fixture);
    let reserved = h.reserve();
    let (permit, running) = started(h.begin(&reserved, "a", "begin-a", 11).unwrap());
    let (reference, bytes) = h.native_observation(
        "a",
        EffectEvidence::Stopped {
            adapter: EffectAdapter::NativeTask {
                task: "original-task-a".into(),
            },
            status: StopStatus::OriginalEffectTerminated,
        },
        30,
    );
    published(
        h.store
            .settle(
                &running,
                &permit,
                "late-observed-stop",
                Settlement::Stopped {
                    observation: &reference,
                    bytes: &bytes,
                },
                &h.f.governance,
                &h.observe,
                30,
            )
            .unwrap(),
    );
    let (_, operation, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, 30)
        .unwrap();
    assert_eq!(operation.activities["a"].state, ExecutionState::Cancelled);
    assert!(operation.activities["a"].stop_observed);
    let dependent = &operation.activities["b"];
    assert_eq!(dependent.state, ExecutionState::Skipped);
    assert_eq!(dependent.delivery, 0);
    assert!(dependent.started_at_ms.is_none());
    assert!(dependent.last_observation.is_none());
    assert!(!dependent.stop_observed);
    assert_eq!(operation.activities["c"].state, ExecutionState::Reserved);
}

#[test]
fn repeat_waits_for_whole_operation_and_reconciliation_but_never_reuses_run() {
    let mut h = Harness::new();
    let head = h.reserve();
    let (permit, running) = started(h.begin(&head, "a", "start-a", 11).unwrap());
    let uncertain = h.f.run_outcome("a", "uncertain", &[]);
    assert!(
        h.store
            .settle(
                &running,
                &permit,
                "uncertain-run",
                Settlement::Run(&uncertain),
                &h.f.governance,
                &h.observe,
                12
            )
            .is_err()
    );
    let unknown = h.native_observation(
        "a",
        EffectEvidence::Unknown {
            adapter: EffectAdapter::NativeTask { task: "a".into() },
            reason: UncertaintyKind::AcknowledgementLost,
        },
        12,
    );
    let mut head = published(
        h.store
            .settle(
                &running,
                &permit,
                "lost",
                Settlement::Unknown {
                    observation: &unknown.0,
                    bytes: &unknown.1,
                },
                &h.f.governance,
                &h.observe,
                12,
            )
            .unwrap(),
    );
    let completed = h.f.result("a", true);
    h.f.plan.stages.truncate(1);
    h.f.plan.attempt = "second".into();
    h.f.plan.operation_id = "operation-2".into();
    h.f.plan.request = "reserve-2".into();
    h.f.plan.stages[0].effect = "second-effect".into();
    h.f.plan.stages[0].run_id = "run-2".into();
    let repeat = |h: &mut Harness, head: &Head| {
        let plan = h.f.compile(&h.registry).unwrap();
        h.store.reserve(
            head,
            plan.admission(),
            &h.f.sources(),
            &h.f.governance,
            &h.admit,
            20,
        )
    };
    assert!(matches!(
        repeat(&mut h, &head),
        Err(critx_state::Error::Invalid(
            "repeat requires fresh run identities and reconciled prior effects"
        ))
    ));
    head = published(
        h.store
            .reconcile_effect(
                &head,
                "attempt",
                "a",
                permit.fence(),
                "observed",
                Reconciliation::Run {
                    run: &completed,
                    completed_at_ms: Some(13),
                },
                &h.f.governance,
                &h.observe,
                14,
            )
            .unwrap(),
    );
    assert!(repeat(&mut h, &head).is_err()); // a settled, b and c have not
    let original = Fixture::new();
    for (i, activity) in ["b", "c"].iter().enumerate() {
        let now = 15 + i as u64 * 2;
        let (permit, running) = started(
            h.begin(&head, activity, &format!("begin-{activity}"), now)
                .unwrap(),
        );
        head = published(
            h.store
                .settle(
                    &running,
                    &permit,
                    &format!("settle-{activity}"),
                    Settlement::Run(&original.result(activity, true)),
                    &h.f.governance,
                    &h.observe,
                    now + 1,
                )
                .unwrap(),
        );
    }
    h.f.plan.stages[0].run_id = "run-a".into();
    assert!(repeat(&mut h, &head).is_err());
    h.f.plan.stages[0].run_id = "run-2".into();
    assert!(repeat(&mut h, &head).is_ok());
}

#[test]
fn recompile_from_reopened_journal_without_checkout_or_redispatch() {
    let mut fixture = Fixture::new();
    fixture.plan.expires_at_ms = 80;
    fixture.plan.authority.expires_at_ms = 70;
    let mut h = Harness::with_fixture(fixture);
    let head = h.reserve();
    let (_, running) = started(h.begin(&head, "a", "began", 11).unwrap());
    let completed = h.f.result("a", true);
    let head = published(
        h.store
            .recover_pending(
                &running,
                "attempt",
                "lost-reply",
                &h.f.governance,
                &h.observe,
                61,
            )
            .unwrap()
            .unwrap(),
    );
    let anchor = FileAnchor::open(
        h.root.0.join("anchor"),
        "ledger",
        "examination",
        &h.f.runtime.provider,
    )
    .unwrap();
    h.store = ExecutionStore::open(
        h.root.0.join("ledger"),
        anchor,
        "ledger",
        "examination",
        h.f.runtime.provider.clone(),
    )
    .unwrap();
    h.f.held
        .retain(|(r, _)| r.id != "plan.json" && !r.id.starts_with("catalog/"));
    let now = 81;
    let a = h
        .store
        .reopen_admission(
            "attempt",
            &h.f.governance,
            &h.read,
            now,
            &Default::default(),
        )
        .unwrap();
    h.plan = CompiledPlan::compile_admission(
        a,
        &Default::default(),
        &h.f.sources(),
        &h.registry,
        &h.f.runtime,
        &h.f.plan.semantic_preferences,
        &h.f.governance,
        now,
    )
    .unwrap();
    let (_, op, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, now)
        .unwrap();
    assert_eq!(op.activities["a"].state, ExecutionState::Unknown);
    assert_eq!(h.plan.ready(&op, 64).unwrap(), ["c"]);
    assert!(h.begin(&head, "c", "expired-start", now).is_err());
    let head = published(
        h.store
            .reconcile_effect(
                &head,
                "attempt",
                "a",
                op.activities["a"].fence,
                "collect",
                Reconciliation::Run {
                    run: &completed,
                    completed_at_ms: Some(12),
                },
                &h.f.governance,
                &h.observe,
                now,
            )
            .unwrap(),
    );
    h.store
        .retire_expired(&head, "attempt", "retire", &h.f.governance, &h.observe, now)
        .unwrap()
        .unwrap();
    let (_, op, _) = h
        .store
        .operation("attempt", &h.f.governance, &h.read, now)
        .unwrap();
    assert!(op.state.terminal());
    assert_eq!(op.activities["a"].state, ExecutionState::Succeeded);
    for activity in ["b", "c"] {
        assert_eq!(op.activities[activity].state, ExecutionState::Skipped);
        assert_eq!(op.activities[activity].delivery, 0);
    }
}

#[test]
fn provider_delta_rejects_proof_from_another_mission() {
    let mut h = Harness::new();
    let input = native_transaction_input(&h);
    let mut next: critx_state::ledger::LedgerSnapshot =
        critx_state::records::decode(input.snapshot.as_ref().unwrap()).unwrap();
    next.revision += 1;
    next.parent = Some(h.head().digest);
    next.operations.insert(
        "attempt".into(),
        h.plan.admission().initial(&h.admit, 10).unwrap(),
    );
    h.f.plan.authority.mission = "other-mission".into();
    let proof = Admission::read(
        &critx_wire::Key::parse("plan.json").unwrap(),
        h.f.originals(),
        &Default::default(),
        h.f.plan.clone(),
    )
    .unwrap();
    assert!(matches!(
        transaction::PreparedTransaction::prepare_bound(
            input,
            "admit-foreign",
            critx_wire::Digest::from_bytes(b"admit"),
            next,
            Permission::Admit,
            Some(&h.plan.binding().digest),
            &h.f.governance,
            &h.admit,
            None,
            Some(transaction::InputEvidence::Admission(&proof)),
            10
        ),
        Err(critx_state::Error::Denied)
    ));
}

#[test]
fn provider_delta_refuses_new_attempt_before_original_effects_settle() {
    let mut h = Harness::new();
    let reserved = h.reserve();
    let (_, head) = started(h.begin(&reserved, "a", "start", 11).unwrap());
    h.f.plan.attempt = "retry".into();
    h.f.plan.operation_id = "second".into();
    h.f.plan.request = "retry".into();
    for stage in &mut h.f.plan.stages {
        stage.run_id.push_str("-retry");
    }
    let plan = h.f.compile(&h.registry).unwrap();
    let proof = plan.admission();
    let mut input = native_transaction_input(&h);
    for (r, b) in proof.journal_objects() {
        input.objects.insert(r.digest, b.to_vec());
    }
    let mut next: critx_state::ledger::LedgerSnapshot =
        critx_state::records::decode(input.snapshot.as_ref().unwrap()).unwrap();
    next.revision += 1;
    next.parent = Some(head.digest);
    next.operations
        .insert("retry".into(), proof.initial(&h.admit, 12).unwrap());
    assert!(matches!(
        transaction::PreparedTransaction::prepare_bound(
            input,
            "retry",
            critx_wire::Digest::from_bytes(b"repeat"),
            next,
            Permission::Admit,
            Some(&plan.binding().digest),
            &h.f.governance,
            &h.admit,
            None,
            Some(transaction::InputEvidence::Admission(proof)),
            12
        ),
        Err(critx_state::Error::Invalid(
            "repeat requires fresh run identities and reconciled prior effects"
        ))
    ));
}
