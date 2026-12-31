use critx_dash::{
    Attempt, AttemptState, Cell, Current, ExecutionState, ObservationState, Observe, Page,
    ReadError, ReconciliationState, Round, RunId, StageView, Viewer,
};
use std::sync::atomic::{AtomicU8, Ordering};
fn round(id: &str, revision: u8) -> Round {
    Round {
        id: id.into(),
        sequence: revision.into(),
        plan: "shared-plan".into(),
        cells: ["linux", "mac"]
            .into_iter()
            .map(|id_cell| Cell {
                id: id_cell.into(),
                suite: "foundation".into(),
                target: id_cell.into(),
                features: vec![],
                attempts: if id_cell == "linux" {
                    (1..=revision)
                        .map(|n| Attempt {
                            id: format!("{id}-attempt-{n}"),
                            state: AttemptState::Running,
                            cancellation_requested: false,
                            stages: vec![StageView {
                                activity: "test".into(),
                                check: "test".into(),
                                state: ExecutionState::Running,
                                fence: n.into(),
                                lease_until: None,
                                stop_observed: false,
                                reconciliation: ReconciliationState::NotRequired,
                                result: None,
                                evidence: None,
                                reason: None,
                            }],
                        })
                        .collect()
                } else {
                    vec![]
                },
                collection: ObservationState::NotObserved,
                cleanup: ObservationState::NotObserved,
                reason: None,
            })
            .collect(),
        release: None,
    }
}
/// Verifies: AC-06-1, AC-06-2.
#[test]
fn captured_population_and_history_stay_scoped_across_refresh() {
    let n = AtomicU8::new(0);
    let v = Viewer::new(
        |_: Option<&RunId>| {
            let n = n.load(Ordering::Relaxed);
            if n == 0 {
                return Err(ReadError::Unavailable);
            }
            Ok(Current {
                head: None,
                records: vec![],
                rounds: Some(vec![round("r7", n), round("r8", n)]),
            })
        },
        1,
    );
    let snapshot = |run: Option<&str>| {
        serde_json::json!(
            v.snapshot(run.map(RunId::from).as_ref(), Page::default())
                .unwrap()
        )
    };
    assert_eq!(snapshot(Some("r7"))["status"], "unknown");
    n.store(1, Ordering::Relaxed);
    let p = snapshot(Some("r7"));
    assert_eq!(p["total"], 2);
    assert_eq!(p["counts"]["deferred"], 1);
    assert_eq!(p["counts"]["running"], 1);
    let cell = &p["rows"][0];
    for state in [
        &cell["state"],
        &cell["latest"]["state"],
        &cell["latest"]["stages"][0]["state"],
    ] {
        assert_eq!(state, "running");
    }
    let old = p["rows"][0]["history_snapshot"].as_str().unwrap();
    let w = snapshot(None);
    assert!(
        v.history(
            &w["snapshot"].as_str().unwrap().into(),
            &"linux".into(),
            Page::default()
        )
        .is_err()
    );
    let r8 = snapshot(Some("r8"));
    assert_eq!(
        v.history(
            &r8["rows"][0]["history_snapshot"].as_str().unwrap().into(),
            &"linux".into(),
            Page::default()
        )
        .unwrap()
        .rows[0]
            .id,
        "r8-attempt-1"
    );
    n.store(2, Ordering::Relaxed);
    let fresh = snapshot(Some("r7"));
    assert_eq!(fresh["sequence"], 2);
    assert_eq!(
        v.history(&old.into(), &"linux".into(), Page::default())
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        v.history(
            &fresh["rows"][0]["history_snapshot"]
                .as_str()
                .unwrap()
                .into(),
            &"linux".into(),
            Page::default()
        )
        .unwrap()
        .total,
        2
    );
    let old_page = v
        .snapshot(
            Some(&"r7".into()),
            Page {
                cursor: Some(p["next"].as_str().unwrap().into()),
            },
        )
        .unwrap();
    let old_page = serde_json::json!(old_page);
    assert_eq!(old_page["sequence"], 1);
    assert_eq!(old_page["rows"][0]["id"], "mac");
    n.store(0, Ordering::Relaxed);
    let stale = snapshot(Some("r7"));
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["sequence"], 2);
    let stale_page = v
        .snapshot(
            Some(&"r7".into()),
            Page {
                cursor: Some(stale["next"].as_str().unwrap().into()),
            },
        )
        .unwrap();
    assert!(matches!(stale_page.status, critx_dash::Status::Stale));
    let restarted = v
        .snapshot(
            Some(&"r7".into()),
            Page {
                cursor: Some(format!("{}:999", stale["snapshot"].as_str().unwrap())),
            },
        )
        .unwrap();
    assert_eq!(serde_json::json!(restarted.rows)[0]["id"], "linux");
    let at = fresh["rows"][0]["history_snapshot"]
        .as_str()
        .unwrap()
        .into();
    let attempts = v.history(&at, &"linux".into(), Page::default()).unwrap();
    assert_eq!(
        v.history(
            &at,
            &"linux".into(),
            Page {
                cursor: attempts.next
            }
        )
        .unwrap()
        .rows[0]
            .id,
        "r7-attempt-2"
    );
}
/// Verifies: AC-06-1.
#[test]
fn unknown_is_not_an_empty_round_list() {
    for (rounds, message) in [(None, "unknown"), (Some(vec![]), "No active rounds")] {
        let v = Viewer::new(
            |_: Option<&RunId>| {
                Ok(Current {
                    head: None,
                    records: vec![],
                    rounds: rounds.clone(),
                })
            },
            1,
        );
        assert_eq!(
            serde_json::json!(v.snapshot(None, Page::default()).unwrap().round_listing),
            message
        );
    }
}
/// Verifies: AC-06-1 (current records without a durable runtime).
/// Verifies: AC-06-3.
#[tokio::test]
async fn loopback_listener_has_no_control_routes() {
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let raw = critx_protocol::BUILTIN_PROFILES[0].1;
    let pin = critx_wire::sha256_hex(raw);
    let objects = std::env::temp_dir().join(format!("dash-record-{}", std::process::id()));
    std::fs::create_dir(&objects).unwrap();
    std::fs::create_dir(objects.join("lifecycle")).unwrap();
    std::fs::write(objects.join(format!("lifecycle/{pin}.json")), raw).unwrap();
    let listed = critx_wire::RecordRef {
        key: critx_wire::Key::parse("quick.json").unwrap(),
        format: critx_protocol::Profile::FORMAT.into(),
        sha256: pin.clone(),
        byte_len: raw.len() as u64,
    };
    let records =
        critx_dash::records(&objects, std::slice::from_ref(&listed), &Default::default()).unwrap();
    std::fs::write(objects.join(format!("lifecycle/{pin}.json")), b"changed").unwrap();
    assert!(critx_dash::records(&objects, &[listed], &Default::default()).is_err());
    std::fs::remove_dir_all(objects).unwrap();
    let v = Viewer::new(
        move |_: Option<&RunId>| {
            Ok(Current {
                head: None,
                records: records.clone(),
                rounds: Some(vec![]),
            })
        },
        1,
    );
    let snapshot = v.snapshot(None, Page::default()).unwrap().snapshot.unwrap();
    let record_url = format!("/api/records/{}/{pin}", snapshot.0);
    let srv = critx_dash::Dashboard::bind(Arc::new(v)).await.unwrap();
    let url = srv.url();
    let addr = url.trim_start_matches("http://").trim_end_matches('/');
    let server = tokio::spawn(srv.serve());
    for (method, path, host, extra, status) in [
        ("POST", "/__regen/dash/v1/engine/action", addr, "", 404),
        ("POST", "/__regen/dash/v1/engine/reconcile", addr, "", 404),
        ("POST", "/__regen/dash/v1/requests/reconcile", addr, "", 404),
        ("GET", "/api/current", "other.invalid", "", 403),
        (
            "GET",
            "/api/current",
            addr,
            "Origin: https://other.invalid\r\n",
            403,
        ),
        (
            "GET",
            "/api/current",
            addr,
            "Sec-Fetch-Site: cross-site\r\n",
            403,
        ),
        ("GET", "/api/records/unknown/not-listed", addr, "", 410),
        ("GET", record_url.as_str(), addr, "", 200),
        ("GET", "/api/current", addr, "", 200),
    ] {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!(
                    "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut res = String::new();
        stream.read_to_string(&mut res).await.unwrap();
        assert!(res.starts_with(&format!("HTTP/1.1 {status}")), "{res}");
    }
    server.abort();
    let _ = server.await;
}

#[test]
fn capture_does_not_lock_earlier_publications() {
    use std::sync::{Barrier, mpsc};
    use std::time::Duration;
    let gate = Barrier::new(2);
    let entered = Barrier::new(2);
    let calls = AtomicU8::new(0);
    let v = Viewer::new(
        |_: Option<&RunId>| {
            if calls.fetch_add(1, Ordering::Relaxed) == 1 {
                entered.wait();
                gate.wait();
            }
            Ok(Current {
                head: None,
                records: vec![],
                rounds: Some(vec![round("r", 1)]),
            })
        },
        1,
    );
    let first = v.snapshot(Some(&"r".into()), Page::default()).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| v.snapshot(Some(&"r".into()), Page::default()));
        entered.wait();
        let (tx, rx) = mpsc::channel();
        let v = &v;
        scope.spawn(move || {
            let page = v
                .snapshot(Some(&"r".into()), Page { cursor: first.next })
                .unwrap();
            tx.send(page.total).unwrap();
        });
        let count = rx.recv_timeout(Duration::from_secs(2));
        gate.wait();
        assert_eq!(count.unwrap(), 2);
    });
}
#[test]
fn publication_bounds_evict_old_records_without_resolving_unlisted_keys() {
    let n = AtomicU8::new(0);
    let v = Viewer::new(
        |_: Option<&RunId>| {
            let n = n.fetch_add(1, Ordering::Relaxed);
            let id = critx_wire::sha256_hex(&[n]);
            Ok(Current {
                head: Some(id.clone()),
                rounds: None,
                records: vec![critx_dash::RecordView {
                    id: "r".into(),
                    format: "critx.plan/1".into(),
                    revision: "1".into(),
                    bytes: 1,
                    sha256: id,
                    frozen: None,
                }],
            })
        },
        1,
    );
    let page = v.snapshot(None, Page::default()).unwrap();
    let at = page.snapshot.unwrap();
    let key = critx_dash::RecordKey(page.head.unwrap().to_string());
    assert_eq!(v.record(&at, &key).unwrap().id, "r");
    assert!(matches!(
        v.record(&at, &"other".into()),
        Err(ReadError::NotListed)
    ));
    for _ in 0..16 {
        v.snapshot(None, Page::default()).unwrap();
    }
    assert!(matches!(v.record(&at, &key), Err(ReadError::Expired)));
    let v = Viewer::new(
        |_: Option<&RunId>| {
            let mut r = round("r", 1);
            r.plan = "a".repeat(8 * 1024 * 1024);
            Ok(Current {
                rounds: Some(vec![r]),
                head: None,
                records: vec![],
            })
        },
        1,
    );
    assert_eq!(
        v.snapshot(None, Page::default()).unwrap().reason.as_deref(),
        Some(ReadError::Limit.message())
    );
}
