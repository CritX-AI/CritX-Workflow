//! The reader's pages: a frozen-only matrix, unknown membership, a stale capture, a cursor whose
//! capture is no longer held, and a listener with no route that writes.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: pages of synthetic captures are asserted field by field; a missing field fails the test"
)]
use critx_dash::{
    AttemptState, Cell, Current, ObservationState, Observe, Page, ReadError, Round, RunId, Viewer,
    release,
};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn cell(id: &str) -> Cell {
    Cell {
        id: id.into(),
        suite: "suite".into(),
        target: "aarch64-apple-darwin".into(),
        features: vec![],
        attempts: vec![],
        collection: ObservationState::NotObserved,
        cleanup: ObservationState::NotObserved,
        reason: Some("No admitted attempt in this capture".into()),
    }
}
fn round(sequence: u64) -> Round {
    Round {
        id: "launch-lab".into(),
        plan: String::new(),
        sequence,
        cells: vec![cell("a"), cell("b"), cell("c")],
        release: Some(Box::new(release::missing("launch-lab"))),
    }
}

/// Checks: without an attachment the frozen cells of a plan are shown, with the statement that
/// the view has no live state, and the round listing is unknown rather than empty.
#[test]
fn a_frozen_only_matrix() {
    let bytes = include_bytes!("../../critx-state/tests/fixtures/lifecycle/plan.json");
    let reference = critx_wire::RecordRef {
        key: critx_wire::Key::parse(".critx/work/w/plan/plan.json").unwrap(),
        sha256: critx_wire::sha256_hex(bytes),
        byte_len: bytes.len() as u64,
        format: "critx.plan/1".into(),
    };
    let record =
        critx_dash::workspace_record(&reference, bytes, &critx_wire::Limits::default()).unwrap();
    let frozen = record.frozen.clone().unwrap();
    assert_eq!(frozen.cells.len(), 1);
    assert_eq!(frozen.cells[0].target, "linux");
    assert!(
        frozen
            .words
            .contains("This shows what was frozen, not what ran")
    );
    let v = Viewer::new(
        move |_: Option<&RunId>| {
            Ok(Current {
                head: None,
                records: vec![record.clone()],
                rounds: None,
            })
        },
        8,
    );
    let page = v.snapshot(None, Page::default()).unwrap();
    let json = serde_json::json!(page);
    assert_eq!(json["round_listing"], "unknown");
    let key = critx_dash::RecordKey(reference.sha256.to_string());
    let detail = v.record(page.snapshot.as_ref().unwrap(), &key).unwrap();
    assert_eq!(serde_json::json!(detail)["frozen"]["targets"]["linux"], 1);
}

/// Checks: unknown membership is never zero: a selected round the observer cannot list is
/// reported unknown with its reason, and a release round without attached checks has no counts.
#[test]
fn unknown_membership_is_not_zero() {
    let v = Viewer::new(|_: Option<&RunId>| Err(ReadError::Unavailable), 8);
    let page = v
        .snapshot(Some(&RunId("launch-lab".into())), Page::default())
        .unwrap();
    let json = serde_json::json!(page);
    assert_eq!(json["status"], "unknown");
    assert_eq!(json["reason"], "Observer unavailable");
    assert!(page.release.is_none() && page.sequence.is_none());

    let listed = Viewer::new(
        |_: Option<&RunId>| {
            Ok(Current {
                head: None,
                records: vec![],
                rounds: None,
            })
        },
        8,
    );
    // A listing that is not available cannot hold the selected round: unknown, not an empty round.
    let page = listed
        .snapshot(Some(&RunId("launch-lab".into())), Page::default())
        .unwrap();
    assert_eq!(serde_json::json!(page.status), "unknown");
    assert!(page.release.is_none() && page.counts.is_empty() && page.rows.is_empty());
}

/// Checks: on disconnection the last capture stays, marked stale with its sequence and time;
/// a cursor whose capture is no longer held gets a fresh capture from its first page, said so,
/// never pages of two captures joined.
#[test]
fn a_stale_capture_and_a_cursor_no_longer_held() {
    let n = AtomicU8::new(0);
    let capture = |_: Option<&RunId>| {
        let k = n.load(Ordering::Relaxed);
        if k == 1 {
            return Err(ReadError::Unavailable);
        }
        Ok(Current {
            head: None,
            records: vec![],
            rounds: Some(vec![round(u64::from(k) + 7)]),
        })
    };
    let v = Viewer::new(capture, 2);
    let id = RunId("launch-lab".into());
    let first = v.snapshot(Some(&id), Page::default()).unwrap();
    assert_eq!(first.sequence, Some(7));
    assert_eq!(first.rows.len(), 2);
    let cursor = first.next.clone().unwrap();

    n.store(1, Ordering::Relaxed);
    let stale = v.snapshot(Some(&id), Page::default()).unwrap();
    let json = serde_json::json!(stale);
    assert_eq!(json["status"], "stale");
    assert_eq!(stale.sequence, Some(7));
    assert_eq!(stale.captured_at, first.captured_at);
    assert_eq!(stale.snapshot, first.snapshot);

    // The cursor's capture is still held: its second page comes from the same capture.
    let second = v
        .snapshot(
            Some(&id),
            Page {
                cursor: Some(cursor.clone()),
            },
        )
        .unwrap();
    assert_eq!(second.snapshot, first.snapshot);
    assert!(second.notice.is_none());
    assert_eq!(second.rows.len(), 1);

    // A restarted reader no longer holds that capture.
    n.store(2, Ordering::Relaxed);
    let restarted = Viewer::new(capture, 2);
    let fresh = restarted
        .snapshot(
            Some(&id),
            Page {
                cursor: Some(cursor),
            },
        )
        .unwrap();
    assert_ne!(fresh.snapshot, first.snapshot);
    assert_eq!(fresh.sequence, Some(9));
    assert_eq!(fresh.rows.len(), 2, "from its first page");
    assert!(
        fresh
            .notice
            .as_deref()
            .unwrap()
            .starts_with("The capture this page belonged to is no longer held")
    );
    assert_eq!(fresh.counts.get(&AttemptState::Deferred), Some(&3));
}

/// Checks: after a failed refresh no held publication of the scope is answered as current,
/// also through a cursor of an older one; the round's view is sent with the first page only.
#[test]
fn an_older_cursor_is_not_current_after_a_failed_refresh() {
    let n = AtomicU8::new(0);
    let v = Viewer::new(
        |_: Option<&RunId>| {
            let k = n.load(Ordering::Relaxed);
            if k == 1 {
                return Err(ReadError::Unavailable);
            }
            Ok(Current {
                head: None,
                records: vec![],
                rounds: Some(vec![round(u64::from(k) + 7)]),
            })
        },
        2,
    );
    let id = RunId("launch-lab".into());
    let older = v.snapshot(Some(&id), Page::default()).unwrap();
    assert!(older.release.is_some());
    let cursor = older.next.clone().unwrap();
    let second = v
        .snapshot(
            Some(&id),
            Page {
                cursor: Some(cursor.clone()),
            },
        )
        .unwrap();
    assert!(second.release.is_none(), "the view is sent once");
    assert_eq!(serde_json::json!(second.status), "current");
    n.store(2, Ordering::Relaxed);
    let newer = v.snapshot(Some(&id), Page::default()).unwrap();
    assert_ne!(newer.snapshot, older.snapshot);
    n.store(1, Ordering::Relaxed);
    let failed = v.snapshot(Some(&id), Page::default()).unwrap();
    assert_eq!(serde_json::json!(failed.status), "stale");
    let old_page = v
        .snapshot(
            Some(&id),
            Page {
                cursor: Some(cursor),
            },
        )
        .unwrap();
    assert_eq!(old_page.snapshot, older.snapshot);
    assert_eq!(serde_json::json!(old_page.status), "stale");
    assert_eq!(old_page.reason.as_deref(), Some("Observer unavailable"));
}

async fn status(addr: &str, method: &str, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut res = String::new();
    stream.read_to_string(&mut res).await.unwrap();
    res.split(' ').nth(1).unwrap_or_default().to_owned()
}

/// Checks: the dashboard enumerates its routes; each is a read, and every other method on each
/// of them is refused, so nothing can write, answer, retry or dismiss through it.
#[tokio::test]
async fn no_route_writes() {
    let v = Viewer::new(
        |_: Option<&RunId>| {
            Ok(Current {
                head: None,
                records: vec![],
                rounds: Some(vec![round(7)]),
            })
        },
        8,
    );
    let srv = critx_dash::Dashboard::bind(Arc::new(v)).await.unwrap();
    let url = srv.url();
    let addr = url
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    let server = tokio::spawn(srv.serve());
    assert_eq!(critx_dash::ROUTES.len(), 7);
    for route in critx_dash::ROUTES {
        assert_eq!(route.method, "GET", "{route:?}");
        let path = route
            .path
            .replace("{id}", "launch-lab")
            .replace("{at}", "p-unknown")
            .replace("{cell}", "a")
            .replace("{key}", "k");
        assert_ne!(status(&addr, "GET", &path).await, "405", "{path}");
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            assert_eq!(status(&addr, method, &path).await, "405", "{method} {path}");
        }
    }
    for path in [
        "/api/answer",
        "/api/retry",
        "/api/dismiss",
        "/api/runs/launch-lab/answer",
    ] {
        assert_eq!(status(&addr, "POST", path).await, "404", "{path}");
    }
    server.abort();
    let _ = server.await;
}
