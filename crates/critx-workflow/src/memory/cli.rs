use super::*;
use std::{
    ffi::OsString,
    io::{BufRead, Write},
};

const USAGE: &str = "Usage: critx-workflow memory <init|open|request|resident> [OPTIONS]\n\
  init       Initialize a NEW native root; never adopt/reset retained state\n\
  open       Reopen exact retained bindings and print metadata\n\
  request    Execute one JSON request from stdin or --request FILE\n\
  resident   Serve bounded newline JSON requests on stdin\n\
Required: --native --root ABS --mission ID --session ID\n\
Registry: --store ID [--store ID ...] [--entry ID ...] OR --registry FILE\n\
Options: --backend <file|redb|sqlite> (default redb), --request FILE\n\
 On Linux with pg-store: --backend postgres:PORT (127.0.0.1, database critx_knowledge).\n\
Denial: --protected, --none or --off is terminal even alongside --native\n\
Help: memory --help or memory <command> --help (opens no state)\n\
Native custody requires Linux or macOS and private local-account filesystem custody.\n\
redb/sqlite require their compiled storage features. Reopen requires the exact\n\
root, mission, session, backend and registered attachment ceilings. Ordinary\n\
requests cannot supply roots, actors, grants or admission. Mutations require\n\
an original request ID and expected head; purge also requires explicit time.\n\
 lookup takes layers [{store,pin?},...] in strongest-first order and query\n\
 {kind:inspect,entry} or {kind:search,literal,limit,cursor?}. Use 1..=32 stores,\n\
 1..=200 hits per page. Required access failures hold the result; zero matches do not.\n\
Uncertain publication must reconcile its original request/binding, not a new ID.\n\
Raw context actions require lcm. Raw cursor/hash/catalog handles stay resident-local.\n\
One-shot verify_source/verify_archive/catalog_begin drives bounded native steps\n\
to completion; range reads/status metadata never claim a whole-archive audit.\n";

/// `memory <init|open|request|resident> --native --root ABS --mission ID --session ID
/// --backend <file|redb|sqlite> --store ID [--entry ID ...] [--registry FILE]
/// [--request FILE]`. `argv[0]` is the caller's program label.
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    match execute(args) {
        Ok(()) => 0,
        Err(error) => {
            if let Some(refusal) = error.downcast_ref::<LookupRefusal>() {
                if write_record(&mut std::io::stdout().lock(), &refusal.0).is_err() {
                    crate::terminal::diagnostic(
                        "memory: failed to write lookup refusal; check stdout",
                    );
                }
            } else {
                crate::terminal::diagnostic(format_args!("memory: {error}"));
            }
            1
        }
    }
}
/// Open for an operator-selected library/MCP startup; `argv[0]` is a program label,
/// followed by the exact same flags as resident CLI (without its command word).
pub fn open_service(args: impl IntoIterator<Item = OsString>) -> Result<MemoryService> {
    let mut args = args.into_iter();
    args.next();
    let (options, input) = options(args, false)?;
    if input.is_some() {
        return Err(fail("MCP startup does not accept --request"));
    }
    MemoryService::open(options)
}
fn execute(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let mut args = args.into_iter();
    args.next();
    let command = args
        .next()
        .ok_or_else(|| fail("expected init, open, request or resident"))?;
    let command = command.into_string().map_err(|_| fail("command UTF-8"))?;
    let mut args = args.peekable();
    if matches!(command.as_str(), "--help" | "-h")
        || matches!(command.as_str(), "init" | "open" | "request" | "resident")
            && args
                .peek()
                .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        crate::terminal::output(USAGE.trim_end())?;
        return Ok(());
    }
    if !matches!(command.as_str(), "init" | "open" | "request" | "resident") {
        return Err(fail("expected init, open, request or resident"));
    }
    let (options, input) = options(args, command == "init")?;
    let mut service = MemoryService::open(options)?;
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    if matches!(command.as_str(), "init" | "open") {
        let value = service.dispatch(MemoryRequest::Bindings)?;
        return emit(&mut output, Ok(value));
    }
    if command == "resident" {
        if input.is_some() {
            return Err(fail("resident requests use stdin"));
        }
        let stdin = std::io::stdin();
        let mut input = stdin.lock();
        while let Some(bytes) = frame(&mut input)? {
            let result = service.dispatch_bytes(&bytes);
            emit(&mut output, result)?;
        }
        Ok(())
    } else {
        let bytes = if let Some(path) = input {
            read_file(&path, MAX_REQUEST_BYTES)?
        } else {
            frame(&mut std::io::stdin().lock())?.ok_or_else(|| fail("request JSON required"))?
        };
        let value = complete_request(&mut service, decode(&bytes)?)?;
        emit(&mut output, Ok(value))
    }
}
/// One-shot audits deliberately drive bounded native steps to completion in
/// this process. Opaque hash/cursor state is never serialized across reopen.
pub(super) fn complete_request(
    service: &mut MemoryService,
    request: MemoryRequest,
) -> Result<Value> {
    #[cfg(feature = "lcm")]
    let audit = matches!(
        &request,
        MemoryRequest::VerifySource { .. } | MemoryRequest::VerifyArchive
    );
    #[cfg(all(feature = "lcm", feature = "redb-store"))]
    let catalog = matches!(&request, MemoryRequest::CatalogBegin);
    let value = service.dispatch(request)?;
    #[cfg(feature = "lcm")]
    let value = if audit {
        let handle = value["handle"]
            .as_str()
            .ok_or_else(|| fail("missing verification handle"))?
            .to_owned();
        loop {
            let progress = service.dispatch(MemoryRequest::VerifyStep {
                handle: handle.clone(),
                units: 16,
            })?;
            if !progress["evidence"].is_null() {
                break progress;
            }
        }
    } else {
        value
    };
    #[cfg(all(feature = "lcm", feature = "redb-store"))]
    let value = if catalog {
        let handle = value["handle"]
            .as_str()
            .ok_or_else(|| fail("missing catalog handle"))?
            .to_owned();
        loop {
            let progress = service.dispatch(MemoryRequest::CatalogStep {
                handle: handle.clone(),
                limit: 200,
            })?;
            if progress["complete"] == true {
                break progress;
            }
        }
    } else {
        value
    };
    Ok(value)
}
fn options(
    args: impl IntoIterator<Item = OsString>,
    create: bool,
) -> Result<(MemoryOptions, Option<PathBuf>)> {
    let mut args = args.into_iter();
    let (mut root, mut mission, mut session, mut registry, mut input) =
        (None, None, None, None, None);
    let mut backend = BackendKind::Redb;
    let mut admission = false;
    // Environment can only narrow admission, never authenticate or grant it.
    let mut protected = crate::memory_disabled();
    let mut stores = Vec::new();
    let mut entries = std::collections::BTreeSet::new();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().ok_or_else(|| fail("flag UTF-8"))?;
        if flag == "--native" {
            admission = true;
            continue;
        }
        if matches!(flag, "--protected" | "--none" | "--off") {
            protected = true;
            continue;
        }
        let value = args.next().ok_or_else(|| fail("flag value missing"))?;
        if matches!(value.to_str(), Some("--protected" | "--none" | "--off")) {
            return Err(fail("native memory admission denied"));
        }
        match flag {
            "--root" => root = Some(PathBuf::from(value)),
            "--registry" => registry = Some(PathBuf::from(value)),
            "--request" => input = Some(PathBuf::from(value)),
            "--mission" => mission = Some(value.into_string().map_err(|_| fail("mission UTF-8"))?),
            "--session" => session = Some(value.into_string().map_err(|_| fail("session UTF-8"))?),
            "--store" => stores.push(value.into_string().map_err(|_| fail("store UTF-8"))?),
            "--entry" => {
                entries.insert(value.into_string().map_err(|_| fail("entry UTF-8"))?);
            }
            "--backend" => {
                backend = match value.to_str() {
                    Some("file") => BackendKind::File,
                    Some("redb") => BackendKind::Redb,
                    Some("sqlite") => BackendKind::Sqlite,
                    #[cfg(all(feature = "pg-store", target_os = "linux"))]
                    Some(s) => BackendKind::Postgres {
                        port: s
                            .strip_prefix("postgres:")
                            .ok_or_else(|| fail("unknown backend"))?
                            .parse()?,
                    },
                    _ => return Err(fail("unknown backend")),
                }
            }
            _ => return Err(fail("unknown memory flag")),
        }
    }
    // Terminal admission before registry/input bytes or state are opened.
    if !admission || protected {
        return Err(fail("native memory admission denied"));
    }
    let attachments = if let Some(path) = registry {
        if !stores.is_empty() || !entries.is_empty() {
            return Err(fail("registry cannot combine with store/entry flags"));
        }
        decode(&read_file(&path, 128 * 1024)?)?
    } else {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let owner = format!("local-uid-{}", rustix::process::geteuid().as_raw());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let owner = String::new();
        stores
            .into_iter()
            .map(|store| Attachment {
                store,
                owner: owner.clone(),
                mode: critx_state::records::AttachmentMode::Live,
                required: true,
                allowed_entries: entries.clone(),
                read: true,
                write: true,
                disclose: false,
            })
            .collect()
    };
    Ok((
        MemoryOptions {
            root: root.ok_or_else(|| fail("--root required"))?,
            mission: mission.ok_or_else(|| fail("--mission required"))?,
            session: session.ok_or_else(|| fail("--session required"))?,
            create,
            backend,
            native_admission: admission,
            protected,
            stores: attachments,
        },
        input,
    ))
}
fn emit(output: &mut impl Write, result: Result<Value>) -> Result<()> {
    let value = match result {
        Ok(value) => json!({"ok":true,"value":value}),
        Err(error) => match error.downcast::<LookupRefusal>() {
            Ok(refusal) => refusal.0,
            Err(error) => json!({"ok":false,"error":error.to_string()}),
        },
    };
    write_record(output, &value)
}
#[derive(Debug, thiserror::Error)]
#[error("could not write response; check stdout and reconcile any pending request")]
pub(super) struct OutputFailed;

pub(super) fn write_record(output: &mut impl Write, value: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, value).map_err(|_write| OutputFailed)?;
    output
        .write_all(b"\n")
        .and_then(|()| output.flush())
        .map_err(|_io| OutputFailed)?;
    Ok(())
}
pub(super) fn frame(input: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Ok(Some(bytes))
            };
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        // The newline separates requests; it is not part of the JSON byte budget.
        let count = end.unwrap_or(available.len());
        check_limit(
            "request",
            "bytes",
            bytes.len().saturating_add(count),
            0..=MAX_REQUEST_BYTES,
        )?;
        bytes.extend_from_slice(&available[..count]);
        input.consume(count + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(Some(bytes));
        }
    }
}
fn read_file(path: &std::path::Path, maximum: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > maximum as u64 {
        return Err(fail("input file bound"));
    }
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(fail("input file bound"));
    }
    Ok(bytes)
}
