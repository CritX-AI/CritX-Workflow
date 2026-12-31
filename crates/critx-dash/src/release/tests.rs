#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: views of synthetic captures are asserted field by field; a missing field fails the test"
)]
#[path = "journal.rs"]
mod journal;
#[cfg(feature = "durable")]
mod live;
#[path = "scenarios.rs"]
mod scenarios;

use super::*;
use journal::T0;
use scenarios as fixture;

fn step<'a>(v: &'a ReleaseView, id: &str) -> &'a StepView {
    v.steps.iter().find(|s| s.id == id).unwrap()
}
fn held_of<'a>(v: &'a ReleaseView, id: &str) -> &'a HeldView {
    step(v, id).held.as_ref().unwrap()
}
fn text(h: &HeldView) -> String {
    h.words.join(" ")
}

#[test]
fn a_partly_answered_batch_still_points_the_owner_to_one_sheet() {
    let mut r = journal::Replay::admit(fixture::atlas("atlas"));
    r.add(journal::prepared());
    r.with(|c| journal::answer(c, &["push", "upload"], true, T0, None));
    let v = view(&r.0);
    let orders: Vec<_> = v
        .summary
        .next
        .iter()
        .filter(|n| n.who == Who::Owner)
        .collect();
    assert_eq!(orders.len(), 1);
    assert_eq!(
        orders[0].words,
        "Answer packages. Show the sheet: critx-workflow authorize atlas."
    );
}

#[test]
fn a_changed_inventory_replaces_batch_and_owner_guidance() {
    let mut v = view(&fixture::hosted_corrected("atlas"));
    let groups = [("packages", BTreeSet::from(["upload".into()]))];
    v.with_sheet_partition(
        |id| matches!(id, "tag" | "publish"),
        groups.iter().map(|(name, ids)| (*name, ids)),
    );
    let reason = "The publication inventory changed. Keep the delivered bytes.";
    assert!(
        step(&v, "upload")
            .next
            .as_ref()
            .unwrap()
            .words
            .starts_with("It is attempted only when the round runs")
    );
    v.withhold_attempts(|id| id == "upload", reason);
    assert_eq!(
        step(&v, "upload").next,
        Some(Next {
            who: Who::Round,
            words: reason.into()
        })
    );
    v.withhold_answers(reason);
    assert_eq!(
        v.steps
            .iter()
            .filter(|s| s.delivered)
            .map(|s| s.id.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["tag", "publish"])
    );
    assert_eq!(v.batches[0].steps, ["upload"]);
    assert_eq!(v.batches[0].words, reason);
    assert!(
        v.steps
            .iter()
            .all(|s| s.next.as_ref().is_none_or(|n| n.who != Who::Owner))
    );
    assert!(v.summary.next.contains(&Next {
        who: Who::Operator,
        words: reason.into()
    }));
    assert!(v.summary.next.iter().all(|n| n.who != Who::Owner));
    assert_eq!(step(&v, "upload").next.as_ref().unwrap().words, reason);
}

#[test]
fn a_blocked_retry_keeps_the_recorded_release_but_does_not_offer_an_attempt() {
    let mut v = view(&fixture::released("r"));
    let reason = "The settled inventory differs. Keep the delivered bytes.";
    v.withhold_attempts(|id| id == "tag", reason);
    assert_eq!(held_of(&v, "tag").release, Release::Released);
    assert!(text(held_of(&v, "tag")).contains("not yet used"));
    assert!(v.status.contains(reason));
    assert_eq!(step(&v, "tag").next.as_ref().unwrap().words, reason);
}

#[test]
fn an_incomplete_sheet_does_not_offer_a_releasable_held_write() {
    let mut v = view(&fixture::held("r", 0));
    assert_eq!(held_of(&v, "tag").release, Release::CanAllow);
    assert_eq!(step(&v, "tag").next.as_ref().unwrap().who, Who::Owner);
    let reason = "Incomplete sheet; nothing can be answered: the inventory changed.";
    v.withhold_answers(reason);
    let h = held_of(&v, "tag");
    assert_eq!(h.release, Release::SheetUnavailable);
    assert_eq!(h.words[2], reason);
    assert!(!text(h).contains("if you allow it"));
    assert!(
        v.steps
            .iter()
            .all(|s| s.next.as_ref().is_none_or(|n| n.who != Who::Owner))
    );
    assert!(v.summary.next.iter().all(|n| n.who != Who::Owner));
}

#[test]
fn a_changed_decision_does_not_offer_the_held_attempt() {
    let mut v = view(&fixture::held("r", 0));
    let reason = "The decision changed. Retire the round.";
    v.withhold_releases(&BTreeMap::from([("tag".into(), reason.into())]));
    let h = held_of(&v, "tag");
    assert_eq!(h.release, Release::DecisionMismatch);
    assert!(text(h).contains("shows nothing at the coordinate"));
    assert!(!text(h).contains("can be sent once more"));
    assert!(
        v.summary
            .next
            .iter()
            .any(|n| n.who == Who::Operator && n.words.contains(reason))
    );
    assert!(
        v.batches
            .iter()
            .all(|b| !b.steps.iter().any(|s| s == "tag"))
    );
}

/// Checks: each of the three readings of a held write says whether the owner can allow it
/// again and why not; which reading is the latest follows the journal, never the times.
#[test]
fn a_held_write_with_each_reading() {
    let at = |ms| utc(T0 + ms);
    let can = view(&fixture::held("r", 0));
    let h = held_of(&can, "tag");
    assert_eq!(step(&can, "tag").state, StepState::Held);
    assert_eq!(h.release, Release::CanAllow);
    assert_eq!(
        h.words,
        [
            "This write may or may not have arrived.".to_owned(),
            format!(
                "The destination was read at {} and shows nothing at the coordinate, the state before this write.",
                at(1_100)
            ),
            "The write can be sent once more if you allow it.".into(),
            "A second send can create the tag again if someone deleted it in between.".into(),
        ]
    );
    assert_eq!(step(&can, "tag").next.as_ref().unwrap().who, Who::Owner);

    // A failed reading recorded later in the journal, with an earlier time, is the latest.
    let unreadable = view(&fixture::held("r", 1));
    let h = held_of(&unreadable, "tag");
    assert_eq!(h.release, Release::NotReadable);
    assert_eq!(
        h.words[1],
        format!(
            "The destination could not be read at {} (last read at {}: nothing at the coordinate, the state before this write). The write cannot be sent again until a reading succeeds.",
            at(1_050),
            at(1_100)
        )
    );
    assert!(!text(h).contains("if you allow it"));
    assert_eq!(
        step(&unreadable, "tag").next.as_ref().unwrap().who,
        Who::Operator
    );

    let other = view(&fixture::held("r", 2));
    let h = held_of(&other, "tag");
    assert_eq!(h.release, Release::OtherContent);
    let digest = Digest::from_bytes(b"another tag object");
    assert_eq!(
        h.last_read.as_ref().unwrap().digest.as_deref(),
        Some(digest.as_str())
    );
    assert!(h.words[1].starts_with(&format!(
        "The destination shows other content (digest {}) since {}. The write cannot be sent again as it is: it stays held until the destination shows the intended state, a correction replaces it, or the round is retired.",
        short(&digest),
        at(1_200)
    )));
    // The journal says the latest reading did not fail: the failure is earlier.
    assert!(!h.latest_read_failed);
    assert!(h.words[1].ends_with(&format!("An earlier reading at {} failed.", at(1_050))));

    // A later successful reading of the precondition, with the earliest time of all.
    let again = view(&fixture::held("r", 3));
    let h = held_of(&again, "tag");
    assert_eq!(h.release, Release::CanAllow);
    assert_eq!(
        h.words[1],
        format!(
            "The destination was read at {} and shows nothing at the coordinate, the state before this write. An earlier reading at {} failed.",
            at(900),
            at(1_050)
        )
    );
}

/// Checks: a release by the owner, a release ended by a later reading, and a new attempt that
/// sent nothing, after which the earlier held state is shown again.
#[test]
fn the_owners_release_and_how_it_ends() {
    let released = view(&fixture::released("r"));
    let h = held_of(&released, "tag");
    assert_eq!(h.release, Release::Released);
    assert!(text(h).contains("The owner's allow on sheet 2 is recorded, and the journal holds it as the release of one more attempt, not yet used."));
    assert_eq!(
        step(&released, "tag").next.as_ref().unwrap().who,
        Who::Round
    );

    let ended = view(&fixture::release_ended("r"));
    let h = held_of(&ended, "tag");
    assert_eq!(h.release, Release::NotReadable);
    assert!(text(h).contains("The owner's allow on sheet 2 is recorded; the journal holds no release now, and none is given while the latest reading does not show the state before this write."));

    let nothing = view(&fixture::sent_nothing("r"));
    let s = step(&nothing, "tag");
    let h = held_of(&nothing, "tag");
    assert_eq!(s.state, StepState::Held);
    assert_eq!(s.attempts, 2);
    assert_eq!(
        s.claim.as_ref().unwrap().attempt,
        1,
        "the earlier claim is back on record"
    );
    assert_eq!(h.release, Release::OtherContent);
    // Why the later attempt sent nothing is kept by the journal and shown.
    assert!(text(h).contains("After the owner's allow on sheet 2 a later attempt (attempt 2) was claimed and sent nothing. Before the send the destination did not show the state this write was conditioned on, so nothing was sent. The earlier attempt (1) is shown again; its request may still arrive. The journal holds no release now."));
    assert!(!text(h).contains("does not keep why"));
}

/// Checks: a step waiting for a provider's wait, and a returned crate upload.
#[test]
fn a_provider_wait_and_a_returned_upload() {
    let wait = view(&fixture::provider_wait("r"));
    let s = step(&wait, "upload");
    assert_eq!(s.state, StepState::NotApplied);
    assert_eq!(s.wait_until.as_deref(), Some(utc(T0 + 33_000).as_str()));
    assert_eq!(
        s.reason.as_deref(),
        Some("The provider refused the request before taking it.")
    );
    let next = s.next.as_ref().unwrap();
    assert_eq!(next.who, Who::Round);
    assert_eq!(
        next.words,
        format!(
            "The provider asked for no attempt before {}; no attempt is made before then, and a later attempt still needs its checks and a current answer.",
            utc(T0 + 33_000)
        )
    );

    let returned = view(&fixture::returned_upload("r"));
    let s = step(&returned, "upload");
    assert_eq!(s.state, StepState::Returned);
    assert!(s.held.is_none());
    // The kind's own sentence for a late arrival.
    let late = "A late arrival publishes the sealed version if the registry does not hold it yet, and is refused if it does; it never replaces a published version.";
    assert_eq!(s.may_still_arrive.as_deref(), Some(late));
    assert!(s.words.ends_with(late));
}

/// Checks: a retired round names each write that may still arrive with what a late arrival
/// does, also after its retry was applied, and says that its destinations are released.
#[test]
fn a_retired_round_names_what_may_still_arrive() {
    let v = view(&fixture::retired_round("r"));
    assert_eq!(v.state, RoundState::Retired);
    assert!(v.destinations_released);
    assert!(v.status.contains("its destinations are released"));
    assert!(v.status.contains("The version stays reserved"));
    assert_eq!(step(&v, "tag").state, StepState::Applied);
    assert_eq!(step(&v, "upload").state, StepState::Applied);
    assert_eq!(
        v.may_still_arrive,
        BTreeMap::from([
            (
                "tag".to_owned(),
                "A late arrival creates the tag at the checked commit if no tag of that name exists at that moment.".to_owned()
            ),
            (
                "upload".to_owned(),
                "A late arrival publishes the sealed version if the registry does not hold it yet, and is refused if it does; it never replaces a published version.".to_owned()
            ),
        ])
    );
    assert_eq!(v.summary.next, []);
}

/// Checks: a hosted attempt that failed, with its job, and its successor after a correction;
/// a result kept across the correction cites the revision of its original attempt.
#[test]
fn a_failed_hosted_attempt_and_its_successor() {
    let failed = view(&fixture::hosted_failed("r"));
    let a = &failed.hosted[0];
    assert_eq!(a.state, StepState::Failed);
    assert_eq!(a.job.shown.as_deref(), Some("run-4711/attempt-1"));
    assert_eq!(
        a.words,
        "Hosted publication, attempt 1: failed; job run-4711/attempt-1."
    );
    assert_eq!(failed.deviations.len(), 1);
    assert_eq!(
        failed.deviations[0].words,
        "publish failed: it ran and did not succeed."
    );
    assert_eq!(
        step(&failed, "publish").next.as_ref().unwrap().who,
        Who::Operator
    );
    let old = failed.head.clone();

    let corrected = view(&fixture::hosted_corrected("r"));
    let c = corrected.correction.as_ref().unwrap();
    assert_eq!(c.replaces, old);
    assert!(c.words.starts_with("Corrected: this revision"));
    assert_eq!(corrected.hosted[0].state, StepState::Applied);
    assert_eq!(corrected.hosted[0].attempt, 1);
    let job = corrected.hosted[0].job.shown.as_deref().unwrap();
    assert!(job.starts_with("sha256:") && job.len() == 71, "{job}");
    // The failed attempt the correction replaced stays in the capture and is shown.
    let replaced: Vec<(&str, StepState)> = c
        .replaced
        .iter()
        .map(|x| (x.step.as_str(), x.state))
        .collect();
    assert_eq!(
        replaced,
        [("scan", StepState::Read), ("publish", StepState::Failed)]
    );
    assert_eq!(corrected.deviations.len(), 1);
    assert!(
        corrected.deviations[0]
            .words
            .starts_with("publish, attempt 1 in revision "),
        "{}",
        corrected.deviations[0].words
    );
    assert!(
        corrected.deviations[0]
            .words
            .ends_with(": failed, replaced by a correction.")
    );
    for kept in ["push", "tag"] {
        assert_eq!(
            step(&corrected, kept).carried_from.as_deref(),
            Some(old.as_str())
        );
    }
    assert_eq!(step(&corrected, "publish").carried_from, None);
    assert_eq!(step(&corrected, "scan").state, StepState::NotStarted);
}

#[test]
fn a_held_hosted_rehearsal_does_not_show_publication_guidance() {
    let mut r = fixture::hosted_failed("r");
    r.membership.steps.get_mut("publish").unwrap().operation = Some(Operation::HostedRehearsal);
    let state = r.steps.get_mut("publish").unwrap();
    let observed = state.observed.as_mut().unwrap();
    observed.outcome = Outcome::Uncertain;
    state.handed_over.insert(
        observed.fence,
        HandOver {
            attempt: 1,
            at_ms: T0,
            acknowledged_at_ms: Some(T0 + 1),
            identifier: Some(observed.correlation.clone()),
            refused: false,
        },
    );
    let v = view(&r);
    assert!(v.hosted.is_empty());
    let s = step(&v, "publish");
    assert_eq!(s.words, "Held: this write may or may not have arrived.");
    assert!(s.handed_over[0].words.ends_with("as run-4711/attempt-1."));
}

/// Checks: failed, refused, missing, not run and held are five different states, labels and
/// sentences; a step held back by one of them says by what.
#[test]
fn five_outcomes_stay_distinct() {
    let v = view(&fixture::distinct("r"));
    let ids = ["failed", "refused", "missing", "not-run", "held"];
    let states: BTreeSet<StepState> = ids.iter().map(|i| step(&v, i).state).collect();
    let labels: BTreeSet<&str> = ids.iter().map(|i| step(&v, i).label).collect();
    let words: BTreeSet<&str> = ids.iter().map(|i| step(&v, i).words.as_str()).collect();
    assert_eq!((states.len(), labels.len(), words.len()), (5, 5, 5));
    assert_eq!(step(&v, "not-run").state, StepState::NotRun);
    assert_eq!(step(&v, "held").state, StepState::Held);
    let after = step(&v, "after");
    assert_eq!(after.state, StepState::Waiting);
    assert_eq!(after.waiting_for[0].step, "not-run");
    assert_eq!(after.waiting_for[0].state, StepState::NotRun);
    assert!(
        v.summary
            .held
            .contains(&"Held back by not-run (not run): after.".to_owned())
    );
    for id in ["failed", "refused", "missing", "not-run"] {
        let s = step(&v, id);
        assert_eq!(
            s.reason.as_deref(),
            Some("Something this step needs was not available."),
            "{id}"
        );
        assert!(s.message_kept, "{id}");
    }
    let json = serde_json::to_string(&v).unwrap();
    assert!(!json.contains("reason the record gives"));
    assert!(json.contains(MESSAGE_KEPT));
}

/// Checks: a verified round says when its readings were taken.
#[test]
fn a_verified_round_says_when_it_was_read() {
    let v = view(&fixture::verified_round("r"));
    assert_eq!(v.state, RoundState::Verified);
    assert!(v.status.contains(&utc(T0 + 7_000)));
    assert_eq!(v.summary.next, []);
    assert_eq!(v.counts.get(&StepState::Applied), Some(&4));
}

/// Checks: a round the history does not hold is said to be missing, not shown as empty.
#[test]
fn a_missing_round_is_not_an_empty_round() {
    let v = missing("launch-lab");
    assert_eq!(v.state, RoundState::Missing);
    assert!(
        v.status
            .starts_with("Round launch-lab is not in the attached history.")
    );
    assert!(v.counts.is_empty() && v.steps.is_empty());
    assert!(v.checks.is_none());
}

#[test]
fn times_and_sentences_read_plainly() {
    assert_eq!(utc(T0), "2026-11-30 22:13:20 UTC");
    assert_eq!(utc(T0 + 5), "2026-11-30 22:13:20.005 UTC");
    assert_eq!(
        sentence("a second send starts another run"),
        "A second send starts another run."
    );
    assert_eq!(StepState::Correspondence.label(), "Found in place");
    assert_eq!(StepState::Read.label(), "Done");
    assert_eq!(ATTEMPTS, 3);
    assert!(view(&fixture::held("r", 0)).checks.is_none());
}

/// Checks: every route the dashboard registers is a read.
#[test]
fn every_route_is_a_read() {
    let routes: &[crate::Route] = crate::ROUTES;
    assert_eq!(routes.len(), 7);
    assert!(routes.iter().all(|r| r.method == "GET"));
    assert!(
        routes.iter().all(|r| r.path == "/"
            || r.path.starts_with("/assets/")
            || r.path.starts_with("/api/"))
    );
}

/// Checks: a frozen plan's cells are shown as frozen, with no live state.
#[test]
fn frozen_cells_say_that_they_show_no_live_state() {
    let cells: Vec<critx_protocol::Cell> = ["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]
        .into_iter()
        .map(|t| critx_protocol::Cell {
            id: format!("suite-{t}"),
            suite: "suite".into(),
            target: t.into(),
            features: vec![],
            units: vec!["unit".into()],
        })
        .collect();
    let f = crate::Frozen::of(Some(&cells)).unwrap();
    assert_eq!(f.cells.len(), 2);
    assert!(f.words.starts_with(
        "2 checks were frozen (1 on aarch64-apple-darwin, 1 on x86_64-unknown-linux-gnu)."
    ));
    assert!(f.words.contains("it has no live state"));
    assert!(crate::Frozen::of(None).is_none());
}

/// Checks: the view shows no text a provider supplied, in its data as on the page: the journal
/// refuses a correlation that is a URL with user information (the host keeps its digest), and a
/// provider's message is only referenced as private evidence.
#[test]
fn no_provider_text_is_shown() {
    // Built at run time, so that the source holds no credential-shaped text.
    let password = ["pass", "word-0451"].concat();
    let url = [
        "https",
        "://builder:",
        &password,
        "@ci.example.invalid/runs/4711",
    ]
    .concat();
    let marker = ["private", "-marker-7f3a"].concat();
    let detail = format!("upload failed for {marker}");
    let round = fixture::hosted_failed_with("r", &url, &detail);
    // The journal refuses the URL itself as an identifier.
    let mut raw = round.steps["publish"].observed.clone().unwrap();
    raw.correlation = url.clone();
    assert!(
        raw.check(round.steps["publish"].claim.as_ref().unwrap())
            .is_err()
    );
    let v = view(&round);
    let json = serde_json::to_string(&v).unwrap();
    for leak in [
        password.as_str(),
        "builder",
        "ci.example.invalid",
        marker.as_str(),
    ] {
        assert!(!json.contains(leak), "{leak} in {json}");
    }
    let a = &v.hosted[0];
    assert_eq!(
        a.job.shown.as_deref(),
        Some(Digest::from_bytes(url.as_bytes()).as_str())
    );
    let s = step(&v, "publish");
    assert_eq!(
        s.reason.as_deref(),
        Some("Preparing what this step sends or reads failed on this machine.")
    );
    assert!(s.message_kept);
    assert!(v.summary.held.iter().any(|h| h.ends_with(MESSAGE_KEPT)));
    // The bounded form: a digest or a token of letters, digits and `._-/`.
    for (text, shown) in [
        ("run-4711/attempt-1", true),
        (
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            true,
        ),
        ("/etc/passwd", false),
        ("user@example", false),
        ("a b", false),
        ("", false),
    ] {
        assert_eq!(identifier(text).shown.is_some(), shown, "{text}");
    }
    // A host reason is shown in the view's own words; the host's text itself is not echoed.
    let held = view(&fixture::held("r", 0));
    assert_eq!(
        step(&held, "tag").reason.as_deref(),
        Some("The host has not confirmed the full result of this request.")
    );
}

/// Checks: a retired round offers nothing for a held write: it stays unsettled, with what a
/// late arrival does, and no step or batch offers a next action.
#[test]
fn a_closed_round_offers_nothing() {
    let v = view(&fixture::retired_held("r"));
    let h = held_of(&v, "tag");
    assert_eq!(h.release, Release::Closed);
    assert!(!text(h).contains("allow"), "{}", text(h));
    assert!(text(h).contains("The round is closed: this write stays unsettled and nothing more is attempted. A late arrival creates the tag at the checked commit if no tag of that name exists at that moment."));
    assert!(v.steps.iter().all(|s| s.next.is_none()));
    assert!(v.batches.iter().all(|b| !b.pending));
    assert_eq!(v.summary.next, []);
}

/// Checks: a used-up attempt budget comes before a recorded release: no further attempt is
/// possible, whatever the journal holds as released.
#[test]
fn a_used_budget_comes_before_a_release() {
    let r = fixture::budget_used("r");
    assert!(r.held["tag"].budget_used);
    assert_eq!(
        r.steps["tag"].released, None,
        "the journal releases nothing after the last attempt"
    );
    let v = view(&r);
    let h = held_of(&v, "tag");
    assert_eq!(h.release, Release::AttemptsUsed);
    assert!(
        text(h).contains("All 3 attempts are used: no further attempt is possible in this round.")
    );
    assert!(text(h).contains("it releases nothing, because no attempt is left in this round"));
    assert!(!text(h).contains("can be sent once more"));
    assert_eq!(step(&v, "tag").next.as_ref().unwrap().who, Who::Operator);
}

/// Checks: checks read after the round's journal are a separate capture with their own
/// identity; a check that settled between the two reads is not counted with the steps.
#[test]
fn checks_are_a_separate_capture() {
    let mut v = view(&fixture::held("r", 0));
    let before = serde_json::to_string(&v.summary).unwrap();
    attach_checks(
        &mut v,
        &[
            CheckResult {
                target: "x86_64-unknown-linux-gnu".into(),
                outcome: CheckOutcome::Completed,
            },
            CheckResult {
                target: "aarch64-apple-darwin".into(),
                outcome: CheckOutcome::NotRun,
            },
        ],
        41,
        T0 + 60_000,
    );
    let c = v.checks.as_ref().unwrap();
    assert_eq!(
        (c.sequence, c.captured_at.as_str()),
        (41, utc(T0 + 60_000).as_str())
    );
    assert!(c.as_of.starts_with(&format!(
        "Checks as of {}, execution ledger sequence 41",
        utc(T0 + 60_000)
    )));
    assert_ne!(c.sequence, v.sequence);
    assert_eq!(serde_json::to_string(&v.summary).unwrap(), before);
    assert!(!before.contains("frozen checks") && !before.contains("aarch64"));
}

/// Checks: a correction's replaced attempts are shown with their reasons and times; a read
/// that ended missing says the operator can resume it in the same revision.
#[test]
fn what_a_correction_replaced_is_shown() {
    let v = view(&fixture::corrected_after_missing("r"));
    let c = v.correction.as_ref().unwrap();
    let words: Vec<&str> = c.replaced.iter().map(|x| x.words.as_str()).collect();
    assert!(
        words
            .iter()
            .any(|w| w.starts_with("publish, attempt 1 in revision ")
                && w.contains(&format!(
                    ": missing at {}, replaced by a correction.",
                    utc(T0 + 1_250)
                ))
                && w.ends_with("Something this step needs was not available."))
    );
    assert!(words.iter().any(|w| w.starts_with("upload, attempt 1")
        && w.ends_with("Before the send the bound owner was found not to own this package or coordinate, so nothing was sent.")));
    assert!(words.iter().any(|w| w.starts_with("tag, attempt 1")
        && w.ends_with("The checks at the hand-over no longer passed, so nothing was sent.")));
    assert!(
        c.words
            .ends_with("What the corrections replaced is kept below.")
    );
}

/// Checks: why a released attempt sent nothing is shown from the journal.
#[test]
fn why_a_retry_sent_nothing_is_shown() {
    let v = view(&fixture::sent_nothing_expired("r"));
    let h = held_of(&v, "tag");
    assert!(text(h).contains("a later attempt (attempt 2) was claimed and sent nothing. The lease ended, or the owner's answer stopped covering this step, before the send; nothing was sent."), "{}", text(h));
}

/// Checks: an acknowledged request is shown on the held row and the step, and a held row whose
/// latest reading failed says so from the journal's flag.
#[test]
fn an_acknowledged_request_and_a_failed_latest_reading() {
    let v = view(&fixture::acknowledged("r"));
    let s = step(&v, "tag");
    let h = held_of(&v, "tag");
    assert!(h.latest_read_failed);
    assert_eq!(h.release, Release::NotReadable);
    assert_eq!(h.acknowledged_at.as_deref(), Some(utc(T0 + 1_020).as_str()));
    assert!(h.words[1].starts_with(&format!(
        "The destination could not be read at {} (last read at {}: other content",
        utc(T0 + 1_200),
        utc(T0 + 1_100)
    )));
    assert_eq!(s.handed_over.len(), 1);
    assert_eq!(
        s.handed_over[0].words,
        format!(
            "Attempt 1 was handed over at {}; the destination acknowledged the request at {} as tag-request-7.",
            utc(T0 + 1_010),
            utc(T0 + 1_020)
        )
    );
}

#[test]
fn a_refused_hand_over_says_it_did_not_arrive() {
    let h = handed_over(
        &HandOver {
            attempt: 2,
            at_ms: T0,
            acknowledged_at_ms: None,
            identifier: None,
            refused: true,
        },
        None,
    );
    assert!(h.refused);
    assert_eq!(
        h.words,
        format!(
            "Attempt 2 was handed over at {}; the destination refused it before admission, so it did not arrive.",
            utc(T0)
        )
    );
}
