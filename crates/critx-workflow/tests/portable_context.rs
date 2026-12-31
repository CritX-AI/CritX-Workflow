#![cfg(all(feature = "cli", feature = "lcm"))]

#[cfg(feature = "mcp")]
mod git_env;
#[cfg(feature = "mcp")]
mod mcp_client;

use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn portable_help_requires_the_last_flush_even_after_short_writes() {
    struct Short(Vec<u8>);
    impl Write for Short {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let (part, _) = buf.split_at(buf.len().min(3));
            self.0.extend_from_slice(part);
            Ok(part.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let mut sink = Short(Vec::new());
    let status =
        critx_workflow::portable_context::run(["--help".into()], std::io::empty(), &mut sink);
    assert!(sink.0.ends_with(b"Nothing is stored.\n"));
    assert_eq!(status, std::process::ExitCode::FAILURE);
}

fn cli(dir: &Path, request: &str) -> Result<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .current_dir(dir)
        .args(["context", "portable"])
        .env_remove("OMP_PROFILE")
        .env_remove("PI_PROFILE")
        .env_remove("CRITX_NATIVE_MEMORY")
        .env_remove("CRITX_MEMORY_MODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(request.as_bytes())?;
    let out = child.wait_with_output()?;
    let record: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(record.get("ok"), Some(&json!(out.status.success())));
    Ok(record)
}

#[test]
fn memory_overrides_fail_closed() -> Result {
    let refused = |key: &str, value: &std::ffi::OsStr| -> Result {
        let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .args(["context", "portable"])
            .env_remove("OMP_PROFILE")
            .env_remove("PI_PROFILE")
            .env("CRITX_MEMORY_MODE", "native")
            .env("CRITX_NATIVE_MEMORY", "on")
            .env(key, value)
            .output()?;
        let record: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(
            record.pointer("/error/code"),
            Some(&json!("context_unavailable"))
        );
        Ok(())
    };
    refused("CRITX_MEMORY_MODE", "unknown".as_ref())?;
    refused("CRITX_NATIVE_MEMORY", "off".as_ref())?;
    #[cfg(unix)]
    for key in [
        "CRITX_MEMORY_MODE",
        "CRITX_NATIVE_MEMORY",
        "OMP_PROFILE",
        "PI_PROFILE",
    ] {
        use std::os::unix::ffi::OsStrExt;
        refused(key, std::ffi::OsStr::from_bytes(b"\xff"))?;
    }
    Ok(())
}

#[test]
fn unavailable_archive_points_to_portable_inspection() -> Result {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let record: Value = {
        let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .args(["context", "status"])
            .output()?;
        assert!(!out.status.success());
        serde_json::from_slice(&out.stdout)?
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let record = critx_workflow::portable_context::unavailable_session();
    assert_eq!(record.get("ok"), Some(&json!(false)));
    assert_eq!(record.get("command"), Some(&json!("context")));
    assert_eq!(
        record.pointer("/error/code"),
        Some(&json!("context_unavailable"))
    );
    let next = record.pointer("/error/next").and_then(Value::as_str);
    assert!(next.is_some_and(|s| s.contains("context portable --help")));
    let help = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .args(["context", "portable", "--help"])
        .output()?;
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout)?.contains("inspect"));
    Ok(())
}

#[test]
fn portable_pages_require_the_exact_resupplied_source() -> Result {
    let dir = tempfile::tempdir()?;
    let messages = json!([{"role":"user","content":"λ"}]);
    let canonical = r#"[{"content":"λ","role":"user"}]"#.as_bytes();
    let pin = critx_wire::sha256_hex(canonical).to_string();
    let first = cli(
        dir.path(),
        &json!({"action":"inspect","messages":messages,"offset":0,"limit":14}).to_string(),
    )?;
    assert_eq!(first.pointer("/value/raw_sha256"), Some(&json!(pin)));
    let offset = first
        .pointer("/value/next_offset")
        .ok_or("missing offset")?;
    let more = |source: &Value, digest: Value| {
        cli(dir.path(), &json!({
        "action":"inspect", "messages":source, "offset":offset, "limit":16384, "expected_sha256":digest
    }).to_string())
    };
    for denied in [
        more(&messages, Value::Null)?,
        more(&json!([{"content":"changed"}]), json!(pin))?,
    ] {
        assert_eq!(
            denied.pointer("/error/code"),
            Some(&json!("context_integrity"))
        );
        assert!(denied.get("value").is_none());
    }
    let last = more(&messages, json!(pin))?;
    assert_eq!(last.pointer("/value/next_offset"), Some(&Value::Null));
    let mut bytes = Vec::new();
    for page in [first, last] {
        bytes.extend(serde_json::from_value::<Vec<u8>>(
            page.pointer("/value/bytes").ok_or("missing page")?.clone(),
        )?);
    }
    assert_eq!(bytes, canonical);
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn portable_stdio_matches_cli_and_never_opens_native_storage() -> Result {
    let dir = tempfile::tempdir()?;
    let args = [
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--portable".as_ref(),
    ];
    let (client, child) = mcp_client::connect(&args, dir.path()).await?;
    for (request, code) in [
        (
            r#"{"action":"inspect","messages":[{"action":"purge"}],"offset":0,"limit":16384}"#,
            None,
        ),
        (
            r#"{"action":"inspect","messages":[{"x":1,"x":2}],"offset":0,"limit":1}"#,
            Some("context_request_failed"),
        ),
        (
            r#"{"action":"inspect","messages":[{}],"offset":0,"limit":16385}"#,
            Some("limit_exceeded"),
        ),
        (
            r#"{"action":"capture","messages":[{}]}"#,
            Some("context_request_failed"),
        ),
        (
            r#"{"action":"inspect","messages":[{}],"offset":0,"limit":1,"root":"other"}"#,
            Some("context_request_failed"),
        ),
    ] {
        let expected = cli(dir.path(), request)?;
        if code == Some("limit_exceeded") {
            assert_eq!(expected.pointer("/error/budget"), Some(&json!("bytes")));
            assert_eq!(expected.pointer("/error/observed"), Some(&json!(16385)));
            assert_eq!(expected.pointer("/error/ceiling"), Some(&json!(16384)));
        }
        assert_eq!(
            expected.pointer("/error/code").and_then(Value::as_str),
            code
        );
        let (record, error) =
            mcp_client::called(&client, "critx_context", json!({"request":request})).await?;
        assert_eq!(error, code.is_some());
        assert_eq!(serde_json::from_str::<Value>(&record)?, expected);
    }
    client.cancel().await?;
    assert!(child.wait_with_output().await?.status.success());
    let denied = Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .args(args)
        .env("CRITX_MEMORY_MODE", "off")
        .output()?;
    assert_eq!(denied.status.code(), Some(2));
    assert_eq!(denied.stderr, b"");
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}
