//! The six-repository launch's shape as a synthetic round. Test-only.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: the retained description fixture is read field by field; a missing field fails the test"
)]
use super::journal::{
    MAC_UNAVAILABLE, Replay, Step, T0, answer, claim, identity, membership, observed, prepared,
};
use critx_state::release::{Category, Outcome, Reason, RoundCapture};
use critx_wire::Digest;
use std::collections::BTreeMap;

type Owned = (String, String, Vec<String>, Option<String>);

const PLATFORMS: [&str; 3] = ["checks-linux", "checks-windows", "checks-macos"];

fn suite() -> serde_json::Value {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/crates/critx-workflow/tests/fixtures/release-description/suite.json"
    )))
    .unwrap()
}

fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

/// The description's steps with the needs its inputs derive, each write held back by the
/// checks of all three platforms, and one step per platform that runs its checks.
fn launch_steps(d: &serde_json::Value) -> Vec<Owned> {
    let mut producers = BTreeMap::new();
    for s in d["steps"].as_array().unwrap() {
        for o in strings(&s["outputs"]) {
            producers.insert(o, s["id"].as_str().unwrap().to_owned());
        }
    }
    let mut owned = vec![];
    for s in d["steps"].as_array().unwrap() {
        let mut needs = strings(&s["needs"]);
        needs.extend(
            strings(&s["inputs"])
                .iter()
                .filter_map(|i| producers.get(i).cloned()),
        );
        let coordinate = s
            .get("destination")
            .and_then(|t| d["destinations"][t.as_str().unwrap()]["coordinate"].as_str())
            .map(str::to_owned);
        if coordinate.is_some() {
            needs.extend(PLATFORMS.iter().map(|p| (*p).to_owned()));
        }
        owned.push((
            s["id"].as_str().unwrap().to_owned(),
            s["kind"].as_str().unwrap().to_owned(),
            needs,
            coordinate,
        ));
    }
    for p in PLATFORMS {
        owned.push((p.to_owned(), "build".to_owned(), vec![], None));
    }
    owned
}

/// The 80 frozen checks; those on Apple arm64 have no admitted attempt.
fn launch_cells(d: &serde_json::Value) -> Vec<critx_dash::Cell> {
    d["checks"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, c)| {
            let target = c["target"].as_str().unwrap().to_owned();
            let ran = target != "aarch64-apple-darwin";
            critx_dash::Cell {
                id: id.clone(),
                suite: c["suite"].as_str().unwrap().into(),
                features: strings(&c["features"]),
                attempts: if ran {
                    vec![critx_dash::Attempt {
                        id: "attempt-1".into(),
                        state: critx_dash::AttemptState::Succeeded,
                        cancellation_requested: false,
                        stages: vec![],
                    }]
                } else {
                    vec![]
                },
                collection: critx_dash::ObservationState::NotObserved,
                cleanup: critx_dash::ObservationState::NotObserved,
                reason: (!ran).then(|| "No admitted attempt in this capture".into()),
                target,
            }
        })
        .collect()
}

/// The six-repository launch's shape: the description's steps and 80 frozen checks, of which the
/// 26 on Apple arm64 have not run because that runner is not available; publication waits.
pub fn launch(round: &str) -> (RoundCapture, Vec<critx_dash::Cell>) {
    let d = suite();
    let owned = launch_steps(&d);
    let needs: Vec<Vec<&str>> = owned
        .iter()
        .map(|(_, _, n, _)| n.iter().map(String::as_str).collect())
        .collect();
    let steps: Vec<Step<'_>> = owned
        .iter()
        .zip(&needs)
        .map(|((id, kind, _, coordinate), needs)| Step {
            id,
            kind,
            needs,
            coordinate: coordinate.as_deref(),
        })
        .collect();
    let pushes = strings(&d["batches"]["source"]["steps"]);
    let pushes: Vec<&str> = pushes.iter().map(String::as_str).collect();
    let mut r = Replay::admit(membership(
        round,
        identity(),
        Digest::from_bytes(b"fixture history"),
        &steps,
        &[("source", &pushes)],
    ));
    r.add(prepared());
    r.with(|c| answer(c, &pushes, true, T0, None));
    let reads = owned.iter().filter(|(id, kind, ..)| {
        kind.starts_with("history.") || (kind == "build" && id != "checks-macos")
    });
    for (n, (step, ..)) in reads.enumerate() {
        let at = T0 + 100 + 10 * n as u64;
        r.with(|c| claim(c, step, at, None, step.as_bytes()));
        r.with(|c| observed(c, step, Outcome::Read, None));
    }
    r.with(|c| claim(c, "checks-macos", T0 + 1_000, None, b"checks-macos"));
    // The operator's declared statement says why, by name.
    r.with(|c| {
        observed(
            c,
            "checks-macos",
            Outcome::NotRun,
            Some(Reason {
                category: Category::Unavailable,
                statement: Some(MAC_UNAVAILABLE.into()),
                private: None,
            }),
        )
    });
    (r.0, launch_cells(&d))
}

/// What ran for each frozen check, as the reader takes it.
pub fn results(cells: &[critx_dash::Cell]) -> Vec<critx_dash::release::CheckResult> {
    use critx_dash::release::{CheckOutcome, CheckResult};
    cells
        .iter()
        .map(|c| CheckResult {
            target: c.target.clone(),
            outcome: if c.attempts.is_empty() {
                CheckOutcome::NotRun
            } else {
                CheckOutcome::Completed
            },
        })
        .collect()
}
