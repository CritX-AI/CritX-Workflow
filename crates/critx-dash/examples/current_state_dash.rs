//! Supply an object root and a JSON list of selected RecordRef values.
//! The optional --example-round flag adds a labelled illustration for browser exercises.
use critx_dash::{
    Attempt, AttemptState, Cell, Current, Dashboard, ExecutionState, ObservationState, ReadError,
    ReconciliationState, Round, RunId, StageView, Viewer,
};
use critx_wire::{Limits, RecordRef};
use std::{
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(
        args.next()
            .ok_or_else(|| io::Error::other("object root required"))?,
    );
    let refs = PathBuf::from(
        args.next()
            .ok_or_else(|| io::Error::other("record list required"))?,
    );
    let mut demo = false;
    let mut head = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--example-round") => demo = true,
            Some("--head") => {
                let value = args
                    .next()
                    .ok_or_else(|| io::Error::other("observed model-head SHA-256 required"))?;
                head = Some(
                    critx_wire::Sha256Hex::parse(value.to_str().unwrap_or_default())
                        .map_err(io::Error::other)?,
                );
            }
            _ => return Err(io::Error::other("use --head SHA256 or --example-round")),
        }
    }

    let view = Viewer::new(
        move |_: Option<&RunId>| {
            let mut b = Vec::new();
            std::fs::File::open(&refs)
                .and_then(|f| f.take(1024 * 1024 + 1).read_to_end(&mut b))
                .map_err(|_| ReadError::Unavailable)?;
            if b.len() > 1024 * 1024 {
                return Err(ReadError::Limit);
            }
            let list: Vec<RecordRef> = serde_json::from_value(
                critx_wire::parse_bounded_json(&b, Limits::default().json)
                    .map_err(|_| ReadError::Unavailable)?,
            )
            .map_err(|_| ReadError::Unavailable)?;
            let records = critx_dash::records(&root, &list, &Limits::default())?;
            let rounds = if demo {
                vec![Round {
                    id: "example-round".into(),
                    plan: critx_wire::sha256_digest(b"illustrative plan").to_string(),
                    sequence: 7,
                    cells: (0..35)
                        .map(|n| {
                            let (label, target) = if n % 2 == 0 {
                                ("linux", "x86_64-unknown-linux-gnu")
                            } else {
                                ("mac", "aarch64-apple-darwin")
                            };
                            let (state, stage) = match n % 7 {
                                0 => (AttemptState::Running, ExecutionState::Running),
                                1 => (AttemptState::Deferred, ExecutionState::Reserved),
                                2 => (AttemptState::Failed, ExecutionState::Failed),
                                3 => (AttemptState::Uncertain, ExecutionState::Unknown),
                                4 => (AttemptState::Cancelled, ExecutionState::Cancelled),
                                5 => (AttemptState::Skipped, ExecutionState::Skipped),
                                _ => (AttemptState::Succeeded, ExecutionState::Succeeded),
                            };
                            Cell {
                                id: if n < 2 {
                                    label.to_owned()
                                } else {
                                    format!("{label}-{n:02}")
                                },
                                suite: "foundation".into(),
                                target: target.into(),
                                features: vec![],
                                attempts: if state != AttemptState::Deferred {
                                    vec![Attempt {
                                        id: "attempt-1".into(),
                                        state,
                                        cancellation_requested: false,
                                        stages: vec![StageView {
                                            activity: "build".into(),
                                            check: "test".into(),
                                            state: stage,
                                            fence: 1,
                                            lease_until: None,
                                            stop_observed: false,
                                            reconciliation: ReconciliationState::NotRequired,
                                            result: None,
                                            evidence: None,
                                            reason: None,
                                        }],
                                    }]
                                } else {
                                    vec![]
                                },
                                collection: ObservationState::NotObserved,
                                cleanup: ObservationState::NotObserved,
                                reason: (state == AttemptState::Deferred)
                                    .then(|| "Native host unavailable".into()),
                            }
                        })
                        .collect(),
                    release: None,
                }]
            } else {
                vec![]
            };
            Ok(Current {
                head: head.clone(),
                records,
                rounds: demo.then_some(rounds),
            })
        },
        64,
    );
    let srv = Dashboard::bind(Arc::new(view)).await?;
    println!("{}", srv.url());
    srv.serve().await
}
