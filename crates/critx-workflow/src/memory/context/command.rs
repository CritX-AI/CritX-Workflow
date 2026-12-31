use super::{Request, record, unavailable};
use crate::memory::{MAX_REQUEST_BYTES, Result, cli, decode, fail, open_service};
use std::{
    ffi::OsString,
    io::{Read, Write},
};

const USAGE: &str = "Usage: critx-workflow context COMMAND [ARGS] SESSION_OPTIONS\n\
  status [LIMIT]                 List newest capture references (default 20, max 200)\n\
  checkpoint [LIMIT] [--resume ID]  Page older references across restarts (1..200)\n\
  portable                       Inspect supplied JSON without a store; see portable --help\n\
  capture                        Read one normalized JSON message array from stdin\n\
  capture-pi FILE [--mode active-leaf|full-tree] [--leaf ID]\n\
  search --query Q [--session SOURCE_ID] [--limit N]   Filter hits before SESSION_OPTIONS\n\
  expand --chunk HASH [--offset N] [--before B] [--after A] [--max-bytes M]\n\
  peek-text ID OFFSET LIMIT [--to-file ABS_PATH]   Read UTF-8 or save original bytes\n\
  summary-dag export DAG_ID NODE_ID --output NEW_DIR\n\
  summary-dag record [DAG_ID]    Read a summary node from stdin\n\
  summary-dag verify DAG_ID [NODE_ID] | summary-dag expand DAG_ID NODE_ID\n\
  fold ID CAPACITY [--observed-tokens N] [--force]     Project a saved original at this token capacity\n\
  peek ID OFFSET LIMIT           Read 1..16384 bytes at a zero-based byte offset\n\
  verify ID | verify --archive   Verify a whole source or the bound journal\n\
  resident                       Serve context requests as newline JSON on stdin\n\
One-shot requests exit 0 on success and 1 on refusal. In resident mode check each reply's ok field.\n\
For search hits, use --chunk MANIFEST --offset RAW_BYTE_OFFSET.\n\
Use next_checkpoint for --resume, never a resident cursor. For fold, peek and verify,\n\
use capture.manifest or a marker's details.fold_id. Follow next_offset for more bytes.\n\
Use an existing Linux or macOS session initialized by critx-workflow memory init:\n\
  --native --root ABS --mission ID --session ID [--backend file|redb|sqlite]\n\
  --store ID [--store ID ...] [--entry ID ...] OR --registry FILE\n\
Repeat the exact registration. --off, --none and --protected deny access.\n\
Capture preserves canonical normalized JSON, not provider wire bytes. A range\n\
or status page is not whole-source or archive verification. Keep originals.\n";

/// Run `critx-workflow context` with arguments following the command name.
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let mut output = std::io::stdout().lock();
    match execute(args, &mut output) {
        Ok(status) => status,
        Err(error) => {
            if error.is::<cli::OutputFailed>()
                || cli::write_record(&mut output, &record(Err(error))).is_err()
            {
                crate::terminal::diagnostic(format_args!(
                    "context: {}",
                    crate::terminal::OUTPUT_FAILED
                ));
            }
            1
        }
    }
}

fn stdin_bytes() -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn add_field(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    text: String,
) -> Result<()> {
    let value = if matches!(key, "offset" | "limit" | "before" | "after" | "max_bytes") {
        text.parse::<usize>()?.into()
    } else {
        text.into()
    };
    if fields.insert(key.into(), value).is_some() {
        return Err(fail("duplicate option"));
    }
    Ok(())
}

fn argument(v: Option<OsString>) -> Result<String> {
    v.and_then(|s| s.into_string().ok())
        .filter(|s| !s.starts_with('-'))
        .ok_or_else(|| fail("missing context argument"))
}
fn context_request(
    cmd: &str,
    args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
) -> Result<Request> {
    let mut fields = serde_json::Map::new();
    fields.insert("action".into(), cmd.replace('-', "_").into());
    let keys: &[&str] = match cmd {
        "capture-pi" => &["path"],
        "peek-text" => &["fold_id", "offset", "limit"],
        "summary-dag" => &["operation", "dag_id", "node_id"],
        _ => &[],
    };
    for &key in keys {
        let Some(v) = args.next_if(|s| !s.as_encoded_bytes().starts_with(b"-")) else {
            break;
        };
        add_field(&mut fields, key, argument(Some(v))?)?;
    }
    while let Some(flag) = args.next_if(|s| {
        matches!(
            s.to_str(),
            Some(
                "--query"
                    | "--limit"
                    | "--chunk"
                    | "--offset"
                    | "--before"
                    | "--after"
                    | "--max-bytes"
                    | "--to-file"
                    | "--mode"
                    | "--leaf"
            )
        ) || (cmd == "search" && s == "--session" && !fields.contains_key("session"))
    }) {
        let flag = flag.to_str().ok_or_else(|| fail("context option"))?;
        let key = flag.trim_start_matches("--").replace('-', "_");
        let key = if key == "leaf" { "leaf_id" } else { &key };
        let value = args
            .next()
            .and_then(|v| v.into_string().ok())
            .filter(|v| !matches!(v.as_str(), "--protected" | "--off" | "--none"))
            .ok_or_else(|| fail("context option value"))?;
        add_field(&mut fields, key, value)?;
    }
    Ok(serde_json::from_value(serde_json::Value::Object(fields))?)
}

fn parse_request(
    command: Option<&str>,
    args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
) -> Result<Option<Request>> {
    let request = match command {
        Some(cmd @ ("search" | "expand" | "capture-pi" | "peek-text" | "summary-dag")) => {
            Some(context_request(cmd, args)?)
        }
        Some("status" | "checkpoint") => {
            let limit = match args.next_if(|s| !s.as_encoded_bytes().starts_with(b"-")) {
                Some(n) => argument(Some(n))?.parse()?,
                None => 20,
            };
            Some(if command == Some("checkpoint") {
                let resume = if args.next_if(|s| s == "--resume").is_some() {
                    Some(argument(args.next())?)
                } else {
                    None
                };
                Request::Checkpoint { resume, limit }
            } else {
                Request::Status {
                    cursor: None,
                    limit,
                }
            })
        }
        Some("capture" | "resident") => None,
        Some("fold") => {
            let fold_id = argument(args.next())?;
            let capacity = argument(args.next())?.parse()?;
            let leading_force = args.next_if(|s| s == "--force").is_some();
            let observed_tokens = if args.next_if(|s| s == "--observed-tokens").is_some() {
                Some(argument(args.next())?.parse()?)
            } else {
                None
            };
            let force = leading_force || args.next_if(|s| s == "--force").is_some();
            Some(Request::Fold {
                fold_id,
                capacity,
                observed_tokens,
                force,
            })
        }
        Some("peek") => Some(Request::Peek {
            fold_id: argument(args.next())?,
            offset: argument(args.next())?.parse()?,
            limit: argument(args.next())?.parse()?,
        }),
        Some("verify") => Some(if args.next_if(|s| s == "--archive").is_some() {
            Request::VerifyArchive {}
        } else {
            Request::Verify {
                fold_id: argument(args.next())?,
            }
        }),
        _ => return Err(fail("unknown context command")),
    };
    Ok(request)
}

fn execute(args: impl IntoIterator<Item = OsString>, output: &mut impl Write) -> Result<u8> {
    let mut args = args.into_iter().peekable();
    let command = args.next();
    let command = command.as_deref().and_then(std::ffi::OsStr::to_str);
    if matches!(command, Some("--help" | "-h"))
        || args
            .peek()
            .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        output
            .write_all(USAGE.as_bytes())
            .and_then(|()| output.flush())
            .map_err(|_io| cli::OutputFailed)?;
        return Ok(0);
    }
    let request = parse_request(command, &mut args)?;
    let destination = if matches!(&request,Some(Request::SummaryDag{operation,..}) if operation=="export")
    {
        args.next_if(|s| s == "--output")
            .ok_or_else(|| fail("expected --output NEW_DIR"))?;
        Some(std::path::PathBuf::from(
            args.next()
                .ok_or_else(|| fail("missing export directory"))?,
        ))
    } else {
        None
    };
    let mut service = match open_service(std::iter::once("context".into()).chain(args)) {
        Ok(service) => service,
        Err(error)
            if matches!(
                error.downcast_ref(),
                Some(critx_context::Error::Busy | critx_context::Error::Budget(_))
            ) =>
        {
            return Err(error);
        }
        Err(_) => {
            cli::write_record(output, &unavailable())?;
            return Ok(1);
        }
    };
    let request = if let Some(mut request) = request {
        service.context_root = None;
        if let Request::SummaryDag {
            operation, node, ..
        } = &mut request
            && operation == "record"
        {
            *node = Some(decode(&stdin_bytes()?)?);
        }
        request
    } else if command == Some("capture") {
        Request::Capture {
            messages: decode(&stdin_bytes()?)?,
        }
    } else {
        let mut input = std::io::stdin().lock();
        while let Some(bytes) = cli::frame(&mut input)? {
            cli::write_record(output, &record(service.context_bytes(&bytes)))?;
        }
        return Ok(0);
    };
    if let Some(path) = destination {
        let Request::SummaryDag {
            dag_id: Some(id),
            node_id: Some(node),
            ..
        } = request
        else {
            return Err(fail("expected DAG_ID NODE_ID"));
        };
        let result = super::export(&service, &id, &node, &path)?;
        cli::write_record(output, &record(Ok(result)))?;
        return Ok(0);
    }
    let operation = service.context_operation(request)?;
    let value = cli::complete_request(&mut service, operation)?;
    cli::write_record(output, &record(Ok(value)))?;
    Ok(0)
}
