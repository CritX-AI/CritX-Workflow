//! Antigravity (`agy`) project files and native workspace plugin templates.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::substitute_json;

pub(crate) const CRITIC_AGENT: &str =
    include_str!("../../assets/hosts/agy/agents/critx-critic/agent.md");
pub(crate) const STATUS_SKILL: &str =
    include_str!("../../assets/hosts/agy/skills/critx-status/SKILL.md");
pub(crate) const PLUGIN_MANIFEST: &str = include_str!("../../assets/hosts/agy/plugin.json");
const MCP: &str = include_str!("../../assets/hosts/agy/mcp_config.json");
const HOOKS: &str = include_str!("../../assets/hosts/agy/hooks.json");

pub(crate) const SKILLS_DIR: &str = ".agents/skills";
pub(crate) const CRITIC_PATH: &str = ".agents/agents/critx-critic/agent.md";
pub(crate) const PLUGIN_MANIFEST_PATH: &str = ".agents/plugins/critx/plugin.json";
pub(crate) const MCP_PATH: &str = ".agents/plugins/critx/mcp_config.json";
pub(crate) const HOOKS_PATH: &str = ".agents/plugins/critx/hooks.json";

pub(crate) const MCP_SERVER_NAMES: [&str; 3] = ["workflow", "cert", "regen"];

fn template(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// Quote one argument for a POSIX `sh` command hook.
#[cfg(any(not(windows), test))]
pub(crate) fn shell_quote_posix(label: &str, text: &str) -> Result<String, String> {
    if text.contains('\0') {
        return Err(format!(
            "cannot serialize {label} {text:?} for an Antigravity hook command: contains a NUL byte"
        ));
    }
    Ok(format!("'{}'", text.replace('\'', "'\\''")))
}

/// Quote one argument for Windows `cmd.exe` command hooks, refusing characters
/// that trigger environment/delayed expansion or alter `cmd.exe` parsing.
#[cfg(any(windows, test))]
pub(crate) fn shell_quote_windows(label: &str, text: &str) -> Result<String, String> {
    if let Some(ch) = text
        .chars()
        .find(|&ch| ch.is_control() || matches!(ch, '%' | '!' | '"' | '&' | '|' | '<' | '>' | '^'))
    {
        return Err(format!(
            "cannot serialize {label} {text:?} safely for Windows Antigravity hook commands: contains shell metacharacter or control character {ch:?}; move the workspace or tool binary to a path without %, !, \", &, |, <, >, ^, or control characters"
        ));
    }
    // In Windows CRT argv parsing, backslashes immediately preceding the closing
    // quote escape it; double any trailing backslashes so the literal path survives.
    let trailing_backslashes = text.bytes().rev().take_while(|&b| b == b'\\').count();
    let mut quoted = String::with_capacity(text.len() + trailing_backslashes + 2);
    quoted.push('"');
    quoted.push_str(text);
    for _ in 0..trailing_backslashes {
        quoted.push('\\');
    }
    quoted.push('"');
    Ok(quoted)
}

/// Quote one argument for the host platform's shell that runs an Antigravity
/// command hook.
pub(crate) fn shell_quote(label: &str, text: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        shell_quote_windows(label, text)
    }
    #[cfg(not(windows))]
    {
        shell_quote_posix(label, text)
    }
}

/// The MCP servers to register under short server keys (`workflow`, `cert`,
/// `regen`) so Antigravity's `mcp_critx_<server>_<tool>` identifiers stay
/// strictly under 64 characters.
pub(crate) fn mcp_servers(values: &BTreeMap<String, String>) -> (Map<String, Value>, Vec<String>) {
    let mut servers = Map::new();
    let mut skipped = Vec::new();
    if let Some(entries) = template(MCP).get("mcpServers").and_then(Value::as_object) {
        for (name, server) in entries {
            if let Ok(server) = substitute_json(server, values) {
                servers.insert(name.clone(), server);
            } else {
                skipped.push(name.clone());
            }
        }
    }
    (servers, skipped)
}

/// The hook entries for `.agents/plugins/critx/hooks.json`.
pub(crate) fn hooks(values: &BTreeMap<String, String>) -> Value {
    substitute_json(&template(HOOKS), values).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values() -> Result<BTreeMap<String, String>, String> {
        let root = "/project with space";
        let cli = "/tools/critx-workflow";
        Ok(BTreeMap::from([
            ("root".to_owned(), root.to_owned()),
            ("root-sh".to_owned(), shell_quote("--root", root)?),
            ("version".to_owned(), "0.2.0".to_owned()),
            ("critx-workflow".to_owned(), cli.to_owned()),
            (
                "critx-workflow-sh".to_owned(),
                shell_quote("critx-workflow", cli)?,
            ),
            (
                "critx-workflow-mcp".to_owned(),
                "/tools/critx-workflow-mcp".to_owned(),
            ),
            (
                "critx-cert-mcp".to_owned(),
                "/tools/critx-cert-mcp".to_owned(),
            ),
            ("regen".to_owned(), "/tools/regen".to_owned()),
            ("examination-root".to_owned(), "/examination".to_owned()),
        ]))
    }

    #[test]
    fn agy_templates_use_short_server_keys_and_valid_hook_shapes() -> Result<(), String> {
        let all = values()?;
        let (servers, skipped) = mcp_servers(&all);
        assert_eq!(skipped, Vec::<String>::new());
        assert_eq!(
            servers.keys().map(String::as_str).collect::<Vec<_>>(),
            ["workflow", "cert", "regen"]
        );
        assert_eq!(
            servers.get("workflow").and_then(|s| s.get("args")),
            Some(&json!(["--root", "/project with space"]))
        );
        for (server, tool) in [
            ("workflow", "critx_workflow_capabilities"),
            ("workflow", "critx_workflow_assurance_case_project"),
            ("cert", "critx_archive_inspect"),
            ("regen", "render"),
        ] {
            let namespaced = format!("mcp_critx_{server}_{tool}");
            assert!(
                namespaced.len() < 64,
                "{namespaced} is {} chars",
                namespaced.len()
            );
        }

        assert_eq!(
            servers.get("cert").and_then(|s| s.get("args")),
            Some(&json!(["--root", "/examination"]))
        );
        let mut workflow_only = all.clone();
        workflow_only.remove("examination-root");
        assert!(!mcp_servers(&workflow_only).0.contains_key("cert"));
        workflow_only.remove("critx-cert-mcp");
        workflow_only.remove("regen");
        let (partial, missing) = mcp_servers(&workflow_only);
        assert_eq!(
            partial.keys().map(String::as_str).collect::<Vec<_>>(),
            ["workflow"]
        );
        assert_eq!(missing, ["cert", "regen"]);

        let rendered_hooks = hooks(&all);
        let session = rendered_hooks
            .pointer("/critx/SessionStart/0")
            .ok_or("missing SessionStart handler")?;
        assert_eq!(session.get("type"), Some(&json!("command")));
        let expected_cli = shell_quote("critx-workflow", "/tools/critx-workflow")?;
        let expected_root = shell_quote("--root", "/project with space")?;
        assert_eq!(
            session.get("command").and_then(Value::as_str),
            Some(
                format!("{expected_cli} host hook session-start --host agy --root {expected_root}")
                    .as_str()
            )
        );
        assert!(session.get("hooks").is_none());

        let post = rendered_hooks
            .pointer("/critx/PostToolUse/0")
            .ok_or("missing PostToolUse group")?;
        assert_eq!(post.get("matcher"), Some(&json!("write_file|edit_file")));
        let post_cmd = post
            .pointer("/hooks/0/command")
            .and_then(Value::as_str)
            .ok_or("missing PostToolUse command")?;
        assert_eq!(
            post_cmd,
            format!("{expected_cli} host hook post-tool --host agy --root {expected_root}")
        );

        let manifest: Value =
            serde_json::from_str(&super::super::substitute(PLUGIN_MANIFEST, &all)?)
                .map_err(|error| error.to_string())?;
        assert_eq!(manifest, json!({"name": "critx", "version": "0.2.0"}));
        assert!(CRITIC_AGENT.contains("name: critx-critic"));
        assert!(CRITIC_AGENT.contains("tools: [\"read_file\", \"run_command\"]"));
        assert!(CRITIC_AGENT.contains("commandExecutionPolicy: \"sandbox\""));
        assert!(STATUS_SKILL.contains("name: critx-status"));
        Ok(())
    }

    #[test]
    fn windows_hook_quoting_handles_spaces_and_refuses_cmd_metacharacters() -> Result<(), String> {
        let cli = shell_quote_windows(
            "critx-workflow",
            r"C:\Program Files\CritX\critx-workflow.exe",
        )?;
        assert_eq!(cli, r#""C:\Program Files\CritX\critx-workflow.exe""#);
        let root = shell_quote_windows("--root", r"C:\Users\Ada Lovelace\work project")?;
        assert_eq!(root, r#""C:\Users\Ada Lovelace\work project""#);
        assert_eq!(shell_quote_windows("--root", r"C:\")?, r#""C:\\""#);

        let win_values = BTreeMap::from([
            ("critx-workflow-sh".to_owned(), cli.clone()),
            ("root-sh".to_owned(), root.clone()),
        ]);
        let rendered = hooks(&win_values);
        assert_eq!(
            rendered
                .pointer("/critx/SessionStart/0/command")
                .and_then(Value::as_str),
            Some(format!("{cli} host hook session-start --host agy --root {root}").as_str())
        );
        assert_eq!(
            rendered
                .pointer("/critx/PostToolUse/0/hooks/0/command")
                .and_then(Value::as_str),
            Some(format!("{cli} host hook post-tool --host agy --root {root}").as_str())
        );

        for unsafe_path in [
            r"C:\Users\%USERNAME%\project",
            r"C:\work\delay!var",
            r#"C:\work\"quoted"#,
            r"C:\work\a&b",
            r"C:\work\a|b",
            r"C:\work\a<b",
            r"C:\work\a>b",
            r"C:\work\a^b",
            "C:\\work\\line\nbreak",
            "C:\\work\\nul\0byte",
        ] {
            let err = shell_quote_windows("--root", unsafe_path)
                .err()
                .ok_or_else(|| format!("expected refusal for {unsafe_path:?}"))?;
            assert!(
                err.contains("Windows Antigravity hook commands"),
                "unexpected error for {unsafe_path:?}: {err}"
            );
        }
        Ok(())
    }

    #[test]
    fn posix_hook_quoting_preserves_spaces_quotes_and_metacharacters() -> Result<(), String> {
        assert_eq!(
            shell_quote_posix("--root", "/tmp/a b/c'd/$HOME & | % !")?,
            "'/tmp/a b/c'\\''d/$HOME & | % !'"
        );
        assert!(shell_quote_posix("--root", "/tmp/bad\0path").is_err());
        Ok(())
    }
}
