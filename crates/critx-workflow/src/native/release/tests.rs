use super::*;
use critx_runners::engine::{Admission, RoundInputs};
#[test]
fn inspect_before_enrollment_leaves_missing_empty_and_lock_only_state_unchanged() {
    if rustix::process::geteuid().as_raw() == 0 {
        return;
    }
    let dir = private_tempdir().unwrap();
    let root = dir.path().join("state");
    let opts = OperatorOptions {
        root: root.clone(),
        credential_file: dir.path().join("absent"),
    };
    let inspect = || ReleaseHost::inspect_fresh(&opts, ReleaseAction::Release).unwrap();
    let fresh = inspect().unwrap();
    assert_eq!(fresh["message"], "No decision has been recorded yet.");
    assert!(!root.exists());
    let custody = Custody::open(&root, true).unwrap();
    assert_eq!(inspect().unwrap(), fresh);
    assert_eq!(root.read_dir().unwrap().count(), 0);
    drop(custody.lock().unwrap());
    assert_eq!(inspect().unwrap(), fresh);
    custody.save("other.json", &true, false).unwrap();
    assert!(inspect().is_none());
}
fn candidate_with_bytes(bytes: &[u8]) -> Candidate {
    let artifact = binding("candidate", "application/octet-stream", bytes);
    let check_bytes = encoded(&RecordedCheck {
        format: "critx-workflow.recorded-release-check/1".into(),
        candidate_sha256: artifact.digest.clone(),
        checker: "source-regression".into(),
        checks_executed: true,
        checks: std::collections::BTreeMap::from([("declared-source-case".into(), true)]),
        qualification: "not_performed".into(),
        domain_acceptance: "not_recorded".into(),
    })
    .unwrap();
    let check = binding("check", "application/json", &check_bytes);
    let original = critx_wire::Bytes::of(critx_wire::Key::parse("candidate").unwrap(), bytes);
    let evidence = critx_wire::Bytes::of(critx_wire::Key::parse("check").unwrap(), &check_bytes);
    let review_bytes=encoded(&serde_json::json!({"format":critx_protocol::review::FORMAT,"work_id":"release","id":"review","revision":1,"purpose":"delivered_change","profile":{"key":"profile","byte_len":0,"sha256":critx_wire::sha256_hex(b""),"format":"critx.profile/1"},"scope":{"subjects":["candidate"],"criteria":[]},"subjects":[{"path":"candidate","original":original}],"baselines":[],"evidence":[evidence],"units":[{"id":"candidate","subject":"candidate","anchor":{"document":"candidate","revision":original,"target":{"kind":"span","span":{"start":0,"end":bytes.len()}}},"item_sha256":original.sha256,"consequential":true}],"observations":[],"judgements":[],"actors":[],"origins":[],"remarks":[],"comments":[],"proposals":[],"dispositions":[],"edits":[],"waivers":[]})).unwrap();
    Candidate {
        format: "critx-workflow.release-candidate/1".into(),
        request: "source-regression".into(),
        artifact,
        bytes: bytes.to_vec(),
        check,
        check_bytes,
        review: binding("review", "application/json", &review_bytes),
        review_bytes,
    }
}
fn candidate() -> Candidate {
    candidate_with_bytes(b"already-built-test-file")
}
fn decision(c: &Candidate) -> Decision {
    Decision {
        format: "critx-workflow.release-decision/1".into(),
        candidate: c.digest().unwrap(),
        artifact: c.artifact.clone(),
        check: c.check.clone(),
        review: c.review.clone(),
        destination: Digest::from_bytes(b"test-destination-not-enrollment"),
        principal: "local-uid-1000".into(),
        domain_accepted: true,
        approve_effects: true,
        action: ReleaseAction::Release,
        decided_at_ms: 1000,
        expires_at_ms: 2000,
    }
}
#[cfg(feature = "mcp")]
#[test]
fn mcp_inspection_cannot_select_native_coordinates_or_an_effect() {
    assert!(
        serde_json::from_value::<crate::mcp::ReleaseRead>(
            serde_json::json!({"selected":"release"})
        )
        .is_ok()
    );
    for value in [
        serde_json::json!({"selected":"release","state_dir":"/private/root"}),
        serde_json::json!({"selected":"release","database_url_file":"/private/credential"}),
        serde_json::json!({"selected":"promote"}),
        serde_json::json!({"selected":"release","approve_effects":true}),
    ] {
        assert!(serde_json::from_value::<crate::mcp::ReleaseRead>(value).is_err());
    }
}
#[test]
fn every_candidate_binding_is_exact_and_closed() {
    let c = candidate();
    c.validate().unwrap();
    for field in 0..3 {
        let mut changed = c.clone();
        match field {
            0 => changed.bytes.push(0),
            1 => changed.check_bytes.push(0),
            _ => changed.review_bytes.push(0),
        }
        assert!(changed.validate().is_err());
    }
    let mut raw = serde_json::to_value(&c).unwrap();
    raw["database_url"] = "postgres://public-must-not-select-native-authority".into();
    assert!(decode::<Candidate>(&encoded(&raw).unwrap(), MAX_RECORD).is_err());
    let mut raw = serde_json::to_value(&c).unwrap();
    raw["destination"] = "/native/target".into();
    assert!(decode::<Candidate>(&encoded(&raw).unwrap(), MAX_RECORD).is_err());
}
#[test]
fn recorded_check_and_review_never_substitute_for_both_decisions() {
    let c = candidate();
    let d = decision(&c);
    d.validate(&c, &d.destination, 1500).unwrap();
    for (accept, effect) in [(false, true), (true, false), (false, false)] {
        let mut denied = d.clone();
        denied.domain_accepted = accept;
        denied.approve_effects = effect;
        assert!(denied.validate(&c, &d.destination, 1500).is_err());
    }
    let changed = candidate_with_bytes(b"different-but-well-formed");
    changed.validate().unwrap();
    assert!(d.validate(&changed, &d.destination, 1500).is_err());
    assert!(
        d.validate(&c, &Digest::from_bytes(b"other-target"), 1500)
            .is_err()
    );
    assert!(d.validate(&c, &d.destination, 999).is_err());
    assert!(d.validate(&c, &d.destination, 2000).is_err());
}
#[test]
fn inputs_are_bounded_and_duplicate_json_members_refused() {
    let mut c = candidate();
    c.bytes = vec![0; MAX_CANDIDATE + 1];
    c.artifact = binding("candidate", "application/octet-stream", &c.bytes);
    assert!(c.validate().is_err());
    let mut c = candidate();
    c.check_bytes = br#"{"result":true,"result":false}"#.to_vec();
    c.check = binding("check", "application/json", &c.check_bytes);
    assert!(c.validate().is_err());
    let mut c = candidate();
    c.review_bytes = b"[]".to_vec();
    c.review = binding("review", "application/json", &c.review_bytes);
    assert!(c.validate().is_err());
}
#[test]
fn failed_stale_or_unlinked_recorded_material_cannot_reach_decision() {
    for executed in [false, true] {
        let mut c = candidate();
        let mut check: RecordedCheck = decode(&c.check_bytes, MAX_CANDIDATE).unwrap();
        check.checks_executed = executed;
        if executed {
            *check.checks.get_mut("declared-source-case").unwrap() = false;
        }
        c.check_bytes = encoded(&check).unwrap();
        c.check = binding("check", "application/json", &c.check_bytes);
        let mut review: serde_json::Value = serde_json::from_slice(&c.review_bytes).unwrap();
        review["evidence"][0]["sha256"] = serde_json::json!(&c.check.digest.as_str()[7..]);
        c.review_bytes = encoded(&review).unwrap();
        c.review = binding("review", "application/json", &c.review_bytes);
        assert!(matches!(c.validate(), Err(Error::Denied)));
    }
    let mut c = candidate();
    let mut check: RecordedCheck = decode(&c.check_bytes, MAX_CANDIDATE).unwrap();
    check.candidate_sha256 = Digest::from_bytes(b"another-candidate");
    c.check_bytes = encoded(&check).unwrap();
    c.check = binding("check", "application/json", &c.check_bytes);
    assert!(c.validate().is_err());
    for change in [0, 1, 2] {
        let mut c = candidate();
        let mut review: serde_json::Value = serde_json::from_slice(&c.review_bytes).unwrap();
        match change {
            0 => {
                review["subjects"][0]["original"]["sha256"] =
                    serde_json::json!(Digest::from_bytes(b"stale"))
            }
            1 => review["evidence"] = serde_json::json!([]),
            _ => review = serde_json::json!({"format":"unrelated-record/1"}),
        }
        c.review_bytes = encoded(&review).unwrap();
        c.review = binding("review", "application/json", &c.review_bytes);
        assert!(c.validate().is_err());
    }
}
#[test]
fn full_size_candidate_survives_private_custody_reopen() {
    if rustix::process::geteuid().as_raw() == 0 {
        return;
    }
    let dir = private_tempdir().unwrap();
    let path = dir.path();
    let candidate = candidate_with_bytes(&vec![b'a'; MAX_CANDIDATE]);
    candidate.validate().unwrap();
    let custody = Custody::open(path, false).unwrap();
    custody.save("candidate.json", &candidate, false).unwrap();
    drop(custody);
    let reopened = Custody::open(path, false).unwrap();
    let retained: Candidate = reopened.load("candidate.json", MAX_RECORD).unwrap();
    retained.validate().unwrap();
    assert_eq!(retained.digest().unwrap(), candidate.digest().unwrap());
    assert_eq!(retained.bytes, candidate.bytes);
}
#[test]
fn actual_private_root_probe_observes_exact_baseline_and_refuses_symlinks() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if rustix::process::geteuid().as_raw() == 0 {
        return;
    } // selected profile explicitly excludes root
    let dir = private_tempdir().unwrap();
    let root = dir.path();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join("current"))
        .unwrap();
    f.write_all(b"actual-baseline").unwrap();
    f.sync_all().unwrap();
    drop(f);
    let (observation, baseline) = filesystem::observe(root).unwrap();
    assert_eq!(baseline.as_deref(), Some(b"actual-baseline".as_slice()));
    assert_eq!(observation["write_sync_rename_readback"], true);
    let custody = Custody::open(root, false).unwrap();
    let worker = custody.execution_lock().unwrap();
    assert!(
        matches!(custody.execution_lock(), Err(Error::Conflict)),
        "a stable native node cannot acquire a second worker"
    );
    let administration = custody.lock().unwrap();
    drop(administration);
    drop(worker);
    drop(custody.execution_lock().unwrap()); // actual OS lock releases on owner drop
    std::fs::remove_file(root.join("current")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", root.join("current")).unwrap();
    assert!(filesystem::observe(root).is_err());
}

#[test]
fn schedule_validates_against_original_operator_decision_without_a_worker() {
    let c = candidate();
    let d = decision(&c);
    let e = Enrollment {
        format: "critx-workflow.release-enrollment/1".into(),
        uid: 1000,
        binary: Digest::from_bytes(b"fixture"),
        history: Digest::from_bytes(b"history"),
        credential: Digest::from_bytes(b"credential"),
        destination: "private".into(),
        destination_binding: d.destination.clone(),
        baseline: None,
        created_at_ms: 1000,
        expires_at_ms: 2000,
        observation: serde_json::json!({}),
    };
    let provider = critx_state::runtime::ProviderIdentity {
        binding: Digest::from_bytes(b"instance"),
        implementation: "local".into(),
        version: "1".into(),
        namespace: "release".into(),
    };
    let (_, sources, dispatch, p) = host::schedule(&e, &provider, &c, &d).unwrap();
    let key = critx_wire::Key::parse(&p.id).unwrap();
    let mut round = RoundInputs::default();
    round.sets.insert(
        critx_protocol::ViewId::Baseline(key.clone()),
        sources
            .iter()
            .map(|(r, b)| {
                (
                    critx_wire::Key::parse(&r.id).unwrap(),
                    std::sync::Arc::from(b.as_slice()),
                )
            })
            .collect(),
    );
    let a = Admission::read(&key, round, &Default::default(), dispatch).unwrap();
    assert_eq!(a.binding(), &p);
    assert!(a.inputs().iter().any(|r| r.id == "release-decision"));
    assert_eq!(a.spec().stages.last().unwrap().dependencies, ["promote"]);
}
