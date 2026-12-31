//! `host status` and `host check`: what is installed, and whether it still is
//! what the record says. Both describe; neither repairs.
//!
//! Every workspace file is read through the repository's path checks, so a
//! symbolic link is reported instead of followed. `host check` starts an MCP
//! server or probes a tool only when `critx-host.json` matches this user's
//! installation digest and the registration on disk is exactly the suite's.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead as _, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use serde_json::{Map, Value, json};

use super::{
    Arguments, HOST_FILE, HOST_FORMAT, Host, MAX_JSON_BYTES, agy, claude, herdr, hook, host_file,
    install, on_path, read_bounded, record::Record, sha256, sha256_file, workspace_json,
};

const SERVER_LIMIT: Duration = Duration::from_secs(10);

struct State {
    root: PathBuf,
    host: Option<Value>,
    record: Option<Record>,
    receipts: Value,
    work_items: Vec<String>,
    mcp_entries: Vec<HostMcpEntry>,
    disabled: Vec<String>,
}

fn gather(root: &Path) -> State {
    let host = host_file(root);
    let record = install::installed(root)
        .ok()
        .flatten()
        .map(|(_, record)| record);
    let receipts = hook::receipts_path(root)
        .and_then(|path| super::read_json(&path).ok())
        .filter(|value| value["format"] == hook::RECEIPTS_FORMAT)
        .unwrap_or(Value::Null);
    let mut work_items: Vec<String> = std::fs::read_dir(root.join(".critx/work"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    work_items.sort();
    let mcp_entries = match (&host, &record) {
        (Some(host), Some(record)) => registrations(root, host, record),
        _ => Vec::new(),
    };
    let disabled = mcp_entries
        .iter()
        .filter_map(HostMcpEntry::not_offered_note)
        .collect();
    State {
        root: root.to_path_buf(),
        host,
        record,
        receipts,
        work_items,
        mcp_entries,
        disabled,
    }
}

/// The suite servers Claude Code's `disabledMcpjsonServers` turns off, with
/// the settings file that lists each, and the settings files that could not
/// be read through the workspace's path checks.
fn claude_disabled(root: &Path) -> (Vec<(String, &'static str)>, Vec<String>) {
    let mut disabled = Vec::new();
    let mut unreadable = Vec::new();
    for settings in [claude::SETTINGS_PATH, claude::PROJECT_SETTINGS_PATH] {
        let value = match workspace_json(root, settings) {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(reason) => {
                unreadable.push(reason);
                continue;
            }
        };
        for name in value
            .get("disabledMcpjsonServers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if claude::MCP_SERVER_NAMES.contains(&name)
                && !disabled.iter().any(|(known, _)| known == name)
            {
                disabled.push((name.to_owned(), settings));
            }
        }
    }
    (disabled, unreadable)
}

/// Last recorded results, newest first: status, command, path, code.
fn results(state: &State) -> Vec<(u64, String)> {
    let mut rows: Vec<(u64, String)> = state.receipts["artifacts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, entry)| {
            let line = format!(
                "{:<10} {:<24} {path}{}",
                entry["status"].as_str().unwrap_or("?"),
                entry["command"].as_str().unwrap_or("-"),
                entry["code"]
                    .as_str()
                    .map(|code| format!("  ({code})"))
                    .unwrap_or_default()
            );
            (entry["at"].as_u64().unwrap_or(0), line)
        })
        .collect();
    rows.sort_by(|left, right| right.cmp(left));
    rows
}

fn names(value: &Value) -> Vec<String> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name.clone())
        .collect()
}

/// The suite's `PostToolUse` entries for one host, rendered from the tool and
/// root `critx-host.json` names, exactly as an installation writes them.
fn suite_post_tool_entries(host_json: &Value, host: Host) -> Option<Vec<Value>> {
    let root = host_json["root"].as_str()?;
    let cli = host_json.pointer("/tools/critx-workflow")?.as_str()?;
    let mut values = BTreeMap::from([
        ("root".to_owned(), root.to_owned()),
        ("critx-workflow".to_owned(), cli.to_owned()),
    ]);
    let wanted = match host {
        Host::ClaudeCode => claude::settings(&values, &Map::new(), claude::Permissions::None),
        Host::Agy => {
            values.insert("root-sh".to_owned(), agy::shell_quote("--root", root).ok()?);
            values.insert(
                "critx-workflow-sh".to_owned(),
                agy::shell_quote("critx-workflow", cli).ok()?,
            );
            agy::hooks(&values)
        }
    };
    host.post_tool_pointer()
        .iter()
        .try_fold(&wanted, |value, key| value.get(*key))
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .cloned()
}

/// Whether the host's configuration on disk holds the suite's `PostToolUse`
/// hook now, whoever put it there.
fn post_tool_hook_active(root: &Path, host_json: &Value, host: Host) -> bool {
    let Some(wanted) = suite_post_tool_entries(host_json, host) else {
        return false;
    };
    let files: &[&str] = match host {
        Host::ClaudeCode => &[claude::SETTINGS_PATH, claude::PROJECT_SETTINGS_PATH],
        Host::Agy => &[agy::HOOKS_PATH],
    };
    files.iter().any(|file| {
        workspace_json(root, file)
            .ok()
            .flatten()
            .is_some_and(|document| {
                host.post_tool_pointer()
                    .iter()
                    .try_fold(&document, |value, key| value.get(*key))
                    .and_then(Value::as_array)
                    .is_some_and(|list| wanted.iter().all(|entry| list.contains(entry)))
            })
    })
}

/// What a host's MCP configuration holds at one suite server key.
enum McpState {
    /// Exactly the suite's definition: started and asked for its tools.
    Suite(Value),
    /// Listed in Claude Code's `disabledMcpjsonServers` by the owner: not started.
    OwnerDisabled(&'static str),
    /// Another definition at the suite's key: sessions use it; never started here.
    Foreign { server: Value, disabled: bool },
    /// No entry, and `host disable mcp` took the suite's out.
    Disabled,
    /// No entry although the installation registered one.
    Missing,
    /// The configuration file could not be read through the path checks.
    Unreadable(String),
}

struct HostMcpEntry {
    host: &'static str,
    path: &'static str,
    name: String,
    state: McpState,
}

impl HostMcpEntry {
    const fn label(&self) -> &'static str {
        match self.state {
            McpState::Suite(_) => "active",
            McpState::OwnerDisabled(_) => "owner_disabled",
            McpState::Foreign { disabled: true, .. } => "foreign_disabled",
            McpState::Foreign {
                disabled: false, ..
            } => "foreign",
            McpState::Disabled => "disabled",
            McpState::Missing => "missing",
            McpState::Unreadable(_) => "unreadable",
        }
    }

    fn not_offered_note(&self) -> Option<String> {
        let (name, path) = (&self.name, self.path);
        match &self.state {
            McpState::Suite(_) => None,
            McpState::OwnerDisabled(s) => Some(format!("{name} (disabled by {s})")),
            McpState::Disabled => Some(format!("{name} (disabled by host disable mcp)")),
            McpState::Foreign { disabled: true, .. } => Some(format!(
                "{name} (disabled by host disable mcp; foreign in {path})"
            )),
            McpState::Foreign {
                disabled: false, ..
            } => Some(format!("{name} (foreign definition in {path})")),
            McpState::Missing => Some(format!("{name} (missing from {path})")),
            McpState::Unreadable(_) => Some(format!("{name} (unreadable {path})")),
        }
    }
}

fn active_mcp_servers(entries: &[HostMcpEntry]) -> Vec<String> {
    let mut active = Vec::new();
    for entry in entries {
        if matches!(entry.state, McpState::Suite(_)) && !active.contains(&entry.name) {
            active.push(entry.name.clone());
        }
    }
    active
}

fn mcp_summary(active: &[String], has_not_offered: bool) -> String {
    if !active.is_empty() {
        active.join(", ")
    } else if has_not_offered {
        "none active".to_owned()
    } else {
        "none".to_owned()
    }
}

/// Each installed host's registration at each suite server key, compared with
/// the verified `critx-host.json`.
fn registrations(root: &Path, trusted: &Value, record: &Record) -> Vec<HostMcpEntry> {
    let mut entries = Vec::new();
    let Some(desired_table) = trusted["mcp_servers"].as_object() else {
        return entries;
    };
    let owner_disabled = claude_disabled(root).0;
    let mut inspected = BTreeSet::new();
    for host_name in &record.hosts {
        let Ok(host) = Host::parse(host_name) else {
            continue;
        };
        if !inspected.insert(host) {
            continue;
        }
        let path = host.mcp_path();
        let document = workspace_json(root, path);
        let edit = record.edits.iter().find(|edit| edit.path == path);
        for &server_name in host.mcp_server_names() {
            let Some(desired) = desired_table.get(server_name) else {
                continue;
            };
            let disabled = edit.is_some_and(|edit| {
                edit.added.iter().any(|addition| {
                    addition.pointer.as_slice() == ["mcpServers"]
                        && addition.key.as_deref() == Some(server_name)
                        && addition.disabled
                })
            });
            let state = match &document {
                Err(reason) => McpState::Unreadable(reason.clone()),
                Ok(document) => {
                    let on_disk = document
                        .as_ref()
                        .and_then(|document| document.get("mcpServers"))
                        .and_then(|servers| servers.get(server_name));
                    let owner = owner_disabled
                        .iter()
                        .find(|(name, _)| host == Host::ClaudeCode && name == server_name);
                    match (on_disk, owner) {
                        (Some(_), Some((_, settings))) => McpState::OwnerDisabled(settings),
                        (Some(actual), None) if actual == desired => {
                            McpState::Suite(actual.clone())
                        }
                        (Some(actual), None) => McpState::Foreign {
                            server: actual.clone(),
                            disabled,
                        },
                        (None, _) if disabled => McpState::Disabled,
                        (None, _) => McpState::Missing,
                    }
                }
            };
            entries.push(HostMcpEntry {
                host: host.name(),
                path,
                name: server_name.to_owned(),
                state,
            });
        }
    }
    entries
}

/// `critx-host.json` as this user's installation wrote it: its digest matches
/// the per-user binding and the record, and it names this root.
pub(super) fn verified_host(root: &Path, record: &Record) -> Result<Value, String> {
    let path = install::destination(root, HOST_FILE)?;
    let bytes = read_bounded(&path, MAX_JSON_BYTES)?;
    let digest = sha256(&bytes);
    let binding = install::user_binding(root)?;
    let bound = std::fs::read_to_string(&binding).ok();
    let recorded = record
        .files
        .iter()
        .chain(&record.present)
        .any(|file| file.path == HOST_FILE && file.sha256 == digest);
    let host = critx_wire::parse_unique_json(&bytes).ok();
    let names_root = host.as_ref().is_some_and(|host| {
        host["format"] == HOST_FORMAT && host["root"].as_str().map(Path::new) == Some(root)
    });
    match host {
        Some(host) if bound.as_deref() == Some(digest.as_str()) && recorded && names_root => {
            Ok(host)
        }
        _ => Err(format!(
            "{HOST_FILE} does not match this user's installation digest in {}; host check starts no MCP server and probes no tool it names. Run critx-workflow host install --tools <DIR> ... explicitly",
            binding.display()
        )),
    }
}

/// The session context: what is installed here, in about `limit` bytes.
pub(super) fn summary(root: &Path, host_kind: Host, limit: usize) -> String {
    // A session directory may be reported through a link; the path checks start from the real one.
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let state = gather(&root);
    let mut text = match (&state.host, &state.record) {
        (Some(_), Some(record)) => {
            let tools: Vec<String> = record
                .tools
                .iter()
                .map(|tool| {
                    let absent: Vec<&str> = tool
                        .features
                        .iter()
                        .filter(|(_, state)| *state == "absent")
                        .map(|(name, _)| name.as_str())
                        .collect();
                    if absent.is_empty() {
                        tool.name.clone()
                    } else {
                        format!("{} (without {})", tool.name, absent.join(", "))
                    }
                })
                .collect();
            let active = active_mcp_servers(&state.mcp_entries);
            format!(
                "CritX suite installed in {} for {}. Tools, by absolute path in critx-host.json: {}. MCP servers: {}{}. Use critx to select a profile, critx-assurance to challenge a claim and /critx-status for details.",
                state.root.display(),
                record.hosts.join(" and "),
                tools.join(", "),
                mcp_summary(&active, !state.disabled.is_empty()),
                if state.disabled.is_empty() {
                    String::new()
                } else {
                    format!("; not offered: {}", state.disabled.join(", "))
                },
            )
        }
        _ => format!(
            "CritX suite: no installation recorded in {} ({HOST_FILE} is absent).",
            state.root.display()
        ),
    };
    if !state.work_items.is_empty() {
        use std::fmt::Write as _;
        let _ = write!(
            text,
            " Work items under .critx/work: {}.",
            state.work_items.join(", ")
        );
    }
    let rows = results(&state);
    if !rows.is_empty() {
        text.push_str(" Last recorded results:");
        for (_, line) in rows.iter().take(3) {
            text.push_str(&format!(
                " [{}]",
                line.split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
    }
    let hook_note = match (&state.host, &state.record) {
        (Some(host), _) if post_tool_hook_active(&state.root, host, host_kind) => {
            " Enabled post-tool hooks check supported artifacts after write or edit; distinguish recorded check results from unchecked work."
        }
        (_, Some(_)) => {
            " Automatic post-tool checks are disabled or not installed; run checks explicitly and distinguish recorded check results from unchecked work."
        }
        (_, None) => {
            " No post-tool hooks are installed; run checks explicitly and distinguish recorded check results from unchecked work."
        }
    };
    text.push_str(hook_note);
    text.push_str(" A result describes bytes and is not domain acceptance or permission to act.");
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn status_json(state: &State, active_mcp: &[String]) -> Value {
    let mcp_registrations: Vec<Value> = state
        .mcp_entries
        .iter()
        .map(|entry| {
            json!({
                "host": entry.host,
                "path": entry.path,
                "name": entry.name,
                "state": entry.label(),
            })
        })
        .collect();
    json!({
        "format": "critx-host-status/1",
        "root": state.root.display().to_string(),
        "installed": state.record.is_some(),
        "hosts": state.record.as_ref().map(|record| record.hosts.clone()),
        "tools": state.record.as_ref().map(|record| serde_json::to_value(&record.tools).unwrap_or(Value::Null)),
        "mcp_servers": state.record.as_ref().map(|_| active_mcp),
        "planned_mcp_servers": state.host.as_ref().and_then(|host| host.get("mcp_servers")).map(names),
        "mcp_registrations": mcp_registrations,
        "not_offered": state.disabled,
        "missions": state.work_items,
        "results": state.receipts.get("artifacts").unwrap_or(&Value::Null),
    })
}

pub(super) fn status(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &["--root"], &["--json", "--wait"])?;
    let state = gather(&arguments.root()?);
    let active_mcp = active_mcp_servers(&state.mcp_entries);
    if arguments.switch("--json") {
        crate::terminal::output(status_json(&state, &active_mcp))?;
    } else {
        status_line!("CritX suite in {}", state.root.display());
        match (&state.host, &state.record) {
            (Some(host), Some(record)) => {
                status_line!(
                    "installation  {} for {} (record {})",
                    record.format,
                    record.hosts.join(", "),
                    host["record"].as_str().unwrap_or("?")
                );
                status_line!("tools");
                for tool in &record.tools {
                    let features: Vec<String> = tool
                        .features
                        .iter()
                        .map(|(name, state)| format!("{name}: {state}"))
                        .collect();
                    status_line!(
                        "  {:<24} {:<28} {}",
                        tool.name,
                        tool.version.as_deref().unwrap_or("version not reported"),
                        features.join("; ")
                    );
                }
                status_line!(
                    "mcp servers   {}",
                    mcp_summary(&active_mcp, !state.disabled.is_empty())
                );
                for disabled in &state.disabled {
                    status_line!("  not offered: {disabled}");
                }
                status_line!("profiles      {}", names(&host["run"]).join(", "));
                let components: Vec<String> = install::components(record)
                    .into_iter()
                    .map(|(name, state)| format!("{name} {state}"))
                    .collect();
                status_line!("components    {}", components.join("; "));
            }
            _ => status_line!("installation  none recorded here; see critx-workflow host plan"),
        }
        #[cfg(unix)]
        if let Some(line) = super::service::summary(&state.root) {
            status_line!("services      {line}");
        }
        status_line!(
            "work items    {}",
            if state.work_items.is_empty() {
                "none under .critx/work".to_owned()
            } else {
                state.work_items.join(", ")
            }
        );
        let rows = results(&state);
        status_line!(
            "last results  {}",
            if rows.is_empty() { "none recorded" } else { "" }
        );
        for (_, line) in rows.iter().take(20) {
            status_line!("  {line}");
        }
        status_line!(
            "A result describes the bytes it was computed from. It is not domain acceptance and grants no permission to act."
        );
    }
    if arguments.switch("--wait") {
        crate::terminal::diagnostic("Press Enter to close.");
        std::io::stdin()
            .lock()
            .read_line(&mut String::new())
            .map_err(|e| format!("cannot read --wait input: {e}"))?;
    }
    Ok(0)
}

/// The `env` of one MCP registration, as name and value pairs.
fn server_env(server: &Value) -> Result<Vec<(String, String)>, String> {
    match server.get("env") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(variables)) => variables
            .iter()
            .map(|(name, value)| {
                value
                    .as_str()
                    .map(|value| (name.clone(), value.to_owned()))
                    .ok_or_else(|| format!("env {name} is not a string"))
            })
            .collect(),
        Some(_) => Err("env is not an object".to_owned()),
    }
}

/// The `result` object of one JSON-RPC reply; an `error` reply or a reply
/// without a result object is a failure.
fn rpc_result<'a>(reply: &'a Value, method: &str) -> Result<&'a Value, String> {
    if let Some(error) = reply.get("error") {
        let code = error
            .get("code")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("{method} answered with an invalid JSON-RPC error"))?;
        return Err(format!(
            "{method} answered JSON-RPC error {code}; check the server registration and supported methods"
        ));
    }
    reply
        .get("result")
        .filter(|result| result.is_object())
        .ok_or_else(|| format!("{method} answered without a result object"))
}

/// Start one stdio MCP server with its registration's arguments and
/// environment, and return the names of the tools it lists.
fn list_tools(
    command: &str,
    args: &[String],
    env: &[(String, String)],
) -> Result<Vec<String>, String> {
    let mut child = Command::new(command)
        .args(args)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;
    let result = (|| {
        let mut stdin = child.stdin.take().ok_or("no input channel")?;
        let stdout = child.stdout.take().ok_or("no output channel")?;
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let result = match reader
                    .by_ref()
                    .take(MAX_JSON_BYTES + 1)
                    .read_line(&mut line)
                {
                    Ok(0) => break,
                    Ok(n) if n as u64 > MAX_JSON_BYTES => Err("MCP reply exceeds 4 MiB"),
                    Ok(_) if line.ends_with('\n') => Ok(line),
                    _ => Err("incomplete or unreadable MCP reply"),
                };
                let failed = result.is_err();
                if sender.send(result).is_err() || failed {
                    break;
                }
            }
        });
        let mut request = |message: Value, id: Option<u64>| -> Result<Value, String> {
            writeln!(stdin, "{message}")
                .and_then(|()| stdin.flush())
                .map_err(|error| format!("could not write: {error}"))?;
            let Some(id) = id else {
                return Ok(Value::Null);
            };
            let start = std::time::Instant::now();
            loop {
                let remaining = SERVER_LIMIT
                    .checked_sub(start.elapsed())
                    .ok_or("no answer in time")?;
                let line = receiver
                    .recv_timeout(remaining)
                    .map_err(|reason| match reason {
                        mpsc::RecvTimeoutError::Disconnected => "server closed without a reply",
                        mpsc::RecvTimeoutError::Timeout => "no answer in time",
                    })??;
                if let Ok(reply) = serde_json::from_str::<Value>(&line)
                    && reply["id"] == id
                {
                    return Ok(reply);
                }
            }
        };
        let initialized = request(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "critx-workflow host check", "version": env!("CARGO_PKG_VERSION")}}}),
            Some(1),
        )?;
        rpc_result(&initialized, "initialize")?;
        request(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            None,
        )?;
        let reply = request(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            Some(2),
        )?;
        rpc_result(&reply, "tools/list")?["tools"]
            .as_array()
            .ok_or("tools/list answered without a tools array")?
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "tools/list named a tool without a name".to_owned())
            })
            .collect()
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// Start one suite server exactly as registered and print the tools it lists.
fn probe_server(server: &Value, label: &str) -> Result<Vec<String>, String> {
    let Some(command) = server["command"].as_str().filter(|cmd| !cmd.is_empty()) else {
        return Err("no command configured".to_owned());
    };
    let argv: Vec<String> = server["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let tools = list_tools(command, &argv, &server_env(server)?);
    if let Ok(tools) = &tools {
        status_line!("server {label}  tools: {}", tools.join(", "));
    }
    tools
}

pub(super) fn check(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &["--root"], &["--fix", "--apply"])?;
    let root = arguments.root()?;
    if arguments.switch("--fix") {
        // Repair is the installation run again with its recorded arguments and --fix:
        // missing or changed files come back (changed ones are backed up first),
        // missing entries are added again, deviations are replaced.
        let code = install::repair(&root, arguments.switch("--apply"))?;
        crate::terminal::output("")?;
        return check(&["--root".to_owned(), root.display().to_string()])
            .map(|after| after.max(code));
    }
    let Some((record_path, record)) = install::installed(&root)? else {
        return Err(format!(
            "{} holds no installation by this installer ({HOST_FILE} is absent); see critx-workflow host plan",
            root.display()
        ));
    };
    let mut findings = 0_u32;
    let mut finding = |line: String| -> Result<(), String> {
        findings += 1;
        status_line!("FAIL  {line}");
        Ok(())
    };
    status_line!("record {} ({})", record_path.display(), record.format);
    // Digest of a workspace file reached through the path checks; a link is refused.
    let digest = |path: &str| -> Result<Option<String>, String> {
        let target = install::destination(&root, path)?;
        match std::fs::symlink_metadata(&target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{path}: {error}")),
            Ok(metadata) if !metadata.is_file() => Err(format!("{path} is not a regular file")),
            Ok(_) => sha256_file(&target).map(|(digest, _)| Some(digest)),
        }
    };
    let mut intact = 0;
    for file in &record.files {
        match digest(&file.path) {
            Ok(Some(digest)) if digest == file.sha256 => intact += 1,
            Ok(Some(_)) if file.path == HOST_FILE => finding(format!(
                "{HOST_FILE} differs from the installed bytes; run critx-workflow host install --tools <DIR> ... explicitly"
            ))?,
            Ok(Some(_)) => finding(format!(
                "{} differs from the installed bytes; check --fix backs up the change and restores them",
                file.path
            ))?,
            Ok(None) if file.path == HOST_FILE => finding(format!(
                "{HOST_FILE} is missing; run critx-workflow host install --tools <DIR> ... explicitly"
            ))?,
            Ok(None) => finding(format!(
                "{} is missing; check --fix writes it again",
                file.path
            ))?,
            Err(reason) => finding(format!(
                "{reason}; host check does not read it. Replace it with a regular file inside the project"
            ))?,
        }
    }
    status_line!("files  {intact} of {} as installed", record.files.len());
    let changed: Vec<&str> = record
        .present
        .iter()
        .filter(|file| {
            !digest(&file.path).is_ok_and(|digest| digest.as_ref() == Some(&file.sha256))
        })
        .map(|file| file.path.as_str())
        .collect();
    if !record.present.is_empty() {
        status_line!(
            "present {} of {} that were there before the installation still hold the planned bytes",
            record.present.len() - changed.len(),
            record.present.len()
        );
    }
    for path in changed {
        status_line!(
            "note   {path} was present before the installation and has changed or gone since; it is not this installation's, check --fix writes the planned bytes and keeps a backup"
        );
    }
    // A configuration file reached through a link is reported once, wherever it is read.
    let mut refused = BTreeSet::new();
    for edit in &record.edits {
        if digest(&edit.path).is_ok_and(|digest| digest.as_ref() == Some(&edit.after_sha256)) {
            status_line!(
                "edit   {}  as installed ({} entries)",
                edit.path,
                edit.added.len()
            );
            continue;
        }
        let mut document = match workspace_json(&root, &edit.path) {
            Ok(document) => document.unwrap_or(Value::Null),
            Err(reason) => {
                if refused.insert(edit.path.clone()) {
                    finding(format!(
                        "{reason}; host check reads nothing from it and starts nothing it names. Replace it with a regular file inside the project"
                    ))?;
                }
                continue;
            }
        };
        let present = claude::remove_entries(&mut document, &edit.added);
        let enabled = edit
            .added
            .iter()
            .filter(|addition| !addition.disabled)
            .count();
        if present == enabled {
            status_line!(
                "edit   {}  changed since installation; all {present} enabled entries are present",
                edit.path
            );
        } else {
            finding(format!(
                "{} holds {present} of {enabled} enabled entries; check --fix adds the missing ones again",
                edit.path
            ))?;
        }
    }
    for (component, state) in install::components(&record) {
        if state.contains("disabled") {
            status_line!(
                "note   {component} {state} by host disable; host enable {component} turns it back on"
            );
        }
    }
    // Only this user's own critx-host.json decides which server or tool may be started.
    let trusted = match verified_host(&root, &record) {
        Ok(host) => Some(host),
        Err(reason) => {
            finding(reason)?;
            None
        }
    };
    if record
        .hosts
        .iter()
        .any(|host| host == Host::ClaudeCode.name())
    {
        for reason in claude_disabled(&root).1 {
            finding(format!(
                "{reason}; its disabledMcpjsonServers are not read and no server is started on their account. Replace it with a regular file inside the project"
            ))?;
        }
    }
    let entries = trusted
        .as_ref()
        .map_or_else(Vec::new, |trusted| registrations(&root, trusted, &record));
    let mut listed: Vec<(String, Result<Vec<String>, String>)> = Vec::new();
    for entry in &entries {
        let multi = entries
            .iter()
            .filter(|other| other.name == entry.name)
            .count()
            > 1;
        let label = if multi {
            format!("{} ({})", entry.name, entry.path)
        } else {
            entry.name.clone()
        };
        let (name, path) = (&entry.name, entry.path);
        match &entry.state {
            McpState::Suite(server) => {
                let tools = probe_server(server, &label);
                if let Err(reason) = &tools {
                    finding(format!("MCP server {label} does not answer: {reason}"))?;
                }
                listed.push((name.clone(), tools));
            }
            McpState::OwnerDisabled(settings) => status_line!(
                "note   MCP server {name} (disabled by {settings}): the owner turned it off in Claude Code's disabledMcpjsonServers, left as it is; not started"
            ),
            McpState::Foreign {
                server,
                disabled: true,
            } => status_line!(
                "note   {path} mcpServers.{name} holds a foreign definition (command: {}) that sessions use; the suite's server is disabled by host disable mcp; not started",
                server["command"].as_str().unwrap_or("none")
            ),
            McpState::Foreign {
                server,
                disabled: false,
            } => finding(format!(
                "{path} mcpServers.{name} holds a foreign definition (command: {}) that sessions use instead of the suite's server; host check does not start it. check --fix replaces it (uninstall restores it)",
                server["command"].as_str().unwrap_or("none")
            ))?,
            McpState::Disabled => status_line!(
                "note   MCP server {name} ({path}): disabled by host disable mcp; not started"
            ),
            McpState::Missing => finding(format!(
                "MCP server {name} is missing from {path}; check --fix restores it"
            ))?,
            McpState::Unreadable(reason) => {
                if refused.insert(path.to_owned()) {
                    finding(format!(
                        "{reason}; host check reads nothing from it and starts nothing it names. Replace it with a regular file inside the project"
                    ))?;
                }
            }
        }
    }
    for tool in &record.tools {
        let path = Path::new(&tool.path);
        match sha256_file(path) {
            Ok((digest, _)) if digest == tool.sha256 => {}
            Ok(_) => finding(format!(
                "{} was replaced since installation; check --fix records the new build",
                tool.path
            ))?,
            Err(_) => {
                finding(format!(
                    "{} is missing; rebuild it or install with another --tools directory",
                    tool.path
                ))?;
                continue;
            }
        }
        // A tool is probed only under the path this user's critx-host.json names for it.
        let Some(host) = trusted.as_ref().filter(|host| {
            host.get("tools")
                .and_then(|tools| tools.get(&tool.name))
                .and_then(Value::as_str)
                == Some(tool.path.as_str())
        }) else {
            status_line!(
                "note   tool {} not probed: {HOST_FILE} as installed for this user does not name {}",
                tool.name,
                tool.path
            );
            continue;
        };
        let live = install::describe_tool(&tool.name, path, &host["probes"])?;
        let mut features = Vec::new();
        for feature in host
            .get("probes")
            .and_then(|probes| probes.get(&tool.name))
            .and_then(|probe| probe.get("features"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = feature["name"].as_str().unwrap_or_default();
            // A feature that shows only as an MCP tool is read from the servers listed above.
            let state = match feature["mcp_tool"]
                .as_str()
                .and_then(|target| target.split_once(':'))
            {
                Some((server, wanted)) => match listed.iter().find(|(known, _)| {
                    known == server || server.strip_prefix("critx-") == Some(known.as_str())
                }) {
                    Some((_, Ok(tools))) if wanted == "*" && !tools.is_empty() => {
                        "present".to_owned()
                    }
                    Some((_, Ok(tools))) if tools.iter().any(|tool| tool == wanted) => {
                        "present".to_owned()
                    }
                    Some((_, Ok(_))) => "absent".to_owned(),
                    _ => format!(
                        "not observed: MCP server {server} is not registered or does not answer"
                    ),
                },
                None => live.features.get(name).cloned().unwrap_or_default(),
            };
            features.push(format!("{name}: {state}"));
        }
        status_line!(
            "tool   {:<24} {:<28} {}",
            tool.name,
            live.version.as_deref().unwrap_or("version not reported"),
            features.join("; ")
        );
        if let Some(first) = on_path(&tool.name).filter(|first| first != path) {
            status_line!(
                "note   PATH resolves {} to {}, not to the registered tool; every installed file names the tool by absolute path",
                tool.name,
                first.display()
            );
        }
    }
    for registration in &record.registrations {
        if registration.disabled {
            status_line!(
                "note   {} plugin disabled by host disable herdr",
                registration.host
            );
            continue;
        }
        match herdr::registered() {
            Some(true) => status_line!(
                "host   {}  registered ({})",
                registration.host,
                herdr::PLUGIN_ID
            ),
            Some(false) if registration.applied => finding(format!(
                "{} no longer lists {}; check --fix --apply or run: {}",
                registration.host,
                herdr::PLUGIN_ID,
                registration.register.join(" ")
            ))?,
            Some(false) => status_line!(
                "note   {} does not list {} yet; run: {}",
                registration.host,
                herdr::PLUGIN_ID,
                registration.register.join(" ")
            ),
            None => status_line!(
                "note   {} could not be asked; registration not checked",
                registration.host
            ),
        }
    }
    status_line!(
        "critx-workflow host check: {}",
        if findings == 0 {
            "the installation matches its record".to_owned()
        } else {
            format!("{findings} finding(s)")
        }
    );
    Ok(u8::from(findings != 0))
}
