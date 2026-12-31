//! Command output only. Machine records go directly to the writer, never through `line`.
use std::{
    fmt,
    io::{self, Write},
};

use crate::error::control;

/// Produce one bounded terminal line without expanding an entire rejected input.
#[must_use]
pub fn line(value: impl fmt::Display) -> String {
    struct Line(String);
    impl fmt::Write for Line {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            for c in text.chars() {
                if self.0.len() >= 4096 {
                    return Err(fmt::Error);
                }
                if control(c) {
                    write!(self.0, "\\u{:04x}", u32::from(c))?;
                } else {
                    self.0.push(c);
                }
            }
            Ok(())
        }
    }
    let mut out = Line(String::new());
    if fmt::write(&mut out, format_args!("{value}")).is_err() {
        out.0.push_str("… [truncated]");
    }
    out.0
}

pub fn diagnostic(message: impl fmt::Display) {
    let _ = writeln!(io::stderr().lock(), "{}", line(message));
}

pub const OUTPUT_FAILED: &str = "could not deliver output; check the destination and inspect any saved state before repeating the operation";

fn write_output(mut out: impl Write, value: impl fmt::Display) -> Result<(), &'static str> {
    writeln!(out, "{value}")
        .and_then(|()| out.flush())
        .map_err(|_io| OUTPUT_FAILED)
}

pub fn output(value: impl fmt::Display) -> Result<(), &'static str> {
    write_output(io::stdout().lock(), value)
}

/// Release and evidence commands distinguish delivery failure (1) from refusal (2).
#[must_use]
pub fn operator_output(out: impl Write, name: &str, value: impl fmt::Display, status: u8) -> u8 {
    if let Err(message) = write_output(out, value) {
        diagnostic(format_args!("{name}: {message}"));
        return 1;
    }
    status
}

#[cfg(any(feature = "cli", feature = "guidelines-evidence"))]
#[must_use]
pub fn operator_usage(error: &clap::Error, name: &str, stderr: impl Write) -> u8 {
    if error.use_stderr() {
        usage(error, stderr)
    } else {
        operator_output(io::stdout().lock(), name, error.to_string().trim_end(), 0)
    }
}

#[must_use]
pub fn deliver(value: impl fmt::Display, status: u8) -> u8 {
    if let Err(message) = output(value) {
        diagnostic(format_args!("critx-workflow: {message}"));
        return 2;
    }
    status
}

/// A lifecycle operation may deliver a valid record for a failed check.
/// Keep that exit status on both the CLI and MCP.
#[must_use]
pub fn record_status(record: &serde_json::Value) -> u8 {
    match record.get("result") {
        Some(result) if record.get("ok") == Some(&serde_json::Value::Bool(true)) => {
            result_exit(result)
        }
        _ => 2,
    }
}
fn result_exit(result: &serde_json::Value) -> u8 {
    result.get("exit").map_or(0, |v| {
        v.as_u64().and_then(|n| u8::try_from(n).ok()).unwrap_or(2)
    })
}

#[test]
fn invalid_result_status_cannot_become_success() {
    use serde_json::json;
    assert_eq!(record_status(&json!({"ok":true,"result":{}})), 0);
    assert_eq!(record_status(&json!({"ok":true,"result":{"exit":1}})), 1);
    assert_eq!(record_status(&json!({"ok":false})), 2);
    assert_eq!(result_exit(&json!({"exit":255})), 255);
    for invalid in [json!(256), json!(-1), json!("0"), json!(null)] {
        assert_eq!(result_exit(&json!({"exit":invalid})), 2);
    }
}

#[cfg(any(
    feature = "cli",
    feature = "guidelines-evidence",
    feature = "native-database"
))]
#[must_use]
pub fn usage(error: &clap::Error, mut stderr: impl Write) -> u8 {
    use clap::error::{ContextKind, ErrorKind};
    if !error.use_stderr() {
        return deliver(error.to_string().trim_end(), 0);
    }
    // Clap can echo an entire rejected value, including credentials or terminal sequences.
    let _ = match error.kind() {
        ErrorKind::MissingRequiredArgument
        | ErrorKind::ArgumentConflict
        | ErrorKind::MissingSubcommand
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            write!(stderr, "{error}")
        }
        kind => {
            let arg = error.get(ContextKind::InvalidArg).filter(|_| {
                !matches!(
                    kind,
                    ErrorKind::UnknownArgument | ErrorKind::InvalidSubcommand
                )
            });
            let field = arg.map_or_else(String::new, |name| line(format_args!(" for {name}")));
            writeln!(
                stderr,
                "error: {kind}{field}; check the command and options with --help"
            )
        }
    };
    2
}

#[cfg(all(
    test,
    any(
        feature = "cli",
        feature = "guidelines-evidence",
        feature = "native-database"
    )
))]
#[test]
fn invalid_option_identifies_the_field_without_its_value() -> Result<(), Box<dyn std::error::Error>>
{
    let parser = clap::Command::new("preview").arg(
        clap::Arg::new("port")
            .long("port")
            .value_parser(clap::value_parser!(u16)),
    );
    let error = parser
        .try_get_matches_from(["preview", "--port", "private\n\u{1b}[2J"])
        .err()
        .ok_or("accepted a nonnumeric port")?;
    let mut bytes = Vec::new();
    assert_eq!(usage(&error, &mut bytes), 2);
    #[cfg(any(feature = "cli", feature = "guidelines-evidence"))]
    {
        let mut refusal = Vec::new();
        assert_eq!(operator_usage(&error, "preview", &mut refusal), 2);
        assert_eq!(refusal, bytes);
    }
    let text = String::from_utf8(bytes)?;
    assert!(text.contains("--port") && text.contains("--help"));
    assert!(!text.contains("private") && !text.contains('\u{1b}'));
    Ok(())
}

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    any(all(feature = "native", feature = "cli"), feature = "native-database")
))]
pub(crate) fn native_output(bytes: &[u8], suffix: &[u8]) -> u8 {
    let mut out = io::stdout().lock();
    if out
        .write_all(bytes)
        .and_then(|()| out.write_all(suffix))
        .and_then(|()| out.flush())
        .is_ok()
    {
        0
    } else {
        diagnostic(format_args!("native: {OUTPUT_FAILED}"));
        2
    }
}
