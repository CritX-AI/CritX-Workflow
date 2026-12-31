//! Read-only stdio front end for the three host-selected review servers.
//! ACP notifications can arrive after execution. Filter before dispatch too,
//! including for CLI harnesses that never send permission requests.
use critx_review::{
    presets::{read_request as allowed, read_tool},
    studio::McpServerSpec,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read as _, Write},
    path::Path,
    process::{Command, ExitCode, Stdio},
};

const SERVERS: [(&str, &str); 3] = [
    ("regen", "regen"),
    ("critx-workflow", "critx-workflow-mcp"),
    ("critx-cert", "critx-cert-mcp"),
];

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(crate) fn servers(root: &Path) -> Vec<McpServerSpec> {
    let Ok(host) = env::current_exe() else {
        return Vec::new();
    };
    let paths = env::var_os("PATH").unwrap_or_default();
    let locations = host
        .parent()
        .map(Path::to_owned)
        .into_iter()
        .chain(env::split_paths(&paths).filter(|path| path.is_absolute()));
    let locations: Vec<_> = locations.collect();
    SERVERS
        .into_iter()
        .filter_map(|(name, program)| {
            let binary = locations
                .iter()
                .map(|dir| dir.join(format!("{program}{}", env::consts::EXE_SUFFIX)))
                .find(|path| executable(path))?;
            let mut args = vec!["--studio-mcp".into(), name.into(), binary.to_str()?.into()];
            if name == "regen" {
                args.push("mcp".into());
            }
            args.extend(["--root".to_owned(), root.to_str()?.to_owned()]);
            if name == "critx-workflow" {
                args.push("--read-only".into());
            }
            Some(McpServerSpec {
                name: name.into(),
                command: host.to_str()?.into(),
                args,
                env: std::collections::BTreeMap::new(),
            })
        })
        .collect()
}

fn frame(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    const LIMIT: usize = 8 << 20;
    let mut line = Vec::new();
    if reader
        .take((LIMIT + 1) as u64)
        .read_until(b'\n', &mut line)?
        == 0
    {
        return Ok(None);
    }
    if !line.ends_with(b"\n") || line.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let parsed = critx_wire::parse_bounded_json(
        &line,
        critx_wire::JsonLimits {
            max_bytes: LIMIT,
            max_string_bytes: LIMIT,
            ..Default::default()
        },
    )
    .map_err(|_parse| io::ErrorKind::InvalidData)?;
    if parsed.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(parsed))
}

fn send(writer: &mut impl Write, body: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, body).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn proxy(server: &str, child: &mut std::process::Child) -> io::Result<()> {
    let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut output = BufReader::new(child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?);
    let mut source = io::stdin().lock();
    let mut dest = io::stdout().lock();
    for _ in 0..256 {
        let Some(request) = frame(&mut source)? else {
            return Ok(());
        };
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .ok_or(io::ErrorKind::InvalidData)?;
        if method == "notifications/initialized" && request.get("id").is_none() {
            send(&mut input, &request)?;
            continue;
        }
        let Some(id) = request.get("id").filter(|v| v.is_string() || v.is_number()) else {
            continue;
        };
        let name = request
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let args = request.pointer("/params/arguments").unwrap_or(&Value::Null);
        if !(matches!(method, "initialize" | "ping" | "tools/list")
            || method == "tools/call" && allowed(server, name, args))
        {
            send(
                &mut dest,
                &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unavailable in read-only review"}}),
            )?;
            continue;
        }
        send(&mut input, &request)?;
        let mut response = frame(&mut output)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        if response.get("id") != Some(id) || response.get("method").is_some() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if method == "tools/list"
            && let Some(tools) = response
                .pointer_mut("/result/tools")
                .and_then(Value::as_array_mut)
        {
            tools.retain_mut(|tool| {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    return false;
                };
                if !read_tool(server, name) {
                    return false;
                }
                // Older servers can still describe their writable operations.
                // Keep discovery aligned with the policy applied to every call.
                if server == "critx-workflow"
                    && let Some(actions) = critx_review::mcp::read_actions(name)
                    && let Some(fields) = tool.as_object_mut()
                {
                    let description =
                        format!("Read-only review actions include {}.", actions.join(", "));
                    fields.insert("description".into(), Value::String(description));
                }
                true
            });
        }
        if method == "tools/call"
            && response.get("result").is_some()
            && let Some(dir) = env::var_os("CRITX_REVIEW_TOOL_DIR")
        {
            // Fixed allowlisted basenames only. No inputs or results in the receipt.
            fs::write(Path::new(&dir).join(format!("mcp__{server}__{name}")), [])?;
        }
        send(&mut dest, &response)?;
    }
    Err(io::ErrorKind::InvalidData.into())
}

#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the separate CLI binary that dispatches --studio-mcp"
    )
)]
pub fn run() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(2).collect();
    let [name, binary, rest @ ..] = args.as_slice() else {
        return ExitCode::FAILURE;
    };
    let Some((server, program)) = SERVERS.into_iter().find(|(s, _)| name == *s) else {
        return ExitCode::FAILURE;
    };
    let path = Path::new(binary);
    // Older Studio specifications omitted the mode. Never forward a writable launch.
    let mut launch = rest.to_vec();
    if server == "critx-workflow" && matches!(rest, [_, _]) {
        launch.push("--read-only".into());
    }
    let root_args = match launch.as_slice() {
        [cmd, tail @ ..] if server == "regen" && cmd == "mcp" => tail,
        [head @ .., mode] if server == "critx-workflow" && mode == "--read-only" => head,
        _ if server == "critx-cert" => rest,
        _ => return ExitCode::FAILURE,
    };
    if !path.is_absolute()
        || path.file_stem().and_then(|s| s.to_str()) != Some(program)
        || !matches!(root_args,[flag,root] if flag=="--root" && Path::new(root).is_absolute())
    {
        return ExitCode::FAILURE;
    }
    let Ok(mut child) = Command::new(path)
        .args(launch)
        .env_remove("CRITX_REVIEW_TOOL_DIR")
        .env_remove("CRITX_OVERLAY_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return ExitCode::FAILURE;
    };
    let result = proxy(server, &mut child);
    let _ = child.kill();
    let _ = child.wait();
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_multiplexed_calls() {
        for args in [
            json!({"action":"build"}),
            json!({"action":"forge"}),
            json!({"action":"sbom","output":"file"}),
        ] {
            assert!(!allowed("critx-workflow", "critx_repo_graph", &args));
        }
        assert!(allowed(
            "critx-workflow",
            "critx_repo_graph",
            &json!({"action":"query","term":"x"})
        ));
        assert!(!allowed(
            "critx-workflow",
            "critx_workflow_review",
            &json!({"action":"save"})
        ));
        for (tool, action) in [
            ("critx_workflow_add", "bundle"),
            ("critx_workflow_infra", "setup"),
        ] {
            assert!(!allowed("critx-workflow", tool, &json!({"action":action})));
        }
        assert!(!allowed("regen", "regen_edit", &Value::Null));
        assert!(!allowed("shell", "regen_measure", &Value::Null));
    }
}
