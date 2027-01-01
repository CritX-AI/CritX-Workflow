//! `host hook`: one host hook event in, the host's JSON out.
//!
//! The hook runs the same check as the CLI and returns its record. An invalid
//! artifact is reported as a block (after a write this reports; it cannot
//! prevent). The hook's own failure, an unreadable event, a file that is not
//! an artifact, or a missing installation never blocks and prints nothing
//! (or `{}` for Antigravity, whose hook protocol requires a JSON object).
//!
//! `CRITX_HOOKS=off` exits 0 at once, before standard input is read: `{}` with
//! `--host agy` (every installed Antigravity hook passes it), empty output with
//! `--host claude-code` or without `--host` (the installed Claude Code hooks).

use std::{
    io::Read as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value, json};

use super::{Arguments, Host, herdr, host_file, pretty, read_json};
use crate::{RepositoryRoot, operations};

const MAX_EVENT_BYTES: u64 = 1024 * 1024;
const MAX_RECEIPTS: usize = 256;
pub(super) const RECEIPTS_FILE: &str = "host-receipts.json";
pub(super) const RECEIPTS_FORMAT: &str = "critx-host-receipts/1";
const BOUNDARY: &str = "This describes the bytes on disk now. It is not domain acceptance and grants no permission to act.";

pub(super) fn run(args: &[String]) -> u8 {
    // Whatever happens here, the host must be able to go on.
    if let Some(output) = answer(args) {
        // Delivery failure must not block the caller or add prose to the hook stream.
        let _ = crate::terminal::output(output);
    }
    0
}

fn answer(args: &[String]) -> Option<Value> {
    let arguments = Arguments::parse(args, &["--root", "--host"], &[]).ok()?;
    let explicit_host = match arguments.one("--host").ok()? {
        Some(name) => Some(Host::parse(name).ok()?),
        None => None,
    };
    if std::env::var("CRITX_HOOKS").ok().as_deref() == Some("off") {
        return hooks_off(explicit_host);
    }
    let mut input = Vec::new();
    if std::io::stdin()
        .take(MAX_EVENT_BYTES + 1)
        .read_to_end(&mut input)
        .is_err()
        || input.len() as u64 > MAX_EVENT_BYTES
    {
        return (explicit_host == Some(Host::Agy)).then(|| json!({}));
    }
    answer_bytes(&arguments, explicit_host, &input)
}

/// The answer while `CRITX_HOOKS=off`: Antigravity's empty object when it is
/// named, otherwise the empty output Claude Code expects.
fn hooks_off(explicit_host: Option<Host>) -> Option<Value> {
    (explicit_host == Some(Host::Agy)).then(|| json!({}))
}

fn detect_host(event: &Value) -> Host {
    if event.get("toolCall").is_some()
        || (event.get("hookEventName").is_some() && event.get("tool_input").is_none())
    {
        Host::Agy
    } else {
        Host::ClaudeCode
    }
}

fn answer_bytes(arguments: &Arguments, explicit_host: Option<Host>, input: &[u8]) -> Option<Value> {
    let Ok(event) = critx_wire::parse_unique_json(input) else {
        if arguments
            .positionals
            .first()
            .is_some_and(|s| s == "pre-tool")
            && std::env::var_os("CRITX_WRITE_FENCE").is_some()
        {
            return Some(deny());
        }
        return (explicit_host == Some(Host::Agy)).then(|| json!({}));
    };
    let host = explicit_host.unwrap_or_else(|| detect_host(&event));
    // Antigravity's hook protocol sends an object; anything else gets its empty answer.
    if host == Host::Agy && !event.is_object() {
        return Some(json!({}));
    }
    let configured = arguments
        .one("--root")
        .ok()?
        .and_then(|root| std::fs::canonicalize(root).ok());
    match arguments.positionals.first().map(String::as_str) {
        Some("session-start") => session_start(host, &event, configured),
        Some("pre-tool" | "post-tool") => {
            let post = arguments
                .positionals
                .first()
                .is_some_and(|s| s == "post-tool");
            let fenced = std::env::var_os("CRITX_WRITE_FENCE");
            if fenced.is_some() || post {
                let base = configured
                    .as_deref()
                    .or_else(|| event.get("cwd").and_then(Value::as_str).map(Path::new));
                if let Err(_error) = mutation(host, &event, base, fenced.as_deref(), post)
                    && fenced.is_some()
                {
                    return Some(deny());
                }
            }
            if post {
                post_tool(host, &event, configured.as_deref())
            } else {
                hooks_off(Some(host))
            }
        }
        _ => (host == Host::Agy).then(|| json!({})),
    }
}

fn session_start(host: Host, event: &Value, configured: Option<PathBuf>) -> Option<Value> {
    let root = configured
        .or_else(|| event.get("cwd").and_then(Value::as_str).map(PathBuf::from))
        .or_else(|| {
            event
                .get("workspacePaths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.first())
                .and_then(Value::as_str)
                .map(PathBuf::from)
        });
    let Some(root) = root else {
        return (host == Host::Agy).then(|| json!({}));
    };
    let mut text = super::status::summary(&root, host, 708);
    if let Ok(workspace) = RepositoryRoot::open_absolute(&root)
        && let Ok(b) = crate::repo_graph::brief::current(&workspace, None)
    {
        let checks = b
            .checks
            .iter()
            .map(|c| c.id.as_str())
            .take(3)
            .collect::<Vec<_>>()
            .join(", ");
        let line = format!(
            "\nSnapshot {} current. Checks {}. Retrieve with critx_repo_graph action=brief.",
            b.manifest_sha256, checks
        );
        if line.len() + text.len() <= 1024 {
            text.push_str(&line);
        }
    } else {
        text.push_str(
            "\nRepository brief unavailable. Refresh with critx_repo_graph action=brief.",
        );
    }
    Some(match host {
        Host::ClaudeCode => context("SessionStart", &text),
        Host::Agy => json!({"injectSteps": [{"systemMessage": {"systemMessage": text}}]}),
    })
}

fn context(event: &str, text: &str) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})
}

/// The root a written file is checked under: the installation's root, else the
/// session directory, when the file lies beneath it; else the file's own directory.
fn locate(file: &Path, candidates: &[Option<&Path>]) -> Option<(PathBuf, PathBuf)> {
    for root in candidates.iter().flatten() {
        if let Ok(relative) = file.strip_prefix(root)
            && !relative.as_os_str().is_empty()
        {
            #[cfg(windows)]
            let relative = PathBuf::from(relative.to_str()?.replace('\\', "/"));
            return Some((root.to_path_buf(), relative.to_path_buf()));
        }
    }
    Some((
        file.parent()?.to_path_buf(),
        PathBuf::from(file.file_name()?),
    ))
}

fn summary(v: &Value) -> String {
    let text = v.to_string();
    if text.len() <= 4096 {
        return text;
    }
    let mut fields = json!({"summarized":true,"sha256":super::sha256(text.as_bytes())});
    for (k, x) in v.as_object().into_iter().flatten() {
        if !x.is_array()
            && !x.is_object()
            && k.len() + x.to_string().len() < 256
            && fields.to_string().len() < 3500
        {
            fields[k] = x.clone();
        }
    }
    fields.to_string()
}
fn event_file(host: Host, event: &Value) -> Option<&str> {
    match host {
        Host::ClaudeCode => event
            .get("tool_input")
            .and_then(|input| input.get("file_path"))
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty()),
        Host::Agy => event
            .get("toolCall")
            .and_then(|call| call.get("args"))
            .and_then(|args| {
                args.get("Path")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .or_else(|| {
                        args.get("file_path")
                            .and_then(Value::as_str)
                            .filter(|path| !path.is_empty())
                    })
            }),
    }
}

fn post_tool(host: Host, event: &Value, configured: Option<&Path>) -> Option<Value> {
    let empty = || (host == Host::Agy).then(|| json!({}));
    let Some(file) = event_file(host, event).map(Path::new) else {
        return empty();
    };
    if !file.is_absolute() {
        return empty();
    }
    let cwd = event.get("cwd").and_then(Value::as_str).map(Path::new);
    let Some((root_path, relative)) = locate(file, &[configured, cwd]) else {
        return empty();
    };
    let Ok(root) = RepositoryRoot::open_absolute(&root_path) else {
        return empty();
    };
    let Ok(Some(classified)) = operations::classify(&root, &relative) else {
        return empty();
    };
    let shown = relative.display();
    let (status, code, text, block) = match classified.check {
        None => return empty(),
        Some(check) => {
            // The summary view: a receipt as it is, a record above 4 KiB by
            // its scalar members and the digest of the full record.
            let outcome = operations::check(&root, check, &relative);
            let command = check.command();
            match outcome.exit_code {
                0 => (
                    "valid",
                    None,
                    format!(
                        "critx-workflow {command} {shown}: valid\n{}\n{BOUNDARY}",
                        summary(&outcome.record)
                    ),
                    false,
                ),
                1 => (
                    "incomplete",
                    None,
                    format!(
                        "critx-workflow {command} {shown}: checked, coverage incomplete\n{}\n{BOUNDARY}",
                        summary(&outcome.record)
                    ),
                    false,
                ),
                _ => {
                    let error = &outcome.record["error"];
                    let code = error["code"].as_str().unwrap_or("refused").to_owned();
                    let text = format!(
                        "critx-workflow {command} {shown} refused: {code}: {}\nThe file is written as it is; correct it and it is checked again. To repeat by hand: critx-workflow {command} --root {} {shown}",
                        error["message"].as_str().unwrap_or_default(),
                        root_path.display()
                    );
                    ("refused", Some(code), text, true)
                }
            }
        }
    };
    remember(
        &root_path,
        &relative,
        classified.kind,
        classified.check,
        status,
        code.as_deref(),
    );
    Some(match host {
        Host::ClaudeCode if block => json!({"decision": "block", "reason": text}),
        Host::ClaudeCode => context("PostToolUse", &text),
        Host::Agy if block => json!({"overwriteResult": text}),
        Host::Agy => json!({}),
    })
}

/// The mission a path belongs to: the directory under `.critx/work`,
/// otherwise the directory that holds the artifact.
pub(super) fn mission(relative: &Path) -> String {
    let parts: Vec<_> = relative.iter().filter_map(|part| part.to_str()).collect();
    parts
        .windows(3)
        .find(|window| window[0] == ".critx" && window[1] == "work")
        .map(|window| window[2])
        .or_else(|| {
            parts
                .len()
                .checked_sub(2)
                .and_then(|index| parts.get(index).copied())
        })
        .unwrap_or("workspace")
        .to_owned()
}

pub(super) fn receipts_path(root: &Path) -> Option<PathBuf> {
    let host = host_file(root)?;
    if Path::new(host.get("root")?.as_str()?) != root {
        return None;
    }
    let state = host.get("state")?.as_str()?;
    super::install::destination(root, format!("{state}/{RECEIPTS_FILE}")).ok()
}

/// Keep the last result per artifact where an installation exists, and tell
/// herdr when this process runs in one of its panes. Failures are ignored.
fn remember(
    root: &Path,
    relative: &Path,
    kind: &str,
    check: Option<operations::Check>,
    status: &str,
    code: Option<&str>,
) {
    let mission = mission(relative);
    let key = relative.display().to_string();
    let mut previous = None;
    if let Some(path) = receipts_path(root) {
        let mut document = read_json(&path)
            .ok()
            .filter(|value| value["format"] == RECEIPTS_FORMAT)
            .unwrap_or_else(|| json!({"format": RECEIPTS_FORMAT, "artifacts": {}}));
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        if let Some(artifacts) = document["artifacts"].as_object_mut() {
            previous = artifacts
                .get(&key)
                .and_then(|entry| entry["status"].as_str())
                .map(str::to_owned);
            artifacts.insert(key.clone(), json!({"kind": kind, "command": check.map(operations::Check::command), "status": status, "code": code, "mission": mission, "at": at}));
            if artifacts.len() > MAX_RECEIPTS {
                let mut oldest: Vec<(u64, String)> = artifacts
                    .iter()
                    .map(|(name, entry)| (entry["at"].as_u64().unwrap_or(0), name.clone()))
                    .collect();
                oldest.sort();
                let surplus = artifacts.len() - MAX_RECEIPTS;
                let kept: Map<String, Value> = artifacts
                    .iter()
                    .filter(|(name, _)| !oldest[..surplus].iter().any(|(_, old)| old == *name))
                    .map(|(name, entry)| (name.clone(), entry.clone()))
                    .collect();
                *artifacts = kept;
            }
        }
        let _ = std::fs::write(&path, pretty(&document));
    }
    match status {
        "valid" | "incomplete" => herdr::report_token(&format!("{mission} {status}")),
        "refused" => {
            herdr::report_token(&format!("{mission} failing"));
            if previous.as_deref() == Some("valid") {
                herdr::notify(
                    "CritX validation now failing",
                    &format!("{key}: {}", code.unwrap_or("refused")),
                    "request",
                );
            }
        }
        _ => {}
    }
}

fn deny() -> Value {
    json!({"decision":"block","reason":"Write outside the worker assignment or missing a validated destination."})
}

fn mutation(
    host: Host,
    event: &Value,
    base: Option<&Path>,
    fence: Option<&std::ffi::OsStr>,
    post: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::repo_graph::fence::{Assignment, enqueue};
    use std::collections::BTreeSet;
    let base = base.ok_or("no workspace")?.canonicalize()?;
    let root = RepositoryRoot::open_absolute(&base)?;
    let policy = fence
        .map(|path| {
            Assignment::load(
                Path::new(path),
                &std::env::var("CRITX_WRITE_FENCE_SHA256").unwrap_or_default(),
            )
        })
        .transpose()?;
    let args = match host {
        Host::ClaudeCode => &event["tool_input"],
        Host::Agy => event.pointer("/toolCall/args").unwrap_or(&Value::Null),
    };
    let mut keys = BTreeSet::new();
    let mut add = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
        let path = Path::new(name);
        let rel = if path.is_absolute() {
            path.strip_prefix(&base)?
        } else {
            path
        };
        let key = rel
            .to_str()
            .ok_or("invalid path")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if root.resolve(Path::new(&key))?.is_dir() {
            return Err("whole-directory edits require an explicit file set".into());
        }
        if let Some(policy) = &policy {
            policy.check(Some(&key), Some(&key))?;
        }
        keys.insert(key);
        Ok(())
    };
    if let Some(key) = event_file(host, event) {
        add(key)?;
    }
    for obj in std::iter::once(args).chain(args["edits"].as_array().into_iter().flatten()) {
        for field in [
            "path",
            "file_path",
            "old_path",
            "new_path",
            "source",
            "destination",
            "from",
            "to",
        ] {
            if let Some(value) = obj.get(field) {
                add(value.as_str().ok_or("invalid mutation endpoint")?)?;
            }
        }
    }
    if let Some(patch) = args["patch"].as_str().or_else(|| args["input"].as_str()) {
        for line in patch.lines() {
            for prefix in [
                "*** Add File: ",
                "*** Update File: ",
                "*** Delete File: ",
                "*** Move to: ",
            ] {
                if let Some(key) = line.strip_prefix(prefix) {
                    add(key)?;
                }
            }
        }
    }
    if keys.is_empty() {
        return Err("unsupported write route".into());
    }
    if post
        && event.pointer("/tool_response/is_error") != Some(&Value::Bool(true))
        && event.get("is_error") != Some(&Value::Bool(true))
    {
        enqueue(&root, &keys)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_checked_under_the_nearest_declared_root() {
        let file = Path::new("/work/project/.critx/work/m1/candidate.json");
        let project = Path::new("/work/project");
        let elsewhere = Path::new("/work/other");
        assert_eq!(
            locate(file, &[Some(project), Some(elsewhere)]),
            Some((
                project.to_path_buf(),
                PathBuf::from(".critx/work/m1/candidate.json")
            ))
        );
        assert_eq!(
            locate(file, &[None, Some(Path::new("/work/project/.critx"))])
                .map(|(_, relative)| relative),
            Some(PathBuf::from("work/m1/candidate.json"))
        );
        // Outside every declared root: its own directory, so links beside it still resolve.
        assert_eq!(
            locate(file, &[Some(elsewhere), None]),
            Some((
                PathBuf::from("/work/project/.critx/work/m1"),
                PathBuf::from("candidate.json")
            ))
        );
        assert_eq!(
            locate(project, &[Some(project)]).map(|(root, _)| root),
            Some(PathBuf::from("/work"))
        );
    }

    #[test]
    fn a_mission_is_named_by_its_directory() {
        assert_eq!(
            mission(Path::new(".critx/work/rule-7/contract.yaml")),
            "rule-7"
        );
        assert_eq!(
            mission(Path::new("a/.critx/work/rule-7/evidence/x.json")),
            "rule-7"
        );
        assert_eq!(mission(Path::new("plans/checkout/plan.json")), "checkout");
        assert_eq!(mission(Path::new("plan.json")), "workspace");
    }

    #[test]
    fn host_detection_and_hooks_off_follow_each_hosts_contract() -> Result<(), String> {
        assert_eq!(
            detect_host(&json!({"hook_event_name": "SessionStart", "cwd": "/tmp"})),
            Host::ClaudeCode
        );
        assert_eq!(
            detect_host(
                &json!({"tool_input": {"file_path": "/a"}, "hookEventName": "PostToolUse"})
            ),
            Host::ClaudeCode
        );
        assert_eq!(
            detect_host(&json!({"hookEventName": "SessionStart", "cwd": "/tmp"})),
            Host::Agy
        );
        assert_eq!(
            detect_host(&json!({"toolCall": {"args": {"Path": "/tmp/a.json"}}})),
            Host::Agy
        );

        // CRITX_HOOKS=off: `{}` only when Antigravity is named; installed Claude Code
        // hooks name no host and expect empty output.
        assert_eq!(hooks_off(Some(Host::Agy)), Some(json!({})));
        assert_eq!(hooks_off(Some(Host::ClaudeCode)), None);
        assert_eq!(hooks_off(None), None);

        let args = Arguments::parse(&["session-start".to_owned()], &["--root", "--host"], &[])?;
        assert_eq!(
            answer_bytes(&args, Some(Host::Agy), b"not json"),
            Some(json!({}))
        );
        assert_eq!(answer_bytes(&args, None, b"not json"), None);
        assert_eq!(answer_bytes(&args, Some(Host::Agy), b"{}"), Some(json!({})));

        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let rooted = Arguments::parse(
            &[
                "session-start".to_owned(),
                "--root".to_owned(),
                dir.path().display().to_string(),
            ],
            &["--root", "--host"],
            &[],
        )?;
        for non_object in [b"null".as_slice(), b"[]", b"42", b"\"text\"", b"true"] {
            assert_eq!(
                answer_bytes(&rooted, Some(Host::Agy), non_object),
                Some(json!({})),
                "non-object Agy payload must emit empty object"
            );
            // Claude Code keeps its earlier behavior: the configured root answers the session start.
            for host in [Some(Host::ClaudeCode), None] {
                let answer = answer_bytes(&rooted, host, non_object);
                assert_eq!(
                    answer
                        .as_ref()
                        .and_then(|answer| answer.pointer("/hookSpecificOutput/hookEventName")),
                    Some(&json!("SessionStart")),
                    "{answer:?}"
                );
            }
            assert_eq!(
                answer_bytes(&args, Some(Host::ClaudeCode), non_object),
                None
            );
        }

        assert_eq!(
            event_file(
                Host::Agy,
                &json!({"toolCall": {"args": {"Path": null, "file_path": "/tmp/a.json"}}})
            ),
            Some("/tmp/a.json")
        );
        assert_eq!(
            event_file(
                Host::Agy,
                &json!({"toolCall": {"args": {"Path": "", "file_path": "/tmp/b.json"}}})
            ),
            Some("/tmp/b.json")
        );
        assert_eq!(
            event_file(
                Host::Agy,
                &json!({"toolCall": {"args": {"Path": 7, "file_path": "/tmp/c.json"}}})
            ),
            Some("/tmp/c.json")
        );
        assert_eq!(
            event_file(
                Host::Agy,
                &json!({"toolCall": {"args": {"Path": "/tmp/p.json", "file_path": "/tmp/c.json"}}})
            ),
            Some("/tmp/p.json")
        );
        Ok(())
    }
}

#[cfg(test)]
mod retained_tests {
    use super::*;
    #[test]
    fn long_summary_names_the_exact_full_record() {
        let value = json!({"ok":true,"rows":["a".repeat(8000)]});
        let short: Value = serde_json::from_str(&summary(&value)).unwrap();
        assert_eq!(short["ok"], true);
        assert_eq!(
            short["sha256"],
            super::super::sha256(value.to_string().as_bytes())
        );
        assert!(short.get("rows").is_none());
    }
}
