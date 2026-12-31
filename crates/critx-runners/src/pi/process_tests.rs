#![cfg(unix)]
use super::{PiMode, PiRunner, PiSignal};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
use tempfile::{TempDir, tempdir};

type Test = Result<(), Box<dyn std::error::Error>>;
fn fixture(body: &str, mode: PiMode) -> io::Result<(TempDir, PiRunner)> {
    let root = tempdir()?;
    let executable = root.path().join("pi");
    fs::write(&executable, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let mut runner = PiRunner::new(executable, root.path().to_owned(), mode);
    runner.timeout = Duration::from_secs(3);
    runner.grace = Duration::from_millis(150);
    Ok((root, runner))
}

#[test]
fn invalid_launch_inputs_are_distinct_from_exceeded_ceilings() -> Test {
    let (_root, mut runner) = fixture("exit 99", PiMode::ReadOnly)?;
    let second = Duration::from_secs(1);
    for (prompt, output_limit, timeout) in [
        ("", 1, second),
        (" \t\n", 1, second),
        ("prompt", 0, second),
        ("prompt", 1, Duration::ZERO),
    ] {
        runner.output_limit = output_limit;
        runner.timeout = timeout;
        assert!(matches!(
            runner.start(prompt),
            Err(crate::Error::Refused {
                code: "pi_refused",
                ..
            })
        ));
    }
    let long = "x".repeat(super::MAX_PROMPT + 1);
    for (prompt, output_limit, timeout, expected) in [
        (long.as_str(), 1, second, "pi.prompt_bytes"),
        ("prompt", super::MAX_BYTES + 1, second, "pi.output_limit"),
        ("prompt", 1, Duration::from_hours(25), "pi.timeout_ns"),
    ] {
        runner.output_limit = output_limit;
        runner.timeout = timeout;
        assert!(matches!(
            runner.start(prompt),
            Err(crate::Error::Limit { budget, observed, ceiling, .. })
                if budget == expected && observed > ceiling
        ));
    }
    Ok(())
}

#[test]
fn isolated_prompt_is_data_and_output_is_bounded() -> Test {
    let (_root, mut runner) = fixture(
        r#"
        printf '%s\n' "$@"
        printf 'memory=%s hooks=%s\n' "$CRITX_MEMORY_MODE" "$CRITX_HOOKS"
        if env | grep -q '^GIT_'; then exit 99; fi
        cat
        printf 'diagnostic' >&2
    "#,
        PiMode::ReadOnly,
    )?;
    let result = runner.run("--model @example")?;
    assert!(result.status.success());
    let out = String::from_utf8(result.stdout)?;
    for arg in [
        "--offline",
        "--no-skills",
        "--no-extensions",
        "--no-prompt-templates",
        "--no-mcp",
        "--no-session",
        "--no-context-files",
        "--no-approve",
        "-p",
        "--tools",
        "read,grep,find,ls",
        "--model @example",
        "memory=none hooks=off",
    ] {
        assert!(out.lines().any(|s| s == arg), "missing {arg}");
    }
    assert_eq!(result.stderr, b"diagnostic");
    assert!(result.sessions.is_empty());
    runner.output_limit = 5;
    let detail = runner
        .run("hello")
        .err()
        .ok_or("expected refusal")?
        .diagnostic();
    assert_eq!(
        detail.get("budget"),
        Some(&serde_json::json!("pi.stream_bytes"))
    );
    assert_eq!(detail.get("observed"), Some(&serde_json::json!(6)));
    assert_eq!(detail.get("ceiling"), Some(&serde_json::json!(5)));
    Ok(())
}

#[test]
fn rpc_and_json_have_isolated_session_output() -> Test {
    let (_root, mut runner) = fixture(
        r#"
        while [ "$#" -gt 0 ]; do
            case "$1" in
                --session-dir) shift; dir=$1 ;;
                --agent-dir) shift; agent=$1 ;;
                --mode) shift; mode=$1 ;;
            esac
            shift
        done
        test "$agent" != "$dir"
        mkdir "$dir/--project--"
        printf '%s\n' '{"type":"session","version":3,"id":"s","timestamp":"2026-01-02T03:04:05Z","cwd":"/project"}' > "$dir/--project--/s.jsonl"
        printf '%s' "$mode" >&2
        cat
    "#,
        PiMode::Rpc,
    )?;
    let result = runner.run("line\n\"payload\"")?;
    assert!(result.status.success());
    assert_eq!(result.stderr, b"rpc");
    let payload: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(
        payload.get("type").and_then(serde_json::Value::as_str),
        Some("prompt")
    );
    assert_eq!(result.sessions.len(), 1);
    assert_eq!(result.sessions.first().ok_or("session")?.session_id, "s");
    runner.mode = PiMode::Json;
    assert_eq!(runner.run("prompt")?.stderr, b"json");
    let (_root, bad) = fixture(
        r#"while [ "$1" != "--session-dir" ]; do shift; done; echo '{}' > "$2/bad.jsonl""#,
        PiMode::Session,
    )?;
    assert!(bad.run("prompt").is_err());
    Ok(())
}

fn ready(root: &TempDir) -> io::Result<()> {
    let start = Instant::now();
    while !root.path().join("ready").try_exists()? {
        if start.elapsed() > Duration::from_secs(2) {
            return Err(io::Error::other("fixture did not start"));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn cancellation_forwards_both_signals_and_escalates() -> Test {
    for (signal, code) in [(PiSignal::Interrupt, 41), (PiSignal::Terminate, 42)] {
        let (root, runner) = fixture(
            "trap 'exit 41' INT; trap 'exit 42' TERM; touch ready; while :; do sleep 0.02; done",
            PiMode::ReadOnly,
        )?;
        let process = runner.start("wait")?;
        ready(&root)?;
        assert_eq!(
            process.wait_with_signal(|| Some(signal))?.status.code(),
            Some(code)
        );
    }
    let (root, mut runner) = fixture(
        "trap '' TERM INT; touch ready; while :; do sleep 1; done",
        PiMode::ReadOnly,
    )?;
    runner.timeout = Duration::from_millis(100);
    let process = runner.start("wait")?;
    ready(&root)?;
    let started = Instant::now();
    assert!(process.wait().is_err());
    assert!(started.elapsed() >= runner.grace);
    assert!(started.elapsed() < Duration::from_secs(2));
    Ok(())
}

#[test]
fn dropping_guard_stops_descendants() -> Test {
    let (root, runner) = fixture(
        "(trap '' TERM; touch ready; sleep 0.25; touch escaped) & wait",
        PiMode::Session,
    )?;
    let process = runner.start("wait")?;
    ready(&root)?;
    let pid = rustix::process::Pid::from_raw(i32::try_from(process.pid())?).ok_or("pid")?;
    drop(process);
    assert!(rustix::process::test_kill_process(pid).is_err());
    thread::sleep(Duration::from_millis(350));
    assert!(!root.path().join("escaped").try_exists()?);
    Ok(())
}
