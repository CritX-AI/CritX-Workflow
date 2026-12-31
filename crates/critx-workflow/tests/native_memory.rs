#![cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
#![allow(
    clippy::unwrap_used,
    reason = "isolated native fixtures; every unexpected operation failure must fail the test"
)]
use critx_state::records::{
    Attachment, AttachmentMode, Body, Entry, Head, KnowledgeKind, Sensitivity, Validity,
};
use critx_wire::Digest;
use critx_workflow::memory::{BackendKind, MemoryOptions, MemoryRequest, MemoryService};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};
// CLI fixtures fork while other cases reopen advisory-locked native roots.
// Serialize this process so a pre-exec child cannot transiently retain another
// case's descriptors after that case drops its service. No production retry.
static PROCESS_CUSTODY: std::sync::Mutex<()> = std::sync::Mutex::new(());
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        let path = std::env::temp_dir().join(format!(
            "critx-memory-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self(path)
    }
    fn options(&self, backend: BackendKind, create: bool) -> MemoryOptions {
        MemoryOptions {
            root: self.0.join("memory"),
            mission: "mission".into(),
            session: "session".into(),
            create,
            backend,
            native_admission: true,
            protected: false,
            stores: vec![attachment()],
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn owner() -> String {
    format!("local-uid-{}", rustix::process::geteuid().as_raw())
}
fn attachment() -> Attachment {
    Attachment {
        store: "curated".into(),
        owner: owner(),
        mode: AttachmentMode::Live,
        required: true,
        allowed_entries: BTreeSet::from(["note".into()]),
        read: true,
        write: true,
        disclose: false,
    }
}
fn entry() -> Entry {
    Entry {
        id: "note".into(),
        revision: 1,
        parents: vec![],
        kind: KnowledgeKind::Observation,
        title: "Original title".into(),
        author: owner(),
        created: 1,
        changed: 1,
        sources: vec![],
        sensitivity: Sensitivity::Repository,
        validity: Validity {
            not_before: 0,
            expires: u64::MAX,
            revoked: false,
        },
        body: Body::Held {
            digest: Digest::from_bytes(b"original"),
        },
        supersedes: None,
        restored_from: None,
    }
}
fn head(service: &mut MemoryService) -> Head {
    serde_json::from_value(service.dispatch(MemoryRequest::Head).unwrap()["head"].clone()).unwrap()
}
fn lifecycle(backend: BackendKind) {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    let fixture = Fixture::new();
    let mut service = MemoryService::open(fixture.options(backend, true)).unwrap();
    let initial = head(&mut service);
    let original = entry();
    let added = service
        .dispatch(MemoryRequest::Add {
            request: "add-original".into(),
            expected: initial.clone(),
            entry: original.clone(),
            content: Some("original".into()),
        })
        .unwrap();
    assert_eq!(added["disposition"], "published");
    let receipt = added["receipt"].clone();
    drop(service);
    let mut service = MemoryService::open(fixture.options(backend, false)).unwrap();
    let read = service
        .dispatch(MemoryRequest::Inspect {
            entry: "note".into(),
        })
        .unwrap();
    assert_eq!(read["value"][1], "original");
    assert!(
        service
            .dispatch(MemoryRequest::Add {
                request: "stale".into(),
                expected: initial,
                entry: original.clone(),
                content: Some("original".into())
            })
            .is_err()
    );
    let reconciled = service
        .dispatch(MemoryRequest::Reconcile {
            request: "add-original".into(),
            binding: serde_json::from_value(receipt["binding"].clone()).unwrap(),
        })
        .unwrap();
    assert_eq!(reconciled["receipt"], receipt);
    let prior = Digest::from_bytes(&critx_wire::canonical_json_bytes(&original).unwrap());
    let mut revision = original.clone();
    revision.revision = 2;
    revision.parents = vec![prior.clone()];
    revision.supersedes = Some(prior);
    revision.changed = 2;
    revision.body = Body::Held {
        digest: Digest::from_bytes(b"revised"),
    };
    let expected = head(&mut service);
    service
        .dispatch(MemoryRequest::Revise {
            request: "revise".into(),
            expected,
            entry: revision.clone(),
            content: Some("revised".into()),
        })
        .unwrap();
    let expected = head(&mut service);
    service
        .dispatch(MemoryRequest::Purge {
            request: "purge".into(),
            expected,
            entry: "note".into(),
            reason: "retire subject".into(),
            time: 3,
        })
        .unwrap();
    assert_eq!(
        service
            .dispatch(MemoryRequest::List {
                offset: 0,
                limit: 10
            })
            .unwrap()["disposition"],
        "empty"
    );
    assert_eq!(
        service
            .dispatch(MemoryRequest::Search {
                literal: "revised".into(),
                offset: 0,
                limit: 10
            })
            .unwrap()["disposition"],
        "empty"
    );
    let history = service
        .dispatch(MemoryRequest::History {
            entry: "note".into(),
        })
        .unwrap();
    assert_eq!(history["history"]["disposition"], "ready");
    assert_eq!(
        history["history"]["value"]["revisions"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    let purge: Digest = serde_json::from_value(history["purge"].clone()).unwrap();
    let tip: Digest = serde_json::from_value(history["tombstone"]["prior"].clone()).unwrap();
    drop(service);
    let mut service = MemoryService::open(fixture.options(backend, false)).unwrap();
    let mut restored = revision;
    restored.revision = 3;
    restored.changed = 3;
    restored.parents = vec![tip.clone()];
    restored.supersedes = Some(tip);
    restored.restored_from = Some(purge.clone());
    let expected = head(&mut service);
    let mut altered = restored.clone();
    altered.title = "not the retired subject".into();
    assert!(
        service
            .dispatch(MemoryRequest::Restore {
                request: "wrong-restore".into(),
                expected: expected.clone(),
                entry: altered,
                purge: purge.clone(),
                content: Some("revised".into())
            })
            .is_err()
    );
    service
        .dispatch(MemoryRequest::Restore {
            request: "restore".into(),
            expected,
            entry: restored,
            purge,
            content: Some("revised".into()),
        })
        .unwrap();
    assert_eq!(
        service
            .dispatch(MemoryRequest::Inspect {
                entry: "note".into()
            })
            .unwrap()["value"][1],
        "revised"
    );
    let mut narrower = attachment();
    narrower.write = false;
    service
        .dispatch(MemoryRequest::Attach {
            attachment: narrower,
        })
        .unwrap();
    let expected = head(&mut service);
    assert!(
        service
            .dispatch(MemoryRequest::Purge {
                request: "no-write".into(),
                expected,
                entry: "note".into(),
                reason: "denied".into(),
                time: 4
            })
            .is_err()
    );
}
fn recall(
    service: &mut MemoryService,
    layers: &Value,
    query: &Value,
) -> critx_workflow::memory::Result<Value> {
    service.dispatch_bytes(serde_json::to_vec(
        &json!({"action":"lookup","layers":layers,"query":query}),
    )?)
}

fn layered(backend: BackendKind) {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    let fixture = Fixture::new();
    let project = Attachment {
        store: "project".into(),
        required: false,
        ..attachment()
    };
    let domain = Attachment {
        store: "domain".into(),
        ..attachment()
    };
    let options = |create| MemoryOptions {
        stores: vec![project.clone(), domain.clone()],
        ..fixture.options(backend, create)
    };
    let mut service = MemoryService::open(options(true)).unwrap();
    for (source, content) in [(&project, "age 5 ms"), (&domain, "age 10 ms")] {
        service
            .dispatch(MemoryRequest::Attach {
                attachment: source.clone(),
            })
            .unwrap();
        let expected = head(&mut service);
        service
            .dispatch(MemoryRequest::Add {
                request: "add".into(),
                expected,
                content: Some(content.into()),
                entry: Entry {
                    body: Body::Held {
                        digest: Digest::from_bytes(content.as_bytes()),
                    },
                    ..entry()
                },
            })
            .unwrap();
    }
    let layers = json!([{"store":"project"},{"store":"domain"}]);
    let inspect = json!({"kind":"inspect","entry":"note"});
    let found = recall(&mut service, &layers, &inspect).unwrap();
    assert_eq!(found.pointer("/content"), Some(&json!("age 5 ms")));
    assert_eq!(
        found.pointer("/hits/1/shadowed_by"),
        Some(&json!("project"))
    );
    let only_project = json!({"kind":"search","literal":"5 ms","limit":1});
    let page = recall(&mut service, &layers, &only_project).unwrap();
    assert_eq!(page.pointer("/layers/1/disposition"), Some(&json!("empty")));
    assert_eq!(page.pointer("/hits/0/store"), Some(&json!("project")));
    let missing_domain =
        json!([{"store":"project"},{"store":"domain","pin":Digest::from_bytes(b"absent")}]);
    let blocked = recall(&mut service, &missing_domain, &inspect).unwrap();
    assert_eq!(
        blocked.pointer("/layers/1/disposition"),
        Some(&json!("unavailable"))
    );
    assert_eq!(blocked.get("held"), Some(&json!(true)));
    assert_eq!(blocked.get("content"), Some(&Value::Null));
    assert_eq!(blocked.get("hits"), Some(&json!([])));
    let reverse = json!([{"store":"domain"},{"store":"project"}]);
    assert_eq!(
        recall(&mut service, &reverse, &inspect)
            .unwrap()
            .get("content"),
        Some(&json!("age 10 ms"))
    );
    let search = |cursor: Value| json!({"kind":"search","literal":"age","limit":1,"cursor":cursor});
    let first = recall(&mut service, &layers, &search(Value::Null)).unwrap();
    let next = search(first.get("next").unwrap().clone());
    drop(service);
    let mut service = MemoryService::open(options(false)).unwrap();
    let continued = recall(&mut service, &layers, &next).unwrap();
    assert_eq!(continued.pointer("/hits/0/store"), Some(&json!("domain")));
    assert_eq!(
        continued.pointer("/hits/0/shadowed_by"),
        Some(&json!("project"))
    );
    assert_eq!(continued.get("next"), Some(&Value::Null));
    assert!(recall(&mut service, &reverse, &next).is_err());
    let expected = head(&mut service);
    let pinned = json!([{"store":"project","pin":expected.digest},{"store":"domain"}]);
    let missing =
        json!([{"store":"project","pin":Digest::from_bytes(b"absent")},{"store":"domain"}]);
    let fallback = recall(&mut service, &missing, &inspect).unwrap();
    assert_eq!(
        fallback.pointer("/layers/0/disposition"),
        Some(&json!("unavailable"))
    );
    assert_eq!(fallback.get("content"), Some(&json!("age 10 ms")));
    withdraw(&mut service, &pinned, &layers, &inspect, &next, expected);
    restrict(&mut service, &layers, &inspect, project, domain);
}

fn withdraw(
    service: &mut MemoryService,
    pinned: &Value,
    layers: &Value,
    inspect: &Value,
    next: &Value,
    expected: Head,
) {
    service
        .dispatch(MemoryRequest::Purge {
            request: "retire".into(),
            expected,
            entry: "note".into(),
            reason: "withdraw project override".into(),
            time: 3,
        })
        .unwrap();
    assert!(recall(service, layers, next).is_err());
    let after = recall(service, pinned, inspect).unwrap();
    assert_eq!(
        after.pointer("/layers/0/disposition"),
        Some(&json!("empty"))
    );
    assert_eq!(after.pointer("/layers/0/current/revision"), Some(&json!(3)));
    assert_eq!(
        after.pointer("/layers/0/selected/revision"),
        Some(&json!(2))
    );
    assert_eq!(after.get("content"), Some(&json!("age 10 ms")));
}

fn restrict(
    service: &mut MemoryService,
    layers: &Value,
    inspect: &Value,
    project: Attachment,
    domain: Attachment,
) {
    service
        .dispatch(MemoryRequest::Attach {
            attachment: Attachment {
                read: false,
                ..domain
            },
        })
        .unwrap();
    service
        .dispatch(MemoryRequest::Attach {
            attachment: project,
        })
        .unwrap();
    let denied = recall(service, layers, inspect).unwrap();
    assert_eq!(
        denied.pointer("/layers/1/disposition"),
        Some(&json!("denied"))
    );
    assert_eq!(denied.get("held"), Some(&json!(true)));
    assert_eq!(denied.get("hits"), Some(&json!([])));
    for invalid in [
        json!([]),
        json!([{"store":"unknown"}]),
        json!([{"store":"domain"},{"store":"domain"}]),
        json!([{"store":"domain","root":"/"}]),
        json!(vec![json!({"store":"domain"}); 33]),
    ] {
        assert!(recall(service, &invalid, inspect).is_err());
    }
    for limit in [0, 201] {
        assert!(
            recall(
                service,
                layers,
                &json!({"kind":"search","literal":"x","limit":limit})
            )
            .is_err()
        );
    }
}

#[test]
fn file_lookup() {
    layered(BackendKind::File);
}
#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_lookup() {
    layered(BackendKind::Sqlite);
}
#[cfg(feature = "redb-store")]
#[test]
fn redb_lookup() {
    layered(BackendKind::Redb);
}

#[test]
fn file_lifecycle() {
    lifecycle(BackendKind::File)
}
#[cfg(feature = "redb-store")]
#[test]
fn redb_lifecycle() {
    lifecycle(BackendKind::Redb)
}
#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_lifecycle() {
    lifecycle(BackendKind::Sqlite)
}
#[test]
fn admission_and_exact_reopen_are_terminal() {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    let fixture = Fixture::new();
    let mut options = fixture.options(BackendKind::File, true);
    options.protected = true;
    assert!(MemoryService::open(options).is_err());
    assert!(!fixture.0.join("memory").exists());
    let mut options = fixture.options(BackendKind::File, true);
    options.native_admission = false;
    assert!(MemoryService::open(options).is_err());
    drop(MemoryService::open(fixture.options(BackendKind::File, true)).unwrap());
    let mut options = fixture.options(BackendKind::File, false);
    options.mission = "other".into();
    assert!(MemoryService::open(options).is_err());
    let mut options = fixture.options(BackendKind::File, false);
    options.session = "other".into();
    assert!(MemoryService::open(options).is_err());
    let mut options = fixture.options(BackendKind::File, false);
    options.stores[0].allowed_entries.insert("extra".into());
    assert!(MemoryService::open(options).is_err());
    std::fs::remove_file(fixture.0.join("memory/custody.json")).unwrap();
    assert!(MemoryService::open(fixture.options(BackendKind::File, false)).is_err());
    assert!(MemoryService::open(fixture.options(BackendKind::File, true)).is_err());
}
#[test]
fn refuses_unsafe_unbound_and_wrong_root() {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.0.join("memory")).unwrap();
    std::fs::write(fixture.0.join("memory/foreign"), b"retain").unwrap();
    assert!(MemoryService::open(fixture.options(BackendKind::File, true)).is_err());
    assert_eq!(
        std::fs::read(fixture.0.join("memory/foreign")).unwrap(),
        b"retain"
    );
    let fixture = Fixture::new();
    drop(MemoryService::open(fixture.options(BackendKind::File, true)).unwrap());
    std::fs::rename(fixture.0.join("memory"), fixture.0.join("moved")).unwrap();
    symlink(fixture.0.join("moved"), fixture.0.join("memory")).unwrap();
    assert!(MemoryService::open(fixture.options(BackendKind::File, false)).is_err());
    std::fs::remove_file(fixture.0.join("memory")).unwrap();
    std::fs::rename(fixture.0.join("moved"), fixture.0.join("memory")).unwrap();
    std::fs::set_permissions(
        fixture.0.join("memory"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(MemoryService::open(fixture.options(BackendKind::File, false)).is_err());
}
#[cfg(feature = "lcm")]
#[test]
fn typed_context_verification_and_stale_handles() {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    let fixture = Fixture::new();
    let mut service = MemoryService::open(fixture.options(BackendKind::File, true)).unwrap();
    let captured = service
        .dispatch(MemoryRequest::Capture {
            messages: vec![json!({"role":"user","content":"exact source"})],
        })
        .unwrap();
    let capture = serde_json::from_value(captured["capture"].clone()).unwrap();
    let begin = service
        .dispatch(MemoryRequest::VerifySource { capture })
        .unwrap();
    let handle = begin["handle"].as_str().unwrap().to_owned();
    let done = service
        .dispatch(MemoryRequest::VerifyStep {
            handle: handle.clone(),
            units: 1,
        })
        .unwrap();
    assert_eq!(done["evidence"]["kind"], "whole_source");
    assert!(
        service
            .dispatch(MemoryRequest::VerifyStep { handle, units: 1 })
            .is_err()
    );
    let begin = service.dispatch(MemoryRequest::VerifyArchive).unwrap();
    let old = begin["handle"].as_str().unwrap().to_owned();
    service
        .dispatch(MemoryRequest::Capture {
            messages: vec![json!({"role":"user","content":"new head"})],
        })
        .unwrap();
    assert!(
        service
            .dispatch(MemoryRequest::VerifyStep {
                handle: old,
                units: 1
            })
            .is_err()
    );
    assert!(
        service
            .dispatch_bytes(br#"{"action":"head","action":"bindings"}"#)
            .is_err()
    );
}
#[cfg(feature = "cli")]
fn cli_lifecycle(backend: &str) {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    use std::io::Write;
    use std::process::{Command, Stdio};
    let fixture = Fixture::new();
    let invoke = |command: &str, request: Option<Value>| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .env_remove("OMP_PROFILE")
            .env_remove("PI_PROFILE")
            .env_remove("CRITX_NATIVE_MEMORY")
            .env_remove("CRITX_MEMORY_MODE")
            .args(["memory", command, "--native", "--root"])
            .arg(fixture.0.join("memory"))
            .args([
                "--mission",
                "mission",
                "--session",
                "session",
                "--backend",
                backend,
                "--store",
                "curated",
                "--entry",
                "note",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(request) = request {
            let mut input = child.stdin.take().unwrap();
            writeln!(input, "{}", request).unwrap();
        }
        drop(child.stdin.take());
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], true);
        value["value"].clone()
    };
    invoke("init", None);
    let head = invoke("request", Some(json!({"action":"head"})))["head"].clone();
    let added = invoke(
        "request",
        Some(
            json!({"action":"add","request":"cross-process-add","expected":head,"entry":entry(),"content":"original"}),
        ),
    );
    let read = invoke("request", Some(json!({"action":"inspect","entry":"note"})));
    assert_eq!(read["value"][1], "original");
    let reconciled = invoke(
        "request",
        Some(
            json!({"action":"reconcile","request":"cross-process-add","binding":added["receipt"]["binding"]}),
        ),
    );
    assert_eq!(reconciled["receipt"], added["receipt"]);
    let expected = invoke("request", Some(json!({"action":"head"})))["head"].clone();
    invoke(
        "request",
        Some(
            json!({"action":"purge","request":"cross-process-purge","expected":expected,"entry":"note","reason":"retire","time":3}),
        ),
    );
    let history = invoke("request", Some(json!({"action":"history","entry":"note"})));
    let mut restored = entry();
    restored.revision = 2;
    restored.changed = 4;
    restored.parents = vec![serde_json::from_value(history["tombstone"]["prior"].clone()).unwrap()];
    restored.supersedes = restored.parents.first().cloned();
    restored.restored_from = Some(serde_json::from_value(history["purge"].clone()).unwrap());
    let expected = invoke("request", Some(json!({"action":"head"})))["head"].clone();
    invoke(
        "request",
        Some(
            json!({"action":"restore","request":"cross-process-restore","expected":expected,"entry":restored,"purge":history["purge"],"content":"original"}),
        ),
    );
    assert_eq!(
        invoke("request", Some(json!({"action":"inspect","entry":"note"})))["value"][1],
        "original"
    );
}
#[cfg(feature = "cli")]
#[test]
fn independent_file_cli_processes() {
    cli_lifecycle("file")
}
#[cfg(all(feature = "cli", feature = "redb-store"))]
#[test]
fn independent_redb_cli_processes() {
    cli_lifecycle("redb")
}
#[cfg(all(feature = "cli", feature = "sqlite-store"))]
#[test]
fn independent_sqlite_cli_processes() {
    cli_lifecycle("sqlite")
}

#[test]
fn restricted_purge_uses_private_history_and_never_raw_or_ordinary_retrieval() {
    let _process = PROCESS_CUSTODY.lock().unwrap();
    let fixture = Fixture::new();
    let mut service = MemoryService::open(fixture.options(BackendKind::File, true)).unwrap();
    let mut restricted = entry();
    restricted.sensitivity = Sensitivity::Restricted;
    let digest = Digest::from_bytes(b"supplied private original");
    restricted.body = Body::External {
        reference: "native:explicit-original".into(),
        digest: digest.clone(),
    };
    let expected = head(&mut service);
    service
        .dispatch(MemoryRequest::Add {
            request: "restricted-add".into(),
            expected,
            entry: restricted,
            content: None,
        })
        .unwrap();
    let expected = head(&mut service);
    assert!(
        service
            .dispatch(MemoryRequest::Purge {
                request: "no-held-original".into(),
                expected: expected.clone(),
                entry: "note".into(),
                reason: "must not ambiently fetch".into(),
                time: 3
            })
            .is_err()
    );
    service
        .dispatch(MemoryRequest::Supply {
            content: "supplied private original".into(),
            digest,
        })
        .unwrap();
    service
        .dispatch(MemoryRequest::Purge {
            request: "restricted-purge".into(),
            expected,
            entry: "note".into(),
            reason: "retire".into(),
            time: 3,
        })
        .unwrap();
    drop(service);
    let mut service = MemoryService::open(fixture.options(BackendKind::File, false)).unwrap();
    assert_eq!(
        service
            .dispatch(MemoryRequest::Search {
                literal: "private".into(),
                offset: 0,
                limit: 10
            })
            .unwrap()["disposition"],
        "empty"
    );
    assert_eq!(
        service
            .dispatch(MemoryRequest::History {
                entry: "note".into()
            })
            .unwrap()["history"]["disposition"],
        "ready"
    );
    #[cfg(feature = "lcm")]
    assert_eq!(
        service
            .dispatch(MemoryRequest::Status {
                cursor: None,
                limit: 10
            })
            .unwrap()["total_captures"],
        0
    );
}
