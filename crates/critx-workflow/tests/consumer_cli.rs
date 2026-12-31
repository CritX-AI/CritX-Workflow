#![cfg(feature = "cli")]
mod git_env;
use serde_json::Value;
use std::{
    path::Path,
    process::{Command, Output},
};
#[test]
fn usage_and_output_errors_never_panic_or_expose_arguments()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{io::pipe, process::Stdio};
    let root = tempfile::tempdir()?;
    let tool = env!("CARGO_BIN_EXE_critx-workflow");
    let refused = Command::new(tool)
        .current_dir(root.path())
        .arg("--invalid=private\n\u{1b}[2J")
        .output()?;
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(refused.stdout, b"");
    let error = String::from_utf8(refused.stderr)?;
    assert!(!error.contains("private") && !error.contains('\u{1b}') && error.contains("--help"));
    for command in ["--help", "--version", "capabilities"] {
        let (reader, writer) = pipe()?;
        drop(reader);
        let result = Command::new(tool)
            .current_dir(root.path())
            .arg(command)
            .stdout(Stdio::from(writer))
            .output()?;
        assert_eq!(result.status.code(), Some(2));
        let diagnostic = String::from_utf8(result.stderr)?;
        assert!(diagnostic.contains("output") && !diagnostic.contains("panicked"));
    }
    Ok(())
}

#[test]
fn operator_output_failure_overrides_help_version_and_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let release = env!("CARGO_BIN_EXE_critx-workflow-release");
    let check = |binary: &str, name: &str| -> Result<(), Box<dyn std::error::Error>> {
        let broken = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let (reader, writer) = std::io::pipe()?;
            drop(reader);
            let result = Command::new(binary)
                .current_dir(dir.path())
                .env_remove("CRITX_RELEASE_STATE_DIR")
                .env_remove("CRITX_RELEASE_DATABASE_URL_FILE")
                .args(args)
                .stdout(writer)
                .output()?;
            assert_eq!(result.status.code(), Some(1));
            let message = String::from_utf8(result.stderr)?;
            assert!(message.starts_with(&format!("{name}: could not deliver output")));
            assert_eq!(message.lines().count(), 1);
            Ok(())
        };
        broken(&["--help"])?;
        broken(&["--version"])?;
        if binary == release {
            broken(&["train", "status", "example"])?;
        }
        Ok(())
    };
    check(release, "critx-workflow-release")?;
    #[cfg(feature = "guidelines-evidence")]
    check(
        env!("CARGO_BIN_EXE_critx-guidelines-evidence"),
        "critx-guidelines-evidence",
    )?;
    Ok(())
}

#[test]
fn round_without_enrollment_has_one_machine_refusal() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let result = Command::new(env!("CARGO_BIN_EXE_critx-workflow-release"))
        .current_dir(dir.path())
        .env_remove("CRITX_RELEASE_STATE_DIR")
        .env_remove("CRITX_RELEASE_DATABASE_URL_FILE")
        .args(["train", "status", "example"])
        .output()?;
    assert_eq!(result.status.code(), Some(2));
    let record: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(record.get("ok"), Some(&Value::Bool(false)));
    let expected = if cfg!(all(feature = "durable-release", unix)) {
        "enrollment_unavailable"
    } else {
        "unsupported_host"
    };
    assert_eq!(
        record.pointer("/error/code").and_then(Value::as_str),
        Some(expected)
    );
    assert_eq!(result.stderr, b"");
    Ok(())
}

trait Must<T> {
    fn must(self) -> T;
}
impl<T> Must<T> for std::io::Result<T> {
    fn must(self) -> T {
        self.unwrap_or_else(|error| std::panic::resume_unwind(Box::new(error)))
    }
}
fn cli(root: &Path, args: &[&str]) -> Output {
    let config = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .current_dir(root)
        .env("XDG_CONFIG_HOME", config.path())
        .args(args)
        .output()
        .must()
}
fn result(root: &Path, args: &[&str]) -> Value {
    let o = cli(root, args);
    assert!(
        o.status.success(),
        "{} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice::<Value>(&o.stdout).unwrap()["result"].clone()
}

fn stage_chapter_project(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::fs;
    fs::create_dir_all(root.join(".critx"))?;
    fs::write(root.join(".gitignore"), ".critx/work/\n")?;
    fs::write(
        root.join(".critx/workflow.json"),
        r#"{"catalog":["docs.json","tools/json-syntax.toml","tools/json-keys.toml"]}"#,
    )?;
    fs::write(
        root.join("docs.json"),
        r#"{"activity":"documentation","inputs":["subject.json"]}"#,
    )?;
    fs::write(
        root.join(".critx/verification.json"),
        r#"{"format":"critx.guideline-verification/2","activities_by_release_type":[{"id":"documentation","catalog_checks":["json-syntax","json-keys"]}]}"#,
    )?;
    fs::create_dir(root.join("tools"))?;
    for key in [
        "tools/json-syntax.toml",
        "tools/json-keys.toml",
        "tools/no-error-findings.policy.json",
        "tools/json-keys.policy.json",
    ] {
        fs::write(root.join(key), critx_runners::catalog::entry(key)?)?;
    }
    fs::write(root.join("subject.json"), r#"{"chapter":"A chpater."}"#)?;
    let lock = root.join("critx-guidelines.lock");
    fs::write(&lock, include_bytes!("../../../critx-guidelines.lock"))?;
    let component = root.join("critx-cert");
    fs::create_dir_all(component.join("src"))?;
    fs::write(
        component.join("Cargo.toml"),
        "[package]\nname='critx-cert'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )?;
    fs::write(
        component.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = 'critx-cert'\nversion = '0.1.0'\n",
    )?;
    fs::write(component.join("src/lib.rs"), "#[test] fn native() {}\n")?;
    Ok(())
}

#[test]
fn ac_01_1_planless_documentation_does_not_dispatch_portable_cells()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("consumer");
    let state = tmp.path().join("state");
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    stage_chapter_project(&root)?;
    let lock = root.join("critx-guidelines.lock");
    let configure = |command: &mut Command| {
        command
            .current_dir(&root)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", tmp.path().join("config"))
            .env("XDG_STATE_HOME", &state)
            .env("XDG_RUNTIME_DIR", tmp.path());
    };
    let invoke = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
        configure(&mut command);
        command.envs(git_env::ENV).args(args).output()
    };
    let git = |args: &[&str]| {
        let out = git_env::run(|command| {
            configure(command);
            command.args(args).output()
        });
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "--template=", "-b", "main"]);
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "baseline"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    for id in ["typo", "unrelated", "inventory"] {
        match id {
            "typo" => fs::write(root.join("subject.json"), r#"{"chapter":"A chapter."}"#)?,
            "unrelated" => git(&["commit", "--allow-empty", "-qm", "unrelated"]),
            _ => {
                let mut data: Value = serde_json::from_slice(&fs::read(&lock)?)?;
                *data
                    .get_mut("inventory_sha256")
                    .ok_or("missing inventory digest")? = json!("0".repeat(64));
                fs::write(&lock, serde_json::to_vec(&data)?)?;
            }
        }
        let work = invoke(&["work", "quick", "--work-id", id])?;
        let selected: Value = serde_json::from_slice(&work.stdout)?;
        assert!(work.status.success(), "{selected}");
        assert_eq!(
            selected.pointer("/result/selection/activities"),
            Some(&json!(["documentation"]))
        );
        assert_eq!(
            selected.pointer("/result/selection/requirements"),
            Some(&json!([]))
        );
        assert!(!root.join(format!(".critx/work/{id}/plan")).exists());
        let run = invoke(&["run", id])?;
        let report: Value = serde_json::from_slice(&run.stdout)?;
        assert!(run.status.success(), "{report}");
        let cells = report
            .pointer("/result/detail/cells")
            .and_then(Value::as_array)
            .ok_or("missing cells")?;
        assert_eq!(cells.len(), 2, "{report}");
        for (row, suite) in cells.iter().zip(["json-keys", "json-syntax"]) {
            assert_eq!(row.get("suite"), Some(&json!(suite)));
            assert_eq!(row.pointer("/report/exit"), Some(&json!(0)));
            let stages = row
                .pointer("/report/detail/attempted_stages")
                .and_then(Value::as_array)
                .ok_or("missing attempts")?;
            let [attempt] = stages.as_slice() else {
                return Err("expected one documentation attempt".into());
            };
            assert_eq!(attempt.get("stage"), Some(&json!(suite)));
            assert_eq!(attempt.get("outcome"), Some(&json!("completed")));
        }
    }
    let mut data: Value = serde_json::from_slice(&fs::read(&lock)?)?;
    *data.get_mut("commit").ok_or("missing commit")? = json!("a".repeat(40));
    fs::write(lock, serde_json::to_vec(&data)?)?;
    let output = invoke(&["run", "inventory"])?;
    let refused: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(output.status.code(), Some(2), "{refused}");
    assert!(
        refused
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("planless binding differs: critx-guidelines.lock")),
        "{refused}"
    );
    Ok(())
}

#[test]
fn handoff_exports_only_frozen_selection_bytes() -> Result<(), Box<dyn std::error::Error>> {
    use critx_wire::{Bytes, Limits};
    use std::fs;
    let d = tempfile::tempdir()?;
    let root = d.path();
    fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    fs::write(
        root.join("spec.md"),
        include_bytes!("fixtures/lifecycle/spec.md"),
    )?;
    for args in [
        &["init", "-q", "--template=", "-b", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    let work = result(root, &["work", "change", "spec.md", "--work-id", "import"]);
    let inputs = work.pointer("/selection/inputs").ok_or("selection")?;
    let inventory = fs::read(
        root.join(
            inputs
                .get("key")
                .and_then(Value::as_str)
                .ok_or("inventory key")?,
        ),
    )?;
    fs::write(root.join("spec.md"), b"changed after selection")?;
    let private = root.join(".critx/work/import");
    fs::write(private.join("session.log"), b"private")?;
    let export = |path| cli(root, &["handoff", "import", "--output", path]);
    let destination = root.join("for audit");
    let out = export("for audit");
    let record: Value = serde_json::from_slice(&out.stdout)?;
    assert!(out.status.success(), "{record}");
    let result = record.get("result").ok_or("handoff result")?;
    assert_eq!(result.get("view"), Some(&serde_json::json!("selection")));
    assert!(
        result
            .get("audit_command")
            .and_then(Value::as_str)
            .is_some_and(
                |cmd| cmd.starts_with("critx-cert audit ") && cmd.contains("inventory.json")
            )
    );
    assert_eq!(result.get("inventory_sha256"), inputs.get("sha256"));
    assert_eq!(fs::read(destination.join("inventory.json"))?, inventory);
    let entries = critx_wire::read_inventory(&inventory, &Limits::default())?;
    assert_eq!(
        result.get("entries"),
        Some(&serde_json::json!(entries.len()))
    );
    for entry in &entries {
        let bytes = fs::read(destination.join(entry.key.as_str()))?;
        assert_eq!(Bytes::of(entry.key.clone(), &bytes), *entry);
    }
    assert!(!destination.join(".critx/work/import/session.log").exists());
    assert!(!destination.join(".critx/work/import/blobs").exists());
    assert_eq!(export("for audit").status.code(), Some(2));
    assert_eq!(fs::read(destination.join("inventory.json"))?, inventory);
    assert_eq!(export(".critx/work/import/copy").status.code(), Some(2));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing", root.join("dangling"))?;
        assert_eq!(export("dangling").status.code(), Some(2));
        std::os::unix::fs::symlink(".critx", root.join("alias"))?;
        assert_eq!(export("alias/copy").status.code(), Some(2));
    }
    let last = entries.last().ok_or("empty selection")?;
    let blob = private.join(format!("blobs/{}", last.sha256));
    let mut altered = fs::read(&blob)?;
    *altered.first_mut().ok_or("empty original")? ^= 1;
    fs::write(blob, altered)?;
    assert_eq!(export("incomplete").status.code(), Some(2));
    assert!(!root.join("incomplete").exists());
    Ok(())
}

#[test]
fn frozen_json_cell_runs_on_the_local_host() {
    use critx_wire::Limits;
    use serde_json::json;
    use std::fs;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("checkout");
    let profiles = root.join(".critx/profiles/local");
    fs::create_dir_all(&profiles).unwrap();
    let (key, bytes) = critx_protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    let parent = critx_cert::reference(
        &critx_wire::Bytes::of(critx_wire::Key::parse(key).unwrap(), bytes),
        critx_protocol::Profile::FORMAT,
    );
    fs::write(profiles.join("1.0.0.json"), json!({"format":critx_protocol::Profile::FORMAT,"name":"local","version":"1.0.0","extends":parent,"steps":{"plan":true}}).to_string()).unwrap();
    fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )
    .unwrap();
    fs::write(root.join("subject.json"), b"{}").unwrap();
    let suite = critx_runners::catalog::suite("json-syntax").unwrap();
    let target = critx_runners::HOST;
    let cell = critx_runners::catalog::cell_id(&suite, target);
    let mut plan: Value =
        serde_json::from_slice(include_bytes!("fixtures/lifecycle/plan.json")).unwrap();
    let def = "tools/json-syntax.toml";
    let policy = "tools/no-error-findings.policy.json";
    fs::create_dir(root.join("tools")).unwrap();
    let installed = |name: &str| {
        let bytes = critx_runners::catalog::entry(name).unwrap();
        fs::write(root.join(name), bytes).unwrap();
        critx_wire::Bytes::of(critx_wire::Key::parse(name).unwrap(), bytes)
    };
    fs::write(
        root.join(".critx/workflow.json"),
        json!({"catalog":[def]}).to_string(),
    )
    .unwrap();
    plan["scope"]["outputs"] = json!(["subject.json", policy]);
    plan["scope"]["subjects"] = json!([critx_wire::Bytes::of(
        critx_wire::Key::parse("subject.json").unwrap(),
        b"{}"
    )]);
    plan["criteria"] = json!([{"id":"AC-1","subject":"subject.json","condition":"Valid JSON","basis":"evidence",
        "claim":{"property":"syntax","domain":"document","strength":"V2","targets":[target]},"checks":[{"id":"syntax",
        "definition":installed(def),"policy":critx_cert::reference(&installed(policy),"critx-cert-policy/1"),"predicate":"no-error-findings"}]}]);
    plan["cells"] =
        json!([{"id":cell,"suite":suite.id,"features":[],"target":target,"units":["document"]}]);
    fs::write(root.join("plan.json"), plan.to_string()).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "core.autocrlf", "false"],
        &["add", "."],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "plan",
        ],
    ] {
        assert!(
            git_env::run(|git| git.current_dir(&root).args(args).status()).success(),
            "git {args:?}"
        );
    }
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
        cmd.envs(git_env::ENV);
        cmd.current_dir(&root)
            .args(args)
            .env("XDG_CONFIG_HOME", d.path().join("config"))
            .env("XDG_STATE_HOME", d.path().join("state"));
        #[cfg(windows)]
        cmd.env_remove("XDG_RUNTIME_DIR"); // Exercise the default under the user's temp directory.
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"].clone()
    };
    let frozen = run(&["work", "local@1.0.0", "--base", "HEAD", "plan.json"]);
    let baseline = run(&[
        "handoff",
        "chapter",
        "--view",
        "baseline",
        "--output",
        "../baseline",
    ]);
    assert_eq!(baseline.get("view"), Some(&json!("baseline")));
    let report = run(&["run", "chapter"]);
    assert_eq!(report["exit"], 0, "expected JSON syntax success: {report}");
    let record = root.join(
        report["runs"][0]["key"]
            .as_str()
            .expect("published stage key"),
    );
    let stage: Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
    assert_eq!(stage["plan"], frozen["plan"]);
    assert_eq!(stage["cell_id"], cell);
    assert_eq!(stage["outcome"], "completed", "{stage}");
    let attempt = run(&[
        "handoff",
        "chapter",
        "--view",
        "attempt",
        "--attempt",
        stage.get("id").and_then(Value::as_str).unwrap_or_default(),
        "--output",
        "../attempt",
    ]);
    assert_eq!(attempt.get("view"), Some(&json!("attempt")));
    let key = report
        .pointer("/runs/0/key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let staged = fs::read(d.path().join("attempt").join(key)).must();
    assert_eq!(
        serde_json::from_slice::<Value>(&staged).ok().as_ref(),
        Some(&stage)
    );
    let decision = run(&["decide", "chapter"]);
    let delivery = run(&["handoff", "chapter", "--output", "../delivery"]);
    assert_eq!(delivery.get("view"), Some(&json!("delivery")));
    assert_eq!(
        delivery.get("inventory_sha256"),
        decision.pointer("/snapshot/sha256")
    );
    assert_eq!(
        decision.pointer("/results/AC-1/status"),
        Some(&json!("accepted_on_evidence")),
        "{decision}"
    );
    assert!(decision.pointer("/results/AC-1/support").is_some_and(|s| {
        s.as_array()
            .zip(report.pointer("/runs/0"))
            .is_some_and(|(refs, run)| refs.contains(run))
    }));
    let snapshot = decision.pointer("/snapshot/key").and_then(Value::as_str);
    let entries = snapshot
        .and_then(|k| fs::read(root.join(k)).ok())
        .and_then(|bytes| critx_wire::read_inventory(&bytes, &Limits::default()).ok());
    let observation = stage
        .pointer("/tool_receipt/outputs/environment-observation/0")
        .and_then(Value::as_str);
    assert!(observation.is_some_and(|key| {
        entries.iter().flatten().any(|entry| {
            entry.key.as_str() == key
                && stage
                    .get("outputs")
                    .and_then(Value::as_array)
                    .is_some_and(|outputs| outputs.contains(&json!(entry)))
        })
    }));
}

/// Verifies: AC-02-1 (planned CLI saves).
#[test]
fn lifecycle_on_a_disposable_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let capabilities = result(root, &["capabilities"]);
    assert!(
        capabilities
            .get("operations")
            .and_then(Value::as_array)
            .is_some_and(|ops| ops.iter().any(|op| op == "handoff"))
    );
    assert_eq!(capabilities["features"]["studio"], cfg!(feature = "review"));
    assert_eq!(
        capabilities.pointer("/features/release_tool"),
        Some(&Value::Bool(cfg!(all(unix, feature = "durable-release"))))
    );
    let context = cfg!(feature = "lcm");
    assert_eq!(
        capabilities.pointer("/features/native_context"),
        Some(&Value::Bool(
            context && cfg!(any(target_os = "linux", target_os = "macos"))
        ))
    );
    assert_eq!(
        capabilities.pointer("/features/lcm"),
        Some(&Value::Bool(context))
    );
    assert_eq!(
        capabilities.pointer("/features/mcp_context"),
        Some(&Value::Bool(context && cfg!(feature = "mcp")))
    );
    assert_eq!(
        capabilities
            .get("operations")
            .and_then(Value::as_array)
            .is_some_and(|ops| ops.iter().any(|op| op == "context")),
        context
    );
    assert_eq!(
        capabilities
            .pointer("/features/release_train")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        capabilities
            .pointer("/unavailable/combined_authorization")
            .is_none()
    );
    assert!(
        capabilities["unavailable"]["release_lifecycle_authorization"]
            .as_str()
            .unwrap()
            .contains("operator approval")
    );
    std::fs::create_dir(root.join(".critx")).unwrap();
    std::fs::write(
        root.join(".critx/workflow.json"),
        br#"{"catalog":["docs.json"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("docs.json"),
        br#"{"activity":"documentation","inputs":["chapter.md"]}"#,
    )
    .unwrap();
    for (k, b) in [
        (
            "chapter.md",
            include_bytes!("fixtures/lifecycle/chapter.md").as_slice(),
        ),
        ("spec.md", include_bytes!("fixtures/lifecycle/spec.md")),
        ("plan.json", include_bytes!("fixtures/lifecycle/plan.json")),
        (
            "release.json",
            include_bytes!("fixtures/lifecycle/release.json"),
        ),
        (
            "critx-guidelines.lock",
            include_bytes!("../../../critx-guidelines.lock"),
        ),
    ] {
        std::fs::write(root.join(k), b).unwrap();
    }
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "--", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "baseline",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    std::fs::write(root.join("chapter.md"), b"Edited chapter.").unwrap();
    for args in [
        vec!["config", "critx.targetBranch", "HEAD"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qam",
            "chapter",
        ],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    let quick = result(root, &["work", "quick", "--work-id", "quick"]);
    assert_eq!(
        quick["selection"]["activities"],
        serde_json::json!(["documentation"])
    );
    assert_eq!(
        quick["selection"]["base"]["target"],
        "refs/remotes/origin/main"
    );
    assert_eq!(quick["selection"]["base"]["target_source"], "default");
    assert_eq!(quick["selection"]["base"]["target_kind"], "ref");
    assert!(
        quick["selection"]["context"]["triggers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t
                .as_str()
                .unwrap()
                .contains("no configured target; local policy commit"))
    );
    assert_ne!(
        quick["selection"]["base_commit"],
        quick["selection"]["observed_commit"]
    );
    assert_eq!(
        quick["selection"]["changed"],
        serde_json::json!(["chapter.md"])
    );
    let config = tempfile::tempdir().unwrap();
    let host = config.path().join("critx-workflow");
    std::fs::create_dir(&host).unwrap();
    let pins = host.join("targets.json");
    let bytes = serde_json::json!({
        (root.canonicalize().unwrap().to_str().unwrap()): quick["selection"]["base_commit"]
    })
    .to_string();
    std::fs::write(&pins, &bytes).unwrap();
    let redirected = |dir: &Path| {
        Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .envs(git_env::ENV)
            .current_dir(root)
            .env("XDG_CONFIG_HOME", dir)
            .args(["work", "quick", "--work-id", "redirected"])
            .output()
            .must()
    };
    let out = redirected(config.path());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let base = &v["result"]["selection"]["base"];
    assert_eq!(base["target_kind"], "commit", "{v}");
    assert_eq!(base["target_source"], "operator");
    assert_eq!(base["target_file"], "critx-workflow/targets.json");
    assert_eq!(
        base["target_file_sha256"],
        critx_wire::sha256_hex(bytes.as_bytes()).as_str()
    );
    assert_eq!(out.stderr, b"");
    std::fs::write(&pins, "{}").unwrap();
    let refusal: Value = serde_json::from_slice(&redirected(config.path()).stdout).unwrap();
    assert!(
        refusal["error"]["message"]
            .as_str()
            .unwrap()
            .contains("critx-workflow/targets.json")
    );
    let refusal: Value = serde_json::from_slice(&redirected(root).stdout).unwrap();
    assert!(
        refusal["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside workspace")
    );
    std::fs::write(root.join("README.md"), b"unknown impact").unwrap();
    let native = result(
        root,
        &["work", "quick", "--base", "HEAD", "--work-id", "unknown"],
    );
    assert_eq!(native["selection"]["base"]["source"], "explicit");
    assert_eq!(native["selection"]["base"]["outside_target"], true);
    assert!(
        !native["selection"]["context"]["triggers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        native["selection"]["activities"],
        serde_json::json!(["native-portable"])
    );
    std::fs::remove_file(root.join("README.md")).unwrap();
    let lock = root.join("critx-guidelines.lock");
    let original = std::fs::read(&lock).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["inventory_sha256"] = "00".repeat(32).into();
    std::fs::write(&lock, changed.to_string()).unwrap();
    let selected = result(root, &["work", "quick", "--work-id", "presentation"]);
    assert_eq!(
        selected["selection"]["activities"],
        serde_json::json!(["documentation"])
    );
    assert!(
        git_env::run(|git| git
            .current_dir(root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "lock inventory",
                "--",
                "critx-guidelines.lock"
            ])
            .status())
        .success()
    );
    let committed = result(
        root,
        &[
            "work",
            "quick",
            "--base",
            "HEAD",
            "--work-id",
            "committed-lock",
        ],
    );
    assert_eq!(
        committed["selection"]["changed"],
        serde_json::json!(["critx-guidelines.lock"])
    );
    assert_eq!(
        committed["selection"]["activities"],
        serde_json::json!(["documentation"])
    );
    changed["commit"] = "1".repeat(40).into();
    std::fs::write(&lock, changed.to_string()).unwrap();
    for committed in [false, true] {
        if committed {
            assert!(
                git_env::run(|git| git
                    .current_dir(root)
                    .args([
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=f@example.invalid",
                        "-c",
                        "commit.gpgsign=false",
                        "commit",
                        "-qm",
                        "lock commit",
                        "--",
                        "critx-guidelines.lock"
                    ])
                    .status())
                .success()
            );
        }
        let out = cli(root, &["work", "quick", "--base", "HEAD"]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("policy input: critx-guidelines.lock")
        );
    }
    std::fs::write(&lock, original).unwrap();
    assert!(!root.join(".critx/work/quick/plan").exists());
    let change = result(root, &["work", "change", "spec.md", "--work-id", "spec"]);
    assert!(
        change["selection"]["activities"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("trace"))
    );
    assert!(change["undeclared"]["REQ-DOC-1"].is_array());
    assert_eq!(change["examination"]["format"], "critx.examination/1");
    let mut large: Value =
        serde_json::from_slice(include_bytes!("fixtures/lifecycle/plan.json")).unwrap();
    large["scope"]["outputs"] = serde_json::json!(
        (0..299)
            .map(|i| format!("file-{i}.txt"))
            .chain(std::iter::once("chapter.md".to_owned()))
            .collect::<Vec<_>>()
    );
    for i in 0..299 {
        std::fs::write(root.join(format!("file-{i}.txt")), format!("content {i}")).unwrap();
    }
    std::fs::write(root.join("plan.json"), serde_json::to_vec(&large).unwrap()).unwrap();
    let plan = result(root, &["work", "mission", "plan.json"]);
    assert_eq!(plan["dispatched"], false);
    let first = result(root, &["review", "chapter"]);
    let second = result(root, &["review", "chapter"]);
    assert_ne!(first["review"]["sha256"], second["review"]["sha256"]);
    assert_eq!(
        std::fs::read(root.join("chapter.md")).unwrap(),
        b"Edited chapter."
    );
    let decision = result(root, &["decide", "chapter"]);
    assert_eq!(decision["state"], "blocked");
    assert!(
        root.join(decision["snapshot"]["key"].as_str().unwrap())
            .is_file()
    );
    let manifest = std::fs::read(root.join(decision["snapshot"]["key"].as_str().unwrap())).unwrap();
    assert_eq!(
        decision["snapshot"]["sha256"],
        critx_wire::sha256_hex(&manifest).to_string()
    );
    let rows = critx_wire::read_inventory(&manifest, &Default::default()).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.key.as_str().starts_with("file-"))
            .count(),
        299
    );
    assert!(rows.iter().any(|r| r.key.as_str() == "chapter.md"
        && r.sha256 == critx_wire::sha256_hex(b"Edited chapter.")));
    assert!(!cli(root, &["run", "chapter"]).status.success());
    let candidate = result(root, &["work", "release", "release.json"]);
    assert_eq!(candidate["cells"], 1);
    let promoted = result(root, &["work", "release", "--promote", "product"]);
    assert_ne!(candidate["plan"], promoted["plan"]);
    assert!(
        !cli(
            root,
            &[
                "authorize",
                "product",
                "--effect",
                "publish",
                "--owner",
                "plan.json"
            ]
        )
        .status
        .success()
    );
    let mut combined: Value =
        serde_json::from_slice(include_bytes!("fixtures/lifecycle/release.json")).unwrap();
    combined["work_id"] = "combined".into();
    combined["release"]["scope"] = "combined".into();
    combined["release"]["train"] = "train.json".into();
    combined["scope"]["outputs"]
        .as_array_mut()
        .unwrap()
        .push("train.json".into());
    let mut commits = serde_json::Map::new();
    let mut cells = vec![];
    for i in 0..6 {
        let repo = format!("product-{i}");
        let dir = root.join(&repo);
        std::fs::create_dir(&dir).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                &repo,
            ],
            vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            assert!(git_env::run(|git| git.args(args).current_dir(&dir).status()).success());
        }
        let head = git_env::run(|git| git.args(["rev-parse", "HEAD"]).current_dir(&dir).output());
        commits.insert(
            repo.clone(),
            String::from_utf8(head.stdout).unwrap().trim().into(),
        );
        let mut cell = combined["cells"][0].clone();
        cell["units"] = serde_json::json!([repo]);
        cells.push(cell);
    }
    combined["observed_commits"] = commits.into();
    combined["cells"] = cells.into();
    std::fs::write(
        root.join("combined.json"),
        serde_json::to_vec(&combined).unwrap(),
    )
    .unwrap();
    let c = result(root, &["work", "release", "combined.json"]);
    assert_eq!(c["cells"], 1);
    let frozen: Value = serde_json::from_slice(
        &std::fs::read(root.join(c["plan"]["key"].as_str().unwrap())).unwrap(),
    )
    .unwrap();
    assert_eq!(frozen["observed_commits"].as_object().unwrap().len(), 6);
    assert_eq!(frozen["cells"][0]["units"].as_array().unwrap().len(), 6);
}

#[test]
fn environment_script_cannot_approve_a_frozen_plan() {
    use serde_json::json;
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    std::fs::create_dir(root.join(".critx")).unwrap();
    std::fs::write(
        root.join(".critx/workflow.json"),
        br#"{"family_map":"map.json"}"#,
    )
    .unwrap();
    let map = br#"{"p/m":"family"}"#;
    std::fs::write(root.join("map.json"), map).unwrap();
    std::fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )
    .unwrap();
    let mut plan: Value =
        serde_json::from_slice(include_bytes!("fixtures/lifecycle/plan.json")).unwrap();
    plan["routes"][0]["reviewer"] = json!({"provider":"p","model":"m","family":"family","family_map":critx_wire::Bytes::of(critx_wire::Key::parse("map.json").unwrap(),map)});
    std::fs::write(root.join("plan.json"), serde_json::to_vec(&plan).unwrap()).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        assert!(git_env::run(|git| git.current_dir(root).args(args).status()).success());
    }
    // A base-selected map is required even if a plan cites identical bytes at another tracked key.
    std::fs::write(root.join("other.json"), map).unwrap();
    let mut alternate = plan.clone();
    alternate["routes"][0]["reviewer"]["family_map"]["key"] = "other.json".into();
    std::fs::write(root.join("alternate.json"), alternate.to_string()).unwrap();
    let refusal = cli(root, &["work", "mission", "alternate.json"]);
    assert!(!refusal.status.success());
    let refusal: Value = serde_json::from_slice(&refusal.stdout).unwrap();
    assert_eq!(refusal["error"]["where"]["pointer"], "/routes");
    let harness = d.path().join(if cfg!(windows) {
        "harness.cmd"
    } else {
        "harness"
    });
    let run = |verdict: &str| {
        let answer = json!({"verdict":verdict,"findings":if verdict=="approve"{json!([])}else{json!([{"id":"f","target":"plan","issue":"scope","action":"narrow it"}])}});
        let ev = json!({"type":"message_end","message":{"role":"assistant","model":"m","provider":"p","stopReason":"stop","content":[{"type":"text","text":answer.to_string()}]}});
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&harness, format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", ev)).unwrap();
            std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(&harness, format!("@echo off\r\necho {ev}\r\n")).unwrap();
        let config = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .envs(git_env::ENV)
            .current_dir(root)
            .env("XDG_CONFIG_HOME", config.path())
            .args(["work", "mission", "plan.json"])
            .env("CRITX_CRITIC_OMP", &harness)
            .env("CRITX_CRITIC_MODEL", "p/m")
            .output()
            .must();
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{v}");
        v["result"].clone()
    };
    let first = run("approve");
    assert_eq!(
        first["critic"],
        json!({"state":"unavailable","reason":"no admitted critic attached"})
    );
    assert!(!root.join(".critx/work/chapter/run").exists());
    let mut conflicted = plan.clone();
    conflicted["work_id"] = json!("conflict");
    conflicted["routes"][0]["author"] = plan["routes"][0]["reviewer"].clone();
    std::fs::write(
        root.join("conflict.json"),
        serde_json::to_vec(&conflicted).unwrap(),
    )
    .unwrap();
    let conflict = result(root, &["work", "mission", "conflict.json"]);
    assert!(
        conflict["route_conflicts"][0]
            .as_str()
            .unwrap()
            .contains("share family")
    );
    assert!(!root.join(".critx/work/conflict/run").exists());
}

#[test]
fn changed_blob_comparison_does_not_invoke_repository_filters() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    std::fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )
    .unwrap();
    std::fs::write(root.join("input.txt"), "old").unwrap();
    std::fs::write(root.join(".gitattributes"), "input.txt filter=fixture\n").unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        vec![
            "config",
            "filter.fixture.clean",
            "echo invoked >filter-invoked; cat",
        ],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    std::fs::write(root.join("input.txt"), "changed").unwrap();
    let r = result(root, &["work", "quick", "--work-id", "filtered"]);
    assert_eq!(r["selection"]["changed"], serde_json::json!(["input.txt"]));
    assert!(!root.join("filter-invoked").exists());
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join(".critx/work/trap")).unwrap();
        let out = cli(root, &["work", "quick", "--work-id", "trap"]);
        assert!(!out.status.success());
        assert_eq!(outside.path().read_dir().unwrap().count(), 0);
    }
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn native_capture_is_a_cli_command() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("input"), b"observed").unwrap();
    let o = cli(
        d.path(),
        &[
            "native",
            "capture",
            "--id",
            "input",
            "--format",
            "text/plain",
            "--file",
            "input",
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8(o.stdout).unwrap().contains("input"));
}
#[cfg(all(
    feature = "native-database",
    target_os = "linux",
    target_arch = "x86_64"
))]
#[test]
fn database_sqlite_build_is_a_cli_command() {
    let d = tempfile::tempdir().unwrap();
    let o = cli(d.path(), &["database", "sqlite-build"]);
    assert!(o.status.success());
    let record: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(
        record["source_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
}
#[test]
fn privacy_scan_uses_tracked_working_files_and_distinct_exit_codes()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let host = concat!("machine", ".lan");
    std::fs::write(root.join("tracked"), "regen.local-executable")?;
    std::fs::write(root.join("deleted"), host)?;
    std::fs::write(root.join("untracked"), host)?;
    for args in [&["init", "-q"][..], &["add", "tracked", "deleted"]] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    std::fs::remove_file(root.join("deleted"))?;
    let clean = cli(root, &["privacy", "--scan"]);
    assert_eq!(clean.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&clean.stdout)?;
    assert_eq!(report.get("clean"), Some(&Value::Bool(true)));
    std::fs::write(root.join("tracked"), host)?;
    let found = cli(root, &["privacy", "--scan"]);
    assert_eq!(found.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&found.stdout)?;
    assert_eq!(
        report.pointer("/findings/0/path").and_then(Value::as_str),
        Some("tracked")
    );
    assert!(!report.to_string().contains(host) && found.stderr.is_empty());
    assert!(
        cli(root, &["privacy", "--scan", "--exclude", "tracked"])
            .status
            .success()
    );
    for args in [
        &["privacy", "--scan", "tracked"][..],
        &["privacy", "--scan", "--output", "out"],
        &["privacy", "--scan", "--restricted", "private"],
        &["privacy", "--scan", "--allow", ".*"],
        &["privacy", "tracked", "--exclude", "tracked"],
        &["privacy", "--allow", host],
        &["privacy"],
    ] {
        let refused = cli(root, args);
        assert_eq!(refused.status.code(), Some(2));
        assert_eq!(refused.stdout, b"");
        assert!(!String::from_utf8_lossy(&refused.stderr).contains(host));
    }
    assert!(!root.join("out").exists() && !root.join("private").exists());
    Ok(())
}

#[test]
fn dossier_example_command_lines() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("examples");
    std::fs::create_dir_all(&dir).unwrap();
    for f in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples"))
        .unwrap()
        .flatten()
    {
        if f.file_type().unwrap().is_file() {
            std::fs::copy(f.path(), dir.join(f.file_name())).unwrap();
        }
    }
    for args in [
        vec![
            "privacy",
            "examples/privacy-illustrative.json",
            "--output",
            "public",
            "--restricted",
            "restricted",
        ],
        vec!["assurance-check", "examples/assurance-illustrative.json"],
        vec!["dossier-review", "examples/assurance-illustrative.json"],
        vec!["evaluate", "examples/evaluation-illustrative.json"],
    ] {
        let o = cli(d.path(), &args);
        #[cfg(windows)]
        if args[0] == "privacy" {
            assert!(!o.status.success());
            assert!(
                String::from_utf8_lossy(&o.stderr)
                    .contains("restricted mapping requires owner-only filesystem permissions")
            );
            assert!(!d.path().join("restricted").exists() && !d.path().join("public").exists());
            continue;
        }
        assert!(
            o.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            serde_json::from_slice::<Value>(&o.stdout)
                .unwrap()
                .is_object()
        );
    }
}

#[test]
fn coordinating_directory_classifies_each_product_under_its_own_base() -> std::io::Result<()> {
    use serde_json::json;
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let mut plan: Value =
        serde_json::from_slice(include_bytes!("fixtures/lifecycle/plan.json")).unwrap();
    for name in ["first", "second"] {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join(".critx")).unwrap();
        std::fs::write(
            dir.join("critx-guidelines.lock"),
            include_bytes!("../../../critx-guidelines.lock"),
        )
        .unwrap();
        std::fs::write(
            dir.join(".critx/workflow.json"),
            br#"{"path_floors":{"protected/**":"severe"}}"#,
        )?;
        for argv in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                name,
            ],
            vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            assert!(git_env::run(|git| git.args(argv).current_dir(&dir).status()).success());
        }
        let head = git_env::run(|git| git.args(["rev-parse", "HEAD"]).current_dir(&dir).output());
        plan["observed_commits"][name] = json!(String::from_utf8(head.stdout).unwrap().trim());
    }
    std::fs::create_dir(root.join("second/protected")).unwrap();
    std::fs::write(root.join("second/protected/file"), b"change").unwrap();
    let extra = root.join("unnamed");
    std::fs::create_dir(&extra).unwrap();
    assert!(git_env::run(|git| git.args(["init", "-q"]).current_dir(&extra).status()).success());
    let mut missing = plan.clone();
    missing["criteria"][0]["subject"] = json!("unnamed/chapter.md");
    missing["scope"]["outputs"]
        .as_array_mut()
        .unwrap()
        .push(json!("unnamed/chapter.md"));
    std::fs::write(root.join("unnamed.json"), missing.to_string()).unwrap();
    let refused = cli(root, &["work", "mission", "unnamed.json"]);
    assert!(String::from_utf8_lossy(&refused.stdout).contains("checkout not named"));
    std::fs::write(root.join("plan.json"), plan.to_string()).unwrap();
    let frozen = result(
        root,
        &["work", "mission", "plan.json", "--repo-base", "second=HEAD"],
    );
    let bytes = std::fs::read(root.join(frozen["plan"]["key"].as_str().unwrap())).unwrap();
    let p: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(p.pointer("/context/risk_class"), Some(&json!("severe")));
    assert!(
        p["context"]["triggers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t
                .as_str()
                .unwrap()
                .contains("second: protected/**: protected/file"))
    );
    let work = critx_workflow::RepositoryRoot::open_absolute(root).unwrap();
    let h = critx_workflow::lifecycle::open(&work, "chapter").unwrap();
    let baseline = h.baseline().unwrap();
    let class: Value = serde_json::from_slice(
        baseline
            .iter()
            .find(|(k, _)| k.as_str().contains("/classification/"))
            .unwrap()
            .1,
    )
    .unwrap();
    assert!(
        p["context"]["triggers"]
            .as_array()
            .unwrap()
            .contains(&json!("unclassified: chapter.md"))
    );
    assert_eq!(class["base_commits"], plan["observed_commits"]);
    assert!(git_env::run(|git| git.args(["init", "-q"]).current_dir(root).status()).success());
    assert!(
        h.dispatch_basis()
            .unwrap_err()
            .to_string()
            .contains("checkout not named")
    );
    assert_eq!(
        class["repositories"]["first"]["base"]["source"],
        "merge-base"
    );
    assert_eq!(
        class["repositories"]["second"]["base"]["source"],
        "explicit"
    );
    drop(h);
    let decision = result(root, &["decide", "chapter"]);
    assert_eq!(decision["observed_commits"], plan["observed_commits"]);
    for name in ["first", "second"] {
        assert_eq!(
            decision["classification_anchors"][name],
            json!({"target_source":"default","target_kind":"ref",
            "policy_commit":class["repositories"][name]["base"]["policy_commit"]})
        );
    }
    assert!(
        decision["reason"]
            .as_str()
            .unwrap()
            .contains("Work was classified by local policy.")
    );
    Ok(())
}

#[cfg(all(feature = "durable-release", unix))]
#[test]
fn release_help_distinguishes_operator_approval() {
    let o = Command::new(env!("CARGO_BIN_EXE_critx-workflow-release"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(
        String::from_utf8(o.stdout)
            .unwrap()
            .contains("operator approval, not a lifecycle authorization")
    );
}

/// What cannot admit a send: each file offered as an answer, and the round's answer in a build or
/// session without the round's journal. Each names the commands to run and records nothing.
#[test]
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "J-TEST: each refusal is one assertion over the command's output"
)]
fn authorize_refuses_what_cannot_admit_a_send_and_names_the_sheet_command() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let files = [
        (
            "grant.json",
            r#"{"format":"critx.release-authorization/1"}"#,
            "An earlier single-operation grant (critx.release-authorization/1) cannot allow anything in a release round.",
        ),
        (
            "answer.json",
            r#"{"format":"critx.release-authorization/2"}"#,
            "An answer record read from a file cannot be recorded",
        ),
        (
            "approval.json",
            r#"{"format":"critx-workflow.release-decision/1"}"#,
            "The approval of a one-file promotion cannot allow anything in a release round.",
        ),
        (
            "words.txt",
            "Allow everything.",
            "A file offered as the owner's answer cannot be recorded as one.",
        ),
    ];
    for (name, body, said) in files {
        std::fs::write(root.join(name), body).unwrap();
        let o = cli(
            root,
            &[
                "authorize",
                "atlas-14",
                "--batch",
                "packages@7",
                "--allow",
                "--owner",
                name,
            ],
        );
        assert_eq!(o.status.code(), Some(2));
        let text = String::from_utf8(o.stdout).unwrap();
        assert!(text.starts_with(said), "{text}");
        for line in [
            "Nothing was recorded.",
            "run: critx-workflow authorize atlas-14\n",
            "the person types: critx-workflow authorize atlas-14 --batch packages@7 --allow",
            "An agent must not answer for the person.",
        ] {
            assert!(text.contains(line), "{line} missing in {text}");
        }
        let json = cli(
            root,
            &[
                "authorize",
                "atlas-14",
                "--effect",
                "tag@7",
                "--deny",
                "--json",
                "--owner",
                name,
            ],
        );
        let v: Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["command"], "authorize");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("critx-workflow authorize atlas-14 --effect tag@7 --deny")
        );
    }
    // No enrollment selected, or no round in this build: refused, nothing recorded.
    let o = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .current_dir(root)
        .env_remove("CRITX_RELEASE_STATE_DIR")
        .env_remove("CRITX_RELEASE_DATABASE_URL_FILE")
        .args([
            "authorize",
            "atlas-14",
            "--batch",
            "packages@7",
            "--allow",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(
        text.contains("select the release enrollment")
            || text.contains("release answers are unavailable in this build"),
        "{text}"
    );
    #[cfg(not(all(feature = "durable-release", unix)))]
    {
        let refusal: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            refusal.pointer("/error/code"),
            Some(&serde_json::json!("unavailable"))
        );
        assert!(
            refusal
                .pointer("/error/next")
                .and_then(Value::as_str)
                .is_some_and(|next| next.contains("--features durable-release"))
        );
    }
    assert!(!root.join(".critx").exists());
    // The conversation channel needs both the words and their time.
    let o = cli(
        root,
        &[
            "authorize",
            "atlas-14",
            "--batch",
            "packages@7",
            "--allow",
            "--word-stdin",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    // The help says who answers.
    let o = cli(root, &["authorize", "--help"]);
    let help = String::from_utf8(o.stdout).unwrap();
    assert!(
        help.contains("An agent must not answer for the person"),
        "{help}"
    );
    assert!(help.contains("not something it can check"), "{help}");
}

#[test]
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: fixture setup and the refusal's fields are assertions"
)]
fn work_release_critic_names_the_missing_registration() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    for (k, b) in [
        (
            "critx-guidelines.lock",
            include_bytes!("../../../critx-guidelines.lock").as_slice(),
        ),
        (
            "release.json",
            include_bytes!("fixtures/lifecycle/release.json"),
        ),
        ("chapter.md", b"chapter"),
    ] {
        std::fs::write(root.join(k), b).unwrap();
    }
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        assert!(git_env::run(|git| git.current_dir(root).args(args).status()).success());
    }
    result(root, &["work", "release", "release.json"]);
    let o = cli(
        root,
        &["work", "release", "--work-id", "product", "--critic"],
    );
    assert_eq!(o.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["code"], "critic_unavailable");
    assert_eq!(v["error"]["next"], "register_critic");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("No admitted independent critic is registered")
    );
}
