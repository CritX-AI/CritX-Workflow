//! G.1 classification, G.2 review-set and G.4 delta, against the bound API.
use critx_protocol::review::{
    packet::{PacketReview, ReviewInputs, Statement, delta, review_set},
    reduction::{Basis, Decision},
    *,
};
use critx_review::reduction::{Support, admissible_units};
use critx_wire::{SealedArtifact, kernel::incremental::Change, packet::SelectedReader};
use serde_json::{Value, json};
#[path = "support/packet.rs"]
mod fixture;
use fixture::{Fixture, declared, reader, small};

#[test]
fn shared_support_joins_units_only_when_touched() {
    let support = [
        Support { of: 1, on: 7 },
        Support { of: 2, on: 7 },
        Support { of: 3, on: 8 },
    ];
    let items = [1, 2, 3];
    assert!(admissible_units(&support, &[8], &|id| id, &items));
    assert!(!admissible_units(&support, &[7], &|id| id, &items));
    assert!(admissible_units(
        &support,
        &[7, 8],
        &|id| u32::from(id == 3),
        &items
    ));
}

fn plan(experimental: Value) -> Value {
    json!({
        "format": "critx-wire.assurance-plan/1", "id": "example.plan", "work_id": "example",
        "classes": [
            {"class": "contract", "kinds": ["requirement", "contract", "policy"], "reviewed": true, "floor": true, "admits": ["carried"]},
            {"class": "implementation", "kinds": ["source"], "reviewed": true, "floor": false, "admits": ["carried", "verified", "excluded", "sampled"]},
            {"class": "derived", "kinds": ["report"], "reviewed": true, "floor": false, "admits": ["carried", "verified"]},
            {"class": "records", "kinds": ["evidence", "record", "review", "derivation", "attestation", "decision"], "reviewed": false},
        ],
        "rules": [],
        "disclosure": {"default": "public", "minimum": []},
        "experimental": experimental,
    })
}

/// The small packet with a plan its contract binds, a generated table with
/// its derivation and checker result, and optionally more.
fn planned(plan: &Value) -> Fixture {
    let mut fixture = small();
    fixture
        .occurrences
        .retain(|occurrence| occurrence["id"] != "logo");
    fixture.relations.retain(|row| row["id"] != "r-depends");
    fixture.json_file(
        "plan",
        "policy",
        "assurance-plan",
        "plan.json",
        plan,
        declared(),
    );
    let contract = format!(
        "artifact_type: mission_contract\nplan: {}\n",
        fixture.digest("plan")
    );
    fixture.file(
        "contract",
        "contract",
        "mission-contract",
        "contract.yaml",
        contract.as_bytes(),
        reader("critx-wire.digest-mention/1"),
    );
    fixture.relation("r-binds", "contract", "contract", "binds", "plan");
    fixture.plan = Some("plan".into());
    fixture
        .file(
            "table",
            "report",
            "generated-table",
            "table.json",
            b"[1,2,3]",
            declared(),
        )
        .file(
            "check",
            "evidence",
            "relation-check",
            "check.txt",
            b"table equals kernel output\n",
            declared(),
        );
    let derivation = json!({
        "format": "critx-wire.derivation/1", "id": "derivation",
        "original": {"occurrence": "kernel", "sha256": fixture.digest("kernel")},
        "derivative": {"occurrence": "table", "sha256": fixture.digest("table")},
        "relation": "explicit_projection",
        "checker": {"check": "table-check", "result": {"occurrence": "check", "sha256": fixture.digest("check")}},
    });
    fixture.json_file(
        "derivation",
        "derivation",
        "derivation",
        "derivation.json",
        &derivation,
        reader("critx-wire.binder/1"),
    );
    fixture
        .relation("r-derives", "derivation", "table", "derives_from", "kernel")
        .relation("r-checked", "derivation", "table", "depends_on", "check")
        .root("table");
    fixture
}

fn bind(key: &str, format: &str, bytes: &[u8]) -> RecordRef {
    RecordRef {
        key: Key::parse(key).unwrap(),
        format: format.into(),
        byte_len: bytes.len() as u64,
        sha256: critx_wire::sha256_hex(bytes),
    }
}
fn seal(f: &mut Fixture) -> RecordRef {
    let b = serde_json::to_vec(&f.manifest()).unwrap();
    let r = bind("packet.json", critx_wire::packet::PACKET_FORMAT, &b);
    f.files.insert("packet.json".into(), b);
    r
}
fn view(f: &Fixture) -> ArtifactSet<'_> {
    ArtifactSet::new(
        &f.files
            .iter()
            .map(|(k, b)| SealedArtifact { key: k, bytes: b })
            .collect::<Vec<_>>(),
        Default::default(),
    )
    .unwrap()
}
fn accept(f: &mut Fixture, id: &str, items: &[&str]) {
    let mut review = decode(
        include_bytes!("fixtures/review-r1.json"),
        &Limits::default(),
    )
    .unwrap();
    review.units.clear();
    review.waivers.clear();
    review.subjects.clear();
    review.scope.subjects.clear();
    review.observations.clear();
    review.judgements.clear();
    review.remarks.clear();
    review.comments.clear();
    review.dispositions.clear();
    let mut rows = vec![];
    for &name in items {
        let o = f.occurrence(name);
        let path = Key::parse(o["path"].as_str().unwrap()).unwrap();
        let b = &f.files[path.as_str()];
        let version = Bytes::of(path.clone(), b);
        rows.push(version.clone());
        review.scope.subjects.push(path.clone());
        review.subjects.push(Subject {
            path: path.clone(),
            original: version.clone(),
        });
        review.units.push(Unit {
            id: name.into(),
            subject: path.clone(),
            anchor: Anchor {
                document: path,
                revision: version.clone(),
                target: Target::Span {
                    span: Span {
                        start: 0,
                        end: version.byte_len,
                    },
                },
            },
            item_sha256: version.sha256.clone(),
            criterion: None,
            consequential: true,
        });
        review.judgements.push(Judgement {
            origin: review.origins[0].id.clone(),
            unit: name.into(),
            revision: version.clone(),
            item_sha256: version.sha256,
            verdict: Verdict::Clean,
            remarks: vec![],
            note: None,
        });
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    let inventory =
        serde_json::to_vec(&json!({"format":"critx.inventory/1","entries":rows})).unwrap();
    let k = format!("{id}-inventory.json");
    review.origins[0].source = bind(&k, critx_wire::INVENTORY_FORMAT, &inventory);
    f.files.insert(k, inventory);
    f.file(
        id,
        "review",
        "review",
        &format!("{id}.json"),
        &canonical_bytes(&review).unwrap(),
        declared(),
    );
    f.occurrence(id)["format"] = json!(FORMAT);
}
fn waive(f: &mut Fixture, unit: &str, class: WaiverClass) {
    accept(f, "waiver", &[unit]);
    change_review(f, "waiver", |r| {
        r.judgements.clear();
        r.waivers.push(Waiver {
            actor: "reviewer".into(),
            unit: unit.into(),
            revision: r.units[0].anchor.revision.clone(),
            item_sha256: r.units[0].item_sha256.clone(),
            class,
            reason: "checked separately".into(),
        });
    });
}
fn change_review(f: &mut Fixture, id: &str, update: impl FnOnce(&mut Review)) {
    let key = format!("{id}.json");
    let mut r = decode(&f.files[&key], &Limits::default()).unwrap();
    update(&mut r);
    let bytes = canonical_bytes(&r).unwrap();
    f.occurrence(id)["sha256"] = json!(fixture::sha(&bytes));
    f.occurrence(id)["bytes"] = json!(bytes.len());
    f.files.insert(key, bytes);
}
fn run(base: Option<&Fixture>, f: &Fixture, reviews: &[&str], pinned: bool) -> PacketReview {
    witnessed(base, f, reviews, pinned).0
}
fn witnessed(
    base: Option<&Fixture>,
    f: &Fixture,
    reviews: &[&str],
    pinned: bool,
) -> (
    PacketReview,
    std::collections::BTreeMap<String, packet::CoveringReview>,
) {
    let mut head = f.clone();
    let h = seal(&mut head);
    let mut base = base.cloned();
    let br = base.as_mut().map(seal);
    let bs = base.as_ref().map(view);
    let pins = critx_wire::read_pins(br#"{"format":"critx-wire.trust-pins/1","id":"pins","pins":[{"signer":"reviewer","role":"reviewer","class":"person"},{"signer":"second","role":"reviewer","class":"person"}]}"#, &Limits::default()).unwrap();
    let mut input = ReviewInputs {
        pins: pinned.then_some(&pins),
        reviews,
        ..Default::default()
    };
    if head.files.contains_key("derivation.json") {
        input.readers.insert(
            Key::parse("derivation.json").unwrap(),
            SelectedReader::Binder {
                format: critx_wire::packet::DERIVATION_FORMAT,
            },
        );
    }
    PacketReview::with_coverage(
        &h,
        &view(&head),
        br.as_ref().zip(bs.as_ref()),
        &input,
        &Limits::default(),
    )
    .unwrap()
}
fn baseline() -> Fixture {
    planned(&plan(json!({"sampled":[],"units":false})))
}
#[test]
fn covering_review_names_exact_current_witness_in_either_order() {
    let mut f = baseline();
    for id in ["z", "a"] {
        accept(&mut f, id, &["kernel"]);
    }
    change_review(&mut f, "a", |r| {
        r.actors[0].user = "second".into();
    });
    for (order, key, user) in [
        (vec!["z"], "z.json", "reviewer"),
        (vec!["z", "a"], "a.json", "second"),
        (vec!["a", "z"], "a.json", "second"),
    ] {
        let (p, rows) = witnessed(None, &f, &order, true);
        assert!(!p.complete);
        let row = &rows["kernel"];
        assert_eq!(row.review, bind(key, FORMAT, &f.files[key]));
        assert_eq!((row.unit.as_str(), row.user.as_str()), ("kernel", user));
        assert_eq!(
            row.revision,
            decode(&f.files[key], &Limits::default())
                .unwrap()
                .judgements[0]
                .revision
        );
    }
    assert!(witnessed(None, &f, &["z"], false).1.is_empty());
    change_review(&mut f, "a", |r| {
        r.judgements[0].item_sha256 = critx_wire::sha256_hex(b"earlier")
    });
    assert!(witnessed(None, &f, &["a"], true).1.is_empty());
    waive(&mut f, "kernel", WaiverClass::Excluded);
    assert!(witnessed(None, &f, &["waiver"], true).1.is_empty());
}
#[test]
fn review_everything_without_a_base() {
    let f = small();
    let r = run(None, &f, &[], false);
    assert_eq!(r.queue, ["spec", "kernel", "run", "logo"]);
    assert!(!r.complete);
    assert!(r.classification.values().all(|c| *c == Change::Added));
}
#[test]
fn carrying_requires_untouched_pinned_credit() {
    let mut f = baseline();
    accept(&mut f, "review-one", &["kernel", "spec", "plan"]);
    let a = run(Some(&f), &f, &["review-one"], true);
    assert_eq!(a.decisions["kernel"], Decision::Waived(Basis::Carried));
    let b = run(Some(&f), &f, &["review-one"], false);
    assert_eq!(b.decisions["kernel"], Decision::Review);
    assert!(b.advisory.contains("review-one"));
    let mut h = f.clone();
    h.relations.retain(|r| r["id"] != "r-satisfies");
    let c = run(Some(&f), &h, &["review-one"], true);
    assert_eq!(c.classification["kernel"], Change::Modified);
    assert_eq!(c.decisions["kernel"], Decision::Review);
    let d = delta(&a, &c).decisions;
    assert!(!d.contains_key("plan"));
    assert_eq!(d["kernel"], Decision::Review);
    assert_eq!(d["contract"], Decision::Review);
}
#[test]
fn pinned_row_key_does_not_pin_the_user() {
    let mut f = baseline();
    accept(&mut f, "r", &["kernel"]);
    change_review(&mut f, "r", |r| r.actors[0].user = "mallory".into());
    let result = run(Some(&f), &f, &["r"], true);
    assert_eq!(result.decisions["kernel"], Decision::Review);
    assert!(result.advisory.contains("r"));
    change_review(&mut f, "r", |r| {
        r.actors[0].id = "local".into();
        r.origins[0].actor = "local".into();
        r.actors[0].user = "reviewer".into();
    });
    let result = run(Some(&f), &f, &["r"], true);
    assert!(matches!(
        result.waived["kernel"].statement,
        Statement::Carried(_)
    ));
    assert_eq!(result.waived["kernel"].user, "reviewer");
    assert_eq!(result.decisions["kernel"], Decision::Waived(Basis::Carried));
}
#[test]
fn carried_waiver_does_not_cover_changed_bytes() {
    let mut f = baseline();
    waive(&mut f, "kernel", WaiverClass::Excluded);
    assert_eq!(
        run(None, &f, &["waiver"], true).decisions["kernel"],
        Decision::Waived(Basis::Excluded)
    );
    let path = f.occurrence("kernel")["path"].as_str().unwrap().to_owned();
    let bytes = f.files.get_mut(&path).unwrap();
    bytes[0] ^= 1;
    let updated = Bytes::of(Key::parse(&path).unwrap(), bytes);
    f.occurrence("kernel")["sha256"] = json!(updated.sha256.to_artifact_digest());
    change_review(&mut f, "waiver", |r| {
        r.subjects[0].original = updated.clone();
        r.units[0].anchor.revision = updated.clone();
        r.units[0].item_sha256 = updated.sha256;
    });
    let result = run(None, &f, &["waiver"], true);
    assert!(!result.advisory.contains("waiver"));
    assert!(!result.waived.contains_key("kernel"));
    assert_eq!(result.decisions["kernel"], Decision::Review);
}
#[test]
fn verified_needs_passing_check_pinned_decider_and_admitted_nonfloor_class() {
    let mut f = baseline();
    waive(&mut f, "table", WaiverClass::Mechanical);
    let r = run(None, &f, &["waiver"], true);
    let source = &r.waived["table"];
    assert_eq!(source.user, "reviewer");
    assert_eq!(
        source.review,
        bind("waiver.json", FORMAT, &f.files["waiver.json"])
    );
    assert!(
        matches!(&source.statement, Statement::Waiver(w) if w.unit == "table" && w.reason == "checked separately" && w.actor == "reviewer")
    );
    assert!(matches!(
        r.decisions["table"],
        Decision::Waived(Basis::Verified { .. })
    ));
    let p = run(None, &f, &[], true);
    assert_eq!(p.decisions["table"], Decision::Review);
    assert!(matches!(p.pending["table"], Basis::Verified { .. }));
    assert_eq!(
        run(None, &f, &["waiver"], false).decisions["table"],
        Decision::Review
    );
    let mut unpinned = f.clone();
    change_review(&mut unpinned, "waiver", |r| {
        r.actors[0].user = "other".into()
    });
    assert_eq!(
        run(None, &unpinned, &["waiver"], true).decisions["table"],
        Decision::Review
    );
    let mut damaged = f.clone();
    damaged.files.get_mut("waiver.json").unwrap().push(b' ');
    assert_eq!(
        run(None, &damaged, &["waiver"], true).decisions["table"],
        Decision::Review
    );
    f.files.remove("check.txt");
    assert_eq!(
        run(None, &f, &["waiver"], true).decisions["table"],
        Decision::Review
    );
}
#[test]
fn sampled_family_needs_planned_minimum() {
    for min in [1, 2] {
        let mut f = planned(&plan(
            json!({"sampled":[{"family":"row","min":min}],"units":false,"queue":"support_weight"}),
        ));
        for id in ["one", "two"] {
            f.file(id, "source", "row", id, id.as_bytes(), declared());
        }
        let mut h = f.clone();
        accept(&mut h, "sample", &["one"]);
        waive(&mut h, "two", WaiverClass::Sampled);
        let r = run(Some(&f), &h, &["sample", "waiver"], true);
        assert_eq!(
            matches!(r.decisions["two"], Decision::Waived(Basis::Sampled { .. })),
            min == 1
        );
        assert!(r.queue.contains(&"one".to_owned()));
    }
}

#[test]
fn delta_keeps_every_limiting_state_and_names_the_full_head() {
    let mut f = small();
    f.files.remove("logo.bin");
    let a = run(None, &f, &[], false);
    let b = run(Some(&f), &f, &[], false);
    let d = delta(&a, &b);
    assert!(d.head.limiting.contains("bytes:logo"));
    assert_eq!(d.head.head.sha256, b.head.sha256);
    assert_eq!(d.decisions["kernel"], Decision::Review);
}

#[test]
fn review_classifies_an_element_by_its_own_kind_and_role() {
    // A requirements view holds a requirement and the case that verifies
    // it. The plan reviews requirements and does not review evidence.
    let mut fixture = planned(&plan(json!({"sampled": [], "units": false})));
    let document = json!({"items": {"R1": {"t": 1}, "V1": {"t": 2}, "N1": {"t": 3}}});
    fixture.json_file(
        "reqs",
        "requirement",
        "requirements",
        "reqs.json",
        &document,
        declared(),
    );
    let pairs = [
        ("R1", "/items/R1"),
        ("V1", "/items/V1"),
        ("N1", "/items/N1"),
    ];
    let (digests, frame) = critx_wire::packet::element_digests(&document, &pairs).unwrap();
    fixture.occurrence("reqs")["elements"] = json!([
        {"id": "R1", "pointer": "/items/R1", "sha256": digests[0]},
        {"id": "V1", "pointer": "/items/V1", "sha256": digests[1], "kind": "evidence", "role": "verification-case"},
        {"id": "N1", "pointer": "/items/N1", "sha256": digests[2], "kind": "source"},
    ]);
    fixture.occurrence("reqs")["frame_sha256"] = json!(frame);
    let record = run(None, &fixture, &[], false);
    assert!(record.decisions.contains_key("R1"));
    assert!(record.decisions.contains_key("N1"));
    assert!(!record.decisions.contains_key("V1"));
    let mut changed = fixture.clone();
    changed.occurrence("reqs")["role"] = json!("updated");
    let record = run(Some(&fixture), &changed, &[], false);
    assert_eq!(record.classification["R1"], Change::Modified);
    assert_eq!(record.classification["V1"], Change::Unchanged);
}

#[test]
fn floor_and_admits_gate_exclusion() {
    for (name, waived) in [("spec", false), ("kernel", true), ("table", false)] {
        let mut f = baseline();
        waive(&mut f, name, WaiverClass::Excluded);
        assert_eq!(
            run(None, &f, &["waiver"], true).decisions[name] == Decision::Waived(Basis::Excluded),
            waived
        );
    }
}
#[test]
fn pinned_finding_revokes_another_reviews_waiver_in_either_order() {
    let mut f = baseline();
    waive(&mut f, "kernel", WaiverClass::Excluded);
    accept(&mut f, "finding", &["kernel"]);
    change_review(&mut f, "finding", |r| {
        r.actors[0].user = "second".into();
        let j = &mut r.judgements[0];
        j.verdict = Verdict::Finding;
        j.remarks.push("issue".into());
        r.remarks.push(Remark {
            cites: None,
            id: "issue".into(),
            origin: j.origin.clone(),
            unit: Some(j.unit.clone()),
            anchor: r.units[0].anchor.clone(),
            kind: "finding".into(),
            severity: Severity::Major,
            text: "The change does not satisfy the requirement.".into(),
            criterion: None,
            unmatched_reason: None,
            evidence: vec![],
        });
    });
    accept(&mut f, "clean", &["kernel"]);
    assert!(
        witnessed(None, &f, &["clean", "finding"], true)
            .1
            .is_empty()
    );
    assert!(
        witnessed(None, &f, &["finding", "clean"], true)
            .1
            .is_empty()
    );
    for base in [None, Some(&f)] {
        for order in [["waiver", "finding"], ["finding", "waiver"]] {
            let result = run(base, &f, &order, true);
            assert!(result.advisory.is_empty());
            assert_eq!(result.decisions["kernel"], Decision::Review);
            assert!(
                !result.waived.contains_key("kernel") && !result.pending.contains_key("kernel")
            );
            assert!(!result.complete);
        }
    }
}
#[test]
fn unsupported_units_names_the_bound_plan() {
    let mut f = planned(&plan(json!({"units":true,"sampled":[]})));
    let h = seal(&mut f);
    let e = review_set(&h, &view(&f), None, &Default::default(), &Limits::default()).unwrap_err();
    assert_eq!(e.key.unwrap().as_str(), "plan.json");
    assert_eq!(e.pointer, "/experimental/units");
}

#[test]
fn review_set_spends_one_allowance_across_selected_reviews() {
    let mut f = baseline();
    for id in ["first", "other"] {
        accept(&mut f, id, &["kernel"]);
    }
    let budget = f.files["first.json"].len() + f.files["first-inventory.json"].len() + 256;
    let head = seal(&mut f);
    let set = view(&f);
    let run = |reviews| {
        review_set(
            &head,
            &set,
            None,
            &ReviewInputs {
                reviews,
                review_budget: Some(budget),
                ..Default::default()
            },
            &Limits::default(),
        )
    };
    assert!(run(&["first"]).is_ok());
    assert!(run(&["other"]).is_ok());
    let err = run(&["first", "other"]).unwrap_err();
    assert_eq!(err.code, critx_wire::Code::Limit);
    assert_eq!(err.key.unwrap().as_str(), "other.json");
}
