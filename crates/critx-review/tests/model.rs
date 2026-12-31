//! Public, model-only consumer scenarios. Verifies: DD-02.
use critx_protocol::review::*;
use critx_review::save;
#[cfg(feature = "store")]
use critx_review::store;
use critx_wire::{ArtifactLimits, Code, SealedArtifact, sha256_hex};

const R1: &[u8] = include_bytes!("fixtures/review-r1.json");
const R2: &[u8] = include_bytes!("fixtures/review-r2.json");
const INVENTORY: &[u8] = include_bytes!("fixtures/source.json");
const DRAFT: &[u8] = include_bytes!("fixtures/draft.md");
const FIXED: &[u8] = include_bytes!("fixtures/fixed.md");
fn review() -> Result<Review, Error> {
    decode(R1, &Limits::default())
}
fn originals(before: &'static [u8]) -> Result<ArtifactSet<'static>, Error> {
    Ok(ArtifactSet::new(
        &[
            SealedArtifact {
                key: "source.json",
                bytes: INVENTORY,
            },
            SealedArtifact {
                key: "originals/draft-1.md",
                bytes: before,
            },
            SealedArtifact {
                key: "originals/draft-2.md",
                bytes: FIXED,
            },
        ],
        ArtifactLimits::default(),
    )?)
}
fn binding(key: &str, body: &[u8]) -> Result<Bytes, Error> {
    Ok(Bytes::of(Key::parse(key)?, body))
}
// This input has no dependency on the saved review, including its units.
fn required(key: &str, body: &[u8], text: &str) -> Result<Unit, Error> {
    let path = Key::parse("repo/draft.md")?;
    Ok(Unit {
        id: "status".into(),
        subject: path.clone(),
        anchor: Anchor {
            document: path,
            revision: binding(key, body)?,
            target: Target::Quote {
                quote: text.into(),
                section: Some("Delivery".into()),
                occurrence: None,
            },
        },
        item_sha256: sha256_hex(text.as_bytes()),
        criterion: Some("available".into()),
        consequential: true,
    })
}

/// Verifies: AC-02-1 (model). Acceptance and a cell comment are annotations.
#[test]
fn two_saves_are_immutable_and_bind_the_same_original() -> Result<(), Error> {
    let mut draft = review()?;
    draft.revision = 0;
    let first = save(draft)?;
    let second = save(first.review().clone())?;
    assert_eq!(second.bytes(), R2);
    assert_eq!(first.bytes(), R1);
    assert_eq!(second.review().revision, 2);
    for snap in [first, second] {
        assert_eq!(
            originals(DRAFT)?.bind_bytes(&snap.review().subjects[0].original)?,
            DRAFT
        );
        assert!(snap.review().edits.is_empty());
        assert_eq!(snap.review().dispositions[0].action, Action::Accept);
        let CommentTarget::Anchor(cell) = &snap.review().comments[0].target else {
            panic!("cell target")
        };
        assert_eq!(locate(cell, DRAFT), Location::Exact(32..39));
    }
    Ok(())
}

/// Verifies: AC-02-3 (model). Display location and judgement credit are separate.
#[test]
fn relocated_changed_and_ambiguous_quotes() -> Result<(), Error> {
    let anchor = &review()?.units[0].anchor;
    assert_eq!(
        locate(anchor, &[b"note\n", DRAFT].concat()),
        Location::Exact(37..44)
    );
    assert!(matches!(locate(anchor, FIXED), Location::Stale(_)));
    assert!(matches!(
        locate(anchor, &[DRAFT, b"also blocked"].concat()),
        Location::Ambiguous(_)
    ));
    Ok(())
}

/// Verifies: AC-02-3 (model).
#[test]
fn omitted_rendered_and_stale_units_are_unjudged() -> Result<(), Error> {
    let mut r = review()?;
    let originals = originals(DRAFT)?;
    let current = required("delivery/separate-key", DRAFT, "blocked")?;
    let mut missing = current.clone();
    missing.id = "omitted-change".into();
    missing.anchor.target = Target::Quote {
        quote: "State".into(),
        section: Some("Delivery".into()),
        occurrence: None,
    };
    missing.item_sha256 = sha256_hex(b"State");
    let mut requirements = Requirements {
        units: vec![current.into(), missing.into()],
    };
    r.judgements.clear();
    assert_eq!(
        check(&r, &originals, &requirements)?.unjudged,
        std::collections::BTreeMap::from([
            ("status".into(), Unjudged::NeverJudged),
            ("omitted-change".into(), Unjudged::MissingUnit)
        ])
    );
    let mut clean = review()?.judgements.remove(0);
    clean.verdict = Verdict::Clean;
    clean.remarks.clear();
    r.judgements.push(clean);
    let c = check(&r, &originals, &requirements)?;
    assert_eq!(
        c.unjudged,
        std::collections::BTreeMap::from([("omitted-change".into(), Unjudged::MissingUnit)])
    );
    assert_eq!(
        c.current[&("status", "draft-review")].verdict,
        Verdict::Clean
    );
    requirements.units[0].unit.anchor.target = Target::Span {
        span: Span { start: 32, end: 39 },
    };
    assert_eq!(
        check(&r, &originals, &requirements)?.unjudged,
        std::collections::BTreeMap::from([("omitted-change".into(), Unjudged::MissingUnit)])
    );
    requirements.units[0] = required("originals/draft-2.md", FIXED, "ready")?.into();
    let c = check(&r, &originals, &requirements)?;
    assert!(c.current.is_empty());
    assert_eq!(
        c.unjudged,
        std::collections::BTreeMap::from([
            ("status".into(), Unjudged::Stale),
            ("omitted-change".into(), Unjudged::MissingUnit)
        ])
    );
    Ok(())
}

/// Verifies: AC-02-4 (attribution only). A clean never erases a different origin.
#[test]
fn latest_current_per_origin_in_either_order() -> Result<(), Error> {
    let mut r = review()?;
    let mut other = r.origins[0].clone();
    other.id = "other".into();
    other.run_id = "run-2".into();
    r.origins.push(other);
    let mut clean = r.judgements[0].clone();
    clean.origin = "other".into();
    clean.verdict = Verdict::Clean;
    clean.remarks.clear();
    r.judgements.push(clean);
    let req = Requirements {
        units: vec![required("originals/draft-1.md", DRAFT, "blocked")?.into()],
    };
    for _ in 0..2 {
        let c = check(&r, &originals(DRAFT)?, &req)?;
        assert_eq!(c.current[&("status", "other")].verdict, Verdict::Clean);
        assert_eq!(
            c.current[&("status", "draft-review")].remarks,
            ["still-blocked"]
        );
        r.judgements.reverse();
    }
    Ok(())
}

/// Verifies: AC-02-2 (byte witness only). Substitution cannot establish a fix.
#[test]
fn edit_witness_checks_both_originals() -> Result<(), Error> {
    let mut r = review()?;
    let after = binding("originals/draft-2.md", FIXED)?;
    r.baselines.push(r.subjects[0].clone());
    r.subjects[0].original = after.clone();
    r.edits.push(Edit {
        id: "fix".into(),
        actor: "reviewer".into(),
        document: r.units[0].subject.clone(),
        before: r.baselines[0].original.clone(),
        after,
        replacements: vec![Replacement {
            target: r.units[0].anchor.target.clone(),
            replacement: "ready".into(),
        }],
    });
    let req = Requirements::default();
    assert!(
        check(&r, &originals(DRAFT)?, &req)?
            .checked_edits
            .contains("fix")
    );
    assert_eq!(
        check(&r, &originals(FIXED)?, &req)?.unsupported_edits,
        std::collections::BTreeSet::from(["fix"])
    );
    r.edits[0].replacements[0].replacement = "different".into();
    assert!(
        check(&r, &originals(DRAFT)?, &req)?
            .checked_edits
            .is_empty()
    );
    Ok(())
}

#[test]
fn refuses_duplicate_keys_legacy_shape_and_dangling_attribution() -> Result<(), Error> {
    let limits = Limits::default();
    for bytes in [
        br#"{"id":1,"\u0069d":2}"#.as_slice(),
        br#"{"format":"critx.review/1"}"#,
    ] {
        assert_eq!(
            decode(bytes, &limits).unwrap_err().code,
            Code::MalformedInput
        );
    }
    assert_eq!(
        decode(br#"{"format":"critx-review-inspection/2"}"#, &limits)
            .unwrap_err()
            .code,
        Code::UnsupportedFormat
    );
    let mut r = review()?;
    r.judgements[0].origin = "unknown".into();
    assert_eq!(
        canonical_bytes(&r).unwrap_err().code,
        Code::InvalidRelationship
    );
    r = review()?;
    r.actors.push(r.actors[0].clone());
    assert_eq!(
        canonical_bytes(&r).unwrap_err().code,
        Code::InvalidRelationship
    );
    let mut small = limits;
    small.json.max_bytes = 10;
    assert_eq!(decode(R1, &small).unwrap_err().code, Code::Limit);
    Ok(())
}

#[test]
fn derive_hunks_from_separate_views_and_round_trip_requirements() -> Result<(), Error> {
    let set = originals(DRAFT)?;
    let path = Key::parse("repo/draft.md")?;
    let old = Subject {
        path: path.clone(),
        original: binding("originals/draft-1.md", DRAFT)?,
    };
    let new = Subject {
        path,
        original: binding("originals/draft-2.md", FIXED)?,
    };
    let criteria = vec!["available".into()];
    let req = derive_requirements((&[new], &set), Some((&[old], &set)), &criteria)?;
    assert_eq!(req.units.len(), 2);
    assert_ne!(req.units[0].unit.id, req.units[1].unit.id);
    assert_eq!(req.units[0].unit.item_sha256, sha256_hex(b"| blocked |\n"));
    assert_eq!(
        Requirements::decode(&req.canonical_bytes()?, &Limits::default())?,
        req
    );
    let c = check(&review()?, &set, &req)?.unjudged;
    assert_eq!(c.len(), 2);
    assert!(c.values().all(|v| *v == Unjudged::MissingUnit));
    Ok(())
}
#[test]
fn requirements_exchange_is_versioned_and_named() -> Result<(), Error> {
    use serde_json::json;
    let limits = Limits::default();
    let row = Requirement::from(review()?.units.remove(0));
    for (value, code, pointer) in [
        (json!({"units":[]}), Code::MalformedInput, "/format"),
        (
            json!({"format":"other/1","units":[]}),
            Code::UnsupportedFormat,
            "/format",
        ),
        (
            json!([REQUIREMENTS_FORMAT, []]),
            Code::MalformedInput,
            "/format",
        ),
        (
            json!({"format":REQUIREMENTS_FORMAT,"units":[row,[row.unit,true]]}),
            Code::MalformedInput,
            "/units/1",
        ),
        (
            json!({"format":REQUIREMENTS_FORMAT,"units":[{"unit":row.unit,"judge":"yes"}]}),
            Code::MalformedInput,
            "/units/0/judge",
        ),
    ] {
        let err = Requirements::decode(&serde_json::to_vec(&value).unwrap(), &limits).unwrap_err();
        assert_eq!((err.code, err.pointer.as_str()), (code, pointer));
    }
    Ok(())
}

fn derive(a: &[u8], b: &[u8], files: usize) -> Result<Requirements, Error> {
    let set = ArtifactSet::new(
        &[
            SealedArtifact { key: "a", bytes: a },
            SealedArtifact { key: "b", bytes: b },
        ],
        Default::default(),
    )?;
    let subjects = |key, bytes| -> Result<Vec<Subject>, Error> {
        (0..files)
            .map(|i| {
                Ok(Subject {
                    path: Key::parse(&format!("doc-{i}"))?,
                    original: binding(key, bytes)?,
                })
            })
            .collect()
    };
    derive_requirements(
        (&subjects("b", b)?, &set),
        Some((&subjects("a", a)?, &set)),
        &[],
    )
}

#[test]
fn large_text_extracts_only_changed_lines_or_refuses() -> Result<(), Error> {
    let prefix = "same\r\n".repeat(25_000);
    let req = derive(
        format!("{prefix}old\r\nend").as_bytes(),
        format!("{prefix}new\r\nend").as_bytes(),
        1,
    )?;
    assert_eq!(req.units.len(), 2);
    assert!(req.units.iter().all(|r| r.unit.id.starts_with("u4-")));
    assert_eq!(req.units[0].unit.item_sha256, sha256_hex(b"old\r\n"));
    assert_eq!(req.units[1].unit.item_sha256, sha256_hex(b"new\r\n"));
    let middle = "unchanged\n".repeat(2000);
    let apart = derive(
        format!("old\n{middle}old\n").as_bytes(),
        format!("new\n{middle}new\n").as_bytes(),
        1,
    )?;
    assert_eq!(apart.units.len(), 4);
    assert!(
        apart.units[..2]
            .iter()
            .all(|r| r.unit.item_sha256 == sha256_hex(b"old\n"))
    );
    assert!(
        apart.units[2..]
            .iter()
            .all(|r| r.unit.item_sha256 == sha256_hex(b"new\n"))
    );

    let crlf = "row\r\n".repeat(2000);
    let lf = crlf.replace("\r\n", "\n");
    let normalized = derive(crlf.as_bytes(), lf.as_bytes(), 1)?;
    assert_eq!(normalized.units.len(), 2);
    assert_eq!(
        normalized.units[0].unit.item_sha256,
        sha256_hex(crlf.as_bytes())
    );
    assert_eq!(
        normalized.units[1].unit.item_sha256,
        sha256_hex(lf.as_bytes())
    );

    let packages: String = (0..700)
        .map(|i| format!("[[package]]\nname = \"pkg-{i}\"\nversion = \"1\"\n"))
        .collect();
    let lock = derive(
        format!("version = 3\n{packages}checksum = \"abc\"\n").as_bytes(),
        format!("version = 4\n{packages}checksum = \"def\"\n").as_bytes(),
        1,
    )?;
    assert_eq!(lock.units.len(), 4);
    assert_eq!(
        lock.units[1].unit.item_sha256,
        sha256_hex(b"checksum = \"abc\"\n")
    );

    // A shared [[package]] line is trimmed with the prefix. The one remaining
    // three-line span must belong only to the original that gained the package.
    let old = format!("version = 3\n{packages}");
    let new = format!("version = 3\n[[package]]\nname = \"extra\"\nversion = \"1\"\n{packages}");
    for (a, b, side) in [(&old, &new, "b"), (&new, &old, "a")] {
        let req = derive(a.as_bytes(), b.as_bytes(), 1)?;
        assert_eq!(req.units.len(), 1);
        let unit = &req.units[0].unit;
        let start = "version = 3\n[[package]]\n".len();
        let changed = b"name = \"extra\"\nversion = \"1\"\n[[package]]\n";
        assert_eq!(unit.anchor.revision, binding(side, new.as_bytes())?);
        assert_eq!(
            locate(&unit.anchor, new.as_bytes()),
            Location::Exact(start..start + changed.len())
        );
        assert_eq!(unit.item_sha256, sha256_hex(changed));
    }

    let batch = derive(&b"old\n".repeat(450), &b"new\n".repeat(450), 20)?;
    assert_eq!(batch.units.len(), 40);
    // D is only 6,000, but the trimmed pair needs 36,000,000 work.
    let work = derive(b"", &b"y\n".repeat(6000), 1).unwrap_err();
    // Each pair costs 256 edits and 65,536 work. The 257th exhausts only
    // the cumulative edit allowance; doc-99 is the last path in lexical order.
    let distance = derive(b"", &b"y\n".repeat(256), 257).unwrap_err();
    for (err, path) in [(work, "doc-0"), (distance, "doc-99")] {
        assert_eq!(err.code, Code::Limit);
        assert_eq!(err.key.unwrap().as_str(), path);
        assert_eq!(err.pointer, "/requirements/units");
    }
    Ok(())
}

#[test]
fn corresponding_lf_and_crlf_edits_select_the_same_lines() -> Result<(), Error> {
    for eol in ["\n", "\r\n"] {
        let prefix = format!("same{eol}same{eol}");
        let a = format!("{prefix}A{eol}B{eol}same{eol}same");
        let b = format!("{prefix}B{eol}A{eol}same{eol}same");
        let req = derive(a.as_bytes(), b.as_bytes(), 1)?;
        assert_eq!(req, derive(a.as_bytes(), b.as_bytes(), 1)?);
        assert_eq!(req.units.len(), 2);
        // Two shortest scripts can match either A or B. The tie-break matches B.
        let line = format!("A{eol}");
        for (i, s) in [a, b].iter().enumerate() {
            let unit = &req.units[i].unit;
            let start = prefix.len() + i * line.len();
            assert_eq!(
                locate(&unit.anchor, s.as_bytes()),
                Location::Exact(start..start + line.len())
            );
            assert_eq!(unit.item_sha256, sha256_hex(line.as_bytes()));
        }
    }
    for same in [b"".as_slice(), b"same\nsame\n"] {
        assert!(derive(same, same, 1)?.units.is_empty());
    }
    Ok(())
}

#[test]
fn extracted_edits_have_quadratic_reference_distance() -> Result<(), Error> {
    fn distance(a: &[&str], b: &[&str]) -> usize {
        let mut prev: Vec<_> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut row = vec![i + 1];
            for (j, y) in b.iter().enumerate() {
                row.push(if x == y {
                    prev[j]
                } else {
                    1 + prev[j + 1].min(row[j])
                });
            }
            prev = row;
        }
        prev[b.len()]
    }

    let mut texts = vec![String::new(), "a".into(), "a\nβ".into()];
    for n in 1..=4 {
        for bits in 0..1 << n {
            texts.push(
                (0..n)
                    .map(|i| if bits & (1 << i) == 0 { "a\n" } else { "β\n" })
                    .collect(),
            );
        }
    }
    for a in &texts {
        for b in &texts {
            let req = derive(a.as_bytes(), b.as_bytes(), 1)?;
            let [before, after] = [a, b].map(|s| s.split_inclusive('\n').collect::<Vec<_>>());
            let mut edits = 0;
            let mut kept = [String::new(), String::new()];
            for (side, (s, key)) in [(a, "a"), (b, "b")].into_iter().enumerate() {
                let mut end = 0;
                for r in req
                    .units
                    .iter()
                    .filter(|r| r.unit.anchor.revision.key.as_str() == key)
                {
                    let Target::Span { span } = &r.unit.anchor.target else {
                        panic!("expected hunk")
                    };
                    let (lo, hi) = (span.start as usize, span.end as usize);
                    assert!(lo < hi && (end == 0 || end < lo), "hunks must be maximal");
                    assert!(lo == 0 || s.as_bytes()[lo - 1] == b'\n');
                    assert!(hi == s.len() || s.as_bytes()[hi - 1] == b'\n');
                    kept[side].push_str(&s[end..lo]);
                    edits += s[lo..hi].split_inclusive('\n').count();
                    end = hi;
                }
                kept[side].push_str(&s[end..]);
            }
            assert_eq!(
                kept[0], kept[1],
                "edits must cover every difference: {a:?} -> {b:?}"
            );
            assert_eq!(edits, distance(&before, &after), "{a:?} -> {b:?}");
        }
    }
    Ok(())
}

#[test]
fn hostile_selectors_digests_and_row_pointers() -> Result<(), Error> {
    let r = review()?;
    let v: serde_json::Value = serde_json::from_slice(R1).unwrap();
    for (pointer, bad, at) in [
        ("/revision", serde_json::json!(0), "/revision"),
        ("/actors/0/user", serde_json::json!([]), "/actors/0/user"),
        (
            "/units/0/anchor/target",
            serde_json::json!({"kind":"span","span":{"start":0,"end":43}}),
            "/units/0/anchor/target",
        ),
        (
            "/units/0/anchor/target",
            serde_json::json!({"kind":"span","span":{"start":2,"end":1}}),
            "/units/0/anchor/target",
        ),
        (
            "/units/0/anchor/target",
            serde_json::json!({"kind":"quote","quote":"b","occurrence":0}),
            "/units/0/anchor/target",
        ),
        (
            "/judgements/0/origin",
            serde_json::json!("unbound"),
            "/judgements/0/origin",
        ),
    ] {
        let mut x = v.clone();
        *x.pointer_mut(pointer).unwrap() = bad;
        assert_eq!(
            decode(&serde_json::to_vec(&x).unwrap(), &Limits::default())
                .unwrap_err()
                .pointer,
            at
        );
    }
    let mut a = r.units[0].anchor.clone();
    a.target = Target::Quote {
        quote: "aaa".into(),
        section: None,
        occurrence: Some(2),
    };
    a.revision = binding("body", b"aaaa")?;
    assert_eq!(locate(&a, b"aaaa"), Location::Exact(1..4));
    assert!(matches!(locate(&a, b"aaaaa"), Location::Ambiguous(_)));
    assert!(matches!(locate(&a, &[255]), Location::Stale(_)));
    a.revision = binding("body", &[255])?;
    assert_eq!(locate(&a, &[255]), Location::Missing("not UTF-8 text"));
    a.target = Target::Quote {
        quote: "a".repeat(5000),
        occurrence: Some(u64::MAX),
        section: None,
    };
    let repeated = vec![b'a'; 50000];
    a.revision = binding("body", &repeated)?;
    assert!(matches!(locate(&a, &repeated), Location::Missing(_)));
    a.target = Target::Element {
        id: "x".into(),
        span: Span { start: 0, end: 1 },
        sha256: sha256_hex(b"b"),
    };
    assert_eq!(locate(&a, &repeated), Location::Stale("element changed"));
    let req = Requirements {
        units: vec![r.units[0].clone().into()],
    };
    assert_eq!(
        check_with_budget(&r, &originals(DRAFT)?, &req, 5)
            .unwrap_err()
            .code,
        Code::Limit
    );
    let mut r = r;
    r.judgements[0].item_sha256 = sha256_hex(b"wrong");
    assert_eq!(
        check(&r, &originals(DRAFT)?, &req)?.unjudged["status"],
        Unjudged::Stale
    );
    Ok(())
}
#[test]
fn inventory_membership_duplicate_runs_and_receipt_format() -> Result<(), Error> {
    let mut r = review()?;
    let mut o = r.origins[0].clone();
    o.id = "duplicate".into();
    o.source.sha256 = sha256_hex(b"a different inventory");
    r.origins.push(o);
    assert_eq!(
        canonical_bytes(&r).unwrap_err().pointer,
        "/origins/1/run_id"
    );
    r.origins.pop();
    r.judgements[0].revision = binding("originals/draft-2.md", FIXED)?;
    r.judgements[0].remarks.clear();
    r.judgements[0].verdict = Verdict::Clean;
    assert_eq!(
        check(&r, &originals(DRAFT)?, &Requirements::default())
            .unwrap_err()
            .pointer,
        "/judgements/0/revision"
    );
    r.actors[0].kind = ActorKind::Agent;
    r.origins[0].agent = Some(AgentRun {
        harness: "h".into(),
        model: "m".into(),
        effort: "e".into(),
        run: None,
        route_receipt: Some(r.profile.clone()),
    });
    assert_eq!(
        canonical_bytes(&r).unwrap_err().pointer,
        "/origins/0/agent/route_receipt/format"
    );
    Ok(())
}
#[test]
fn parent_cycles_and_imported_failures_are_visible() -> Result<(), Error> {
    let mut r = review()?;
    let mut reply = r.comments[0].clone();
    reply.id = "reply".into();
    reply.parent = Some(r.comments[0].id.clone());
    r.comments[0].parent = Some(reply.id.clone());
    r.comments.push(reply);
    assert!(
        canonical_bytes(&r)
            .unwrap_err()
            .pointer
            .ends_with("/parent")
    );
    r.comments[0].parent = None;
    r.remarks[0].unmatched_reason = Some("ambiguous on import".into());
    assert_eq!(
        check(&r, &originals(DRAFT)?, &Requirements::default())?.orphaned_remarks["still-blocked"],
        Location::Imported("ambiguous on import".into())
    );
    Ok(())
}
fn resolve(support: Resolution) -> Action {
    Action::Resolve {
        reason: "same condition".into(),
        support,
    }
}
/// Verifies: AC-02-4 (disposition links only).
#[test]
fn closure_rejects_dangling_cyclic_and_nonclosing_links() -> Result<(), Error> {
    let mut r = review()?;
    let mut second = r.remarks[0].clone();
    second.id = "second".into();
    r.remarks.push(second);
    let mut d = r.dispositions[0].clone();
    d.id = "second-decision".into();
    d.remark = "second".into();
    d.action = resolve(Resolution::Disposition("agree".into()));
    r.dispositions.push(d);
    for a in [
        Action::Accept,
        Action::Defer {
            reason: "later".into(),
            to: "next".into(),
        },
        resolve(Resolution::Disposition("second-decision".into())),
        resolve(Resolution::Disposition("agree".into())),
        resolve(Resolution::Edit("absent".into())),
        resolve(Resolution::Disposition("absent".into())),
    ] {
        r.dispositions[0].action = a;
        assert!(canonical_bytes(&r).is_err());
    }
    r.dispositions[0].action = Action::Reject {
        reason: "not an issue".into(),
    };
    let c = check(&r, &originals(DRAFT)?, &Requirements::default())?;
    assert!(closed_remarks(&c, |_, _| true).contains("second"));
    assert!(!closed_remarks(&c, |_, _| false).contains("second"));
    Ok(())
}
/// Verifies: AC-02-2 (model).
#[test]
fn multispan_apply_and_resolution_witnesses() -> Result<(), Error> {
    let mut r = review()?;
    let after = b"# Shipment\n\n| State |\n| --- |\n| ready |\n";
    let key = "originals/after";
    let body = binding(key, after)?;
    let before = r.subjects[0].original.clone();
    let target = r.units[0].anchor.clone();
    r.baselines = r.subjects.clone();
    r.subjects[0].original = body.clone();
    r.edits.push(Edit {
        id: "fix".into(),
        actor: "reviewer".into(),
        document: target.document.clone(),
        before,
        after: body,
        replacements: vec![
            Replacement {
                target: target.target.clone(),
                replacement: "ready".into(),
            },
            Replacement {
                target: Target::Span {
                    span: Span { start: 2, end: 10 },
                },
                replacement: "Shipment".into(),
            },
        ],
    });
    let sources = ArtifactSet::new(
        &[
            SealedArtifact {
                key: "originals/draft-1.md",
                bytes: DRAFT,
            },
            SealedArtifact { key, bytes: after },
            SealedArtifact {
                key: "source.json",
                bytes: INVENTORY,
            },
        ],
        Default::default(),
    )?;
    let req = Requirements::default();
    r.dispositions[0].action = resolve(Resolution::Edit("fix".into()));
    let c = check(&r, &sources, &req)?;
    assert!(closed_remarks(&c, |_, _| false).contains("still-blocked"));
    r.proposals.push(Proposal {
        id: "p".into(),
        origin: r.origins[0].id.clone(),
        target: target.clone(),
        expected_sha256: sha256_hex(b"blocked"),
        suggestion: Suggestion::Replacement("ready".into()),
    });
    r.dispositions[0].action = Action::Apply {
        proposal: "p".into(),
        edit: "fix".into(),
    };
    assert!(check(&r, &sources, &req)?.checked_applies.is_empty());
    let mut batch = r.clone();
    let mut second = batch.remarks[0].clone();
    second.id = "rename".into();
    second.anchor.target = batch.edits[0].replacements[1].target.clone();
    batch.proposals.push(Proposal {
        id: "title-fix".into(),
        origin: second.origin.clone(),
        target: second.anchor.clone(),
        expected_sha256: sha256_hex(b"Delivery"),
        suggestion: Suggestion::Replacement("Shipment".into()),
    });
    batch.remarks.push(second);
    batch.dispositions.push(Disposition {
        id: "apply-title".into(),
        actor: "editor".into(),
        remark: "rename".into(),
        action: Action::Apply {
            proposal: "title-fix".into(),
            edit: "fix".into(),
        },
    });
    assert_eq!(check(&batch, &sources, &req)?.checked_applies.len(), 2);
    r.edits[0].replacements.pop();
    r.edits[0].after = binding("originals/draft-2.md", FIXED)?;
    r.subjects[0].original = r.edits[0].after.clone();
    let sources = originals(DRAFT)?;
    assert!(closed_remarks(&check(&r, &sources, &req)?, |_, _| false).contains("still-blocked"));
    r.remarks[0].anchor.target = Target::Span {
        span: Span { start: 2, end: 10 },
    };
    assert!(closed_remarks(&check(&r, &sources, &req)?, |_, _| false).is_empty());
    r.remarks[0].anchor = target;
    r.proposals[0].expected_sha256 = sha256_hex(b"wrong");
    assert!(check(&r, &sources, &req)?.checked_applies.is_empty());
    for s in [
        Suggestion::Replacement("else".into()),
        Suggestion::Disposition("resolved".into()),
    ] {
        r.proposals[0].suggestion = s;
        assert!(canonical_bytes(&r).is_err());
    }
    let inserted = [&DRAFT[..2], &b"!"[..], &DRAFT[2..]].concat();
    let after = binding(key, &inserted)?;
    r.subjects[0].original = after.clone();
    r.edits[0].after = after;
    let insertion = Target::Span {
        span: Span { start: 2, end: 2 },
    };
    r.edits[0].replacements[0] = Replacement {
        target: insertion.clone(),
        replacement: "!".into(),
    };
    r.proposals[0].target.target = insertion;
    r.proposals[0].expected_sha256 = sha256_hex(b"");
    r.proposals[0].suggestion = Suggestion::Insertion("!".into());
    let sources = ArtifactSet::new(
        &[
            SealedArtifact {
                key: "originals/draft-1.md",
                bytes: DRAFT,
            },
            SealedArtifact {
                key,
                bytes: &inserted,
            },
            SealedArtifact {
                key: "source.json",
                bytes: INVENTORY,
            },
        ],
        Default::default(),
    )?;
    for action in [
        Action::Apply {
            proposal: "p".into(),
            edit: "fix".into(),
        },
        resolve(Resolution::Edit("fix".into())),
    ] {
        r.dispositions[0].action = action;
        for (start, end, closes) in [(2, 5, true), (0, 2, true), (1, 3, true), (3, 5, false)] {
            r.remarks[0].anchor.target = Target::Span {
                span: Span { start, end },
            };
            assert_eq!(
                closed_remarks(&check(&r, &sources, &req)?, |_, _| false).contains("still-blocked"),
                closes
            );
        }
    }
    Ok(())
}
#[cfg(feature = "store")]
#[test]
fn sqlite_history_does_not_rewrite_saves() -> Result<(), Box<dyn std::error::Error>> {
    let mut store = store::Store::new(rusqlite::Connection::open_in_memory()?)?;
    let r = review()?;
    let second = save(r.clone())?;
    store.record(&r)?;
    store.record(second.review())?;
    store.save(&second)?;
    assert!(store.undo()?);
    assert_eq!(store.current(&Limits::default())?, Some(r));
    assert_eq!(store.saved("delivery", "review", 2)?, Some(R2.to_vec()));
    assert!(store.redo()?);
    assert_eq!(store.current(&Limits::default())?.unwrap().revision, 2);
    Ok(())
}

#[test]
fn one_origin_can_judge_two_inventory_members() -> Result<(), Error> {
    let mut r = review()?;
    let mut unit = r.units[0].clone();
    unit.id = "second".into();
    unit.subject = Key::parse("repo/other.md")?;
    unit.anchor.document = unit.subject.clone();
    unit.anchor.revision = binding("objects/other", DRAFT)?;
    let mut j = r.judgements[0].clone();
    j.unit = unit.id.clone();
    j.revision = unit.anchor.revision.clone();
    j.verdict = Verdict::Clean;
    j.remarks.clear();
    r.judgements.push(j);
    r.scope.subjects.push(unit.subject.clone());
    r.subjects.push(Subject {
        path: unit.subject.clone(),
        original: unit.anchor.revision.clone(),
    });
    r.units.push(unit);
    let inventory = critx_wire::canonical_json_bytes(
        &serde_json::json!({"format":"critx.inventory/1","entries":r.subjects.iter().map(|s|Bytes::of(s.path.clone(),DRAFT)).collect::<Vec<_>>()}),
    )?;
    r.origins[0].source.byte_len = inventory.len() as u64;
    r.origins[0].source.sha256 = sha256_hex(&inventory);
    let set = ArtifactSet::new(
        &[
            SealedArtifact {
                key: "source.json",
                bytes: &inventory,
            },
            SealedArtifact {
                key: "originals/draft-1.md",
                bytes: DRAFT,
            },
            SealedArtifact {
                key: "objects/other",
                bytes: DRAFT,
            },
        ],
        Default::default(),
    )?;
    let req = Requirements {
        units: r.units.iter().cloned().map(Into::into).collect(),
    };
    let c = check(&r, &set, &req)?;
    assert_eq!(c.current.len(), 2);
    assert_eq!(
        c.current[&("second", "draft-review")].verdict,
        Verdict::Clean
    );
    Ok(())
}

#[test]
fn declared_overlapping_replacements_are_refused() -> Result<(), Error> {
    let mut r = review()?;
    r.edits.push(Edit {
        id: "overlap".into(),
        actor: "reviewer".into(),
        document: r.subjects[0].path.clone(),
        before: r.subjects[0].original.clone(),
        after: binding("after", FIXED)?,
        replacements: [(3, 7), (6, 9)]
            .map(|(start, end)| Replacement {
                target: Target::Span {
                    span: Span { start, end },
                },
                replacement: "x".into(),
            })
            .to_vec(),
    });
    assert_eq!(
        canonical_bytes(&r).unwrap_err().pointer,
        "/edits/0/replacements/1/target"
    );
    Ok(())
}

#[test]
fn coverage_reports_waivers_without_judgement_credit() -> Result<(), Error> {
    let mut r = review()?;
    let req = Requirements {
        units: r.units.iter().cloned().map(Into::into).collect(),
    };
    let c = check(&r, &originals(DRAFT)?, &req)?;
    assert_eq!(c.waived["title"], &r.waivers[0]);
    assert_eq!(c.unjudged["title"], Unjudged::Waived);
    assert!(c.current.keys().all(|(u, _)| *u != "title"));
    for revision_only in [true, false] {
        let mut stale = r.clone();
        if revision_only {
            stale.waivers[0].revision = binding("originals/draft-2.md", FIXED)?;
        } else {
            stale.waivers[0].item_sha256 = sha256_hex(b"Shipment");
        }
        let c = check(&stale, &originals(DRAFT)?, &req)?;
        assert!(c.waived.is_empty());
        assert_eq!(c.unjudged["title"], Unjudged::Stale);
    }
    r.waivers[0].unit = "status".into();
    assert!(check(&r, &originals(DRAFT)?, &req)?.waived.is_empty());
    r.waivers[0].item_sha256 = r.judgements[0].item_sha256.clone();
    let c = check(&r, &originals(DRAFT)?, &req)?;
    assert!(!c.unjudged.contains_key("status"));
    assert!(c.current.keys().any(|(unit, _)| *unit == "status"));
    r.actors[1].kind = ActorKind::Agent;
    assert_eq!(canonical_bytes(&r).unwrap_err().pointer, "/waivers/0/actor");
    Ok(())
}

#[test]
fn golden_reviews_and_waiver_edges_agree_with_published_schema() {
    use serde_json::{Value, json};
    let mut schemas = boon::Schemas::new();
    let mut compiler = boon::Compiler::new();
    let schema = serde_json::from_str(include_str!("../schemas/review.schema.json")).unwrap();
    let uri = "urn:critx:schema:review:1";
    compiler.add_resource(uri, schema).unwrap();
    let index = compiler.compile(uri, &mut schemas).unwrap();
    let check = |bytes: &[u8], valid| {
        let value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(schemas.validate(&value, index).is_ok(), valid);
        assert_eq!(decode(bytes, &Limits::default()).is_ok(), valid);
    };
    check(R1, true);
    check(R2, true);
    let original: Value = serde_json::from_slice(R1).unwrap();
    for (field, value, valid) in [
        ("reason", json!(" \t\n"), false),
        ("reason", json!("\u{0085}"), false),
        ("reason", json!("\u{feff}"), true),
        ("class", json!("unsupported"), false),
        ("extra", json!(true), false),
        ("item_sha256", json!("bad"), false),
    ] {
        let mut row = original.clone();
        row["waivers"][0][field] = value;
        check(&serde_json::to_vec(&row).unwrap(), valid);
    }
    for member in ["revision", "item_sha256"] {
        let mut row = original.clone();
        row["waivers"][0].as_object_mut().unwrap().remove(member);
        check(&serde_json::to_vec(&row).unwrap(), false);
    }
    let mut absent = original;
    absent.as_object_mut().unwrap().remove("waivers");
    check(&serde_json::to_vec(&absent).unwrap(), false);
}
