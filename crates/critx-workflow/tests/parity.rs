#![cfg(all(feature = "mcp", feature = "cli"))]
mod git_env;

mod mcp_client;

use mcp_client::{called, connect};
use serde_json::{Value, json};
use std::{error::Error, path::Path, time::Duration};
use tokio::time::timeout;
type TestResult = Result<(), Box<dyn Error>>;

const MARKER: &str = "UNIQUE-MARKER-9c41d7";

/// What the command prints, without its final newline, and its exit code.
fn cli(
    directory: &Path,
    config: &Path,
    arguments: &[&str],
) -> Result<(String, Option<i32>), Box<dyn Error>> {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .args(arguments)
        .current_dir(directory)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_STATE_HOME", config.join("state"))
        .output()?;
    let text = String::from_utf8(output.stdout)?;
    Ok((
        text.strip_suffix('\n').unwrap_or(&text).to_owned(),
        output.status.code(),
    ))
}

#[tokio::test]
async fn lifecycle_records_and_refusals_match() -> TestResult {
    let d = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let repo = d.path();
    for (k, b) in [
        (
            "critx-guidelines.lock",
            include_bytes!("../../../critx-guidelines.lock").as_slice(),
        ),
        ("plan.json", include_bytes!("fixtures/lifecycle/plan.json")),
        ("spec.md", include_bytes!("fixtures/lifecycle/spec.md")),
        ("chapter.md", b"chapter"),
        (
            "grant.json",
            br#"{"format":"critx.release-authorization/1"}"#,
        ),
        (
            "approval.json",
            br#"{"format":"critx-workflow.release-decision/1"}"#,
        ),
        (
            "answer.json",
            br#"{"format":"critx.release-authorization/2"}"#,
        ),
    ] {
        std::fs::write(repo.join(k), b)?;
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
        assert!(git_env::run(|git| git.current_dir(repo).args(args).status()).success());
    }
    assert!(
        git_env::run(|git| git
            .args(["clone", "-q", "--local", "--config", "core.autocrlf=false"])
            .arg(repo)
            .arg(other.path())
            .status())
        .success()
    );
    let config = tempfile::tempdir()?;
    let (client, child) =
        connect(&["--root".as_ref(), d.path().as_os_str()], config.path()).await?;
    for (args, tool, params) in [
        (
            vec!["capabilities"],
            "critx_workflow_capabilities",
            json!({}),
        ),
        (
            vec!["work", "quick", "--work-id", "quick"],
            "critx_workflow_work",
            json!({"profile":"quick","work_id":"quick"}),
        ),
        (
            vec!["work", "mission", "plan.json"],
            "critx_workflow_work",
            json!({"profile":"mission","source":"plan.json"}),
        ),
        (
            vec!["review", "chapter", "--inspect"],
            "critx_workflow_review",
            json!({"action":"inspect","work":"chapter"}),
        ),
        (
            vec!["review", "chapter"],
            "critx_workflow_review",
            json!({"action":"save","work":"chapter"}),
        ),
        (
            vec!["review", "chapter", "--inspect"],
            "critx_workflow_review",
            json!({"action":"inspect","work":"chapter"}),
        ),
        (
            vec!["decide", "chapter"],
            "critx_workflow_decide",
            json!({"work":"chapter"}),
        ),
        (
            vec!["decide", "chapter", "--owner", "answer"],
            "critx_workflow_decide",
            json!({"work":"chapter","owner":"answer"}),
        ),
        (
            vec![
                "authorize",
                "chapter",
                "--owner",
                "answer",
                "--effect",
                "effect",
                "--json",
            ],
            "critx_workflow_authorize",
            json!({"round":"chapter","owner":"answer","effects":["effect"]}),
        ),
        (
            vec![
                "authorize",
                "atlas-14",
                "--batch",
                "packages@7",
                "--allow",
                "--owner",
                "plan.json",
                "--json",
            ],
            "critx_workflow_authorize",
            json!({"round":"atlas-14","batch":"packages@7","answer":"allow","owner":"plan.json"}),
        ),
        (
            vec![
                "authorize",
                "atlas-14",
                "--effect",
                "tag@7",
                "--deny",
                "--corrections",
                "listed",
                "--owner",
                "grant.json",
                "--json",
            ],
            "critx_workflow_authorize",
            json!({"round":"atlas-14","effects":["tag@7"],"answer":"deny","corrections":"listed","owner":"grant.json"}),
        ),
        (
            vec![
                "authorize",
                "atlas-14",
                "--batch",
                "all@3",
                "--allow",
                "--owner",
                "approval.json",
                "--json",
            ],
            "critx_workflow_authorize",
            json!({"round":"atlas-14","batch":"all@3","answer":"allow","owner":"approval.json"}),
        ),
        (
            vec![
                "authorize",
                "atlas-14",
                "--batch",
                "held@3",
                "--allow",
                "--owner",
                "answer.json",
                "--json",
            ],
            "critx_workflow_authorize",
            json!({"round":"atlas-14","batch":"held@3","answer":"allow","owner":"answer.json"}),
        ),
        (
            vec!["guidelines", "update", "--from", "../policy"],
            "critx_workflow_guidelines_update",
            json!({"from":"../policy"}),
        ),
        (
            vec!["run", "absent"],
            "critx_workflow_run",
            json!({"work":"absent"}),
        ),
        (
            vec!["decide", "absent"],
            "critx_workflow_decide",
            json!({"work":"absent"}),
        ),
    ] {
        let (text, status) = cli(other.path(), config.path(), &args)?;
        let (actual, err) = called(&client, tool, params).await?;
        if args == ["review", "chapter", "--inspect"] {
            let inspection: Value = serde_json::from_str(&actual)?;
            let result = inspection.get("result").ok_or("missing result")?;
            assert_eq!(
                result
                    .pointer("/selection/criteria/0/condition")
                    .ok_or("missing condition")?,
                "The chapter is clear."
            );
            assert_eq!(
                result
                    .pointer("/units/0/unit/criterion")
                    .ok_or("missing criterion")?,
                "AC-1"
            );
            assert_eq!(
                result
                    .pointer("/units/0/unit/anchor/target/span/end")
                    .ok_or("missing end")?,
                7
            );
            assert_eq!(
                result.pointer("/units/0/side").ok_or("missing side")?,
                "after"
            );
            assert_eq!(result.get("unjudged").ok_or("missing unjudged")?, 1);
            let saved = repo.join(".critx/work/chapter/review/review-r1.json");
            if result.get("saved").ok_or("missing saved")?.is_null() {
                assert!(!saved.exists());
                assert_eq!(
                    result.pointer("/units/0/reason").ok_or("missing reason")?,
                    "no_publication"
                );
            } else {
                let bytes = std::fs::read(saved)?;
                assert_eq!(
                    result
                        .pointer("/saved/review/sha256")
                        .ok_or("missing sha256")?,
                    critx_wire::sha256_hex(&bytes).as_str()
                );
                assert_eq!(
                    result.pointer("/units/0/reason").ok_or("missing reason")?,
                    "never_judged"
                );
            }
        }
        if args == ["decide", "chapter"] {
            // With no published evidence, only the scope notice and journal reasons differ.
            let mut expected: Value = serde_json::from_str(&text)?;
            let reason = expected
                .pointer_mut("/result/reason")
                .ok_or("missing decision reason")?;
            let local = reason
                .as_str()
                .and_then(|r| r.strip_prefix("no admitted approving critic for this plan"))
                .ok_or("expected checkout critic reason")?;
            *reason = json!(format!(
                "no journal attached to confirm a critic approval{local} This decide does not read the journal’s runner, critic, dispatch, studio or attestation statements. For the checkout’s decision, run critx-workflow decide WORK in the checkout that saved the review."
            ));
            let reason = expected
                .pointer_mut("/result/results/AC-1/reason")
                .ok_or("missing criterion reason")?;
            assert_eq!(*reason, "no admitted approving critic for this plan");
            *reason = json!("no journal attached to confirm a critic approval");
            assert_eq!(serde_json::from_str::<Value>(&actual)?, expected);
        } else {
            assert_eq!(actual, text);
        }
        if matches!(tool, "critx_workflow_work" | "critx_workflow_review")
            || args == ["decide", "chapter"]
        {
            assert_eq!(status, Some(0), "{text}");
        }
        assert_eq!(err, status != Some(0));
    }
    for root in [repo, other.path()] {
        std::fs::write(
            root.join("chapter.md"),
            include_bytes!("fixtures/lifecycle/chapter.md"),
        )?;
    }
    let change = json!({"profile":"change","source":"spec.md","work_id":"change"});
    let (_, status) = cli(
        other.path(),
        config.path(),
        &["work", "change", "spec.md", "--work-id", "change"],
    )?;
    assert_eq!(status, Some(0));
    let (text, err) = called(&client, "critx_workflow_work", change).await?;
    assert!(!err, "{text}");
    let inspect = || {
        called(
            &client,
            "critx_workflow_review",
            json!({"action":"inspect","work":"change"}),
        )
    };
    let (text, err) = inspect().await?;
    assert!(!err, "{text}");
    let (expected, status) = cli(
        other.path(),
        config.path(),
        &["review", "change", "--inspect"],
    )?;
    assert_eq!(status, Some(0));
    assert_eq!(text, expected);
    let view: Value = serde_json::from_str(&text)?;
    let selection = view
        .pointer("/result/selection")
        .ok_or("missing selection")?;
    assert_eq!(
        selection
            .pointer("/requirement_sets/0/requirements/0/id")
            .ok_or("missing id")?,
        "REQ-DOC-1"
    );
    let units = view.pointer("/result/units").ok_or("missing units")?;
    assert_eq!(units.pointer("/0/side").ok_or("missing side")?, "before");
    assert_eq!(
        units.pointer("/0/input/commit").ok_or("missing commit")?,
        selection.get("base_commit").ok_or("missing base_commit")?
    );
    assert_eq!(
        units
            .pointer("/0/unit/item_sha256")
            .ok_or("missing item_sha256")?,
        critx_wire::sha256_hex(b"chapter").as_str()
    );
    assert_eq!(units.pointer("/1/side").ok_or("missing side")?, "after");
    assert_eq!(
        units.pointer("/1/input").ok_or("missing input")?,
        &json!({"key":"chapter.md"})
    );
    let key = selection
        .pointer("/requirements/0/key")
        .and_then(Value::as_str)
        .ok_or("requirements")?;
    std::fs::write(repo.join(key), b"{}")?;
    let (text, err) = inspect().await?;
    assert!(err, "{text}");
    assert_eq!(
        serde_json::from_str::<Value>(&text)?
            .pointer("/error/where/key")
            .ok_or("error key")?,
        key
    );
    // A bare request over MCP never records: it names the commands that show and answer the sheet.
    let (bare, err) = called(
        &client,
        "critx_workflow_authorize",
        json!({"round":"atlas-14","batch":"packages@7","answer":"allow"}),
    )
    .await?;
    assert!(err);
    let bare: Value = serde_json::from_str(&bare)?;
    let message = bare
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        message.starts_with("A request over this connection cannot record a release answer")
            && message.contains("critx-workflow authorize atlas-14 --batch packages@7 --allow")
            && message.contains("An agent must not answer for the person."),
        "{bare}"
    );
    use critx_workflow::agents::records::{AgentRecordKind, Config};
    let spec = AgentRecordKind::Config.native_spec(&[]);
    let content=json!({"format":"critx-native/2","kind":spec.kind,"record_id":"agents","schema":{"id":spec.schema_id,"sha256":spec.schema_sha256},"producer":{"package":"fixture","version":"0.2.0"},"canonical_release":"Hephaestus","required_capabilities":[],"payload":Config::empty()}).to_string();
    for (kind, bytes, expected) in [
        ("agent_config", content.as_str(), true),
        ("agent_role", &content, false),
        ("agent_config", MARKER, false),
    ] {
        std::fs::write(other.path().join("native.json"), bytes)?;
        let (cli, status) = cli(
            other.path(),
            config.path(),
            &["native-validate", "--kind", kind, "native.json"],
        )?;
        let (mcp, err) = called(
            &client,
            "critx_native_validate",
            json!({"kind":kind,"content":bytes}),
        )
        .await?;
        assert_eq!(cli, mcp);
        assert_eq!(status == Some(0), expected, "{cli}");
        assert_eq!(err, !expected);
    }
    client.cancel().await?;
    assert!(
        timeout(Duration::from_secs(5), child.wait_with_output())
            .await??
            .status
            .success()
    );
    Ok(())
}

#[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
async fn compare_lookup(backend: &str) -> TestResult {
    use std::{ffi::OsStr, os::unix::fs::PermissionsExt};
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let path = root.path().join("memory");
    let attach = [
        "--native",
        "--root",
        path.to_str().ok_or("fixture")?,
        "--mission",
        "space",
        "--session",
        "replay",
        "--store",
        "domain",
        "--store",
        "team",
        "--entry",
        "sample",
        "--backend",
        backend,
    ];
    let run = |cmd: &str, request: Option<&Value>| -> Result<Value, Box<dyn Error>> {
        let mut cli = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
        cli.args(["memory", cmd])
            .args(attach)
            .current_dir(root.path())
            .env_remove("OMP_PROFILE")
            .env_remove("PI_PROFILE")
            .env_remove("CRITX_NATIVE_MEMORY")
            .env_remove("CRITX_MEMORY_MODE");
        if let Some(request) = request {
            std::fs::write(root.path().join("query.json"), request.to_string())?;
            cli.args(["--request", "query.json"]);
        }
        let output = cli.output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let init = run("init", None)?;
    let initial = run("request", Some(&json!({"action":"head"})))?;
    let body = "Reject repeated samples.\n";
    let add = json!({
        "action":"add", "expected":initial.pointer("/value/head"), "request":"add-sample",
        "entry":{"id":"sample","revision":1,"parents":[],"kind":"convention","title":"Telemetry",
            "author":init.pointer("/value/owner"),"created":1,"changed":1,"sources":[],"sensitivity":"repository",
            "validity":{"not_before":0,"expires":u64::MAX,"revoked":false},
            "body":{"kind":"held","digest":critx_wire::Digest::from_bytes(body.as_bytes())}},
        "content":body
    });
    let receipt = run("request", Some(&add))?;
    let inspect = json!({"action":"lookup","layers":[{"store":"domain"},{"store":"team"}],
        "query":{"kind":"inspect","entry":"sample"}});
    let expected = run("request", Some(&inspect))?;
    assert_eq!(expected.pointer("/value/content"), Some(&json!(body)));
    assert_eq!(
        expected.pointer("/value/layers/0/selected"),
        receipt.pointer("/value/receipt/head")
    );
    let mut args = vec![
        OsStr::new("--root"),
        root.path().as_os_str(),
        OsStr::new("--memory"),
    ];
    args.extend(attach.iter().map(OsStr::new));
    let (client, child) = connect(&args, root.path()).await?;
    let (actual, error) = called(
        &client,
        "critx_memory",
        json!({"request":inspect.to_string()}),
    )
    .await?;
    assert!(!error);
    assert_eq!(
        expected.get("value"),
        Some(&serde_json::from_str::<Value>(&actual)?)
    );
    let search = json!({"action":"lookup","layers":[{"store":"team"},{"store":"domain"}],
        "query":{"kind":"search","literal":"repeated","limit":200}});
    let (result, error) = called(
        &client,
        "critx_memory",
        json!({"request":search.to_string()}),
    )
    .await?;
    assert!(!error);
    let page: Value = serde_json::from_str(&result)?;
    assert_eq!(page.get("held"), Some(&json!(false)));
    assert_eq!(page.pointer("/layers/0/disposition"), Some(&json!("empty")));
    assert_eq!(page.pointer("/layers/1/disposition"), Some(&json!("ready")));
    assert_eq!(page.pointer("/hits/0/store"), Some(&json!("domain")));
    client.cancel().await?;
    assert!(child.wait_with_output().await?.status.success());
    Ok(())
}

#[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn memory_lookup_parity() -> TestResult {
    compare_lookup("file").await?;
    #[cfg(feature = "sqlite-store")]
    compare_lookup("sqlite").await?;
    Ok(())
}

#[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn memory_bindings_match_only_with_the_operator_attachment() -> TestResult {
    let root = tempfile::tempdir()?;
    let state = tempfile::tempdir()?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(state.path(), std::fs::Permissions::from_mode(0o700))?;
    let memory = state.path().join("memory");
    let memory = memory.to_str().ok_or("non UTF8 fixture")?;
    let attach = [
        "--native",
        "--root",
        memory,
        "--mission",
        "mission",
        "--session",
        "session",
        "--store",
        "curated",
        "--entry",
        "note",
        "--backend",
        "file",
    ];
    let request = json!({"request":"{\"action\":\"bindings\"}"});
    std::fs::write(
        root.path().join("request.json"),
        request["request"].as_str().unwrap(),
    )?;
    let run = |cmd: &str, extra: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .args(["memory", cmd])
            .args(attach)
            .args(extra)
            .current_dir(root.path())
            .env_remove("OMP_PROFILE")
            .env_remove("PI_PROFILE")
            .env_remove("CRITX_NATIVE_MEMORY")
            .env_remove("CRITX_MEMORY_MODE")
            .output()
    };
    let init = run("init", &[])?;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let bindings = run("request", &["--request", "request.json"])?;
    assert!(bindings.status.success());
    let expected: Value = serde_json::from_slice(&bindings.stdout)?;
    for attached in [false, true] {
        let mut args = vec!["--root".as_ref(), root.path().as_os_str()];
        if attached {
            args.push("--memory".as_ref());
            args.extend(attach.iter().map(|s| std::ffi::OsStr::new(s)));
        }
        let (client, child) = connect(&args, state.path()).await?;
        let (value, err) = called(&client, "critx_memory", request.clone()).await?;
        let value: Value = serde_json::from_str(&value)?;
        assert_eq!(err, !attached);
        if attached {
            assert_eq!(value, expected["value"]);
        } else {
            assert_eq!(value["error"], "memory_unavailable");
        }
        client.cancel().await?;
        assert!(child.wait_with_output().await?.status.success());
    }
    Ok(())
}
