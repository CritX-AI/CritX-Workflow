//! Install and serve the suite inside an agent host (Claude Code, Antigravity, herdr).
//!
//! One rule decides every placement: a host file may name a crate command and
//! its arguments; it may not contain a decision. The files under
//! `assets/hosts` are declarative templates. Which file is an artifact, which
//! check applies, what a status line says and what an installation owns are
//! decided here and in [`crate::operations`].
//!
//! Nothing in this module builds a tool, changes `PATH`, or admits memory,
//! native execution or a release. User-level writes are limited to:
//! - Workflow's own per-user integrity digest under
//!   `$XDG_STATE_HOME/critx-workflow`, or `~/.local/state/critx-workflow`
//!   (`%USERPROFILE%\.local\state\critx-workflow` on Windows) when
//!   `XDG_STATE_HOME` is unset, which binds
//!   each workspace's `critx-host.json` so a tampered workspace file cannot
//!   escalate `host run` profiles (removed by `host uninstall`);
//! - the systemd user unit of `host service enable`, which `disable` removes.
//!
//! `host install --host agy` never creates or modifies Antigravity's user-level
//! configuration under `~/.gemini`. The container and volume of `host service`
//! are created and removed only with `--apply`.

// Only human-readable status lines pass through here. Protocol records, help
// text and the watch pane have their own framing.
macro_rules! status_line {
    ($($arg:tt)+) => {
        $crate::terminal::output($crate::terminal::line(format_args!($($arg)+)))?
    };
}

mod agy;
mod claude;
mod herdr;
mod hook;
mod install;
#[cfg(unix)]
mod processes;
mod record;
mod run;
#[cfg(unix)]
mod service;
mod status;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Supported agent hosts for `critx-workflow host`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Host {
    ClaudeCode,
    Agy,
}

impl Host {
    pub(crate) const ALL: [Self; 2] = [Self::ClaudeCode, Self::Agy];

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|host| host.name() == text)
            .ok_or_else(|| {
                if text == "herdr" {
                    "the herdr plugin is installed by Integrations".to_owned()
                } else {
                    format!(
                        "unknown host {text:?}; this release installs claude-code and agy; Integrations installs the herdr plugin"
                    )
                }
            })
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Agy => "agy",
        }
    }

    pub(crate) const fn skills_dir(self) -> &'static str {
        match self {
            Self::ClaudeCode => claude::SKILLS_DIR,
            Self::Agy => agy::SKILLS_DIR,
        }
    }

    pub(crate) const fn mcp_path(self) -> &'static str {
        match self {
            Self::ClaudeCode => claude::MCP_PATH,
            Self::Agy => agy::MCP_PATH,
        }
    }

    pub(crate) const fn mcp_server_names(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &claude::MCP_SERVER_NAMES,
            Self::Agy => &agy::MCP_SERVER_NAMES,
        }
    }

    pub(crate) const fn post_tool_pointer(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["hooks", "PostToolUse"],
            Self::Agy => &["critx", "PostToolUse"],
        }
    }
}

/// The per-workspace file every `host` route starts from.
pub(crate) const HOST_FILE: &str = "critx-host.json";
pub(crate) const HOST_FORMAT: &str = "critx-host/1";
pub(crate) const RECORD_FORMAT: &str = "critx-host-install/1";
pub(crate) const RECORD_FILE: &str = "host-install.json";
/// Tools a `--tools` directory may hold, in the order they are reported.
pub(crate) const TOOLS: [&str; 7] = [
    "critx-workflow",
    "critx-workflow-mcp",
    "critx-workflow-release",
    "critx-regen",
    "critx-cert",
    "critx-cert-mcp",
    "regen",
];
const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;

const USAGE: &str = "critx-workflow host <command>

  plan      --host claude-code|agy [--host ...] --root DIR --tools DIR
            --source-root workflow=PATH [--source-root cert=PATH] [--source-root regen=PATH] [--source-root guidelines=PATH]
            [--scope project] [--state DIR] [--critic-model NAME] [--permissions none|ask|full]
            [--fix] [--list]
            Reconcile the installation with what is there and write nothing: what it writes,
            what is already present and skipped, and each deviation with its mitigation.
            --permissions none (default): the two hooks only. ask: also the ask rules for
            git push, gh release and cargo publish. full: also the allow rules for the
            read-only checks and MCP tools. --list shows every file, entry, tool and source.
  install   (the arguments of plan) [--fix] [--apply]
            Write what the plan writes and one record (critx-host-install/1). A target that
            already holds the planned bytes is verified and left alone; one that differs is
            kept and reported, or, with --fix, backed up and replaced (uninstall restores
            it). Also writes CritX Workflow's per-user integrity digest for critx-host.json,
            which protects host run profiles, under $XDG_STATE_HOME/critx-workflow, or
            ~/.local/state/critx-workflow when XDG_STATE_HOME is unset
            (%USERPROFILE%\\.local\\state\\critx-workflow on Windows); uninstall removes it.
            This is Workflow's own state, separate from Antigravity's ~/.gemini, which
            --host agy never creates or modifies. Prints each host registration command;
            --apply runs it.
  check     --root DIR [--fix [--apply]]
            Compare the installation with its record. Start each MCP server whose registration
            is exactly the suite's, as this user's critx-host.json names it, and list its tools;
            a foreign or owner-disabled registration is reported and not started. Also each
            tool's version and features, PATH shadowing and disabled servers.
            --fix installs again with the recorded arguments and --fix.
  enable    hooks|permissions|mcp [--root DIR]
  disable   hooks|permissions|mcp [--root DIR]
            Take one part of the installation out of the files that hold it, or put it back.
  uninstall --root DIR [--apply]
            Remove the recorded files and exactly the recorded settings entries; restore
            what --fix replaced.
  hook      session-start|pre-tool|post-tool [--host claude-code|agy] [--root DIR]
            Read one host hook event on standard input; answer in the host's JSON.
  status    [--root DIR] [--json] [--wait]
            Tools, registered servers, components, services and work items with their last
            recorded results.
  run       docs PRODUCT | serve PATH | release inspect  [--root DIR]
            Run one profile of critx-host.json in the foreground of the calling pane.
  herdr-event [--root DIR]
            Report the mission token for a workspace herdr just created.

A result describes files and supplied bytes. It is not domain acceptance and grants no
permission to act. No route changes PATH, builds a tool, or admits memory, native execution
or a release. ";

#[cfg(unix)]
const PLATFORM_USAGE: &str =
    "  service   <status|install|start|stop|enable|disable|database|uninstall|purge> postgres
            One loopback PostgreSQL container for durable release; see host service --help.
  processes [--json] | open ID | status ID | stop ID | open-pane | --watch [--dock] [--width N]
            Unix only. What the suite runs now: critx-* user units, listening suite processes and
            service containers, with the primary URL of each served page. --watch is the
            herdr pane: left click opens the page, right click offers status and terminate.";
#[cfg(not(unix))]
const PLATFORM_USAGE: &str = "";

/// Run one `host` route. `args` are the arguments after `host`.
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let mut args: Vec<String> = match args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(_) => return fail("arguments must be UTF-8"),
    };
    if args.is_empty() {
        return fail("supply a command; see critx-workflow host --help");
    }
    let command = args.remove(0);
    let result = match command.as_str() {
        "--help" | "-h" | "help" => {
            return crate::terminal::deliver(format_args!("{USAGE}\n{PLATFORM_USAGE}"), 0);
        }
        "plan" => install::plan(&args),
        "install" => install::install(&args),
        "uninstall" => install::uninstall(&args),
        "check" => status::check(&args),
        "enable" => install::toggle(&args, true),
        "disable" => install::toggle(&args, false),
        #[cfg(unix)]
        "service" => service::run(&args),
        #[cfg(unix)]
        "processes" => processes::run(&args),
        "status" => status::status(&args),
        "hook" => return hook::run(&args),
        "run" => run::run(&args),
        "herdr-event" => herdr::event(&args),
        _ => Err("unknown command; see critx-workflow host --help".into()),
    };
    match result {
        Ok(code) => code,
        Err(message) => fail(&message),
    }
}

fn fail(message: &str) -> u8 {
    crate::terminal::diagnostic(format_args!("critx-workflow host: {message}"));
    2
}

/// Closed argument syntax: `--name value` options, bare switches, positionals.
#[derive(Debug, Default)]
pub(crate) struct Arguments {
    pub positionals: Vec<String>,
    options: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Arguments {
    pub(crate) fn parse(
        args: &[String],
        options: &[&str],
        switches: &[&str],
    ) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if options.contains(&arg.as_str()) {
                let value = iter.next().ok_or_else(|| format!("{arg} needs a value"))?;
                parsed.options.push((arg.clone(), value.clone()));
            } else if switches.contains(&arg.as_str()) {
                parsed.switches.push(arg.clone());
            } else if arg.starts_with("--") {
                let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
                if options.contains(&name) {
                    return Err(format!("use {name} VALUE instead of {name}=VALUE"));
                }
                return Err(format!(
                    "unknown option {name}; see critx-workflow host --help"
                ));
            } else {
                parsed.positionals.push(arg.clone());
            }
        }
        Ok(parsed)
    }

    pub(crate) fn all(&self, name: &str) -> Vec<&str> {
        self.options
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    pub(crate) fn one(&self, name: &str) -> Result<Option<&str>, String> {
        match self.all(name).as_slice() {
            [] => Ok(None),
            [value] => Ok(Some(value)),
            _ => Err(format!("{name} may be given once")),
        }
    }

    pub(crate) fn switch(&self, name: &str) -> bool {
        self.switches.iter().any(|switch| switch == name)
    }

    /// The `--root` directory as a real absolute path; the current directory when absent.
    pub(crate) fn root(&self) -> Result<PathBuf, String> {
        let root = self.one("--root")?.unwrap_or(".");
        fs::canonicalize(root).map_err(|error| format!("root {root:?} is not a directory: {error}"))
    }
}

/// Use only observations from an existing, bound installation. Reading a
/// repository brief must not launch tools named in workspace data.
pub(crate) fn installed_features(root: &Path) -> Option<BTreeMap<String, Vec<String>>> {
    let (_, record) = install::installed(root).ok()??;
    status::verified_host(root, &record).ok()?;
    Some(
        record
            .tools
            .into_iter()
            .map(|tool| {
                (
                    tool.name,
                    tool.features
                        .into_iter()
                        .filter_map(|(id, state)| (state == "present").then_some(id))
                        .collect(),
                )
            })
            .collect(),
    )
}

/// The parsed `critx-host.json` of a root, when the suite is installed there.
pub(crate) fn host_file(root: &Path) -> Option<Value> {
    let value = workspace_json(root, HOST_FILE).ok()??;
    (value["format"] == HOST_FORMAT).then_some(value)
}

/// One workspace JSON file, resolved through the repository's path checks: a
/// symbolic link anywhere in the path is refused, never followed. `None` when
/// the file is absent.
pub(crate) fn workspace_json(root: &Path, relative: &str) -> Result<Option<Value>, String> {
    let path = crate::RepositoryRoot::open_absolute(root)
        .and_then(|root| root.resolve(Path::new(relative)))
        .map_err(|error| format!("{relative}: {error}"))?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{relative}: {error}")),
        Ok(metadata) if !metadata.is_file() => Err(format!("{relative} is not a regular file")),
        Ok(_) => read_json(&path).map(Some),
    }
}

pub(crate) fn read_json(path: &Path) -> Result<Value, String> {
    let bytes = read_bounded(path, MAX_JSON_BYTES)?;
    critx_wire::parse_unique_json(&bytes)
        .map_err(|_| format!("{} is not JSON with unique keys", path.display()))
}

pub(crate) fn read_bounded(path: &Path, maximum: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 > maximum {
        return Err(format!("{} exceeds its byte bound", path.display()));
    }
    Ok(bytes)
}

/// Resolve an executable named `name` inside `directory` using `suffix`,
/// preferring `name + suffix` when `suffix` is non-empty and falling back to bare `name`.
pub(crate) fn executable_in_with_suffix(
    directory: &Path,
    name: &str,
    suffix: &str,
) -> Option<PathBuf> {
    if !suffix.is_empty() {
        let with_suffix = directory.join(format!("{name}{suffix}"));
        if with_suffix.is_file() {
            return Some(with_suffix);
        }
    }
    let bare = directory.join(name);
    bare.is_file().then_some(bare)
}

/// Resolve an executable named `name` inside `directory` for the current platform.
pub(crate) fn executable_in(directory: &Path, name: &str) -> Option<PathBuf> {
    executable_in_with_suffix(directory, name, std::env::consts::EXE_SUFFIX)
}

/// The first file of this name on `PATH`.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .find_map(|directory| executable_in(&directory, name))
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    critx_wire::sha256_digest(bytes).to_string()
}

/// Digest and size of one file, read in bounded pieces.
pub(crate) fn sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total += read as u64;
    }
    Ok((format!("sha256:{:x}", hasher.finalize()), total))
}

/// What one bounded run of a tool returned.
#[derive(Debug)]
pub(crate) struct Probe {
    pub code: Option<i32>,
    pub stdout: String,
}

/// Run one argv without a shell and without input, for at most `limit`.
/// `None` means the program could not be started or did not finish in time.
pub(crate) fn probe(program: &Path, argv: &[String], limit: Duration) -> Option<Probe> {
    let mut child = Command::new(program)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = (&mut stdout).take(64 * 1024).read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    status.map(|status| Probe {
        code: status.code(),
        stdout,
    })
}

/// Replace every `{{name}}` with its value. A name without a value is
/// returned as an error, so a template entry is kept whole or left out.
pub(crate) fn substitute(text: &str, values: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start..].find("}}") else {
            break;
        };
        let name = &rest[start + 2..start + length];
        let value = values.get(name).ok_or_else(|| name.to_owned())?;
        out.push_str(&rest[..start]);
        out.push_str(value);
        rest = &rest[start + length + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// [`substitute`] in every string of a JSON value.
pub(crate) fn substitute_json(
    value: &Value,
    values: &BTreeMap<String, String>,
) -> Result<Value, String> {
    Ok(match value {
        Value::String(text) => Value::String(substitute(text, values)?),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute_json(item, values))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| Ok((key.clone(), substitute_json(item, values)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// Pretty JSON with a final newline: the form both hosts write themselves.
pub(crate) fn pretty(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution_keeps_an_entry_whole_or_names_what_is_missing() {
        let values = BTreeMap::from([("root".to_owned(), "/work \"x\"".to_owned())]);
        assert_eq!(
            substitute("a {{root}} b {{root}}", &values).as_deref(),
            Ok("a /work \"x\" b /work \"x\"")
        );
        assert_eq!(
            substitute("{{root}} {{regen}}", &values),
            Err("regen".to_owned())
        );
        assert_eq!(
            substitute("{new_output} {{", &values).as_deref(),
            Ok("{new_output} {{")
        );
        let template = serde_json::json!({"command": "{{root}}/bin", "args": ["--root", "{{root}}"], "timeout": 10});
        let filled = substitute_json(&template, &values).unwrap_or_default();
        // Substitution happens inside parsed strings, so no quoting can break the document.
        assert_eq!(filled["args"][1], "/work \"x\"");
        assert_eq!(filled["timeout"], 10);
        assert!(substitute_json(&serde_json::json!({"a": ["{{absent}}"]}), &values).is_err());
    }

    #[test]
    fn arguments_are_closed() -> Result<(), String> {
        let args: Vec<String> = ["docs", "--root", "/r", "workflow", "--json"]
            .map(String::from)
            .to_vec();
        let parsed = Arguments::parse(&args, &["--root"], &["--json"])?;
        assert_eq!(parsed.positionals, ["docs", "workflow"]);
        assert_eq!(parsed.one("--root")?, Some("/r"));
        assert!(parsed.switch("--json") && !parsed.switch("--wait"));
        assert!(Arguments::parse(&args, &["--root"], &[]).is_err());
        assert!(Arguments::parse(&["--root".to_owned()], &["--root"], &[]).is_err());
        let twice: Vec<String> = ["--root", "a", "--root", "b"].map(String::from).to_vec();
        assert!(
            Arguments::parse(&twice, &["--root"], &[])?
                .one("--root")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn executable_resolution_handles_unix_and_windows_suffixes()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let dir = scratch.path();
        assert_eq!(executable_in_with_suffix(dir, "critx-workflow", ""), None);
        assert_eq!(
            executable_in_with_suffix(dir, "critx-workflow", ".exe"),
            None
        );

        let exe = dir.join("critx-workflow.exe");
        fs::write(&exe, b"pe")?;
        assert_eq!(executable_in_with_suffix(dir, "critx-workflow", ""), None);
        assert_eq!(
            executable_in_with_suffix(dir, "critx-workflow", ".exe"),
            Some(exe.clone())
        );

        let bare = dir.join("critx-workflow");
        fs::write(&bare, b"elf")?;
        assert_eq!(
            executable_in_with_suffix(dir, "critx-workflow", ""),
            Some(bare.clone())
        );
        assert_eq!(
            executable_in_with_suffix(dir, "critx-workflow", ".exe"),
            Some(exe)
        );

        let fallback = dir.join("critx-workflow-mcp");
        fs::write(&fallback, b"script")?;
        assert_eq!(
            executable_in_with_suffix(dir, "critx-workflow-mcp", ".exe"),
            Some(fallback)
        );
        Ok(())
    }
}
