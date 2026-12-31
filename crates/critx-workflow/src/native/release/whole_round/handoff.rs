//! Exercise the shipping CLI in separate processes, stopping before any owner's answer.
use super::*;
use std::process::Command;

fn history_scan() -> Vec<u8> {
    let mut d = description();
    d["steps"].as_array_mut().unwrap().truncate(3);
    d["destinations"] = json!({"main":d["destinations"]["main"]});
    d["batches"] = json!({"source":{"steps":["push"]}});
    d["units"] =
        json!({"guide":{"repo":"atlas","kind":"artifact","path":"README","uses":["delivered"]}});
    d["validation"] = json!({"visible":{"needs":["push"],"destination":"main","reader":"public","predicate":"served"}});
    crate::release_description::ReleaseDescription::read(&canonical_json_bytes(&d).unwrap())
        .unwrap()
        .canonical()
        .to_vec()
}

fn operator(root: &Path, ws: &Workspace) -> Value {
    let scan = root.join("scan.json");
    let list = json!({"format":git_adapter::SCAN_LIST_FORMAT,"forbidden":[{"id":"private","text":"PRIVATE-KEY"}]}).to_string();
    fs::write(&scan, &list).unwrap();
    json!({"format":FORMAT,"staging":root.join("stage"),
        "work":{"workspace":ws.root.canonical_path(),"work":WORK,"critic_journal":root.join("journal")},
        "transports":{"format":git_adapter::BINDING_FORMAT,"programs":{"git":program(Path::new("/usr/bin/git"))},
            "scratch":root.join("stage/scratch"),"evidence":root.join("stage/evidence"),
            "hosts":{SERVICE:{"host":"github.lab","repository":"lab/atlas","git":root.join("never-pushed.git")}},
            "sources":{"atlas":{"service":SERVICE,"repository":ws.source,"projection":{"mode":"forward","ref":"refs/heads/main"},
                "scan":{"path":scan,"sha256":sha(list.as_bytes())}}}}})
}

fn run(root: &Path, args: &[&str], code: i32) -> Value {
    let url = root.join("sqlite.url");
    let (binary, database) = if url.exists() {
        let binary = std::env::current_exe().unwrap();
        let profile = binary.parent().unwrap().parent().unwrap();
        let executable = std::env::var_os("CARGO_BIN_EXE_critx-workflow-release")
            .map(PathBuf::from)
            .or_else(|| {
                option_env!("CARGO_TARGET_DIR").map(|dir| {
                    Path::new(dir)
                        .join(if cfg!(debug_assertions) {
                            "debug"
                        } else {
                            "release"
                        })
                        .join("critx-workflow-release")
                })
            })
            .unwrap_or_else(|| profile.join("critx-workflow-release"));
        (
            executable.canonicalize().unwrap_or_else(|e| {
                panic!("test executable {executable:?}, profile {profile:?}: {e}")
            }),
            url,
        )
    } else {
        (
            PathBuf::from(std::env::var_os("CRITX_WORKFLOW_RELEASE_TEST_BIN").unwrap()),
            PathBuf::from(std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE").unwrap()),
        )
    };
    let output = Command::new(binary)
        .current_dir(root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("HOME", root)
        .arg("--state-dir")
        .arg(root.join("state"))
        .arg("--database-url-file")
        .arg(database)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_package(out: &Path, status: &Value, verdict: &RecordRef, inventory: &Value) {
    let data = fs::read(out.join("inventory.json")).unwrap();
    assert_eq!(sha(&data), inventory["sha256"]);
    let entries = critx_wire::read_inventory(&data, &critx_wire::Limits::default()).unwrap();
    verify_handoff(out, &entries, &data);
    let mut formats = std::collections::BTreeSet::new();
    for b in entries {
        let body = fs::read(out.join(b.key.as_str())).unwrap();
        assert_eq!(Bytes::of(b.key.clone(), &body), b);
        assert!(!String::from_utf8_lossy(&body).contains("postgresql://"));
        if let Ok(v) = serde_json::from_slice::<Value>(&body)
            && let Some(format) = v["format"].as_str()
        {
            formats.insert(format.to_owned());
        }
    }
    for format in [
        "critx.plan/1",
        "critx.critic-verdict/1",
        "critx.release-prepared/1",
        "critx.scan-report/2",
    ] {
        assert!(formats.contains(format), "{formats:?}");
    }
    let read = |key| serde_json::from_slice::<Value>(&fs::read(out.join(key)).unwrap()).unwrap();
    assert_eq!(read("status.json"), *status);
    let journal = fs::read_to_string(out.join("journal.jsonl")).unwrap();
    let mut count = 0;
    for (index, line) in journal.lines().enumerate() {
        let record: critx_duroxide::round::JournalRecord = serde_json::from_str(line).unwrap();
        count = index + 1;
        assert_eq!(record.sequence, count as u64);
        assert_eq!(record.head.as_str(), status["head"]);
        assert_eq!(line.as_bytes(), canonical_json_bytes(&record).unwrap());
    }
    assert_eq!(status["sequence"], count);
    let object = |digest: &str| fs::read(out.join("objects").join(digest)).unwrap();
    assert_eq!(
        sha(&object(verdict.sha256.as_str())),
        verdict.sha256.as_str()
    );
    let scan = &status["steps"]["scan"]["observed"]["evidence"][0];
    let body = object(scan["sha256"].as_str().unwrap());
    assert_eq!(sha(&body), scan["sha256"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["exposure"],
        "clear"
    );
}

#[test]
#[ignore = "requires a private PostgreSQL database, URL file and durable release test binary"]
fn queued_scan_resumes_and_hands_off_without_a_release() {
    queued_scan(crate::native::release::private_tempdir().unwrap().path());
}

#[test]
fn sqlite_scan_resumes_and_exports_a_cert_handoff() {
    let dir = crate::native::release::private_tempdir().unwrap();
    // Keep the fixture writer and every CLI reader on the same private
    // lifecycle journal without changing a multithreaded test's environment.
    if std::env::var_os("CRITX_SQLITE_HANDOFF_FIXTURE").is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native::release::whole_round::handoff::sqlite_scan_resumes_and_exports_a_cert_handoff", "--nocapture"])
            .env("CRITX_SQLITE_HANDOFF_FIXTURE", "1")
            .env("XDG_STATE_HOME", dir.path())
            .status().unwrap();
        assert!(status.success());
        return;
    }
    let url = dir.path().join("sqlite.url");
    fs::write(
        &url,
        format!("sqlite://{}", dir.path().join("train.db").display()),
    )
    .unwrap();
    fs::set_permissions(url, fs::Permissions::from_mode(0o600)).unwrap();
    queued_scan(dir.path());
    let status = ["train", "status", ROUND];
    let writer = fs::File::open(dir.path().join("train.db.lock")).unwrap();
    writer.lock().unwrap();
    let busy = run(dir.path(), &status, 2);
    assert_eq!(busy["error"]["code"], "worker_busy");
    assert!(
        busy["error"]["message"]
            .as_str()
            .unwrap()
            .contains("SQLite")
    );
    drop(writer);

    let database = dir.path().join("train.db");
    let backup = dir.path().join("original.db");
    fs::rename(&database, &backup).unwrap();
    let missing = run(dir.path(), &status, 2);
    assert_eq!(missing["error"]["code"], "restore_required");
    assert!(
        missing["error"]["message"]
            .as_str()
            .unwrap()
            .contains("SQLite")
    );
    assert!(!database.exists());
    fs::rename(backup, database).unwrap();
    run(dir.path(), &status, 0);
}

fn verify_handoff(out: &Path, entries: &[Bytes], inventory: &[u8]) {
    use critx_cert::{
        ArtifactSet, BindingViews, Limits, Purpose, SealedArtifact, Selection, ViewId, reference,
    };
    let limits = Limits::default();
    let mut files = entries
        .iter()
        .map(|b| {
            (
                b.key.to_string(),
                fs::read(out.join(b.key.as_str())).unwrap(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    files.insert("inventory.json".into(), inventory.to_vec());
    let artifacts = files
        .iter()
        .map(|(key, bytes)| SealedArtifact { key, bytes })
        .collect::<Vec<_>>();
    let mut views = BindingViews::default();
    views.sets.insert(
        ViewId::Delivery,
        ArtifactSet::new(&artifacts, limits.artifacts).unwrap(),
    );
    let selection = Selection {
        inventory: Some(reference(
            &Bytes::of(Key::parse("inventory.json").unwrap(), inventory),
            critx_wire::INVENTORY_FORMAT,
        )),
        subjects: vec![reference(
            entries
                .iter()
                .find(|b| b.key.as_str() == "status.json")
                .unwrap(),
            "critx.durable-handoff/1",
        )],
        ..Default::default()
    };
    let exam = critx_cert::on_examination_stack(move || {
        critx_cert::examine(Purpose::Verify, &selection, views, &limits)
    })
    .unwrap()
    .unwrap();
    let outcome = |criterion| {
        exam.obligations
            .iter()
            .find(|o| o.criterion == criterion)
            .map(|o| o.outcome)
    };
    assert_eq!(
        outcome("durable-journal-status"),
        Some(critx_cert::Outcome::Pass),
        "{:?}",
        exam.obligations
    );
    // No answer or publication. The verified inventory cannot establish completion.
    assert_eq!(
        outcome("durable-recorded-completion"),
        Some(critx_cert::Outcome::Unknown)
    );
}

fn queued_scan(root: &Path) {
    let status = ["train", "status", ROUND];
    let handoff = ["train", "handoff", ROUND, "--out", "audit"];
    for args in [status.as_slice(), handoff.as_slice()] {
        assert_eq!(
            run(root, args, 2)["error"]["code"],
            "enrollment_unavailable"
        );
        assert!(!root.join("state").exists() && !root.join("audit").exists());
    }
    let ws = Workspace::promoted(
        &root.join("work"),
        "atlas",
        &history_scan(),
        &[("README", "Atlas\n")],
    );
    let verdict = ws.critic(root);
    let env = operator(root, &ws);
    let expires = (super::super::super::now().unwrap() + 3_600_000).to_string();
    run(
        root,
        &[
            "bootstrap",
            "--destination",
            root.join("local").to_str().unwrap(),
            "--expires-at-ms",
            &expires,
        ],
        0,
    );
    let write = |name: &str, data: &Value| {
        let path = root.join(name);
        fs::write(&path, data.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write("state/environment.json", &env);
    write(
        "state/bindings-lab.json",
        &json!({"environment":"lab","targets":{"git":SERVICE},"authorities":{"publisher":"release-owner"}}),
    );
    write("pins.json", &json!({"atlas":ws.commit}));
    let start = [
        "train",
        "start",
        "work/description.json",
        "--pins",
        "pins.json",
        "--bindings",
        "lab",
        "--round",
        ROUND,
        "--wait-seconds",
        "0",
    ];
    let queued = run(root, &start, 0);
    assert_eq!(queued["result"]["provider_history"], "submitted");
    let before = run(root, &status, 0)["result"].clone();
    assert_eq!(before["enqueue_fenced"], true);
    assert_eq!(before["orchestration"], "not_found");
    assert!(before["steps"]["scan"]["claim"].is_null());
    assert_eq!(
        run(root, &start, 3)["error"]["code"],
        "provider_history_pending"
    );
    assert_eq!(run(root, &status, 0)["result"], before);
    let mut changed = env.clone();
    changed["transports"]["sources"]["atlas"]["projection"]["ref"] = json!("refs/heads/changed");
    write("state/environment.json", &changed);
    let resume = ["train", "resume", ROUND, "--wait-seconds", "4"];
    assert_eq!(run(root, &resume, 2)["error"]["code"], "missing_attachment");
    assert!(!root.join("state/execution.lock").exists());
    write("state/environment.json", &env);
    fs::remove_file(root.join("pins.json")).unwrap();
    run(root, &resume, 0);
    let after = run(root, &status, 0)["result"].clone();
    for key in [
        "genesis",
        "head",
        "instance",
        "membership",
        "revision",
        "preparation",
    ] {
        assert_eq!(after[key], before[key], "{key}");
    }
    assert_eq!(after["orchestration"], "running");
    for step in ["project", "scan"] {
        assert_eq!(
            after["steps"][step]["observed"]["outcome"], "read",
            "{after}"
        );
    }
    assert!(after["steps"]["push"]["claim"].is_null());
    assert_eq!(after["answers"], json!({}));
    assert!(after["closure"].is_null());
    export_scan(root, &after, &verdict);
}

fn export_scan(root: &Path, after: &Value, verdict: &RecordRef) {
    let status = ["train", "status", ROUND];
    let handoff = ["train", "handoff", ROUND, "--out", "audit"];
    fs::remove_dir_all(root.join("stage/scratch")).unwrap();
    fs::remove_file(root.join("state/execution.lock")).unwrap();
    let writer = fs::File::open(root.join(format!("work/.critx/work/{WORK}"))).unwrap();
    writer.lock().unwrap();
    let busy = run(root, &handoff, 2);
    let error = &busy["error"];
    assert_eq!(error["code"], "work_busy");
    assert_eq!(error["where"], ROUND);
    assert_eq!(error["message"], crate::lifecycle::store::BUSY);
    assert_eq!(error["next"]["detail"], error["message"]);
    assert!(!root.join("audit").exists());
    drop(writer);
    let original = root.join("work").join(verdict.key.as_str());
    let backup = root.join("verdict-backup");
    fs::rename(&original, &backup).unwrap();
    assert_eq!(run(root, &handoff, 2)["error"]["code"], "restore_required");
    assert!(!root.join("audit").exists());
    fs::rename(backup, original).unwrap();
    let scan = &after["steps"]["scan"]["observed"]["evidence"][0];
    let evidence = root
        .join("stage/evidence")
        .join(scan["sha256"].as_str().unwrap());
    let mut body = fs::read(&evidence).unwrap();
    body[0] ^= 1;
    fs::write(&evidence, &body).unwrap();
    assert_eq!(run(root, &handoff, 2)["error"]["code"], "restore_required");
    assert!(!root.join("audit").exists());
    body[0] ^= 1;
    fs::write(&evidence, body).unwrap();
    let result = run(root, &handoff, 0);
    assert_eq!(run(root, &handoff, 2)["error"]["code"], "invalid_input");
    assert_eq!(run(root, &status, 0)["result"], *after);
    assert!(!root.join("stage/scratch").exists() && !root.join("state/execution.lock").exists());
    assert!(!root.join("never-pushed.git").exists());
    assert_package(
        &root.join("audit"),
        after,
        verdict,
        &result["result"]["inventory"],
    );
    if !root.join("sqlite.url").exists()
        && let Some(out) = std::env::var_os("CRITX_WHOLE_ROUND_OUT")
    {
        fs::rename(root.join("audit"), Path::new(&out).join("audit")).unwrap();
    }
}
