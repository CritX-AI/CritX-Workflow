//! Synthetic release rounds, each replayed in memory from journal entries. Test-only.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: synthetic journal entries for an isolated fixture; a refused entry fails the test"
)]
use super::journal::{
    Replay, Step, T0, answer, bytes, claim, identity, membership, observe, observed, prepared,
};
use critx_state::{
    release::{
        Category, Closure, Entry, Membership, Outcome, Reading, Reason, Revision, RoundCapture,
        bounded_identifier, private_ref,
    },
    runtime::ProviderIdentity,
};
use critx_wire::Digest;
use std::collections::BTreeMap;

/// A correction of a round whose step failed: new pins and the reviewed change.
pub fn rebind(r: &RoundCapture) -> Entry {
    Entry::Admission {
        revision: Revision {
            pins: bytes("pins.json", b"pins two"),
            correction: Some(bytes("change.json", b"reviewed path fix")),
            parent: Some(r.head.clone()),
        },
        membership: None,
    }
}

pub fn present(content: &[u8], at_ms: u64) -> Reading {
    Reading::Present {
        digest: Digest::from_bytes(content),
        evidence: bytes("reading.json", content),
        at_ms,
    }
}

pub fn absent(at_ms: u64) -> Reading {
    Reading::Absent {
        evidence: bytes("reading.json", b"nothing"),
        at_ms,
    }
}

/// An uncertain send of the claim on record, with what the destination showed afterwards.
pub fn uncertain(r: &RoundCapture, step: &str, reading: Reading) -> Entry {
    let mut o = observe(
        r,
        step,
        Outcome::Uncertain,
        Some(reason(Category::Unreconciled, None)),
    );
    o.reading = Some(reading);
    Entry::Observation { observed: o }
}

pub fn returned(r: &RoundCapture, step: &str, at_ms: u64) -> Entry {
    let c = r.steps[step].claim.as_ref().unwrap();
    Entry::Returned {
        step: step.into(),
        fence: c.fence,
        at_ms: at_ms.max(c.lease_until_ms),
        state: c.intent.before.clone(),
        evidence: bytes("index.json", b"no version in the index"),
    }
}

pub fn retired() -> Entry {
    Entry::Closed {
        closure: Closure::Retired,
    }
}

pub fn verified(read_at_ms: u64) -> Entry {
    Entry::Closed {
        closure: Closure::Verified {
            probes: BTreeMap::from([("readable".to_owned(), bytes("probe.json", b"ok"))]),
            read_at_ms,
        },
    }
}

pub fn atlas(round: &str) -> Membership {
    atlas_with(round, identity(), Digest::from_bytes(b"fixture history"))
}

pub fn atlas_with(round: &str, provider: ProviderIdentity, history: Digest) -> Membership {
    membership(
        round,
        provider,
        history,
        &[
            Step {
                id: "scan",
                kind: "history.scan",
                needs: &[],
                coordinate: None,
            },
            Step {
                id: "push",
                kind: "git.push",
                needs: &["scan"],
                coordinate: Some("atlas/refs/heads/main"),
            },
            Step {
                id: "tag",
                kind: "git.tag",
                needs: &["push"],
                coordinate: Some("atlas/refs/tags/v0.2.0"),
            },
            Step {
                id: "upload",
                kind: "crate.upload",
                needs: &[],
                coordinate: Some("crates/atlas-cli/0.2.0"),
            },
            Step {
                id: "publish",
                kind: "hosted.release",
                needs: &["tag"],
                coordinate: Some("atlas/release.yml"),
            },
        ],
        &[
            ("source", &["push"]),
            ("packages", &["tag", "upload", "publish"]),
        ],
    )
}

/// Prepared, answered, the scan read and the branch pushed.
pub fn base(round: &str) -> Replay {
    let mut r = Replay::admit(atlas(round));
    r.add(prepared());
    r.with(|c| answer(c, &["push", "tag", "upload", "publish"], true, T0, None));
    r.with(|c| claim(c, "scan", T0 + 10, None, b"scan"));
    r.with(|c| observed(c, "scan", Outcome::Read, None));
    r.with(|c| claim(c, "push", T0 + 20, Some(b"old main"), b"new main"));
    r.with(|c| observed(c, "push", Outcome::Applied, None));
    r
}

/// The tag was sent and its reply lost; then the destination is read again. Stage 0: nothing at
/// the coordinate. 1: a failed reading, recorded later with an earlier time. 2: other content.
/// 3: nothing at the coordinate again, with the earliest time of all.
pub fn held(round: &str, stage: u8) -> RoundCapture {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| uncertain(c, "tag", absent(T0 + 1_100)));
    if stage >= 1 {
        r.with(|c| uncertain(c, "tag", Reading::Unreadable { at_ms: T0 + 1_050 }));
    }
    if stage >= 2 {
        r.with(|c| uncertain(c, "tag", present(b"another tag object", T0 + 1_200)));
    }
    if stage >= 3 {
        r.with(|c| uncertain(c, "tag", absent(T0 + 900)));
    }
    r.0
}

fn released_replay(round: &str) -> Replay {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| uncertain(c, "tag", absent(T0 + 1_100)));
    r.with(|c| answer(c, &["tag"], true, T0 + 2_000, None));
    r
}

/// The owner released the held tag while the destination showed nothing at the coordinate.
pub fn released(round: &str) -> RoundCapture {
    released_replay(round).0
}

/// The release, then a reading that failed: the release ends.
pub fn release_ended(round: &str) -> RoundCapture {
    let mut r = released_replay(round);
    r.with(|c| uncertain(c, "tag", Reading::Unreadable { at_ms: T0 + 2_100 }));
    r.0
}

/// The release was used, but the hand-over's reading showed other content: nothing was sent.
pub fn sent_nothing(round: &str) -> RoundCapture {
    let mut r = released_replay(round);
    r.with(|c| claim(c, "tag", T0 + 2_200, None, b"tag v0.2.0"));
    r.with(|c| {
        let mut o = observe(
            c,
            "tag",
            Outcome::NotRun,
            Some(reason(Category::PreconditionNotShown, None)),
        );
        o.reading = Some(present(b"another tag object", T0 + 2_210));
        Entry::Observation { observed: o }
    });
    r.0
}

/// The registry refused the upload before taking it and asked for a wait.
pub fn provider_wait(round: &str) -> RoundCapture {
    let mut r = base(round);
    r.with(|c| claim(c, "upload", T0 + 3_000, None, b"atlas-cli-0.2.0.crate"));
    r.with(|c| {
        observed(
            c,
            "upload",
            Outcome::NotApplied,
            Some(reason(Category::RefusedBeforeAdmission, None)),
        )
    });
    r.0
}

fn returned_replay(round: &str) -> Replay {
    let mut r = base(round);
    r.with(|c| claim(c, "upload", T0 + 3_000, None, b"atlas-cli-0.2.0.crate"));
    r.with(|c| uncertain(c, "upload", absent(T0 + 3_100)));
    r.with(|c| returned(c, "upload", 0));
    r
}

/// An upload whose reply was lost, returned after its lease on a reading of an empty index.
pub fn returned_upload(round: &str) -> RoundCapture {
    returned_replay(round).0
}

/// Both retries were applied; the earlier requests may still arrive; then the round is retired.
pub fn retired_round(round: &str) -> RoundCapture {
    let mut r = returned_replay(round);
    r.with(|c| claim(c, "upload", T0 + 70_000, None, b"atlas-cli-0.2.0.crate"));
    r.with(|c| observed(c, "upload", Outcome::Applied, None));
    r.with(|c| claim(c, "tag", T0 + 71_000, None, b"tag v0.2.0"));
    r.with(|c| uncertain(c, "tag", absent(T0 + 71_100)));
    r.with(|c| answer(c, &["tag"], true, T0 + 72_000, None));
    r.with(|c| claim(c, "tag", T0 + 72_100, None, b"tag v0.2.0"));
    r.with(|c| observed(c, "tag", Outcome::Applied, None));
    r.add(retired());
    r.0
}

/// A reason of `category`; with `private`, a reference to retained private text with those bytes.
pub fn reason(category: Category, private: Option<&[u8]>) -> Reason {
    Reason {
        category,
        statement: None,
        private: private.map(|text| private_ref(&bytes("private.txt", text))),
    }
}

/// A provider's identifier as the release host keeps it: in the bounded form, or as its digest.
fn kept(identifier: &str) -> String {
    if identifier.is_empty() || bounded_identifier(identifier) {
        identifier.into()
    } else {
        Digest::from_bytes(identifier.as_bytes()).as_str().into()
    }
}

fn hosted_replay(round: &str, correlation: &str, detail: &str) -> Replay {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| observed(c, "tag", Outcome::Applied, None));
    r.with(|c| claim(c, "publish", T0 + 4_000, None, b"release run"));
    r.with(|c| {
        // A provider's message is retained privately and named by reference, never journaled.
        let private = (!detail.is_empty()).then_some(detail.as_bytes());
        let mut o = observe(
            c,
            "publish",
            Outcome::Failed,
            private.map(|p| reason(Category::PreparationFailed, Some(p))),
        );
        o.correlation = kept(correlation);
        Entry::Observation { observed: o }
    });
    r
}

/// The hosted publication failed in a job; the provider reported the job's identifier.
pub fn hosted_failed(round: &str) -> RoundCapture {
    hosted_replay(round, "run-4711/attempt-1", "").0
}
/// As `hosted_failed`, with the identifier and the message a provider chose.
pub fn hosted_failed_with(round: &str, correlation: &str, detail: &str) -> RoundCapture {
    hosted_replay(round, correlation, detail).0
}

/// The reviewed fix rebinds the round; the successor's hosted publication is applied.
pub fn hosted_corrected(round: &str) -> RoundCapture {
    let mut r = hosted_replay(round, "run-4711/attempt-1", "");
    r.with(rebind);
    r.add(prepared());
    r.with(|c| answer(c, &["publish", "upload"], true, T0 + 5_000, None));
    r.with(|c| claim(c, "publish", T0 + 5_100, None, b"release run"));
    r.with(|c| observed(c, "publish", Outcome::Applied, None));
    r.0
}

/// Every step done and the declared probes read.
pub fn verified_round(round: &str) -> RoundCapture {
    let mut r = base(round);
    for (n, step) in ["tag", "upload", "publish"].into_iter().enumerate() {
        let at = T0 + 6_000 + 100 * n as u64;
        r.with(|c| claim(c, step, at, None, step.as_bytes()));
        r.with(|c| observed(c, step, Outcome::Applied, None));
    }
    r.add(verified(T0 + 7_000));
    r.0
}

/// Not run, failed, refused, missing and held side by side, and a step held back by one of them.
pub fn distinct(round: &str) -> RoundCapture {
    let m = membership(
        round,
        identity(),
        Digest::from_bytes(b"fixture history"),
        &[
            Step {
                id: "not-run",
                kind: "build",
                needs: &[],
                coordinate: None,
            },
            Step {
                id: "failed",
                kind: "build",
                needs: &[],
                coordinate: None,
            },
            Step {
                id: "refused",
                kind: "build",
                needs: &[],
                coordinate: None,
            },
            Step {
                id: "missing",
                kind: "build",
                needs: &[],
                coordinate: None,
            },
            Step {
                id: "held",
                kind: "git.tag",
                needs: &[],
                coordinate: Some("atlas/refs/tags/v0.2.0"),
            },
            Step {
                id: "after",
                kind: "git.push",
                needs: &["not-run"],
                coordinate: Some("atlas/refs/heads/main"),
            },
        ],
        &[("all", &["held", "after"])],
    );
    let mut r = Replay::admit(m);
    r.add(prepared());
    r.with(|c| answer(c, &["held", "after"], true, T0, None));
    for (n, (step, outcome)) in [
        ("not-run", Outcome::NotRun),
        ("failed", Outcome::Failed),
        ("refused", Outcome::Refused),
        ("missing", Outcome::Missing),
    ]
    .into_iter()
    .enumerate()
    {
        let at = T0 + 10 * n as u64;
        r.with(|c| claim(c, step, at, None, step.as_bytes()));
        // Each says why by category, with the provider's words retained privately.
        r.with(|c| {
            observed(
                c,
                step,
                outcome,
                Some(reason(
                    Category::Unavailable,
                    Some(format!("the {step} reason the record gives").as_bytes()),
                )),
            )
        });
    }
    r.with(|c| claim(c, "held", T0 + 100, None, b"tag"));
    r.with(|c| uncertain(c, "held", absent(T0 + 110)));
    r.0
}

/// The tag held with nothing at the coordinate, then the round retired.
pub fn retired_held(round: &str) -> RoundCapture {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| uncertain(c, "tag", absent(T0 + 1_100)));
    r.add(retired());
    r.0
}

/// Three attempts of the tag, each held; the owner then allows the row again, which the journal
/// records and which releases nothing, because no attempt is left.
pub fn budget_used(round: &str) -> RoundCapture {
    let mut r = base(round);
    for n in 0..3_u64 {
        let at = T0 + 1_000 * (n + 1);
        if n > 0 {
            r.with(|c| answer(c, &["tag"], true, at, None));
        }
        r.with(|c| claim(c, "tag", at + 100, None, b"tag v0.2.0"));
        r.with(|c| uncertain(c, "tag", absent(at + 200)));
    }
    r.with(|c| answer(c, &["tag"], true, T0 + 9_000, None));
    r.0
}

/// The correction of a round whose scan was missing and whose tag was not run: the successor
/// keeps what it replaced.
pub fn corrected_after_missing(round: &str) -> RoundCapture {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| {
        observed(
            c,
            "tag",
            Outcome::NotRun,
            Some(reason(Category::DispatchChecksFailed, None)),
        )
    });
    r.with(|c| claim(c, "upload", T0 + 1_100, None, b"atlas-cli-0.2.0.crate"));
    r.with(|c| {
        observed(
            c,
            "upload",
            Outcome::NotRun,
            Some(Reason {
                category: Category::OwnerNotBound,
                statement: None,
                private: None,
            }),
        )
    });
    r.with(|c| claim(c, "publish", T0 + 1_200, None, b"release run"));
    r.with(|c| {
        let mut o = observe(
            c,
            "publish",
            Outcome::Missing,
            Some(reason(Category::Unavailable, None)),
        );
        o.at_ms = Some(T0 + 1_250);
        Entry::Observation { observed: o }
    });
    r.with(rebind);
    r.0
}

/// A released tag whose next attempt sent nothing because the answer expired before the
/// hand-over: why is kept.
pub fn sent_nothing_expired(round: &str) -> RoundCapture {
    let mut r = released_replay(round);
    r.with(|c| claim(c, "tag", T0 + 2_200, None, b"tag v0.2.0"));
    r.with(|c| {
        let mut o = observe(
            c,
            "tag",
            Outcome::NotRun,
            Some(reason(Category::LeaseOrAnswerEnded, None)),
        );
        o.at_ms = Some(T0 + 2_250);
        Entry::Observation { observed: o }
    });
    r.0
}

/// The tag was handed over and acknowledged, but the destination does not show it; then a
/// reading failed. The step keeps the acknowledgment, and the held entry says the latest reading
/// failed.
pub fn acknowledged(round: &str) -> RoundCapture {
    let mut r = base(round);
    r.with(|c| claim(c, "tag", T0 + 1_000, None, b"tag v0.2.0"));
    r.with(|c| {
        let mut o = observe(
            c,
            "tag",
            Outcome::Uncertain,
            Some(reason(Category::Unreconciled, None)),
        );
        o.handed_over_at_ms = Some(T0 + 1_010);
        o.acknowledged_at_ms = Some(T0 + 1_020);
        o.correlation = "tag-request-7".into();
        o.returned = Some("tag-request-7".into());
        o.reading = Some(absent(T0 + 1_030));
        Entry::Observation { observed: o }
    });
    r.with(|c| uncertain(c, "tag", present(b"another tag object", T0 + 1_100)));
    r.with(|c| uncertain(c, "tag", Reading::Unreadable { at_ms: T0 + 1_200 }));
    r.0
}
