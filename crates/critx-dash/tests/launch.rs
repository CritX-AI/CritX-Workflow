//! The six-repository launch's shape through the reader: 31 units, 80 frozen checks, the 26 on
//! Apple arm64 not run, and publication held back.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: the view is asserted field by field; a missing field fails the test"
)]
#[path = "../src/release/journal.rs"]
mod journal;
#[path = "../src/release/launch.rs"]
mod launch;
use critx_dash::release::{Next, StepState, Who, attach_checks, view};

/// Checks: the six-repository launch's shape with the Apple arm64 checks not run and
/// publication held back says what is done, what is held and why (the operator's declared
/// statement), what happens next and who.
#[test]
fn the_launch_shape_with_one_platform_unavailable() {
    let (r, cells) = launch::launch("launch-lab");
    assert_eq!(cells.len(), 80);
    let mut v = view(&r);
    attach_checks(&mut v, &launch::results(&cells), 41, 1_796_080_000_000);
    let checks = v.checks.as_ref().unwrap();
    assert_eq!(checks.total, 80);
    assert_eq!(checks.sequence, 41);
    assert_eq!(
        checks.words,
        [
            "54 of 80 frozen checks completed.",
            "aarch64-apple-darwin: 0 of 26 completed, 26 not run.",
            "x86_64-pc-windows-msvc: 26 of 26 completed.",
            "x86_64-unknown-linux-gnu: 28 of 28 completed.",
        ]
    );
    // The round's summary counts steps only; the checks keep their own capture.
    assert_eq!(v.summary.done, ["14 of 21 steps are done."]);
    assert_eq!(v.summary.done_steps.len(), 14);
    assert_eq!(
        v.summary.held,
        [
            // The operator's declared statement is shown again, from the round's bindings.
            "checks-macos not run: it did not start. Something this step needs was not available. The operator's statement: The Apple arm64 runner is not available; its checks run when it is back.",
            "Held back by checks-macos (not run): push-critx-guidelines, push-critx-cert, push-critx-foundation, push-critx-integrations, push-critx-workflow, push-regen.",
        ]
    );
    assert_eq!(
        v.summary.next,
        [Next {
            who: Who::Operator,
            words: "checks-macos: Nothing more is attempted for this step until the round runs again, and a new attempt then still needs its checks and a current answer. If no worker is running, the operator resumes the round (train resume launch-lab) once the cause is resolved. 1 of 3 attempts are used.".into(),
        }]
    );
    assert_eq!(
        v.batches[0].words,
        "The owner's allow is recorded on sheet 1. Its rows wait for checks-macos (not run), push-critx-guidelines (waiting)."
    );
    assert_eq!(v.counts.get(&StepState::Waiting), Some(&6));
    assert_eq!(
        v.counts.get(&StepState::Held),
        None,
        "nothing was sent, so nothing is held"
    );
    let step = v.steps.iter().find(|s| s.id == "checks-linux").unwrap();
    assert_eq!(
        (step.label, step.words.as_str()),
        ("Done", "Done: its result was read.")
    );
}
