//! Serve illustrative release rounds for browser exercises: each is one capture of a synthetic
//! journal, replayed in memory. `--frozen-only` serves a frozen plan without any round observer.
//! `--captures DIR` also serves every `NAME.history.json` in DIR, a round's journal entries as a
//! test wrote them, replayed in memory, as the round `NAME`.
#[path = "../src/release/journal.rs"]
mod journal;
#[path = "../src/release/launch.rs"]
mod launch;
#[path = "../src/release/scenarios.rs"]
mod scenarios;
use critx_dash::{Cell, Current, Dashboard, Frozen, RecordView, Round, RunId, Viewer, release};
use critx_state::release::RoundCapture;
use std::sync::Arc;

fn round(r: &RoundCapture, cells: Option<Vec<Cell>>) -> Round {
    let mut v = release::view(r);
    if let Some(c) = &cells {
        // An illustrative separate capture of the execution ledger.
        release::attach_checks(&mut v, &launch::results(c), 41, 1_796_080_000_000);
    }
    Round {
        id: r.membership.round.clone(),
        plan: String::new(),
        sequence: r.sequence,
        release: Some(Box::new(v)),
        cells: cells.unwrap_or_default(),
    }
}

/// Every `NAME.history.json` in `dir`: a round's journal entries as a test wrote them, replayed in
/// memory and served as the round `NAME`.
fn captured(dir: &str) -> std::io::Result<Vec<Round>> {
    let mut rounds = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    files.sort();
    for path in files {
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".history.json"))
            .map(str::to_owned)
        else {
            continue;
        };
        let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
        let entries: Vec<critx_state::release::Entry> =
            serde_json::from_slice(&std::fs::read(&path)?).map_err(|e| invalid(e.to_string()))?;
        let mut entries = entries.into_iter();
        let first = entries
            .next()
            .ok_or_else(|| invalid("an empty history".into()))?;
        let mut r = RoundCapture::first(first).map_err(|e| invalid(e.to_string()))?;
        for entry in entries {
            let head = r.head.clone();
            r.append(r.sequence + 1, &head, entry)
                .map_err(|e| invalid(e.to_string()))?;
        }
        let mut captured = round(&r, None);
        captured.id = name;
        rounds.push(captured);
    }
    Ok(rounds)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let frozen_only = std::env::args().any(|a| a == "--frozen-only");
    let (launch, cells) = launch::launch("launch-lab");
    let frozen: Vec<critx_protocol::Cell> = cells
        .iter()
        .map(|c| critx_protocol::Cell {
            id: c.id.clone(),
            suite: c.suite.clone(),
            target: c.target.clone(),
            features: c.features.clone(),
            units: vec![c.suite.clone()],
        })
        .collect();
    let plan = b"illustrative frozen plan";
    let record = RecordView {
        id: "launch".into(),
        format: "critx.plan/1".into(),
        revision: "1".into(),
        bytes: plan.len() as u64,
        sha256: critx_wire::sha256_hex(plan),
        frozen: Frozen::of(Some(&frozen)),
    };
    let mut rounds = vec![round(&launch, Some(cells))];
    rounds.push(round(&scenarios::held("held-can-allow", 0), None));
    rounds.push(round(&scenarios::held("held-not-readable", 1), None));
    rounds.push(round(&scenarios::held("held-other-content", 2), None));
    rounds.push(round(&scenarios::held("held-readable-again", 3), None));
    rounds.push(round(&scenarios::released("released"), None));
    rounds.push(round(&scenarios::release_ended("release-ended"), None));
    rounds.push(round(&scenarios::sent_nothing("sent-nothing"), None));
    rounds.push(round(&scenarios::provider_wait("provider-wait"), None));
    rounds.push(round(&scenarios::returned_upload("returned-upload"), None));
    rounds.push(round(&scenarios::retired_round("retired"), None));
    rounds.push(round(&scenarios::hosted_failed("hosted-failed"), None));
    rounds.push(round(
        &scenarios::hosted_corrected("hosted-corrected"),
        None,
    ));
    rounds.push(round(&scenarios::verified_round("verified"), None));
    rounds.push(round(&scenarios::distinct("five-outcomes"), None));
    rounds.push(round(&scenarios::retired_held("retired-held"), None));
    rounds.push(round(&scenarios::budget_used("budget-used"), None));
    rounds.push(round(
        &scenarios::corrected_after_missing("corrected-after-missing"),
        None,
    ));
    rounds.push(round(
        &scenarios::sent_nothing_expired("sent-nothing-expired"),
        None,
    ));
    rounds.push(round(&scenarios::acknowledged("acknowledged"), None));
    rounds.push(round(
        &scenarios::hosted_failed_with(
            "private-job",
            &[
                "https",
                "://builder:",
                "pass",
                "word-0451",
                "@ci.example.invalid/runs/4711",
            ]
            .concat(),
            &format!("upload failed for {}", ["private", "-marker-7f3a"].concat()),
        ),
        None,
    ));
    if let Some(dir) = std::env::args().skip_while(|a| a != "--captures").nth(1) {
        rounds.extend(captured(&dir)?);
    }
    rounds.push(Round {
        id: "never-started".into(),
        plan: String::new(),
        sequence: 0,
        cells: vec![],
        release: Some(Box::new(release::missing("never-started"))),
    });
    let view = Viewer::new(
        move |_: Option<&RunId>| {
            Ok(Current {
                head: None,
                records: vec![record.clone()],
                rounds: (!frozen_only).then(|| rounds.clone()),
            })
        },
        64,
    );
    let srv = Dashboard::bind(Arc::new(view)).await?;
    println!("{}", srv.url());
    srv.serve().await
}
