#![allow(clippy::unwrap_used, reason = "isolated bounded reservation fixtures")]
use super::*;
use critx_state::{
    ledger::{ActivityRecord, OperationRecord, Permission, permission_scope},
    runtime::{
        ActorObservation, ArtifactBinding, AuthorityRequirements, EffectClass, ExecutionLimits,
        ProviderIdentity, ReconciliationState, RetryPolicy, RetryStrategy,
    },
};

fn binding(id: &str, format: &str) -> ArtifactBinding {
    ArtifactBinding {
        id: id.into(),
        format: format.into(),
        bytes: 1,
        digest: Digest::from_bytes(id.as_bytes()),
    }
}
fn fixture(nodes: usize, deliveries: u32) -> (LedgerSnapshot, BTreeMap<String, Agreement>) {
    let digest = Digest::from_bytes(b"native");
    let provider = ProviderIdentity {
        implementation: "duroxide-pg".into(),
        version: "0.1.35".into(),
        namespace: "critx_budget".into(),
        binding: digest.clone(),
    };
    let plan = binding("plan", critx_protocol::Plan::FORMAT);
    let actor = ActorObservation {
        principal: "operator".into(),
        issuer: "native".into(),
        authentication_binding: digest.clone(),
        authority_binding: digest.clone(),
        policy_generation: 1,
    };
    let mut agreement = Agreement::new("attempt".into(), plan.digest.clone());
    let mut activities = BTreeMap::new();
    for index in 0..nodes {
        let id = format!("activity-{index}");
        agreement.activities.insert(
            id.clone(),
            EvidenceRequirements {
                maximum_object_bytes: 4096,
                maximum_total_bytes: 8192,
                maximum_objects: 2,
            },
        );
        activities.insert(
            id.clone(),
            ActivityRecord {
                role:critx_protocol::Role::Verify,dispatch_basis:None,cell_id:id.clone(),run_id:id.clone(),target:"linux".into(), selection:serde_json::from_value(serde_json::json!({"catalog_entry":"tool.toml","policy":"policy.json","parameters":{},"reader":{"id":"tool","version":"1","build":"native"},"features":[],"subjects":{},"inputs":{},"required_outputs":[]})).unwrap(),
                check: "check:test".into(),
                activity: id,
                effect: format!("effect-{index}"),
                definition: binding("definition", "definition/1"),
                capability: binding("capability", "capability/1"),
                dependencies: if index == 0 {
                    vec![]
                } else {
                    vec![format!("activity-{}", index - 1)]
                },
                effect_class: EffectClass::Pure,
                retry: RetryPolicy {
                    maximum_deliveries: deliveries,
                    strategy: RetryStrategy::PureRecompute,
                    reconciliation_capability: None,
                },
                limits: ExecutionLimits::reference(),
                capability_parallel: 1,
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
    let operation = OperationRecord {
        dispatch: digest.clone(),
        retained_inputs: vec![],
        attempt: "attempt".into(),
        request: "request".into(),
        operation_id: "operation".into(),
        plan: plan.clone(),
        semantic_preferences: digest.clone(),
        registry: binding("registry", "registry/1"),
        authority: AuthorityRequirements {
            mission: "mission".into(),
            principal: "operator".into(),
            delegates: vec![],
            issuer: "native".into(),
            scope: digest.clone(),
            policy: binding("policy", "policy/1"),
            gates: vec![],
            expires_at_ms: 100_000,
        },
        actor,
        state: ExecutionState::Admitted,
        cancellation_latched: false,
        maximum_parallel: 1,
        deadline_ms: 100_000,
        pause_latched: false,
        cancellation_targets: vec![],
        remaining_reservations: execution::MAX_CONTROLS as u32
            + 3
            + nodes as u32
                * deliveries
                * (4 + u32::from(execution::MAX_RECONCILIATION_OBSERVATIONS)),
        activities,
        controls: BTreeMap::new(),
        receipt: None,
        admitted_at_ms: 1,
    };
    let snapshot = LedgerSnapshot {
        format: execution::FORMAT.into(),
        store: "ledger".into(),
        mission: "mission".into(),
        last_scope: permission_scope(
            "mission",
            "ledger",
            &provider,
            Some(&plan.digest),
            Permission::Admit,
        ),
        provider,
        revision: 2,
        parent: Some(digest.clone()),
        next_fence: 0,
        operations: BTreeMap::from([("attempt".into(), operation)]),
        last_request: "request".into(),
        intent: digest,
    };
    (snapshot, BTreeMap::from([("attempt".into(), agreement)]))
}

#[test]
fn bounded_three_node_retry_graph_keeps_its_declared_population() {
    let (snapshot, objects) = fixture(3, 3);
    let reserved = reservation(&snapshot, &objects).unwrap();
    assert_eq!(reserved.evidence, 3 * 3 * 10 * 2 + 1);
    assert!(check_capacity(4096, 1, 2, 1, &reserved).is_ok());
    // The exact source function used by PG publication rejects the first byte
    // that would consume settlement capacity, before publishing any begin.
    let exact = EvidenceLimits::POSTGRES.maximum_total_bytes - reserved.bytes;
    assert!(check_capacity(exact, 1, 2, 1, &reserved).is_ok());
    assert!(matches!(
        check_capacity(exact + 1, 1, 2, 1, &reserved),
        Err(Error::Capacity(_))
    ));
    assert!(matches!(
        check_capacity(
            1,
            1,
            2,
            checks::MAX_ARTIFACTS as u64 - reserved.evidence + 1,
            &reserved
        ),
        Err(Error::Capacity(_))
    ));
}

#[test]
fn begin_unknown_and_terminal_settlement_spend_reserved_capacity_monotonically() {
    let (mut snapshot, objects) = fixture(1, 2);
    let initial = reservation(&snapshot, &objects).unwrap();
    let ceiling = snapshot_ceiling(&snapshot).unwrap();
    let prior = state::encode(&snapshot).unwrap();
    let operation = snapshot.operations.get_mut("attempt").unwrap();
    operation.remaining_reservations -= 1;
    let selected = operation.activities.get_mut("activity-0").unwrap();
    selected.delivery = 1;
    selected.fence = 1;
    selected.admitted_fence = 1;
    selected.state = ExecutionState::Running;
    selected.owner = Some("node".into());
    selected.request = Some("begin".into());
    selected.authority_binding = Some(Digest::from_bytes(b"execute"));
    selected.started_at_ms = Some(10);
    selected.atomic_deadline_ms = Some(1000);
    selected.lease_expires_at_ms = Some(1000);
    selected.reconciliation = ReconciliationState::Required;
    snapshot.next_fence = 1;
    let running = reservation(&snapshot, &objects).unwrap();
    assert_eq!(snapshot_ceiling(&snapshot).unwrap(), ceiling);
    assert_eq!(initial.evidence, running.evidence);
    assert!(initial.bytes >= running.bytes + state::encode(&snapshot).unwrap().len() as u64 + 1024);
    for observation in 0..=execution::MAX_RECONCILIATION_OBSERVATIONS {
        let previous = reservation(&snapshot, &objects).unwrap();
        let operation = snapshot.operations.get_mut("attempt").unwrap();
        operation.remaining_reservations -= 1;
        let selected = operation.activities.get_mut("activity-0").unwrap();
        selected.state = ExecutionState::Unknown;
        selected.reconciliation = ReconciliationState::Required;
        selected.reconciliation_observations = observation;
        let after = reservation(&snapshot, &objects).unwrap();
        assert_eq!(previous.evidence, after.evidence + 2);
        assert!(
            previous.bytes
                >= after.bytes
                    + ENGINE_HOLD.maximum_total_bytes
                    + state::encode(&snapshot).unwrap().len() as u64
                    + 1024
        );
    }
    let before_terminal = reservation(&snapshot, &objects).unwrap();
    let operation = snapshot.operations.get_mut("attempt").unwrap();
    operation.remaining_reservations -= 1;
    let selected = operation.activities.get_mut("activity-0").unwrap();
    selected.state = ExecutionState::Failed;
    selected.completed_at_ms = Some(20);
    selected.reconciliation = ReconciliationState::Resolved;
    let terminal = reservation(&snapshot, &objects).unwrap();
    assert!(before_terminal.bytes > terminal.bytes);
    assert_eq!(terminal.evidence, 1); // full domain receipt still reserved
    assert_eq!(snapshot_ceiling(&snapshot).unwrap(), ceiling);
    assert!(prior.len() < ceiling as usize); // prior immutable bytes remain intact
}

#[test]
fn capacity_errors_preserve_population_limits_and_checked_arithmetic() {
    let reserved = Reservation {
        bytes: 10,
        receipts: 2,
        objects: 3,
        evidence: 1,
    };
    assert!(check_capacity(u64::MAX, 0, 0, 0, &reserved).is_err());
    assert!(check_capacity(0, u64::MAX, 0, 0, &reserved).is_err());
    assert!(check_capacity(0, 0, u64::MAX, 0, &reserved).is_err());
    assert!(check_capacity(0, 0, 0, u64::MAX, &reserved).is_err());
    assert!(matches!(
        state_error(Error::Capacity("full")),
        critx_state::Error::Capacity("full")
    ));
}
