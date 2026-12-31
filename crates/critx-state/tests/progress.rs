#![cfg(all(feature = "files-receiver-state", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::panic)]
#[path = "support/progress.rs"]
mod support;
use critx_state::progress::GateOutcome;
use critx_state::{Error, progress::Receiver, store::Publication};
use critx_wire::{Digest, Sha256Hex, canonical_json_bytes};
use support::*;

#[test]
fn eligible_closure_is_native_and_reopened_receipt_is_only_evidence() {
    let mut f = Fixture::new();
    let gate = f.inspect_publish("gate-one").unwrap();
    assert_eq!(gate.receipt.outcome, GateOutcome::Eligible);
    let start = f
        .receiver
        .consume(gate.readiness.unwrap(), &f.context())
        .unwrap();
    assert_eq!(start.producer().sequence, 1);
    let expected = f.receiver.state(&f.governance, &f.read, 10).unwrap();
    let reopened = Receiver::open(
        f.temp.0.join("state"),
        f.temp.0.join("continuity"),
        "progress",
        "mission",
    )
    .unwrap();
    assert_eq!(
        reopened.state(&f.governance, &f.read, 10).unwrap(),
        expected
    );
    assert!(expected.1.last_gate.is_some());
}
#[test]
fn request_conflict_does_not_poison_continuity() {
    let mut f = Fixture::new();
    f.inspect_publish("same-request").unwrap();
    assert!(matches!(
        f.inspect_publish("same-request"),
        Err(Error::RequestConflict)
    ));
    f.receiver = Receiver::open(
        f.temp.0.join("state"),
        f.temp.0.join("continuity"),
        "progress",
        "mission",
    )
    .unwrap();
    assert!(matches!(
        f.inspect_publish("new-request").unwrap().publication,
        Publication::Published(_)
    ));
}
#[test]
fn stale_preparation_and_old_readiness_cannot_cross_new_head() {
    let mut f = Fixture::new();
    let stale = f.receiver.inspect(&f.context(), "stale").unwrap();
    let first = f.inspect_publish("first").unwrap();
    assert!(matches!(f.publish(stale), Err(Error::StaleHead)));
    f.inspect_publish("second").unwrap();
    assert!(
        f.receiver
            .consume(first.readiness.unwrap(), &f.context())
            .is_err()
    );
}
#[test]
fn changed_source_is_rejected_at_consumption_even_with_same_pointer() {
    let mut f = Fixture::new();
    let gate = f.inspect_publish("gate").unwrap();
    std::fs::write(
        f.temp.0.join("repository/artifact.txt"),
        b"modified artifact!",
    )
    .unwrap();
    assert!(
        f.receiver
            .consume(gate.readiness.unwrap(), &f.context())
            .is_err()
    );
    assert_eq!(
        f.inspect_publish("changed-source").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
}
#[test]
fn withdrawal_rollback_and_same_sequence_equivocation_never_reuse_offer() {
    let mut f = Fixture::new();
    let initial = f.record.clone();
    f.inspect_publish("initial").unwrap();
    f.advance();
    f.record.finalized_build = None;
    f.write_record();
    let waiting = f.inspect_publish("withdrawn").unwrap();
    assert_eq!(waiting.receipt.outcome, GateOutcome::Waiting);
    assert!(waiting.readiness.is_none());
    f.record = initial;
    f.write_record();
    assert_eq!(
        f.inspect_publish("rollback").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
    f.advance();
    f.record.phase = "different-record".into();
    f.write_record();
    assert_eq!(
        f.inspect_publish("equivocation").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
}
#[test]
fn native_qualification_recomputes_evidence_not_producer_pass() {
    let mut f = Fixture::new();
    let bytes = b"[4,9,17]";
    std::fs::write(f.temp.0.join("repository/evidence.json"), bytes).unwrap();
    let component = &mut f
        .record
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0];
    component.checks[0].evidence.sha256 = Sha256Hex::from_bytes(bytes);
    f.requirements
        .components
        .get_mut("arithmetic")
        .unwrap()
        .component = Digest::from_bytes(&canonical_json_bytes(component).unwrap());
    f.write_record();
    let result = f.inspect_publish("false-positive").unwrap();
    assert_eq!(result.receipt.outcome, GateOutcome::Blocked);
    assert!(result.readiness.is_none());
    assert!(
        result.receipt.checks[0]
            .detail
            .contains("independent native qualification")
    );
}
#[test]
fn component_identity_and_native_quota_are_not_producer_selected() {
    let mut f = Fixture::new();
    f.record
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0]
        .source_build_id = "different-build".into();
    f.write_record();
    assert_eq!(
        f.inspect_publish("different-build")
            .unwrap()
            .receipt
            .outcome,
        GateOutcome::Blocked
    );
    f.record
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0]
        .source_build_id = "synthetic-arithmetic".into();
    f.write_record();
    f.requirements.maximum_objects = 1;
    assert_eq!(
        f.inspect_publish("quota").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
}
#[test]
fn missing_history_needs_exact_owner_rebaseline_and_fresh_inspection() {
    let mut f = Fixture::new();
    f.inspect_publish("initial").unwrap();
    f.advance(); // Deliberately do not persist this predecessor.
    f.record.phase = "missing-middle".into();
    f.advance();
    let target = f.write_record();
    assert_eq!(
        f.inspect_publish("gap").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
    let reason = Digest::from_bytes(b"synthetic owner reviewed exact missing history");
    let scope = f
        .receiver
        .resynchronization_scope(&target, &reason)
        .unwrap();
    let authorization = f.governance.authorize(&f.actor, &scope, 10).unwrap();
    let permission = f
        .receiver
        .resynchronization(
            &f.governance,
            &authorization,
            10,
            reason.clone(),
            target.clone(),
        )
        .unwrap();
    let prepared = f
        .receiver
        .inspect_resynchronized(&f.context(), "rebaseline", permission)
        .unwrap();
    let result = f.publish(prepared).unwrap();
    assert_eq!(result.receipt.outcome, GateOutcome::Waiting);
    assert!(result.readiness.is_none());
    assert!(result.receipt.continuity_gap_not_verified);
    assert_eq!(result.receipt.prior_anchor.unwrap().sequence, 1);
    let result = f.inspect_publish("fresh-verification").unwrap();
    assert_eq!(result.receipt.outcome, GateOutcome::Eligible);
    assert!(result.receipt.continuity_gap_not_verified);
    f.receiver
        .consume(result.readiness.unwrap(), &f.context())
        .unwrap();
    assert!(
        f.receiver
            .resynchronization(&f.governance, &authorization, 10, reason, target)
            .is_err()
    );
}
#[test]
fn symlink_and_fifo_are_rejected_without_following_or_blocking() {
    let mut f = Fixture::new();
    let path = f.temp.0.join("repository/artifact.txt");
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("source.txt", &path).unwrap();
    assert_eq!(
        f.inspect_publish("symlink").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
    std::fs::remove_file(&path).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &path,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR,
        0,
    )
    .unwrap();
    assert_eq!(
        f.inspect_publish("fifo").unwrap().receipt.outcome,
        GateOutcome::Blocked
    );
}
#[test]
fn independent_continuity_pin_detects_state_snapshot_rollback() {
    let mut f = Fixture::new();
    let original = std::fs::read(f.temp.0.join("continuity/pin.json")).unwrap();
    f.inspect_publish("advance").unwrap();
    std::fs::write(f.temp.0.join("continuity/pin.json"), original).unwrap();
    assert!(
        Receiver::open(
            f.temp.0.join("state"),
            f.temp.0.join("continuity"),
            "progress",
            "mission"
        )
        .is_err()
    );
}
#[test]
fn pointer_change_after_inspection_is_not_published() {
    let mut f = Fixture::new();
    let prepared = f.receiver.inspect(&f.context(), "prepared").unwrap();
    f.advance();
    f.write_record();
    assert!(f.publish(prepared).is_err());
    assert_eq!(
        f.receiver
            .state(&f.governance, &f.read, 10)
            .unwrap()
            .0
            .revision,
        1
    );
}

#[test]
fn uncertain_projection_never_mints_readiness_and_reconciles_exact_head() {
    let mut f = Fixture::new();
    let projection = f.temp.0.join("state/store.json");
    std::fs::remove_file(&projection).unwrap();
    std::fs::create_dir(&projection).unwrap();
    std::fs::write(projection.join("obstruction"), b"owned fixture obstruction").unwrap();
    let result = f.inspect_publish("uncertain").unwrap();
    assert!(matches!(result.publication, Publication::Uncertain { .. }));
    assert!(result.readiness.is_none());
    let (head, state) = f.receiver.state(&f.governance, &f.read, 10).unwrap();
    assert_eq!(head.revision, 2);
    assert_eq!(state.last_gate.unwrap().id, "uncertain");
    std::fs::remove_dir_all(&projection).unwrap();
    let mut store = critx_state::store::FileStore::open(
        f.temp.0.join("state"),
        "progress",
        critx_state::store::StoreKind::Progress,
    )
    .unwrap();
    store.repair_manifest().unwrap();
    let result = f.inspect_publish("fresh-after-reconciliation").unwrap();
    f.receiver
        .consume(result.readiness.unwrap(), &f.context())
        .unwrap();
}

#[cfg(feature = "redb-store")]
#[test]
fn redb_refuses_files_only_receiver_before_creating_database() {
    let temp = Temp::new();
    let path = temp.0.join("receiver.redb");
    assert!(
        critx_state::redb_store::RedbStore::open(
            &path,
            "progress",
            critx_state::store::StoreKind::Progress
        )
        .is_err()
    );
    assert!(!path.exists());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_refuses_files_only_receiver_before_creating_database() {
    let temp = Temp::new();
    let path = temp.0.join("receiver.sqlite");
    assert!(
        critx_state::sqlite_store::SqliteStore::open(
            &path,
            "progress",
            critx_state::store::StoreKind::Progress
        )
        .is_err()
    );
    assert!(!path.exists());
}
