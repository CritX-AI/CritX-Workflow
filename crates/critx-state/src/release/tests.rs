#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: successful setup and transitions are assertions in these isolated journal tests"
)]

use super::*;
use critx_wire::Key;
use serde_json::json;
use std::sync::Arc;

fn bytes(key: &str) -> Bytes {
    Bytes::of(Key::parse(key).unwrap(), key.as_bytes())
}
/// A reference to retained private text, under the key the host derives.
fn private(name: &str) -> Bytes {
    private_ref(&Bytes::of(Key::parse(name).unwrap(), name.as_bytes()))
}
/// A zero-length reference, otherwise well formed.
fn empty(name: &str) -> Bytes {
    Bytes::of(Key::parse(name).unwrap(), b"")
}
fn reference(key: &str, format: &str) -> RecordRef {
    let b = bytes(key);
    RecordRef {
        key: b.key,
        byte_len: b.byte_len,
        sha256: b.sha256,
        format: format.into(),
    }
}
fn append(r: &mut RoundCapture, entry: Entry) -> Result<()> {
    r.append(r.sequence + 1, &r.head.clone(), entry)
}
fn observation(step: Option<&str>, fence: u64, outcome: Outcome) -> Observation {
    Observation {
        step: step.map(String::from),
        fence,
        outcome,
        state: None,
        correlation: String::new(),
        evidence: vec![bytes("evidence")],
        // A not-run observation always says why.
        reason: (outcome == Outcome::NotRun).then(|| Reason::of(Category::PreconditionNotShown)),
        retry_after_ms: None,
        at_ms: None,
        handed_over_at_ms: None,
        acknowledged_at_ms: None,
        returned: None,
        reading: None,
        read_before: None,
    }
}
fn admission() -> Entry {
    let d = Digest::from_bytes(b"lab");
    let target = |coordinate: &str| Target {
        service: "repo".into(),
        coordinate: coordinate.into(),
        audience: "local".into(),
        authority: "owner".into(),
    };
    let steps = [
        ("push", "git.push", Some("main")),
        ("deploy", "worker.deploy", Some("site")),
        ("upload", "crate.upload", Some("crate")),
        ("scan", "history.scan", None),
    ]
    .into_iter()
    .map(|(id, kind, coordinate)| {
        (
            id.into(),
            Member {
                kind: kind.into(),
                needs: BTreeSet::new(),
                target: coordinate.map(target),
                operation: None,
                version_use: None,
            },
        )
    })
    .collect();
    let m = Membership {
        retirement_policy: None,
        follows: None,
        round: "r".into(),
        product: "p".into(),
        version: "1".into(),
        environment: "lab".into(),
        description: bytes("description"),
        bindings: bytes("bindings"),
        statements: BTreeMap::from([(
            "mac-unavailable".to_owned(),
            "the Apple arm64 runner is not available; its checks run when it is back".to_owned(),
        )]),
        registrations: [
            ("git.push", false, "can move the branch again"),
            ("worker.deploy", false, "creates another deployment"),
            ("crate.upload", true, "is refused"),
            ("history.scan", true, "reads again"),
        ]
        .into_iter()
        .map(|(kind, duplicate_harmless, second_send)| {
            (
                kind.to_owned(),
                Registration {
                    version_use: None,
                    identity: Digest::from_bytes(kind.as_bytes()),
                    duplicate_harmless,
                    second_send: second_send.into(),
                    late_arrival: String::new(),
                },
            )
        })
        .collect(),
        steps,
        probes: BTreeSet::new(),
        batches: BTreeMap::new(),
        leases: BTreeMap::new(),
        worker: "worker".into(),
        provider: ProviderIdentity {
            implementation: "pg".into(),
            version: "1".into(),
            namespace: "lab".into(),
            binding: d.clone(),
        },
        history: d,
    };
    Entry::Admission {
        membership: Some(Box::new(m)),
        revision: Revision {
            pins: bytes("pins"),
            correction: None,
            parent: None,
        },
    }
}

fn versioned_admission() -> Entry {
    let mut entry = admission();
    if let Entry::Admission {
        membership: Some(m),
        ..
    } = &mut entry
    {
        m.retirement_policy = Some(RetirementPolicy::VersionUse);
        for r in m.registrations.values_mut() {
            r.version_use = Some(VersionUse::DoesNotSpend);
        }
    }
    entry
}

#[test]
fn admission_requires_consistent_version_use_and_bound_operations() {
    for (registration, operation, version_use, expected) in [
        (
            None,
            Some(Operation::HostedPublication),
            Some(VersionUse::Spends),
            Some("declare version use for every registered kind"),
        ),
        (
            Some(VersionUse::ByBoundOperation),
            None,
            None,
            Some("bind the member's operation at its effective destination"),
        ),
        (
            Some(VersionUse::ByBoundOperation),
            Some(Operation::HostedPublication),
            None,
            Some("bind the member's operation at its effective destination"),
        ),
        (
            Some(VersionUse::ByBoundOperation),
            Some(Operation::HostedPublication),
            Some(VersionUse::DoesNotSpend),
            Some("bind the member's operation at its effective destination"),
        ),
        (
            Some(VersionUse::ByBoundOperation),
            Some(Operation::PublishedRelease),
            Some(VersionUse::Spends),
            Some("bind the member's operation at its effective destination"),
        ),
        (
            Some(VersionUse::ByBoundOperation),
            Some(Operation::HostedPublication),
            Some(VersionUse::Spends),
            None,
        ),
    ] {
        let mut entry = versioned_admission();
        if let Entry::Admission {
            membership: Some(m),
            ..
        } = &mut entry
        {
            let member = m.steps.get_mut("push").unwrap();
            member.kind = "hosted.release".into();
            member.operation = operation;
            member.version_use = version_use;
            let mut r = m.registrations.get("git.push").unwrap().clone();
            r.version_use = registration;
            m.registrations.insert(member.kind.clone(), r);
        }
        let result = RoundCapture::first(entry);
        if let Some(expected) = expected {
            assert!(
                matches!(result, Err(Error::Invalid(message)) if message == expected),
                "{result:?}"
            );
        } else {
            assert_eq!(
                result
                    .unwrap()
                    .membership
                    .steps
                    .get("push")
                    .unwrap()
                    .version_use,
                Some(VersionUse::Spends)
            );
        }
    }
}

#[test]
fn the_following_sheet_refuses_a_decision_already_used_by_the_predecessor() {
    let mut a = prepared();
    let recorded = answer(&a, "allow", true);
    append(&mut a, recorded).unwrap();
    append(
        &mut a,
        Entry::Closed {
            closure: Closure::Retired,
        },
    )
    .unwrap();
    let mut following = admission();
    if let Entry::Admission {
        membership: Some(m),
        ..
    } = &mut following
    {
        m.round = "following".into();
        m.follows = Some(Predecessor {
            round: a.membership.round.clone(),
            final_head: a.head.clone(),
            closed_sequence: a.sequence,
        });
    }
    let mut b = RoundCapture::first(following).unwrap();
    let Entry::Answer { mut sheet, .. } = answer(&b, "new-answer", true) else {
        unreachable!()
    };
    b.predecessor = Some(Arc::new(a));
    sheet.round.clone_from(&b.membership.round);
    sheet.decision.key = Key::parse("copied-decision").unwrap();
    assert!(
        matches!(sheet.check_partition(&b), Err(Error::Invalid(message)) if message.contains("predecessor's decision"))
    );
    sheet.decision = reference("new-decision", "critx.decision/1");
    sheet.check_partition(&b).unwrap();
}

#[test]
#[ignore = "requires a retained release history and its independently saved capture"]
fn retained_admissions_keep_their_genesis_and_legacy_disposition() {
    let file = std::env::var("CRITX_RETAINED_HISTORY").unwrap();
    let saved: serde_json::Value = serde_json::from_slice(
        &std::fs::read(file.replace(".history.json", ".capture.json")).unwrap(),
    )
    .unwrap();
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let mut entries = entries.into_iter();
    let original = entries.next().unwrap();
    let first: Entry = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(
        canonical_json_bytes(&first).unwrap(),
        canonical_json_bytes(&original).unwrap()
    );
    let mut r = RoundCapture::first(first).unwrap();
    assert_eq!(
        serde_json::to_value(&r.genesis).unwrap(),
        *saved.get("genesis").unwrap()
    );
    assert!(r.membership.retirement_policy.is_none());
    for raw in entries {
        append(&mut r, serde_json::from_value(raw).unwrap()).unwrap();
    }
    assert_eq!(
        serde_json::to_value(&r.head).unwrap(),
        *saved.get("head").unwrap()
    );
    if r.closure.is_none() {
        append(
            &mut r,
            Entry::Closed {
                closure: Closure::Retired,
            },
        )
        .unwrap();
    }
    assert_eq!(
        r.version_disposition().released,
        r.closure == Some(Closure::Retired) && !r.dispatched()
    );
}

#[test]
fn a_settled_version_on_an_earlier_revision_stays_spent() {
    for outcome in [Outcome::Applied, Outcome::Correspondence] {
        let mut entry = admission();
        if let Entry::Admission {
            membership: Some(m),
            ..
        } = &mut entry
        {
            m.retirement_policy = Some(RetirementPolicy::VersionUse);
            for (k, v) in &mut m.registrations {
                v.version_use = Some(if k == "crate.upload" {
                    VersionUse::Spends
                } else {
                    VersionUse::DoesNotSpend
                });
            }
        }
        let mut r = RoundCapture::first(entry).unwrap();
        append(
            &mut r,
            Entry::Observation {
                observed: observation(None, 0, Outcome::Prepared),
            },
        )
        .unwrap();
        let ans = answer_with(&r, "allow", true, &["upload"], None, "2026-01-01T00:00:00Z");
        append(&mut r, ans).unwrap();
        let c = claim(&r, "upload");
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(c.clone()),
            },
        )
        .unwrap();
        let mut o = observation(Some("upload"), c.fence, outcome);
        o.state = Some(c.intent.after);
        if outcome == Outcome::Applied {
            o.correlation = c.intent.effect.to_string();
        }
        append(&mut r, Entry::Observation { observed: o }).unwrap();
        let scan = claim(&r, "scan");
        let fence = scan.fence;
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(scan),
            },
        )
        .unwrap();
        append(
            &mut r,
            Entry::Observation {
                observed: observation(Some("scan"), fence, Outcome::Failed),
            },
        )
        .unwrap();
        let revision = Revision {
            parent: Some(r.head.clone()),
            pins: bytes("other-pins"),
            correction: Some(bytes("fix")),
        };
        append(
            &mut r,
            Entry::Admission {
                membership: None,
                revision,
            },
        )
        .unwrap();
        append(
            &mut r,
            Entry::Closed {
                closure: Closure::Retired,
            },
        )
        .unwrap();
        assert!(!r.version_disposition().released);
        assert!(
            r.version_disposition()
                .reason
                .contains("upload at repo crate")
        );
    }
}

#[test]
fn lifecycle_registration_refuses_a_harmless_duplicate() {
    for kind in ["transfer.create", "transfer.delete"] {
        let mut entry = admission();
        if let Entry::Admission {
            membership: Some(m),
            ..
        } = &mut entry
        {
            let registration = m.registrations.get("crate.upload").unwrap().clone();
            m.registrations.insert(kind.into(), registration);
        }
        assert!(matches!(
            RoundCapture::first(entry),
            Err(Error::Invalid(
                "a transfer lifecycle write is not duplicate-harmless"
            ))
        ));
    }
}

fn prepared() -> RoundCapture {
    let mut r = RoundCapture::first(admission()).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(None, 0, Outcome::Prepared),
        },
    )
    .unwrap();
    r
}
fn answer(r: &RoundCapture, id: &str, allow: bool) -> Entry {
    answer_at(r, id, allow, "2026-01-01T00:00:00Z")
}
fn answer_at(r: &RoundCapture, id: &str, allow: bool, answered_at: &str) -> Entry {
    answer_with(r, id, allow, &["push"], None, answered_at)
}
/// An answer to `rows`. With `said`, a conversation answer the owner spoke at that time.
fn answer_with(
    r: &RoundCapture,
    id: &str,
    allow: bool,
    rows: &[&str],
    said: Option<&str>,
    answered_at: &str,
) -> Entry {
    // Each answer is to the sheet shown now: a new number once the journal holds another.
    let sheet = Sheet {
        round: "r".into(),
        head: r.head.clone(),
        number: r.sheet.as_ref().map_or(1, |(n, _)| n + 1),
        decision: reference("decision", "critx.decision/1"),
        rows: ["push", "deploy", "upload"]
            .into_iter()
            .map(|step| {
                (
                    step.to_owned(),
                    SheetRow {
                        target: r
                            .membership
                            .steps
                            .get(step)
                            .unwrap()
                            .target
                            .clone()
                            .unwrap(),
                        entries: vec![bytes("object")],
                        held: r.held.get(step).cloned(),
                    },
                )
            })
            .collect(),
    };
    let members: Vec<_> = rows
        .iter()
        .map(|step| json!({"step":step,"entries":[bytes("object")]}))
        .collect();
    let mut a = json!({"format":"critx.release-authorization/2","id":id,"work_id":"w","revision":1,"round":"r",
        "description":reference("description","critx.release-description/1"),"environment":{"kind":"lab","binding":r.membership.bindings},
        "sheet":{"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")},"members":members,
        "corrections":"none","authority":"owner","instruction":"local fixture","channel":"terminal","answered_at":answered_at,
        "expires":"2026-01-01T01:00:00Z","answer":if allow {"allow"} else {"deny"}, "decision":sheet.decision,
        "candidate":reference("candidate","critx.inventory/1"),"argument":reference("argument","critx.assurance-case/2")});
    if let Some(said) = said {
        let fields = a.as_object_mut().unwrap();
        fields.insert("channel".into(), json!("conversation"));
        fields.insert("said_at".into(), json!(said));
    }
    Entry::Answer {
        sheet: Box::new(sheet),
        authorization: a.to_string(),
    }
}
fn request(effect: &Digest) -> String {
    request_identifier("upload", effect)
}
fn claim(r: &RoundCapture, step: &str) -> Claim {
    let effect =
        Digest::from_bytes(&canonical_json_bytes(&(&r.membership.round, &r.head, step)).unwrap());
    Claim {
        intent: Intent {
            request: Some(request(&effect)),
            effect,
            step: step.into(),
            target: r.membership.steps.get(step).unwrap().target.clone(),
            before: None,
            after: Digest::from_bytes(b"after"),
            sealed: vec![bytes("object")],
            coverage: r.coverage(step, 1).cloned(),
        },
        attempt: 1,
        fence: r.sequence + 1,
        worker: "worker".into(),
        claimed_at_ms: 1,
        lease_until_ms: 100,
    }
}
fn write_claim() -> (RoundCapture, Claim) {
    claimed("push")
}
fn claimed(step: &str) -> (RoundCapture, Claim) {
    let mut r = prepared();
    let entry = answer_with(
        &r,
        "allow",
        true,
        &["deploy", "push", "upload"],
        None,
        "2026-01-01T00:00:00Z",
    );
    append(&mut r, entry).unwrap();
    let c = claim(&r, step);
    append(
        &mut r,
        Entry::Intent {
            claim: Box::new(c.clone()),
        },
    )
    .unwrap();
    (r, c)
}
#[test]
fn stale_head_and_double_claim_leave_the_first_fence() {
    let (mut r, mut c) = write_claim();
    c.fence = r.sequence + 1;
    let e = Entry::Intent { claim: Box::new(c) };
    assert!(matches!(
        r.append(r.sequence + 1, &Digest::from_bytes(b"old"), e.clone()),
        Err(Error::StaleHead)
    ));
    assert!(matches!(append(&mut r, e), Err(Error::RequestConflict)));
}
#[test]
fn only_the_original_intent_can_retry_at_or_after_its_wait() {
    let (mut r, mut c) = write_claim();
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    assert!(refused.check(&c).is_err());
    refused.retry_after_ms = Some(50);
    append(&mut r, Entry::Observation { observed: refused }).unwrap();
    c.attempt = 2;
    c.fence = r.sequence + 1;
    c.claimed_at_ms = 49;
    assert!(matches!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(c.clone())
            }
        ),
        Err(Error::RequestConflict)
    ));
    c.claimed_at_ms = 50;
    let mut different = c.clone();
    different.intent.after = Digest::from_bytes(b"different");
    assert!(matches!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(different)
            }
        ),
        Err(Error::RequestConflict)
    ));
    append(&mut r, Entry::Intent { claim: Box::new(c) }).unwrap();
}
#[test]
fn journal_refuses_read_receipts_wrong_bytes_and_sibling_attribution() {
    let (mut r, c) = write_claim();
    let mut o = observation(Some("push"), c.fence, Outcome::Read);
    for (outcome, state, correlation) in [
        (
            Outcome::Read,
            Some(c.intent.after.clone()),
            c.intent.effect.as_str(),
        ),
        (Outcome::Applied, None, c.intent.effect.as_str()),
        (
            Outcome::Correspondence,
            Some(Digest::from_bytes(b"other")),
            "sibling",
        ),
        (Outcome::Applied, Some(c.intent.after.clone()), "sibling"),
    ] {
        o.outcome = outcome;
        o.state = state;
        o.correlation = correlation.into();
        assert!(matches!(
            append(
                &mut r,
                Entry::Observation {
                    observed: o.clone()
                }
            ),
            Err(Error::Invalid("unbound release observation"))
        ));
    }
    o.correlation = request(&c.intent.effect);
    append(&mut r, Entry::Observation { observed: o }).unwrap();
}
#[test]
fn unresolved_claim_blocks_successor_even_with_a_failed_sibling() {
    let (mut r, _) = write_claim();
    let c = claim(&r, "scan");
    let fence = c.fence;
    append(&mut r, Entry::Intent { claim: Box::new(c) }).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("scan"), fence, Outcome::Failed),
        },
    )
    .unwrap();
    let next = Entry::Admission {
        membership: None,
        revision: Revision {
            pins: bytes("new"),
            correction: Some(bytes("review")),
            parent: Some(r.head.clone()),
        },
    };
    assert!(matches!(append(&mut r, next), Err(Error::StaleHead)));
    assert!(matches!(
        append(
            &mut r,
            Entry::Closed {
                closure: Closure::Retired
            }
        ),
        Err(Error::Invalid(_))
    ));
}
#[test]
fn sheet_mismatch_denial_expiry_and_replay_cannot_grant_a_claim() {
    let mut r = prepared();
    let allow = answer(&r, "yes", true);
    let mut wrong = allow.clone();
    if let Entry::Answer { sheet, .. } = &mut wrong {
        sheet.number += 1;
    }
    assert!(matches!(append(&mut r, wrong), Err(Error::Invalid(_))));
    append(&mut r, allow.clone()).unwrap();
    let intent = claim(&r, "push").intent;
    assert!(intent.check(&r, 1).is_ok());
    assert!(matches!(intent.check(&r, u64::MAX), Err(Error::Denied)));
    let mut invented = intent.clone();
    invented.coverage.as_mut().unwrap().answer = Digest::from_bytes(b"unrecorded");
    assert!(matches!(invented.check(&r, 1), Err(Error::Denied)));
    let deny = answer_at(&r, "no", false, "2026-01-01T00:00:01Z");
    append(&mut r, deny).unwrap();
    assert!(append(&mut r, allow).is_err());
    assert!(matches!(intent.check(&r, 1), Err(Error::Denied)));
}
#[test]
fn a_spoken_answer_is_ordered_by_when_the_owner_spoke() {
    let mut r = prepared();
    // A denial of `push`, spoken and recorded at 10:05.
    let deny = answer_with(
        &r,
        "deny",
        false,
        &["push"],
        Some("2026-01-01T00:10:05Z"),
        "2026-01-01T00:10:05Z",
    );
    append(&mut r, deny).unwrap();
    // An allow of `push` and of the untouched `deploy`, spoken at 10:00 and recorded at 10:06.
    let older = answer_with(
        &r,
        "allow-spoken-earlier",
        true,
        &["deploy", "push"],
        Some("2026-01-01T00:10:00Z"),
        "2026-01-01T00:10:06Z",
    );
    assert!(matches!(
        append(&mut r, older),
        Err(Error::Invalid(m)) if m.starts_with("answer is not later")
    ));
    // Refused whole: the untouched row gained no coverage either.
    assert!(r.coverage("push", 1).is_none());
    assert!(r.coverage("deploy", 1).is_none());
    assert!(!r.owner_time_us.contains_key("deploy"));
    let later = answer_with(
        &r,
        "allow-spoken-later",
        true,
        &["deploy", "push"],
        Some("2026-01-01T00:10:07Z"),
        "2026-01-01T00:10:08Z",
    );
    append(&mut r, later).unwrap();
    assert!(r.coverage("push", 1).is_some() && r.coverage("deploy", 1).is_some());
}
#[test]
fn an_older_answer_cannot_overtake_a_later_denial() {
    let mut r = prepared();
    let older_allow = answer_at(&r, "allow-retried", true, "2026-01-01T00:10:00Z");
    let deny = answer_at(&r, "deny", false, "2026-01-01T00:10:05Z");
    append(&mut r, deny).unwrap();
    assert!(matches!(
        append(&mut r, older_allow),
        Err(Error::Invalid(m)) if m.starts_with("answer is not later")
    ));
    let same_time = answer_at(&r, "allow-same-time", true, "2026-01-01T00:10:05Z");
    assert!(matches!(append(&mut r, same_time), Err(Error::Invalid(_))));
    let asked_again = answer_at(&r, "allow-asked-again", true, "2026-01-01T00:12:00.5Z");
    append(&mut r, asked_again).unwrap();
    assert!(r.coverage("push", 1).is_some());
}
#[test]
fn a_request_identifier_carries_exactly_one_effect_in_its_field() {
    let (mut r, c) = write_claim();
    let effect = c.intent.effect.as_str().trim_start_matches("sha256:");
    let sibling = Digest::from_bytes(
        &canonical_json_bytes(&(&r.membership.round, &r.head, "deploy")).unwrap(),
    );
    let other = sibling.as_str().trim_start_matches("sha256:");
    for bad in [
        "v1.4.0".to_owned(),
        format!("upload.{other}"),
        // One identifier naming both effects could attribute either write.
        format!("upload.{effect}{other}"),
        format!("upload.{other}{effect}"),
        format!("{other}.{effect}"),
        format!("upload.{effect}.x"),
        effect.to_owned(),
    ] {
        let mut intent = c.intent.clone();
        intent.request = Some(bad.clone());
        assert!(matches!(intent.check(&r, 1), Err(Error::Denied)), "{bad}");
    }
    assert!(c.intent.check(&r, 1).is_ok());
    // Two members never share one identifier.
    let mut twin = claim(&r, "deploy");
    twin.intent.request = c.intent.request.clone();
    assert!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(twin)
            }
        )
        .is_err()
    );
}
#[test]
fn a_refusal_wait_must_lie_after_the_claim() {
    let (mut r, c) = write_claim();
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    for wait in [0, c.claimed_at_ms] {
        refused.retry_after_ms = Some(wait);
        assert!(matches!(
            append(
                &mut r,
                Entry::Observation {
                    observed: refused.clone()
                }
            ),
            Err(Error::Invalid("unbound release observation"))
        ));
    }
    refused.evidence.clear();
    refused.retry_after_ms = Some(c.claimed_at_ms + 1);
    assert!(append(&mut r, Entry::Observation { observed: refused }).is_err());
}
#[test]
fn a_zero_length_reference_never_counts_as_evidence() {
    let (mut r, c) = write_claim();
    let empty = empty("proof");
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    refused.retry_after_ms = Some(c.claimed_at_ms + 1);
    refused.evidence = vec![empty.clone()];
    assert!(
        append(
            &mut r,
            Entry::Observation {
                observed: refused.clone()
            }
        )
        .is_err()
    );
    refused.evidence = vec![bytes("refusal"), empty.clone()];
    assert!(append(&mut r, Entry::Observation { observed: refused }).is_err());
    let mut held = observation(Some("push"), c.fence, Outcome::Uncertain);
    held.evidence = vec![empty];
    assert!(append(&mut r, Entry::Observation { observed: held }).is_err());
}
/// Content other than the write's precondition (every test intent is conditioned on absence).
fn present(at_ms: u64) -> Reading {
    Reading::Present {
        digest: Digest::from_bytes(b"shown"),
        evidence: bytes("reading"),
        at_ms,
    }
}
/// The write's precondition: nothing at the coordinate.
fn absent(at_ms: u64) -> Reading {
    Reading::Absent {
        evidence: bytes("reading"),
        at_ms,
    }
}
fn uncertain(r: &mut RoundCapture, c: &Claim) {
    read(r, c, absent(c.lease_until_ms));
}
fn read(r: &mut RoundCapture, c: &Claim, reading: Reading) {
    let mut o = observation(Some(c.intent.step.as_str()), c.fence, Outcome::Uncertain);
    if let Reading::Present { digest, .. } = &reading {
        o.state = Some(digest.clone());
    }
    o.reading = Some(reading);
    append(r, Entry::Observation { observed: o }).unwrap();
}
fn intent(r: &mut RoundCapture, c: &Claim) -> Result<()> {
    append(
        r,
        Entry::Intent {
            claim: Box::new(c.clone()),
        },
    )
}
/// The next attempt of `c` under the coverage current at `at`.
fn next(r: &RoundCapture, c: &Claim, at: u64) -> Claim {
    let mut n = c.clone();
    n.attempt = r.steps.get(&c.intent.step).unwrap().attempts + 1;
    n.fence = r.sequence + 1;
    n.claimed_at_ms = at;
    n.lease_until_ms = at + 100;
    n.intent.coverage = r.coverage(&c.intent.step, at).cloned();
    n
}
fn returned(c: &Claim, at_ms: u64) -> Entry {
    Entry::Returned {
        step: c.intent.step.clone(),
        fence: c.fence,
        at_ms,
        state: c.intent.before.clone(),
        evidence: bytes("reading"),
    }
}
#[test]
fn an_uncertain_write_leaves_through_observation_only_with_destination_evidence() {
    let (mut r, c) = write_claim();
    uncertain(&mut r, &c);
    for outcome in [
        Outcome::NotRun,
        Outcome::NotApplied,
        Outcome::Read,
        Outcome::Returned,
    ] {
        let mut o = observation(Some("push"), c.fence, outcome);
        o.retry_after_ms = (outcome == Outcome::NotApplied).then_some(c.lease_until_ms + 10);
        assert!(
            append(&mut r, Entry::Observation { observed: o }).is_err(),
            "{outcome:?}"
        );
    }
    let mut seen = observation(Some("push"), c.fence, Outcome::Correspondence);
    seen.state = Some(c.intent.after.clone());
    append(&mut r, Entry::Observation { observed: seen }).unwrap();
    assert!(r.held.is_empty());
}
#[test]
fn a_harmless_held_write_returns_only_after_its_lease_on_the_precondition() {
    let (mut r, mut c) = claimed("upload");
    uncertain(&mut r, &c);
    assert!(r.held.contains_key("upload"));
    // Before the lease's end by the ledger's time.
    assert!(append(&mut r, returned(&c, c.lease_until_ms - 1)).is_err());
    // A reading that does not show the frozen precondition.
    let mut moved = returned(&c, c.lease_until_ms);
    if let Entry::Returned { state, .. } = &mut moved {
        *state = Some(Digest::from_bytes(b"moved"));
    }
    assert!(append(&mut r, moved).is_err());
    // A zero-length reading, or another claim's fence.
    let mut nothing = returned(&c, c.lease_until_ms);
    if let Entry::Returned { evidence, .. } = &mut nothing {
        *evidence = empty("reading");
    }
    assert!(append(&mut r, nothing).is_err());
    let mut stale = returned(&c, c.lease_until_ms);
    if let Entry::Returned { fence, .. } = &mut stale {
        *fence -= 1;
    }
    assert!(append(&mut r, stale).is_err());
    append(&mut r, returned(&c, c.lease_until_ms)).unwrap();
    assert!(r.held.is_empty() && r.dispatched());
    // The same write may be claimed again at once; another write may not.
    c.attempt = 2;
    c.fence = r.sequence + 1;
    c.claimed_at_ms = c.lease_until_ms;
    c.lease_until_ms += 100;
    let mut other = c.clone();
    other.intent.after = Digest::from_bytes(b"different");
    assert!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(other)
            }
        )
        .is_err()
    );
    append(&mut r, Entry::Intent { claim: Box::new(c) }).unwrap();
}
#[test]
fn a_held_write_of_another_kind_waits_for_the_owner() {
    let (mut r, mut c) = claimed("deploy");
    uncertain(&mut r, &c);
    // No return to the intent for a kind whose duplicate arrival is not harmless.
    assert!(append(&mut r, returned(&c, c.lease_until_ms + 1000)).is_err());
    let held = r.held.get("deploy").unwrap().clone();
    assert_eq!(held.fence, c.fence);
    assert_eq!(held.last_read, Some(absent(c.lease_until_ms)));
    assert!(held.releasable);
    assert_eq!(held.second_send, "creates another deployment");
    c.attempt = 2;
    c.fence = r.sequence + 1;
    c.claimed_at_ms = c.lease_until_ms + 1;
    c.lease_until_ms += 200;
    assert!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(c.clone())
            }
        )
        .is_err()
    );
    // A sheet row that shows another state than the journal holds is refused.
    let mut shown = r.clone();
    shown.held.get_mut("deploy").unwrap().fence += 1;
    let wrong = answer_with(
        &shown,
        "stale-row",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:01:00Z",
    );
    assert!(append(&mut r, wrong).is_err());
    // A denial of the held row allows nothing.
    let deny = answer_with(
        &r,
        "deny-held",
        false,
        &["deploy"],
        None,
        "2026-01-01T00:02:00Z",
    );
    append(&mut r, deny).unwrap();
    assert!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(c.clone())
            }
        )
        .is_err()
    );
    // An allow of the row that says the write may have arrived permits one new attempt.
    let allow = answer_with(
        &r,
        "allow-held",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:03:00Z",
    );
    append(&mut r, allow).unwrap();
    c.fence = r.sequence + 1;
    c.intent.coverage = r.coverage("deploy", c.claimed_at_ms).cloned();
    append(
        &mut r,
        Entry::Intent {
            claim: Box::new(c.clone()),
        },
    )
    .unwrap();
    // Only one: the new attempt held again needs another answer.
    uncertain(&mut r, &c);
    let mut third = c.clone();
    third.attempt = 3;
    third.fence = r.sequence + 1;
    assert!(
        append(
            &mut r,
            Entry::Intent {
                claim: Box::new(third)
            }
        )
        .is_err()
    );
}
#[test]
fn a_retry_takes_the_coverage_current_when_it_is_claimed() {
    let (mut r, mut c) = write_claim();
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    refused.retry_after_ms = Some(50);
    append(&mut r, Entry::Observation { observed: refused }).unwrap();
    // During the wait the owner renewed the allowance for the same bytes and destination.
    let fresh = answer_at(&r, "renewed", true, "2026-01-01T00:30:00Z");
    append(&mut r, fresh).unwrap();
    c.attempt = 2;
    c.fence = r.sequence + 1;
    c.claimed_at_ms = 60;
    c.intent.coverage = r.coverage("push", 60).cloned();
    assert_ne!(
        c.intent.coverage.as_ref().map(|a| &a.answer),
        r.steps
            .get("push")
            .unwrap()
            .claim
            .as_ref()
            .unwrap()
            .intent
            .coverage
            .as_ref()
            .map(|a| &a.answer)
    );
    append(&mut r, Entry::Intent { claim: Box::new(c) }).unwrap();
}
#[test]
fn retirement_keeps_the_version_once_a_send_was_invoked() {
    // Never sent: free.
    let (mut r, c) = write_claim();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("push"), c.fence, Outcome::NotRun),
        },
    )
    .unwrap();
    assert!(!r.dispatched());
    // A typed refusal still followed an invoked send.
    let (mut r, c) = write_claim();
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    refused.retry_after_ms = Some(50);
    append(&mut r, Entry::Observation { observed: refused }).unwrap();
    assert!(r.dispatched());
    // A later attempt that sent nothing does not clear it.
    let mut again = c.clone();
    again.attempt = 2;
    again.fence = r.sequence + 1;
    again.claimed_at_ms = 60;
    append(
        &mut r,
        Entry::Intent {
            claim: Box::new(again.clone()),
        },
    )
    .unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("push"), again.fence, Outcome::NotRun),
        },
    )
    .unwrap();
    assert!(r.dispatched());
    // A held write can be retired; a claim without any observation cannot.
    let (mut r, c) = write_claim();
    let retire = Entry::Closed {
        closure: Closure::Retired,
    };
    assert!(append(&mut r, retire.clone()).is_err());
    uncertain(&mut r, &c);
    append(&mut r, retire).unwrap();
    assert!(r.dispatched());
    // A read is not a write.
    let mut r = prepared();
    let scan = claim(&r, "scan");
    let fence = scan.fence;
    append(
        &mut r,
        Entry::Intent {
            claim: Box::new(scan),
        },
    )
    .unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("scan"), fence, Outcome::Read),
        },
    )
    .unwrap();
    assert!(!r.dispatched());
}

#[test]
fn a_held_push_whose_precondition_was_restored_is_never_returned() {
    // A push leased against the absent branch may have arrived; a third party restored the
    // starting state, so a fresh reading shows the frozen precondition again.
    let (mut r, c) = write_claim();
    read(
        &mut r,
        &c,
        Reading::Absent {
            evidence: bytes("reading"),
            at_ms: c.lease_until_ms + 1,
        },
    );
    assert!(append(&mut r, returned(&c, c.lease_until_ms + 2)).is_err());
    let n = next(&r, &c, c.lease_until_ms + 3);
    assert!(intent(&mut r, &n).is_err());
    assert!(r.held.contains_key("push"));
}
#[test]
fn a_failed_reading_never_replaces_a_successful_one() {
    let (mut r, c) = claimed("deploy");
    read(&mut r, &c, absent(10));
    assert!(r.held.get("deploy").unwrap().releasable);
    read(&mut r, &c, Reading::Unreadable { at_ms: 20 });
    let held = r.held.get("deploy").unwrap();
    assert_eq!(held.last_read, Some(absent(10)));
    assert_eq!(held.unreadable_at_ms, Some(20));
    assert!(!held.releasable);
    // A later success is shown, with the failure beside it.
    read(&mut r, &c, present(30));
    let held = r.held.get("deploy").unwrap();
    assert_eq!(held.last_read, Some(present(30)));
    assert_eq!(held.unreadable_at_ms, Some(20));
    // A reading on another outcome, or with a zero-length reference, is refused.
    let mut wrong = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    wrong.reading = Some(Reading::Absent {
        evidence: empty("reading"),
        at_ms: 40,
    });
    assert!(append(&mut r, Entry::Observation { observed: wrong }).is_err());
}
/// Held `deploy` read at its precondition, released by an allowing answer to its row at `time`.
fn released(time: &str) -> (RoundCapture, Claim) {
    let (mut r, c) = claimed("deploy");
    uncertain(&mut r, &c);
    allow_row(&mut r, "allow-held", time);
    assert_eq!(r.steps.get("deploy").unwrap().released, Some(c.fence));
    (r, c)
}
fn allow_row(r: &mut RoundCapture, id: &str, time: &str) {
    let allow = answer_with(r, id, true, &["deploy"], None, time);
    append(r, allow).unwrap();
}
#[test]
fn a_row_is_releasable_only_while_the_precondition_was_read() {
    // The destination shows other content: an allow releases nothing.
    let (mut r, c) = claimed("deploy");
    read(&mut r, &c, present(c.lease_until_ms));
    assert!(!r.held.get("deploy").unwrap().releasable);
    allow_row(&mut r, "allow-other", "2026-01-01T00:01:00Z");
    assert_eq!(r.steps.get("deploy").unwrap().released, None);
    let n = next(&r, &c, 600);
    assert!(intent(&mut r, &n).is_err());
    // The starting state restored and read: the row is releasable and an allow releases it.
    read(&mut r, &c, absent(c.lease_until_ms + 1));
    allow_row(&mut r, "allow-precondition", "2026-01-01T00:02:00Z");
    let n = next(&r, &c, 600);
    intent(&mut r, &n).unwrap();
}
#[test]
fn a_reading_that_fails_or_shows_other_content_voids_the_release() {
    // The precondition read again keeps it.
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    read(&mut r, &c, absent(c.lease_until_ms + 300));
    assert!(r.steps.get("deploy").unwrap().released.is_some());
    // Other content voids it.
    read(&mut r, &c, present(c.lease_until_ms + 400));
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    let n = next(&r, &c, 600);
    assert!(intent(&mut r, &n).is_err());
    // Two failed readings in a row: void at the first, and an allow while the reading is
    // failed releases nothing.
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    read(&mut r, &c, Reading::Unreadable { at_ms: 500 });
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    read(&mut r, &c, Reading::Unreadable { at_ms: 510 });
    allow_row(&mut r, "allow-failed", "2026-01-01T00:04:00Z");
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    let n = next(&r, &c, 600);
    assert!(intent(&mut r, &n).is_err());
}
#[test]
fn a_denial_then_a_batch_allow_never_releases() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let deny = answer_with(&r, "deny", false, &["deploy"], None, "2026-01-01T00:04:00Z");
    append(&mut r, deny).unwrap();
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    // A batch sheet that omits the held field is refused as stale.
    let mut batch = answer_with(
        &r,
        "batch",
        true,
        &["deploy", "push"],
        None,
        "2026-01-01T00:05:00Z",
    );
    if let Entry::Answer {
        sheet,
        authorization,
    } = &mut batch
    {
        sheet.rows.get_mut("deploy").unwrap().held = None;
        let mut a: serde_json::Value = serde_json::from_str(authorization).unwrap();
        a.as_object_mut().unwrap().insert(
            "sheet".into(),
            json!({"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")}),
        );
        *authorization = a.to_string();
    }
    // A sheet that does not show the held row as held is stale: refused, nothing recorded.
    assert!(matches!(append(&mut r, batch), Err(Error::StaleHead)));
    assert!(r.coverage("deploy", 600).is_none());
    let n = next(&r, &c, 600);
    assert!(intent(&mut r, &n).is_err());
}
#[test]
fn the_last_successful_reading_is_kept_across_attempts() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    // The new attempt's send and the reading after it both fail.
    read(&mut r, &second, Reading::Unreadable { at_ms: 700 });
    let held = r.held.get("deploy").unwrap();
    assert_eq!(held.fence, second.fence);
    assert_eq!(held.last_read, Some(absent(c.lease_until_ms)));
    assert_eq!(held.unreadable_at_ms, Some(700));
    assert!(!held.releasable);
}
#[test]
fn a_provider_wait_outlives_a_restored_claim() {
    // A returned upload whose next attempt is refused before admission with a wait.
    let (mut r, c) = claimed("upload");
    uncertain(&mut r, &c);
    append(&mut r, returned(&c, c.lease_until_ms)).unwrap();
    let second = next(&r, &c, c.lease_until_ms + 1);
    intent(&mut r, &second).unwrap();
    let mut refused = observation(Some("upload"), second.fence, Outcome::NotApplied);
    refused.retry_after_ms = Some(500);
    append(&mut r, Entry::Observation { observed: refused }).unwrap();
    let state = r.steps.get("upload").unwrap();
    assert_eq!(state.observed.as_ref().unwrap().outcome, Outcome::Returned);
    assert_eq!(state.wait_until_ms, Some(500));
    let early = next(&r, &c, 499);
    assert!(intent(&mut r, &early).is_err());
    let n = next(&r, &c, 500);
    intent(&mut r, &n).unwrap();
}
#[test]
fn an_attempt_that_sent_nothing_leaves_the_earlier_send_on_record() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    // Its delivery read other content before the send: nothing was sent.
    let mut withheld = observation(Some("deploy"), second.fence, Outcome::NotRun);
    withheld.reading = Some(present(650));
    append(&mut r, Entry::Observation { observed: withheld }).unwrap();
    let state = r.steps.get("deploy").unwrap();
    assert_eq!(state.claim.as_ref().unwrap().fence, c.fence);
    assert_eq!(state.observed.as_ref().unwrap().outcome, Outcome::Uncertain);
    assert!(state.unresolved() && state.released.is_none());
    let held = r.held.get("deploy").unwrap();
    assert_eq!(held.fence, c.fence);
    // The row shows what the delivery read and offers no release until the precondition is read.
    assert_eq!(held.last_read, Some(present(650)));
    assert!(!held.releasable);
    read(&mut r, &c, absent(660));
    // A sheet that does not show it as held is refused, and other bytes are never accepted.
    let general = answer_with(
        &r,
        "general",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:06:00Z",
    );
    if let Entry::Answer { sheet, .. } = &general {
        assert!(sheet.rows.get("deploy").unwrap().held.is_some());
    }
    let mut batch = general;
    if let Entry::Answer {
        sheet,
        authorization,
    } = &mut batch
    {
        sheet.rows.get_mut("deploy").unwrap().held = None;
        let mut a: serde_json::Value = serde_json::from_str(authorization).unwrap();
        a.as_object_mut().unwrap().insert(
            "sheet".into(),
            json!({"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")}),
        );
        *authorization = a.to_string();
    }
    assert!(matches!(append(&mut r, batch), Err(Error::StaleHead)));
    let n = next(&r, &c, 700);
    assert!(intent(&mut r, &n).is_err());
    let allow = answer_with(
        &r,
        "allow-again",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:07:00Z",
    );
    append(&mut r, allow).unwrap();
    let mut other = next(&r, &c, 800);
    other.intent.after = Digest::from_bytes(b"other bytes");
    assert!(intent(&mut r, &other).is_err());
    let n = next(&r, &c, 800);
    intent(&mut r, &n).unwrap();
    // Retirement still names it: the version stays reserved.
    assert!(r.dispatched());
}
#[test]
fn no_successor_while_an_earlier_send_may_still_arrive() {
    let successor = |r: &RoundCapture| Entry::Admission {
        membership: None,
        revision: Revision {
            pins: bytes("new"),
            correction: Some(bytes("review")),
            parent: Some(r.head.clone()),
        },
    };
    let fail_scan = |r: &mut RoundCapture| {
        let scan = claim(r, "scan");
        let fence = scan.fence;
        intent(r, &scan).unwrap();
        append(
            r,
            Entry::Observation {
                observed: observation(Some("scan"), fence, Outcome::Failed),
            },
        )
        .unwrap();
    };
    // A returned upload whose first request may still land.
    let (mut r, c) = claimed("upload");
    uncertain(&mut r, &c);
    append(&mut r, returned(&c, c.lease_until_ms)).unwrap();
    fail_scan(&mut r);
    let next_revision = successor(&r);
    assert!(append(&mut r, next_revision).is_err());
    // A not-run attempt after a returned one: the returned record comes back.
    let again = next(&r, &c, c.lease_until_ms + 1);
    intent(&mut r, &again).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("upload"), again.fence, Outcome::NotRun),
        },
    )
    .unwrap();
    assert_eq!(
        r.steps
            .get("upload")
            .unwrap()
            .observed
            .as_ref()
            .unwrap()
            .outcome,
        Outcome::Returned
    );
    let next_revision = successor(&r);
    assert!(append(&mut r, next_revision).is_err());
    // A held deploy whose released attempt sent nothing.
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("deploy"), second.fence, Outcome::NotRun),
        },
    )
    .unwrap();
    fail_scan(&mut r);
    let next_revision = successor(&r);
    assert!(append(&mut r, next_revision).is_err());
}

#[test]
fn the_latest_reading_follows_the_journal_order() {
    // A failed reading recorded after the release, though its time is earlier: the release ends.
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    read(&mut r, &c, Reading::Unreadable { at_ms: 50 });
    assert!(!r.held.get("deploy").unwrap().releasable);
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    // A later successful reading, earlier still by its time, makes the row releasable again but
    // does not revive the spent release.
    read(&mut r, &c, absent(40));
    assert!(r.held.get("deploy").unwrap().releasable);
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    let n = next(&r, &c, 600);
    assert!(intent(&mut r, &n).is_err());
    // The round's latest recorded time does not go back with them.
    assert_eq!(r.latest_ms, c.lease_until_ms);
}
#[test]
fn a_reading_with_the_same_finding_keeps_the_owners_answer_current() {
    let (mut r, c) = claimed("deploy");
    uncertain(&mut r, &c);
    // The sheet is shown; the destination is read again with the same finding before the
    // answer is recorded: the answer is current and releases.
    let shown = answer_with(
        &r,
        "allow-shown",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:03:00Z",
    );
    read(&mut r, &c, absent(c.lease_until_ms + 50));
    append(&mut r, shown).unwrap();
    assert_eq!(r.steps.get("deploy").unwrap().released, Some(c.fence));
    // Read again showing other content, or failing: the answer is recorded and releases nothing.
    for later in [
        present(c.lease_until_ms + 60),
        Reading::Unreadable { at_ms: 70 },
    ] {
        let (mut r, c) = claimed("deploy");
        uncertain(&mut r, &c);
        let shown = answer_with(
            &r,
            "allow-shown",
            true,
            &["deploy"],
            None,
            "2026-01-01T00:03:00Z",
        );
        read(&mut r, &c, later);
        append(&mut r, shown).unwrap();
        assert!(r.steps.get("deploy").unwrap().released.is_none());
    }
}
#[test]
fn a_returned_upload_keeps_the_reading_that_justified_it() {
    let (mut r, c) = claimed("upload");
    read(
        &mut r,
        &c,
        Reading::Unreadable {
            at_ms: c.lease_until_ms,
        },
    );
    append(&mut r, returned(&c, c.lease_until_ms + 1)).unwrap();
    let second = next(&r, &c, c.lease_until_ms + 2);
    intent(&mut r, &second).unwrap();
    read(
        &mut r,
        &second,
        Reading::Unreadable {
            at_ms: c.lease_until_ms + 3,
        },
    );
    let held = r.held.get("upload").unwrap();
    assert_eq!(
        held.last_read,
        Some(Reading::Absent {
            evidence: bytes("reading"),
            at_ms: c.lease_until_ms + 1,
        })
    );
    assert_eq!(held.unreadable_at_ms, Some(c.lease_until_ms + 3));
    assert!(!held.releasable);
}
#[test]
fn a_delivery_reading_before_an_uncertain_send_is_kept() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    // The delivery read the precondition at 610, sent, and the reading after the send failed.
    let mut o = observation(Some("deploy"), second.fence, Outcome::Uncertain);
    o.read_before = Some(absent(610));
    o.reading = Some(Reading::Unreadable { at_ms: 620 });
    append(&mut r, Entry::Observation { observed: o }).unwrap();
    let held = r.held.get("deploy").unwrap();
    assert_eq!(held.last_read, Some(absent(610)));
    assert_eq!(held.unreadable_at_ms, Some(620));
    assert!(!held.releasable);
    // A failed reading is not a reading before a send.
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    let mut o = observation(Some("deploy"), second.fence, Outcome::Uncertain);
    o.read_before = Some(Reading::Unreadable { at_ms: 610 });
    assert!(append(&mut r, Entry::Observation { observed: o }).is_err());
}
#[test]
fn an_earlier_request_stays_named_until_it_is_seen_to_arrive() {
    // A returned upload whose retry applied: the first request may still arrive.
    let (mut r, c) = claimed("upload");
    uncertain(&mut r, &c);
    append(&mut r, returned(&c, c.lease_until_ms)).unwrap();
    let second = next(&r, &c, c.lease_until_ms + 1);
    intent(&mut r, &second).unwrap();
    let mut applied = observation(Some("upload"), second.fence, Outcome::Applied);
    applied.state = Some(second.intent.after.clone());
    applied.correlation = second.intent.effect.as_str().into();
    append(&mut r, Entry::Observation { observed: applied }).unwrap();
    let state = r.steps.get("upload").unwrap();
    assert_eq!(state.in_flight, BTreeSet::from([c.fence]));
    // Returned straight from a claim that had no observation: its request is named too.
    let (mut r, c) = claimed("upload");
    append(&mut r, returned(&c, c.lease_until_ms)).unwrap();
    assert_eq!(
        r.steps.get("upload").unwrap().in_flight,
        BTreeSet::from([c.fence])
    );
    // A held write later seen applied by the same claim: nothing may still arrive.
    let (mut r, c) = claimed("deploy");
    uncertain(&mut r, &c);
    assert_eq!(
        r.steps.get("deploy").unwrap().in_flight,
        BTreeSet::from([c.fence])
    );
    let mut applied = observation(Some("deploy"), c.fence, Outcome::Applied);
    applied.state = Some(c.intent.after.clone());
    applied.correlation = c.intent.effect.as_str().into();
    append(&mut r, Entry::Observation { observed: applied }).unwrap();
    assert!(r.steps.get("deploy").unwrap().in_flight.is_empty());
}

#[test]
fn a_settled_nonspending_write_with_an_earlier_fence_cannot_free_the_version() {
    let mut r = RoundCapture::first(versioned_admission()).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(None, 0, Outcome::Prepared),
        },
    )
    .unwrap();
    let answer = answer_with(&r, "allow", true, &["deploy"], None, "2026-01-01T00:00:00Z");
    append(&mut r, answer).unwrap();
    let first = claim(&r, "deploy");
    intent(&mut r, &first).unwrap();
    uncertain(&mut r, &first);
    assert!(
        r.version_disposition()
            .reason
            .contains("Resolve these before retiring")
    );
    allow_row(&mut r, "allow-held", "2026-01-01T00:03:00Z");
    let second = next(&r, &first, 600);
    intent(&mut r, &second).unwrap();
    let mut applied = observation(Some("deploy"), second.fence, Outcome::Applied);
    applied.state = Some(second.intent.after.clone());
    applied.correlation = second.intent.effect.as_str().into();
    append(&mut r, Entry::Observation { observed: applied }).unwrap();
    let disposition = r.version_disposition();
    assert!(!disposition.released);
    assert!(
        disposition
            .reason
            .contains(&format!("outstanding fences {{{}}}", first.fence))
    );
    assert!(
        disposition
            .reason
            .ends_with("Use a new version for a different delivery.")
    );
}

// Items of the joining work: what the journal says for its views and recorders.

#[test]
fn a_reason_is_typed_and_an_identifier_bounded() {
    // Built at run time, so that the source holds no credential-shaped text.
    let url = [
        "https",
        "://builder:",
        "pass",
        "word-0451",
        "@ci.example.invalid/run/1",
    ]
    .concat();
    assert!(bounded_identifier("run-4711/attempt-1"));
    assert!(bounded_identifier(&format!("sha256:{}", "a".repeat(64))));
    assert!(bounded_identifier(&request_identifier(
        "upload",
        &Digest::from_bytes(b"x")
    )));
    for bad in [
        "",
        "/home/user/run",
        url.as_str(),
        "two words",
        &format!("sha256:{}", "A".repeat(64)),
        &"r".repeat(129),
    ] {
        assert!(!bounded_identifier(bad), "{bad}");
    }
    let (mut r, c) = write_claim();
    // A provider's URL with user information is never a field of the journal.
    let mut acknowledged = observation(Some("push"), c.fence, Outcome::Uncertain);
    acknowledged.correlation = url.clone();
    assert!(acknowledged.check(&c).is_err());
    acknowledged.correlation = "run-4711/attempt-1".into();
    acknowledged.check(&c).unwrap();
    // A not-run observation says why, by category.
    let mut not_run = observation(Some("push"), c.fence, Outcome::NotRun);
    not_run.reason = None;
    assert!(not_run.check(&c).is_err());
    // A reference to retained private text names at least one byte.
    not_run.reason = Some(Reason {
        category: Category::OwnerNotBound,
        statement: None,
        private: Some(private_ref(&Bytes::of(Key::parse("private").unwrap(), b""))),
    });
    assert!(not_run.check(&c).is_err());
    // A declared text comes only from the statements the round froze from its bindings.
    not_run.reason = Some(Reason {
        category: Category::Unavailable,
        statement: Some("invented".into()),
        private: None,
    });
    assert!(matches!(
        append(
            &mut r,
            Entry::Observation {
                observed: not_run.clone()
            }
        ),
        Err(Error::Invalid(m)) if m.contains("statement")
    ));
    not_run.reason = Some(Reason {
        category: Category::Unavailable,
        statement: Some("mac-unavailable".into()),
        private: Some(private("private")),
    });
    // The host's own reasons carry neither a statement nor private text.
    let (mut other, c2) = write_claim();
    let mut host = observation(Some("push"), c2.fence, Outcome::NotRun);
    host.reason = Some(Reason {
        category: Category::DispatchChecksFailed,
        statement: None,
        private: Some(private("private")),
    });
    assert!(append(&mut other, Entry::Observation { observed: host }).is_err());
    append(&mut r, Entry::Observation { observed: not_run }).unwrap();
    let kept = r.steps.get("push").unwrap().observed.clone().unwrap();
    assert_eq!(
        kept.reason.unwrap().statement.as_deref(),
        Some("mac-unavailable")
    );
}
/// What a replaced attempt keeps: step, outcome, reason, time and fence.
type Kept<'a> = (&'a str, Outcome, Option<Category>, Option<u64>, u64);
#[test]
fn a_correction_keeps_what_it_replaced() {
    let (mut r, c) = write_claim();
    let mut not_run = observation(Some("push"), c.fence, Outcome::NotRun);
    not_run.at_ms = Some(5);
    append(&mut r, Entry::Observation { observed: not_run }).unwrap();
    let scan = claim(&r, "scan");
    intent(&mut r, &scan).unwrap();
    let mut failed = observation(Some("scan"), scan.fence, Outcome::Failed);
    failed.reason = Some(Reason {
        category: Category::PreparationFailed,
        statement: None,
        private: Some(private("scan-log")),
    });
    failed.at_ms = Some(10);
    append(&mut r, Entry::Observation { observed: failed }).unwrap();
    let old = r.head.clone();
    let pins = r.revision.pins.clone();
    let coverage = c.intent.coverage.as_ref().unwrap();
    let basis = r.latest_basis().unwrap().clone();
    let successor = Entry::Admission {
        membership: None,
        revision: Revision {
            pins: bytes("new"),
            correction: Some(bytes("review")),
            parent: Some(r.head.clone()),
        },
    };
    append(&mut r, successor).unwrap();
    assert_eq!(r.admission(&old).unwrap().pins, pins);
    assert_eq!(r.admission(&r.head), Some(&r.revision));
    assert!(r.latest_basis().is_none());
    assert_eq!(r.answer_basis(&coverage.answer), Some(&basis));
    assert_eq!(basis.work_id, "w");
    assert_eq!(
        basis.decision.sha256.to_artifact_digest(),
        coverage.decision
    );
    let sequence = r.sequence;
    assert!(r.steps.values().all(|s| s.claim.is_none()));
    let replaced: Vec<Kept<'_>> = r
        .replaced
        .iter()
        .map(|x| {
            assert_eq!((&x.head, x.sequence), (&old, sequence));
            (
                x.step.as_str(),
                x.outcome,
                x.reason.as_ref().map(|r| r.category),
                x.at_ms,
                x.claim.fence,
            )
        })
        .collect();
    assert_eq!(
        replaced,
        [
            (
                "push",
                Outcome::NotRun,
                Some(Category::PreconditionNotShown),
                Some(5),
                c.fence
            ),
            (
                "scan",
                Outcome::Failed,
                Some(Category::PreparationFailed),
                Some(10),
                scan.fence
            ),
        ]
    );
}
#[test]
fn why_a_retry_sent_nothing_is_kept() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    let mut withheld = observation(Some("deploy"), second.fence, Outcome::NotRun);
    withheld.reason = Some(Reason::of(Category::DispatchChecksFailed));
    withheld.at_ms = Some(650);
    append(&mut r, Entry::Observation { observed: withheld }).unwrap();
    let state = r.steps.get("deploy").unwrap();
    // The earlier send is back on record, and why the later attempt sent nothing is kept.
    assert_eq!(state.claim.as_ref().unwrap().fence, c.fence);
    assert_eq!(
        state.unsent,
        Some(Unsent {
            attempt: 2,
            fence: second.fence,
            outcome: Outcome::NotRun,
            reason: Some(Reason::of(Category::DispatchChecksFailed)),
            at_ms: Some(650),
        })
    );
}
#[test]
fn the_held_entry_says_whether_its_latest_reading_failed() {
    let (mut r, c) = claimed("deploy");
    read(&mut r, &c, absent(10));
    assert!(!r.held.get("deploy").unwrap().latest_read_failed);
    read(&mut r, &c, Reading::Unreadable { at_ms: 20 });
    assert!(r.held.get("deploy").unwrap().latest_read_failed);
    // Other content read after the failure: the failure is on record but not the latest.
    read(&mut r, &c, present(30));
    let held = r.held.get("deploy").unwrap();
    assert!(!held.latest_read_failed && held.unreadable_at_ms == Some(20));
    // A failure after the other content: the latest reading failed.
    read(&mut r, &c, Reading::Unreadable { at_ms: 40 });
    assert!(r.held.get("deploy").unwrap().latest_read_failed);
}
/// The journal's own record of a round: its entries, replayed as a restarted controller does,
/// through their stored JSON.
fn rebuilt(entries: &[Entry]) -> RoundCapture {
    let stored =
        |e: &Entry| -> Entry { serde_json::from_slice(&canonical_json_bytes(e).unwrap()).unwrap() };
    let (first, rest) = entries.split_first().unwrap();
    let mut r = RoundCapture::first(stored(first)).unwrap();
    for e in rest {
        append(&mut r, stored(e)).unwrap();
    }
    r
}
#[test]
fn a_hand_over_and_its_acknowledgment_stay_on_the_step() {
    let mut log = vec![admission()];
    let mut r = RoundCapture::first(admission()).unwrap();
    let mut add = |r: &mut RoundCapture, e: Entry| {
        append(r, e.clone()).unwrap();
        log.push(e);
    };
    add(
        &mut r,
        Entry::Observation {
            observed: observation(None, 0, Outcome::Prepared),
        },
    );
    let allow = answer_with(&r, "allow", true, &["deploy"], None, "2026-01-01T00:00:00Z");
    add(&mut r, allow);
    let c = claim(&r, "deploy");
    add(
        &mut r,
        Entry::Intent {
            claim: Box::new(c.clone()),
        },
    );
    // Neither a hand-over on an attempt that sent nothing, nor an acknowledgment without a
    // hand-over, nor a hand-over before its claim.
    let mut wrong = observation(Some("deploy"), c.fence, Outcome::NotRun);
    wrong.handed_over_at_ms = Some(5);
    assert!(wrong.check(&c).is_err());
    let mut wrong = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    wrong.acknowledged_at_ms = Some(6);
    assert!(wrong.check(&c).is_err());
    wrong.handed_over_at_ms = Some(0);
    assert!(wrong.check(&c).is_err());
    // Handed over at 5, acknowledged at 6 with the deployment's identifier, not yet visible.
    let mut sent = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    sent.handed_over_at_ms = Some(5);
    sent.acknowledged_at_ms = Some(6);
    sent.returned = Some("deployment-7f3a".into());
    sent.reading = Some(absent(7));
    sent.at_ms = Some(7);
    add(&mut r, Entry::Observation { observed: sent });
    // Two later readings replace the observation.
    for reading in [Reading::Unreadable { at_ms: 20 }, present(30)] {
        let mut o = observation(Some("deploy"), c.fence, Outcome::Uncertain);
        if let Reading::Present { digest, .. } = &reading {
            o.state = Some(digest.clone());
        }
        o.reading = Some(reading);
        add(&mut r, Entry::Observation { observed: o });
    }
    let expected = BTreeMap::from([(
        c.fence,
        HandOver {
            attempt: 1,
            at_ms: 5,
            acknowledged_at_ms: Some(6),
            identifier: Some("deployment-7f3a".into()),
            refused: false,
        },
    )]);
    // A controller that restarts rebuilds the same from the journal.
    for capture in [&r, &rebuilt(&log)] {
        let state = capture.steps.get("deploy").unwrap();
        assert_eq!(state.observed.as_ref().unwrap().correlation, "");
        assert_eq!(state.handed_over, expected);
        assert_eq!(
            capture.held.get("deploy").unwrap().acknowledged_at_ms,
            Some(6)
        );
    }
}
#[test]
fn no_release_after_the_last_attempt() {
    let (mut r, c) = released("2026-01-01T00:03:00Z");
    let second = next(&r, &c, 600);
    intent(&mut r, &second).unwrap();
    uncertain(&mut r, &second);
    allow_row(&mut r, "allow-second", "2026-01-01T00:04:00Z");
    assert_eq!(r.steps.get("deploy").unwrap().released, Some(second.fence));
    let third = next(&r, &second, 800);
    intent(&mut r, &third).unwrap();
    uncertain(&mut r, &third);
    let held = r.held.get("deploy").unwrap();
    assert!(held.releasable && held.budget_used);
    // The allow is recorded and releases nothing: no claim could use it.
    allow_row(&mut r, "allow-third", "2026-01-01T00:05:00Z");
    assert!(r.coverage("deploy", 900).is_some());
    assert_eq!(r.steps.get("deploy").unwrap().released, None);
}
#[test]
fn an_answer_whose_sheet_does_not_show_a_held_row_is_stale() {
    let (mut r, c) = claimed("deploy");
    // The sheet was shown while nothing was held; the write turned held before the append.
    let shown = answer_with(
        &r,
        "allow-shown",
        true,
        &["deploy"],
        None,
        "2026-01-01T00:03:00Z",
    );
    uncertain(&mut r, &c);
    let before = r.sequence;
    assert!(matches!(append(&mut r, shown), Err(Error::StaleHead)));
    assert_eq!(r.sequence, before);
    assert!(r.steps.get("deploy").unwrap().released.is_none());
    // A sheet that shows it held is current.
    allow_row(&mut r, "allow-current", "2026-01-01T00:04:00Z");
    assert_eq!(r.steps.get("deploy").unwrap().released, Some(c.fence));
}
#[test]
fn a_read_that_failed_or_missing_can_be_claimed_again_a_write_cannot() {
    let mut r = prepared();
    let scan = claim(&r, "scan");
    intent(&mut r, &scan).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("scan"), scan.fence, Outcome::Missing),
        },
    )
    .unwrap();
    // The trusted list restored: the same read is claimed again in the same revision.
    let again = next(&r, &scan, 10);
    intent(&mut r, &again).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("scan"), again.fence, Outcome::Failed),
        },
    )
    .unwrap();
    let third = next(&r, &again, 20);
    intent(&mut r, &third).unwrap();
    // A write that ended failed is final for its revision.
    let (mut r, c) = write_claim();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("push"), c.fence, Outcome::Failed),
        },
    )
    .unwrap();
    let n = next(&r, &c, 10);
    assert!(matches!(intent(&mut r, &n), Err(Error::RequestConflict)));
}
#[test]
fn a_declared_statement_is_one_bounded_line() {
    for text in [
        String::new(),
        "two\nlines".to_owned(),
        "x".repeat(STATEMENT_BYTES + 1),
    ] {
        let mut entry = admission();
        if let Entry::Admission {
            membership: Some(m),
            ..
        } = &mut entry
        {
            m.statements.insert("runner".into(), text.clone());
        }
        assert!(RoundCapture::first(entry).is_err(), "{text:?}");
    }
    RoundCapture::first(admission()).unwrap();
}
#[test]
fn a_private_reference_is_rekeyed_and_an_evidence_key_is_stored_as_given() {
    let (mut r, c) = write_claim();
    let chosen = Bytes::of(
        Key::parse("customers/alice/private-notes").unwrap(),
        b"provider text",
    );
    // A private reference under the adapter's key is refused; the host re-keys it under the key
    // derived from its digest, and the journal keeps only that.
    let mut withheld = observation(Some("push"), c.fence, Outcome::NotRun);
    withheld.reason = Some(Reason {
        category: Category::OwnerNotBound,
        statement: None,
        private: Some(chosen.clone()),
    });
    assert!(withheld.check(&c).is_err());
    withheld.reason = Some(Reason {
        category: Category::OwnerNotBound,
        statement: None,
        private: Some(private_ref(&chosen)),
    });
    append(&mut r, Entry::Observation { observed: withheld }).unwrap();
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("alice") && !json.contains("private-notes"));
    assert!(json.contains(&format!("private/{}", chosen.sha256.as_str())));
    // An evidence or reading key outside the bounded form (a space, an address, user
    // information) is refused.
    let (mut r, c) = claimed("deploy");
    let free = Bytes::of(Key::parse("notes on alice.txt").unwrap(), b"provider text");
    let mut evidence = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    evidence.evidence = vec![free.clone()];
    assert!(evidence.check(&c).is_err());
    let mut read = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    read.reading = Some(Reading::Absent {
        evidence: free,
        at_ms: 5,
    });
    assert!(read.check(&c).is_err());
    // An evidence key in the bounded form is stored as the adapter gave it: what it names is the
    // adapter's obligation, not the journal's.
    evidence.evidence = vec![chosen];
    append(&mut r, Entry::Observation { observed: evidence }).unwrap();
    let json = serde_json::to_string(&r).unwrap();
    assert!(json.contains("customers/alice/private-notes"));
}
#[test]
fn no_member_is_claimed_more_often_than_its_budget() {
    let mut r = prepared();
    let mut c = claim(&r, "scan");
    for attempt in 1..=ATTEMPTS {
        c = next(&r, &c, 10 * u64::from(attempt));
        c.attempt = attempt;
        intent(&mut r, &c).unwrap();
        append(
            &mut r,
            Entry::Observation {
                observed: observation(Some("scan"), c.fence, Outcome::Missing),
            },
        )
        .unwrap();
    }
    // A fourth claim of the read is refused by the journal itself.
    let fourth = next(&r, &c, 100);
    assert_eq!(fourth.attempt, ATTEMPTS + 1);
    assert!(matches!(
        intent(&mut r, &fourth),
        Err(Error::RequestConflict)
    ));
}
#[test]
fn a_hand_over_stays_available_across_a_correction() {
    let (mut r, c) = write_claim();
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    refused.retry_after_ms = Some(c.claimed_at_ms + 10);
    refused.handed_over_at_ms = Some(c.claimed_at_ms);
    append(&mut r, Entry::Observation { observed: refused }).unwrap();
    let scan = claim(&r, "scan");
    intent(&mut r, &scan).unwrap();
    append(
        &mut r,
        Entry::Observation {
            observed: observation(Some("scan"), scan.fence, Outcome::Failed),
        },
    )
    .unwrap();
    let successor = Entry::Admission {
        membership: None,
        revision: Revision {
            pins: bytes("new"),
            correction: Some(bytes("review")),
            parent: Some(r.head.clone()),
        },
    };
    append(&mut r, successor).unwrap();
    let push = r.replaced.iter().find(|x| x.step == "push").unwrap();
    assert_eq!(
        push.handed_over.get(&c.fence).map(|h| (h.attempt, h.at_ms)),
        Some((1, c.claimed_at_ms))
    );
}
/// A round with a write claimed, and the journal entries that made it.
fn logged(step: &str) -> (Vec<Entry>, RoundCapture, Claim) {
    let mut log = vec![admission()];
    let mut r = RoundCapture::first(admission()).unwrap();
    let prepared = Entry::Observation {
        observed: observation(None, 0, Outcome::Prepared),
    };
    append(&mut r, prepared.clone()).unwrap();
    log.push(prepared);
    let allow = answer_with(
        &r,
        "allow",
        true,
        &["deploy", "push", "upload"],
        None,
        "2026-01-01T00:00:00Z",
    );
    append(&mut r, allow.clone()).unwrap();
    log.push(allow);
    let c = claim(&r, step);
    let intent = Entry::Intent {
        claim: Box::new(c.clone()),
    };
    append(&mut r, intent.clone()).unwrap();
    log.push(intent);
    (log, r, c)
}
fn logged_append(log: &mut Vec<Entry>, r: &mut RoundCapture, e: Entry) {
    append(r, e.clone()).unwrap();
    log.push(e);
}
#[test]
fn the_identifier_a_send_returned_stays_with_its_hand_over() {
    let (mut log, mut r, c) = logged("deploy");
    // The reading right after the send settled the write: the receipt attributes it by the
    // effect, and the deployment's identifier the provider returned to the send is kept apart.
    let mut applied = observation(Some("deploy"), c.fence, Outcome::Applied);
    applied.state = Some(c.intent.after.clone());
    applied.correlation = c.intent.effect.to_string();
    applied.evidence = vec![bytes("deployment")];
    applied.handed_over_at_ms = Some(5);
    applied.acknowledged_at_ms = Some(6);
    applied.returned = Some("deployment/7f3a".into());
    // Not without an acknowledgment, and not outside the bounded form.
    let mut wrong = applied.clone();
    wrong.acknowledged_at_ms = None;
    assert!(wrong.check(&c).is_err());
    let mut wrong = applied.clone();
    wrong.returned = Some("https://provider.example/deployments/7f3a".into());
    assert!(wrong.check(&c).is_err());
    logged_append(&mut log, &mut r, Entry::Observation { observed: applied });
    for capture in [&r, &rebuilt(&log)] {
        let row = capture.write_row("deploy").unwrap();
        let cover = c.intent.coverage.as_ref().unwrap();
        assert_eq!(row.head, &cover.head);
        assert_eq!(
            row.decision.unwrap().decision.sha256.to_artifact_digest(),
            cover.decision
        );
        assert_eq!(row.settlement.unwrap().evidence, [bytes("deployment")]);
        let h = capture
            .steps
            .get("deploy")
            .unwrap()
            .handed_over
            .get(&c.fence)
            .unwrap();
        assert_eq!(h.identifier.as_deref(), Some("deployment/7f3a"));
        assert_eq!(h.acknowledged_at_ms, Some(6));
    }
}
#[test]
fn an_unsettled_send_keeps_the_identifier_it_returned_without_an_acknowledgment() {
    let (mut log, mut r, c) = logged("deploy");
    // The upload created a version and returned its identifier; the reply to the activation was
    // lost, so the write is uncertain and nothing acknowledged it.
    let mut sent = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    sent.handed_over_at_ms = Some(5);
    sent.returned = Some("version/v-9".into());
    sent.reading = Some(absent(7));
    // Not on an observation that is not a hand-over, and not on one that settled the write.
    let mut wrong = sent.clone();
    wrong.handed_over_at_ms = None;
    assert!(wrong.check(&c).is_err());
    let mut wrong = sent.clone();
    wrong.outcome = Outcome::Applied;
    wrong.state = Some(c.intent.after.clone());
    wrong.correlation = c.intent.effect.to_string();
    wrong.evidence = vec![bytes("deployment")];
    wrong.reading = None;
    assert!(wrong.check(&c).is_err());
    logged_append(&mut log, &mut r, Entry::Observation { observed: sent });
    // A later reading replaces the observation; the hand-over keeps the identifier, also after a
    // restart, and the request may have arrived.
    let mut later = observation(Some("deploy"), c.fence, Outcome::Uncertain);
    later.reading = Some(Reading::Unreadable { at_ms: 20 });
    logged_append(&mut log, &mut r, Entry::Observation { observed: later });
    for capture in [&r, &rebuilt(&log)] {
        let h = capture
            .steps
            .get("deploy")
            .unwrap()
            .handed_over
            .get(&c.fence)
            .unwrap();
        assert_eq!(h.identifier.as_deref(), Some("version/v-9"));
        assert_eq!(h.acknowledged_at_ms, None);
        assert!(capture.may_have_arrived("deploy"));
    }
}
#[test]
fn a_refused_hand_over_attributes_nothing() {
    let (mut log, mut r, c) = logged("push");
    // The destination refused the first request before admission, with its proof and a wait.
    let mut refused = observation(Some("push"), c.fence, Outcome::NotApplied);
    refused.evidence = vec![bytes("refusal")];
    refused.retry_after_ms = Some(c.claimed_at_ms + 10);
    refused.handed_over_at_ms = Some(c.claimed_at_ms);
    logged_append(&mut log, &mut r, Entry::Observation { observed: refused });
    // Kept on record, and no request of this write may have arrived: also after a restart.
    for capture in [&r, &rebuilt(&log)] {
        let h = capture.steps.get("push").unwrap().handed_over.get(&c.fence);
        assert!(h.is_some_and(|h| h.refused));
        assert_eq!(capture.arrivals("push").count(), 0);
        assert!(!capture.may_have_arrived("push"));
    }
    // Across a correction: the replaced revision's refused hand-over still attributes nothing.
    let (mut corrected, mut log2) = (r.clone(), log.clone());
    let scan = claim(&corrected, "scan");
    logged_append(
        &mut log2,
        &mut corrected,
        Entry::Intent {
            claim: Box::new(scan.clone()),
        },
    );
    logged_append(
        &mut log2,
        &mut corrected,
        Entry::Observation {
            observed: observation(Some("scan"), scan.fence, Outcome::Failed),
        },
    );
    let successor = Entry::Admission {
        membership: None,
        revision: Revision {
            pins: bytes("new"),
            correction: Some(bytes("review")),
            parent: Some(corrected.head.clone()),
        },
    };
    logged_append(&mut log2, &mut corrected, successor);
    for capture in [&corrected, &rebuilt(&log2)] {
        let push = capture.replaced.iter().find(|x| x.step == "push").unwrap();
        assert!(push.handed_over.get(&c.fence).is_some_and(|h| h.refused));
        assert!(!capture.may_have_arrived("push"));
    }
    // A later attempt whose result is unknown may have arrived.
    let second = next(&r, &c, c.claimed_at_ms + 10);
    logged_append(
        &mut log,
        &mut r,
        Entry::Intent {
            claim: Box::new(second.clone()),
        },
    );
    let mut unknown = observation(Some("push"), second.fence, Outcome::Uncertain);
    unknown.handed_over_at_ms = Some(second.claimed_at_ms);
    unknown.reading = Some(Reading::Unreadable {
        at_ms: second.claimed_at_ms,
    });
    logged_append(&mut log, &mut r, Entry::Observation { observed: unknown });
    for capture in [&r, &rebuilt(&log)] {
        assert_eq!(
            capture.arrivals("push").map(|(f, _)| f).collect::<Vec<_>>(),
            [second.fence]
        );
        assert!(capture.may_have_arrived("push"));
    }
}
