//! Host-owned launch configuration shared by the ACP and single-turn CLI paths.
use super::{
    Adapter, Error, MAX_REPLACEMENT_BYTES, McpServerSpec, Preset, Result, Scratch, drive, failed,
    identity, read_tool, reviewer_environment,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{Read as _, Write as _},
    path::Path,
    process::Command,
    sync::atomic::AtomicBool,
    time::Instant,
};

pub(super) fn patterns(preset: &Preset) -> Vec<String> {
    preset
        .servers
        .iter()
        .map(|s| format!("mcp__{}__*", s.name))
        .collect()
}

fn tool_name(name: &str, servers: &[McpServerSpec]) -> Option<String> {
    let name = identity(name)?;
    for s in servers {
        let tool = name
            .strip_prefix(&format!("mcp__{}__", s.name))
            .or_else(|| name.strip_prefix(&format!("{}:", s.name)))
            .or_else(|| name.strip_prefix(&format!("{}.", s.name)))
            .unwrap_or(name);
        if read_tool(&s.name, tool) {
            return Some(format!("mcp__{}__{tool}", s.name));
        }
    }
    None
}

pub(super) fn permitted_read(params: &Value, session: &str, servers: &[McpServerSpec]) -> bool {
    if params.get("sessionId").and_then(Value::as_str) != Some(session) {
        return false;
    }
    let Some(call) = params.get("toolCall") else {
        return false;
    };
    if call
        .get("toolCallId")
        .and_then(Value::as_str)
        .and_then(identity)
        .is_none()
    {
        return false;
    }
    if !matches!(
        call.get("kind").and_then(Value::as_str),
        Some("read" | "search")
    ) {
        return false;
    }
    let Some(label) = call
        .get("toolName")
        .or_else(|| call.get("name"))
        .or_else(|| call.get("title"))
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Some((server, tool)) = label
        .strip_prefix("mcp__")
        .and_then(|name| name.split_once("__"))
    else {
        return false;
    };
    servers.iter().any(|s| s.name == server)
        && crate::presets::read_request(server, tool, call.get("rawInput").unwrap_or(&Value::Null))
}

pub(super) fn observe(
    update: &Value,
    servers: &[McpServerSpec],
    calls: &mut BTreeMap<String, String>,
) -> Result<()> {
    let refuse = || failed("The ACP agent attempted to use a tool outside read-only review.");
    let id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .and_then(identity)
        .ok_or_else(refuse)?;
    if servers.is_empty()
        || update
            .get("kind")
            .is_some_and(|kind| !matches!(kind.as_str(), Some("read" | "search" | "other")))
    {
        return Err(refuse());
    }
    let label = update
        .get("toolName")
        .or_else(|| update.get("name"))
        .or_else(|| update.get("title"));
    let name = label
        .map(|v| {
            v.as_str()
                .and_then(|s| tool_name(s, servers))
                .ok_or_else(refuse)
        })
        .transpose()?;
    if update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call") {
        if calls.len() >= 256 || calls.insert(id.into(), name.ok_or_else(refuse)?).is_some() {
            return Err(refuse());
        }
    } else {
        let previous = calls.get(id).ok_or_else(refuse)?;
        if name.as_ref().is_some_and(|name| name != previous) {
            return Err(refuse());
        }
    }
    Ok(())
}

pub(super) fn consulted(
    preset: &Preset,
    cwd: &Path,
    reported: impl Iterator<Item = String>,
) -> Result<Vec<String>> {
    let mut names: BTreeSet<_> = reported.collect();
    if !preset.servers.is_empty() {
        for entry in fs::read_dir(cwd.join("consulted"))
            .map_err(|error| io_error(&error))?
            .take(256)
        {
            let name = entry.map_err(|error| io_error(&error))?.file_name();
            if let Some(name) = name.to_str().and_then(|s| tool_name(s, &preset.servers)) {
                names.insert(name);
            }
        }
    }
    Ok(names.into_iter().collect())
}

fn io_error(error: &std::io::Error) -> Error {
    failed(format!(
        "Cannot prepare or read the isolated review turn: {error}."
    ))
}

fn mcp_json(preset: &Preset, cwd: &Path) -> Result<()> {
    let servers: BTreeMap<_, _> = preset
        .servers
        .iter()
        .map(|s| {
            (
                &s.name,
                json!({"command":s.command,"args":s.args,"env":s.env}),
            )
        })
        .collect();
    fs::write(
        cwd.join("mcp.json"),
        json!({"mcpServers":servers}).to_string(),
    )
    .map_err(|error| io_error(&error))
}

fn omp(cmd: &mut Command, preset: &Preset, cwd: &Path, direct: bool) -> Result<()> {
    let mcp = !preset.servers.is_empty();
    let config = cwd.join("omp.json");
    let (instruction, mcp_settings) = if mcp {
        mcp_json(preset, cwd)?;
        let names = preset
            .servers
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        cmd.args(["--only-mcp", &names, "--tools=", "--no-lsp"]);
        (
            "Use only the supplied read-only MCP servers.",
            json!({"enableProjectConfig":true, "configFile":cwd.join("mcp.json")}),
        )
    } else {
        cmd.arg("--no-tools");
        (
            "Answer the requested review task from the supplied text only. Do not use tools.",
            json!({"enableProjectConfig":false}),
        )
    };
    let settings = json!({
        "retry":{"modelFallback":false}, "contextPromotion":{"enabled":false},
        "memory":{"backend":"off"}, "advisor":{"enabled":false}, "plan":{"defaultOnStartup":false},
        "mcp":mcp_settings
    });
    fs::write(&config, settings.to_string()).map_err(|error| io_error(&error))?;
    cmd.args([
        "--no-extensions",
        "--no-skills",
        "--no-context-files",
        "--no-session",
        "--system-prompt",
        instruction,
        "--config",
    ])
    .arg(config);
    if let Some(tier) = preset.speed.and_then(|s| s.tier(false)) {
        cmd.args(["--service-tier", tier]);
    }
    if direct {
        cmd.args(["-p", "--thinking", &preset.effort]);
        if let Some(profile) = &preset.profile {
            cmd.args(["--profile", profile]);
        } else {
            cmd.args(["--model", &preset.model]);
        }
    } else {
        cmd.arg("acp");
    }
    Ok(())
}

fn pi(cmd: &mut Command, preset: &Preset, cwd: &Path) -> Result<()> {
    let mcp = !preset.servers.is_empty();
    let tier = preset.speed.and_then(|s| s.tier(false));
    if mcp || tier.is_some() {
        let extension = cwd.join("pi-bridge.mjs");
        fs::write(&extension, include_str!("pi-bridge.mjs")).map_err(|e| io_error(&e))?;
        fs::write(
            cwd.join("pi.json"),
            json!({"servers":preset.servers,"tier":tier}).to_string(),
        )
        .map_err(|e| io_error(&e))?;
        cmd.arg("-e").arg(extension);
    }
    cmd.args(["--print", "--no-session"]);
    if mcp {
        cmd.args(["--tools", "critx_review"]);
    } else {
        cmd.arg("--no-tools");
    }
    cmd.env_remove("NECRO_PI_CONTEXT_MODE")
        .env_remove("PI_SESSION_ID")
        .args([
            "--no-extensions",
            "--model",
            &preset.model,
            "--thinking",
            &preset.effort,
            "--offline",
            "--no-mcp",
            "--no-context-files",
            "--no-skills",
            "--no-prompt-templates",
            "--no-approve",
            "--agent-dir",
        ])
        .arg(cwd.join("agent"));
    Ok(())
}

fn vibe(cmd: &mut Command, preset: &Preset, cwd: &Path, direct: bool) -> Result<()> {
    cmd.env("VIBE_HOME", cwd);
    let enabled = patterns(preset);
    let servers: Vec<_> = preset
        .servers
        .iter()
        .map(|s| {
            json!({
                "name":s.name,"transport":"stdio","command":s.command,"args":s.args,"env":s.env
            })
        })
        .collect();
    let disabled: &[&str] = if enabled.is_empty() { &["*"] } else { &[] };
    let config = json!({"enabled_tools":enabled,"disabled_tools":disabled,"mcp_servers":servers,"disable_welcome_banner":true,
        "active_model":preset.model, "thinking":preset.effort});
    fs::write(
        cwd.join("config.toml"),
        toml::to_string(&config).map_err(|e| failed(e.to_string()))?,
    )
    .map_err(|error| io_error(&error))?;
    if direct {
        cmd.args([
            "--output",
            "text",
            "--model",
            &preset.model,
            "--thinking",
            &preset.effort,
        ]);
        if enabled.is_empty() {
            cmd.args(["--disabled-tools", "*"]);
        }
        for name in enabled {
            cmd.arg("--enabled-tools").arg(name);
        }
        cmd.arg("-p");
    }
    Ok(())
}

fn codex(cmd: &mut Command, preset: &Preset, cwd: &Path, direct: bool) -> Result<()> {
    cmd.env("CODEX_HOME", cwd);
    let mut settings = vec![
        "approval_policy=\"never\"".to_owned(),
        "sandbox_mode=\"read-only\"".into(),
        "web_search=\"disabled\"".into(),
        "features.shell_tool=false".into(),
        "features.hooks=false".into(),
        "features.memories=false".into(),
        "features.plugins=false".into(),
        "project_doc_max_bytes=0".into(),
    ];
    if let Some(tier) = preset.speed.and_then(|s| s.tier(true)) {
        settings.push(format!("service_tier={}", json!(tier)));
    }
    if !preset.effort.is_empty() {
        settings.push(format!("model_reasoning_effort={}", json!(preset.effort)));
    }
    if direct {
        cmd.args([
            "exec",
            "--ephemeral",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
            "-m",
            &preset.model,
            "--ignore-user-config",
            "--ignore-rules",
            "--no-subagents",
        ]);
        for server in &preset.servers {
            let key = format!("mcp_servers.{}", server.name);
            settings.push(format!("{key}.command={}", json!(server.command)));
            settings.push(format!("{key}.args={}", json!(server.args)));
            for (name, value) in &server.env {
                settings.push(format!("{key}.env.{}={}", json!(name), json!(value)));
            }
        }
        for setting in settings {
            cmd.arg("-c").arg(setting);
        }
        cmd.arg("-");
    } else {
        fs::write(cwd.join("config.toml"), settings.join("\n"))
            .map_err(|error| io_error(&error))?;
    }
    Ok(())
}

pub(super) fn prepare(
    cmd: &mut Command,
    preset: &mut Preset,
    cwd: &Path,
    direct: bool,
) -> Result<()> {
    reviewer_environment(cmd);
    cmd.current_dir(cwd);
    if !preset.servers.is_empty() {
        let audit = cwd.join("consulted");
        fs::create_dir(&audit).map_err(|error| io_error(&error))?;
        for server in &mut preset.servers {
            server.env.insert(
                "CRITX_REVIEW_TOOL_DIR".into(),
                audit.to_string_lossy().into_owned(),
            );
        }
    }
    match preset.adapter {
        Adapter::Pi => pi(cmd, preset, cwd)?,
        Adapter::Omp => omp(cmd, preset, cwd, direct)?,
        Adapter::Agy if direct => {
            // The print interface has no per-turn MCP configuration. Never
            // substitute the account's ambient servers for the ACP bridge.
            if !preset.servers.is_empty() {
                return Err(failed("Agy requires ACP for read-only MCP tools."));
            }
            let denied = [
                "command(*)",
                "write_file(*)",
                "read_file(*)",
                "read_url(*)",
                "execute_url(*)",
                "download_url(*)",
                "mcp(*)",
            ];
            let settings = json!({"toolPermission":"request-review","allowNonWorkspaceAccess":false,
                "permissions":{"deny":denied,"allow":[]}});
            cmd.args([
                "--sandbox",
                "--disable-slash-commands",
                "--model",
                &preset.model,
                "--effort",
                &preset.effort,
                "--settings",
                &settings.to_string(),
            ]);
        }
        Adapter::Vibe => vibe(cmd, preset, cwd, direct)?,
        Adapter::Codex => codex(cmd, preset, cwd, direct)?,
        Adapter::Claude if direct => {
            cmd.args([
                "-p",
                "--output-format",
                "text",
                "--model",
                &preset.model,
                "--effort",
                &preset.effort,
                "--no-session-persistence",
                "--permission-mode",
                "dontAsk",
                "--tools",
                "",
                "--strict-mcp-config",
            ]);
            if preset.servers.is_empty() {
                cmd.arg("--safe-mode");
            } else {
                mcp_json(preset, cwd)?;
                cmd.arg("--mcp-config")
                    .arg(cwd.join("mcp.json"))
                    .arg("--allowedTools")
                    .args(patterns(preset));
                cmd.args([
                    "--settings",
                    r#"{"disableAllHooks":true,"autoMemoryEnabled":false}"#,
                    "--setting-sources",
                    "",
                ]);
            }
        }
        _ => (),
    }
    Ok(())
}

pub(super) fn direct(
    preset: &Preset,
    program: &OsStr,
    prompt: String,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(String, String, Vec<String>)> {
    let mut preset = preset.clone();
    if [&preset.model, &preset.effort]
        .iter()
        .any(|v| v.starts_with('-'))
    {
        return Err(failed("Invalid model or effort for the review CLI."));
    }
    let scratch = Scratch::new()?;
    let mut cmd = Command::new(program);
    if preset.adapter != Adapter::Agy || preset.command != "agy" {
        cmd.args(&preset.args);
    }
    prepare(&mut cmd, &mut preset, &scratch.0, true)?;
    // Agy takes one print argument. Its customization flag belongs to the ACP subcommand.
    let stdin = if preset.adapter == Adapter::Agy {
        cmd.arg("-p").arg(prompt);
        String::new()
    } else {
        prompt
    };
    let _proxy = super::proxy::attach(&mut cmd, &preset)?;
    let text = drive(
        &mut cmd,
        deadline,
        cancel,
        true,
        move |mut input, output| {
            input
                .write_all(stdin.as_bytes())
                .map_err(|error| io_error(&error))?;
            drop(input);
            let mut bytes = Vec::new();
            output
                .take(MAX_REPLACEMENT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| io_error(&error))?;
            if bytes.len() > MAX_REPLACEMENT_BYTES {
                return Err(Error::limit("The agent answer exceeds 4 MiB."));
            }
            let text = String::from_utf8(bytes)
                .map_err(|_encoding| failed("The review CLI returned invalid UTF-8."))?;
            if text.trim().is_empty() {
                return Err(failed("The review CLI returned no answer."));
            }
            Ok(text)
        },
    )?;
    let tools = consulted(&preset, &scratch.0, std::iter::empty())?;
    Ok((
        format!("{} · {} · {}", preset.id, preset.model, preset.effort),
        text,
        tools,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_requires_this_session_and_an_explicit_read() {
        let servers = [McpServerSpec {
            name: "critx-workflow".into(),
            command: "host".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }];
        let request = |kind: &str, action: &str| {
            json!({
                "sessionId":"review","toolCall":{"toolCallId":"id","kind":kind,
                "title":"mcp__critx-workflow__critx_repo_graph","rawInput":{"action":action}}
            })
        };
        let read = request("read", "query");
        assert!(permitted_read(&read, "review", &servers));
        assert!(!permitted_read(&read, "another", &servers));
        assert!(!permitted_read(&read, "review", &[]));
        for call in [
            request("read", "forge"),
            request("execute", "query"),
            request("edit", "query"),
        ] {
            assert!(!permitted_read(&call, "review", &servers));
        }
    }

    #[test]
    fn pi_uses_a_direct_turn_and_only_the_supplied_bridge() -> Result<()> {
        use crate::presets::{Config, Selection};
        let config = Config::load(None, None)?;
        let mut preset = config.resolve(
            &config.settings,
            &Selection {
                speed: None,
                harness: "pi".into(),
                model: "gpt-6-luna".into(),
                effort: "minimal".into(),
            },
        )?;
        assert_eq!(preset.command, "pi");
        assert!(preset.executable().1);
        let scratch = Scratch::new()?;
        let mut cmd = Command::new("fixture");
        prepare(&mut cmd, &mut preset, &scratch.0, true)?;
        assert!(cmd.get_args().any(|arg| arg == "--no-tools"));
        assert_eq!(cmd.get_current_dir(), Some(scratch.0.as_path()));
        preset.servers.push(McpServerSpec {
            name: "critx-workflow".into(),
            command: "host".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        });
        let mut cmd = Command::new("fixture");
        prepare(&mut cmd, &mut preset, &scratch.0, true)?;
        assert!(cmd.get_args().any(|a| a == "critx_review"));
        assert!(scratch.0.join("pi-bridge.mjs").is_file());
        assert!(scratch.0.join("consulted").is_dir());
        Ok(())
    }

    #[test]
    fn fallback_arguments_and_homes_are_isolated() -> Result<()> {
        for (adapter, flag) in [
            (Adapter::Codex, "--ephemeral"),
            (Adapter::Vibe, "--enabled-tools"),
            (Adapter::Claude, "--strict-mcp-config"),
        ] {
            let scratch = Scratch::new()?;
            let mut preset = Preset {
                profile: None,
                speed: None,
                proxy: None,
                adapter,
                id: "example".into(),
                command: "fixture".into(),
                args: Vec::new(),
                model: "model".into(),
                effort: "high".into(),
                servers: vec![McpServerSpec {
                    name: "regen".into(),
                    command: "host".into(),
                    args: vec!["mcp".into()],
                    env: BTreeMap::new(),
                }],
            };
            let mut cmd = Command::new("fixture");
            prepare(&mut cmd, &mut preset, &scratch.0, true)?;
            let args = cmd.get_args().collect::<Vec<_>>();
            assert!(args.contains(&OsStr::new(flag)));
            assert!(
                cmd.get_envs()
                    .any(|(k, v)| k == "CRITX_MEMORY_MODE" && v == Some(OsStr::new("none")))
            );
            if adapter == Adapter::Codex {
                assert!(args.contains(&OsStr::new("read-only")));
                assert!(args.iter().any(|a| {
                    a.to_string_lossy()
                        .starts_with("mcp_servers.regen.command=")
                }));
            }
            if adapter == Adapter::Vibe {
                let config = fs::read_to_string(scratch.0.join("config.toml"))
                    .map_err(|error| io_error(&error))?;
                assert!(config.contains("[[mcp_servers]]"));
            }
            if adapter == Adapter::Claude {
                assert!(args.contains(&OsStr::new("mcp__regen__*")));
            }
            if adapter != Adapter::Claude {
                let key = if adapter == Adapter::Codex {
                    "CODEX_HOME"
                } else {
                    "VIBE_HOME"
                };
                assert!(
                    cmd.get_envs()
                        .any(|(k, v)| k == key && v == Some(scratch.0.as_os_str()))
                );
            }
        }
        Ok(())
    }
}
