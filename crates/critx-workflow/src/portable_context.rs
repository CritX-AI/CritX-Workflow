//! Inspect one supplied batch without opening a native session or retaining data.
use critx_context::{CanonicalCapture, Error, MAX_RANGE_BYTES, check_limit};
use critx_wire::{JsonLimits, WireError, parse_bounded_json};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_REQUEST: usize = 9 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Inspect {
        messages: Vec<Value>,
        expected_sha256: Option<String>,
        offset: usize,
        limit: usize,
    },
}

fn page(bytes: &[u8]) -> critx_context::Result<Value> {
    check_limit("request", "bytes", bytes.len(), 0..=MAX_REQUEST)?;
    let input = parse_bounded_json(
        bytes,
        JsonLimits {
            max_bytes: MAX_REQUEST,
            max_depth: 48,
            max_nodes: 200_000,
            max_string_bytes: MAX_REQUEST,
            max_container_entries: 10_000,
        },
    )?;
    let Request::Inspect {
        messages,
        expected_sha256,
        offset,
        limit,
    } = serde_json::from_value(input).map_err(|_shape| Error::Capture)?;
    check_limit("peek", "bytes", limit, 1..=MAX_RANGE_BYTES)?;
    let capture = CanonicalCapture::from_messages(&messages)?;
    let digest = capture.raw_sha256();
    // Never splice two batches when a caller resupplies the source for a later page.
    if expected_sha256
        .as_ref()
        .map_or(offset != 0, |pin| pin != &digest)
    {
        return Err(Error::Integrity);
    }
    let len = capture.bytes().len();
    check_limit("peek", "offset", offset, 0..=len)?;
    let end = offset.saturating_add(limit).min(len);
    let range = capture.bytes().get(offset..end).ok_or(Error::Integrity)?;
    Ok(json!({"ok":true,"value":{
        "kind":"supplied_normalized_messages", "raw_sha256":digest,
        "total_bytes":len, "messages":capture.message_count(),
        "offset":offset, "bytes":range, "next_offset":(end < len).then_some(end)
    }}))
}

fn refusal(code: &str, message: &str, next: &str) -> Value {
    crate::lifecycle::refused(
        "context",
        json!(code),
        message.into(),
        json!("request"),
        json!(next),
    )
}

// Both transports accept original JSON. Wire errors may arrive directly from
// the request decoder or wrapped by the archive. A node pointer can contain
// arbitrary private keys, so only expose static resource and budget names.
pub(crate) fn limit_record(error: &(dyn std::error::Error + 'static), next: &str) -> Option<Value> {
    let context = error.downcast_ref::<Error>();
    let wire = match context {
        Some(Error::Wire(wire)) => Some(wire),
        _ => error.downcast_ref::<WireError>(),
    };
    let (resource, budget, observed, ceiling) = match (context, wire) {
        (Some(Error::Budget(details)), _) => (
            details.resource,
            details.budget,
            Some(details.observed),
            Some(details.ceiling),
        ),
        // The parser stops at the first disallowed unit. Do not parse the tail
        // to estimate a total or copy its contents into the refusal.
        (_, Some(WireError::JsonLimitExceeded { limit, maximum, .. })) => {
            ("request", *limit, maximum.checked_add(1), Some(*maximum))
        }
        (
            _,
            Some(WireError::TextTooLong {
                actual_bytes,
                max_bytes,
                ..
            }),
        ) => ("request", "bytes", Some(*actual_bytes), Some(*max_bytes)),
        // Legacy wire limits carry the parameter alone.
        (_, Some(WireError::Limit { parameter })) => ("request", *parameter, None, None),
        (Some(Error::Limit), _) => ("request", "context", None, None),
        _ => return None,
    };
    let at = if resource.is_empty() {
        "request"
    } else {
        resource
    };
    Some(json!({"ok":false,"command":"context","error":{
        "code":"limit_exceeded","message":"Context input or work limit exceeded",
        "where":at,"budget":budget,"observed":observed,"ceiling":ceiling,"next":next
    }}))
}

/// The portable MCP and CLI response for one original JSON request.
#[must_use]
pub fn inspect(bytes: &[u8]) -> Value {
    match page(bytes) {
        Ok(value) => value,
        Err(Error::Integrity) => refusal(
            "context_integrity",
            "Missing or mismatched capture digest",
            "Supply the same messages and expected_sha256 from the original capture or first page.",
        ),
        Err(error) => limit_record(
            &error,
            "Check the batch size, offset and byte limit (1..16384).",
        )
        .unwrap_or_else(|| {
            refusal(
                "context_request_failed",
                "Invalid portable inspection request",
                "Supply one inspect request with normalized message objects, offset and limit.",
            )
        }),
    }
}

/// Refuse native operations on hosts that can only inspect supplied messages.
#[cfg(all(feature = "cli", feature = "lcm"))]
#[must_use]
pub fn unavailable_session() -> Value {
    crate::lifecycle::refused(
        "context",
        json!("context_unavailable"),
        "Native context requires Linux or macOS.".into(),
        json!("session"),
        json!("Use critx-workflow context portable --help to inspect supplied JSON."),
    )
}

/// Read one portable inspection from stdin, without native session options.
#[cfg(all(feature = "cli", feature = "lcm"))]
pub fn run(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    input: impl std::io::Read,
    mut output: impl std::io::Write,
) -> std::process::ExitCode {
    use std::{io::Read, process::ExitCode};
    let mut args = args.into_iter();
    let first = args.next();
    if first.as_ref().is_some_and(|s| s == "--help" || s == "-h") {
        return if writeln!(output, "Usage: critx-workflow context portable\nRead one JSON request from stdin: {{\"action\":\"inspect\",\"messages\":[{{\"role\":\"user\",\"content\":\"Hello\"}}],\"offset\":0,\"limit\":256}}\nFor later pages resupply messages, next_offset as offset and raw_sha256 as expected_sha256. Nothing is stored.").and_then(|()| output.flush()).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let record = if first.is_some() || crate::memory_disabled() {
        refusal(
            "context_unavailable",
            "Portable inspection unavailable",
            "Use portable without session options. Keep protected sessions off.",
        )
    } else {
        let mut bytes = Vec::new();
        match input.take(MAX_REQUEST as u64 + 1).read_to_end(&mut bytes) {
            Ok(_) => inspect(&bytes),
            Err(_) => refusal(
                "context_request_failed",
                "Could not read the request",
                "Check standard input.",
            ),
        }
    };
    if writeln!(output, "{record}")
        .and_then(|()| output.flush())
        .is_err()
        || record.get("error").is_some()
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(all(test, feature = "cli", feature = "lcm"))]
#[test]
fn off_refuses_before_reading_messages() -> Result<(), serde_json::Error> {
    let source = br#"{"action":"inspect","messages":[{}],"offset":0,"limit":1}"#;
    let mut input = source.as_slice();
    let mut output = Vec::new();
    assert_eq!(
        run(["--off".into()], &mut input, &mut output),
        std::process::ExitCode::FAILURE
    );
    assert_eq!(input, source);
    let response: Value = serde_json::from_slice(&output)?;
    let unavailable = unavailable_session();
    assert_eq!(
        response.pointer("/error/code"),
        Some(&json!("context_unavailable"))
    );
    // A client must distinguish a denied portable request from an absent archive.
    assert_eq!(response.pointer("/error/where"), Some(&json!("request")));
    assert_eq!(unavailable.pointer("/error/where"), Some(&json!("session")));
    assert_ne!(
        response.pointer("/error/next"),
        unavailable.pointer("/error/next")
    );
    Ok(())
}
