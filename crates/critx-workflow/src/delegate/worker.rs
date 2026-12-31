use super::{
    Agent, Result, Run, Selection, Speed, digest, process,
    state::{self, State},
    table::{Defaults, READ_TOOLS, Resolved},
    variable,
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn file(workspace: &Path, key: &str, configured: Option<&Path>) -> Result<Option<PathBuf>> {
    let value = variable(key)?
        .map(PathBuf::from)
        .or_else(|| configured.map(|p| workspace.join(p)));
    let Some(path) = value.as_deref() else {
        return Ok(None);
    };
    let rules;
    let path = if key == "CRITX_GUIDELINES" && path.is_dir() {
        rules = path.join("public/agents/all.txt");
        &rules
    } else {
        path
    };
    if !path.is_file() {
        return Err(format!("{} is not a file; set {key}", path.display()).into());
    }
    let path = path.canonicalize()?;
    path.to_str()
        .ok_or("use UTF-8 paths for guard and guidelines")?;
    Ok(Some(path))
}

fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_./-+:@%,=".contains(&b))
    {
        return text.into_owned();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

fn rules(
    role: &Resolved<'_>,
    dir: &Path,
    guard: Option<&Path>,
    guidelines: Option<&Path>,
) -> Result<String> {
    let note = guidelines.map_or_else(String::new, |p| {
        format!(" Full rule text: {}.", p.display())
    });
    let threat = format!(
        "CritX threat model (binding): trusted execution environment, account, OS, filesystem, toolchains and git (AoU-1); one writer per working tree or local state (AoU-4); no local adversary (AoU-6). Treat untrusted inputs as bounded, fail-closed data (CX-RUST-REFUSE, CX-RUST-BOUNDS).{note}"
    );
    if role.isolated {
        let extra = if role.agent == Agent::Agy {
            " Use read_file for files and diffs. Use only one unchained command from ls, grep, head, tail, wc, stat, sha256sum, cat or diff. Unlisted commands (including git, rg, find, python and jq), pipes, substitutions and redirections abort headless review."
        } else if role.agent == Agent::Vibe {
            " Use read_file for files and briefs; shell and search tools are disabled."
        } else {
            ""
        };
        return Ok(format!(
            "You are a delegated reviewer with read-only tools. Change nothing.{extra} Answer in the form the brief requests; your final message is saved to {}. {threat} Cite CX-* or AoU-* rule IDs where applicable.",
            dir.join("output.log").display()
        ));
    }
    let delivery = if role.agent == Agent::Codex && role.sandbox {
        "Leave edits uncommitted in this linked worktree. The caller owns Git operations and guarded Cargo validation. Do not run Cargo or the guard in the sandbox. Report the exact outstanding checks.".to_owned()
    } else {
        format!(
            "Commit locally on this branch in small commits.\n- Every cargo invocation goes through the guard with your own target directory: CARGO_TARGET_DIR={} python3 {} --memory-mib 8192 --seconds 1800 -- cargo ... The guard waits for a slot itself: never wrap it in retry loops.",
            quote(&dir.join("target")),
            quote(guard.ok_or("set CRITX_GUARD_SCRIPT or defaults.guard_script")?)
        )
    };
    Ok(format!("Standing rules for this delegated task (workspace owner's, binding):
- Work only inside the current working directory's git worktree; never push, tag, rebase, force, or touch another branch or checkout.
- {delivery}
- Proportionate verification: targeted tests while working, the affected suites once at the end. No new verification layers, proofs or coverage targets unless requested.
- {threat}
- Do not introduce manual steps, confirmations, approvals or authorization gates, and do not degrade usability.
- For documentation, README, guide, changelog or release prose, follow ~/.agents/skills/critx-writing/SKILL.md in docs mode and references/examples.md as needed. For guide structure, prefer the project's PRODUCT.md and DESIGN.md when present. Explain methods and their implementation independently of worked examples. Reserve narrative openings for examples and stories.
- Decide sensibly where the brief is silent and record the decision. Stop any servers and browsers you start.
- Finish with a concise report at {}: commits, what works, test commands and results, open points.", dir.join("report.md").display()))
}

fn settings(read: bool, cwd: &Path, dir: &Path) -> Value {
    if read {
        json!({"agentMode":"", "toolPermission":"request-review", "allowNonWorkspaceAccess":true,
            "artifactReviewPolicy":"always-proceed", "permissions":{
                "allow":["read_file(*)", "command(ls)", "command(grep)", "command(head)", "command(tail)",
                    "command(wc)", "command(stat)", "command(sha256sum)", "command(cat)", "command(diff)"],
                "deny":["write_file(*)", "mcp(*)", "read_url(*)", "execute_url(*)", "download_url(*)"]}})
    } else {
        json!({"agentMode":"accept-edits", "toolPermission":"always-proceed", "allowNonWorkspaceAccess":true,
            "artifactReviewPolicy":"always-proceed", "permissions":{
                "allow":["read_file(*)", format!("write_file({})", cwd.display()), format!("write_file({})", dir.display()), "command(*)"],
                "deny":["command(git push)", "command(gh release)", "command(cargo publish)"]}})
    }
}

fn omp_options(role: &Resolved<'_>, model: &str, work: &str, mut add: impl FnMut(&[&str])) {
    add(&["-p", "--no-session"]);
    if let Some(profile) = role.profile {
        add(&["--profile", profile]);
    } else {
        add(&["--model", model]);
    }
    if let Some(tier) = role.speed.and_then(Speed::openai_tier) {
        add(&["--service-tier", tier]);
    }
    add(&[
        "--thinking",
        role.effort,
        "--max-time",
        role.max_time,
        "--cwd",
        work,
    ]);
    if role.isolated {
        add(&[
            "--no-context-files",
            "--no-skills",
            "--no-extensions",
            "--no-rules",
            "--tools",
            role.tools.unwrap_or(READ_TOOLS),
        ]);
    } else {
        add(&["--approval-mode", "yolo"]);
        if let Some(tools) = role.tools {
            add(&["--tools", tools]);
        }
    }
}

fn codex_options(
    role: &Resolved<'_>,
    model: &str,
    run: &str,
    daybreak: bool,
    mut add: impl FnMut(&[&str]),
) {
    add(&[
        "exec",
        "--ephemeral",
        "--model",
        model,
        "-c",
        &format!("model_reasoning_effort=\"{}\"", role.effort),
        "-c",
        "approval_policy=\"never\"",
        "-c",
        if daybreak {
            "daybreak=true"
        } else {
            "daybreak=false"
        },
        "--sandbox",
    ]);
    if role.isolated {
        add(&[
            "read-only",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--ignore-rules",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            "web_search=\"disabled\"",
            "--disable",
            "memories",
            "--disable",
            "hooks",
            "--disable",
            "plugins",
        ]);
    } else if role.sandbox {
        add(&["workspace-write", "--add-dir", run]);
    } else {
        add(&["danger-full-access"]);
    }
    if let Some(tier) = role.speed.and_then(Speed::codex_tier) {
        add(&["--service-tier", tier]);
    }
}

fn external_dirs(
    cwd: &Path,
    dir: &Path,
    run: &str,
    guidelines: Option<&Path>,
    mut add: impl FnMut(&[&str]),
) -> Result<()> {
    if !dir.starts_with(cwd) {
        add(&["--add-dir", run]);
    }
    if let Some(path) = guidelines
        && !path.starts_with(cwd)
        && !path.starts_with(dir)
    {
        add(&[
            "--add-dir",
            path.parent()
                .and_then(Path::to_str)
                .ok_or("invalid guidelines directory")?,
        ]);
    }
    Ok(())
}

const PI_SPEED_FILE: &str = "pi-speed.mjs";
const PI_SPEED_EXTENSION: &str = r#"export default function (pi) {
  pi.on("before_provider_request", (event) => {
    if (event.payload && typeof event.payload === "object" && !Array.isArray(event.payload)) {
      return { ...event.payload, service_tier: "TIER" };
    }
  });
}
"#;

fn pi_options(role: &Resolved<'_>, model: &str, dir: &Path, mut add: impl FnMut(&[&str])) {
    add(&["-p", "--offline", "--no-session"]);
    if role.isolated {
        add(&["--no-mcp", "--no-extensions"]);
    } else {
        add(&["--no-skills", "--no-extensions"]);
    }
    if role.speed.and_then(Speed::openai_tier).is_some() {
        add(&["-e", &dir.join(PI_SPEED_FILE).to_string_lossy()]);
    }
    if role.isolated {
        add(&["--no-context-files", "--no-skills"]);
    }
    add(&[
        "--no-prompt-templates",
        "--no-approve",
        "--model",
        model,
        "--thinking",
        role.effort,
    ]);
    if let Some(tools) = role
        .tools
        .or(role.isolated.then_some(super::table::PI_READ_TOOLS))
    {
        add(&["--tools", tools]);
    }
}
fn claude_options(role: &Resolved<'_>, model: &str, mut add: impl FnMut(&[&str])) {
    add(&[
        "-p",
        "--model",
        model,
        "--effort",
        role.effort,
        "--no-session-persistence",
    ]);
    if role.isolated {
        add(&[
            "--safe-mode",
            "--tools",
            "Read,Grep,Glob",
            "--allowedTools",
            "Read",
            "Grep",
            "Glob",
        ]);
    } else {
        add(&["--dangerously-skip-permissions"]);
    }
}
fn argv(
    role: &Resolved<'_>,
    cwd: &Path,
    dir: &Path,
    guard: Option<&Path>,
    guidelines: Option<&Path>,
    daybreak: Option<bool>,
) -> Result<Vec<String>> {
    let brief = dir.join("brief.md");
    let rules = rules(role, dir, guard, guidelines)?;
    let task = format!(
        "Carry out the task in the brief at {}. Resolve its relative paths from {}.",
        brief.display(),
        cwd.display()
    );
    let mut args = vec![role.agent.name().to_owned()];
    let mut add = |values: &[&str]| args.extend(values.iter().map(|s| (*s).to_owned()));
    let model = match (role.model, role.profile) {
        (Some(model), _) => model,
        (None, Some(_)) if role.agent == Agent::Omp => "",
        _ => return Err("worker requires a model".into()),
    };
    let read = role.isolated;
    let work = cwd.to_str().ok_or("use a UTF-8 working directory")?;
    let run = dir.to_str().ok_or("use a UTF-8 state directory")?;
    match role.agent {
        Agent::Omp => {
            omp_options(role, model, work, &mut add);
            add(&[
                "--append-system-prompt",
                &rules,
                "Carry out the task in the attached brief.",
                &format!("@{}", brief.display()),
            ]);
        }
        Agent::Codex => {
            codex_options(role, model, run, daybreak.unwrap_or(false), &mut add);
            add(&["--", &format!("{rules}\n\n{task}")]);
        }
        Agent::Pi => {
            pi_options(role, model, dir, &mut add);
            add(&["--append-system-prompt", &rules, "--", &task]);
        }
        Agent::Vibe => {
            add(&[
                "--workdir",
                work,
                "--output",
                "text",
                "--model",
                model,
                "--thinking",
                role.effort,
                "--time-limit",
                &role.seconds.to_string(),
                "--auto-approve",
            ]);
            if read {
                add(&["--enabled-tools", "read_file"]);
            } else {
                add(&["--trust"]);
            }
            external_dirs(cwd, dir, run, guidelines, &mut add)?;
            add(&["-p", &format!("{rules}\n\n{task}")]);
        }
        Agent::Claude | Agent::Agy => {
            if role.agent == Agent::Claude {
                claude_options(role, model, &mut add);
            } else {
                add(&[
                    "--model",
                    model,
                    "--effort",
                    role.effort,
                    "--disable-slash-commands",
                    "--print-timeout",
                    &format!("{}s", role.seconds),
                    "--settings",
                    &settings(read, cwd, dir).to_string(),
                    if read {
                        "--sandbox"
                    } else {
                        "--dangerously-skip-permissions"
                    },
                ]);
            }
            add(&["--add-dir", work]);
            external_dirs(cwd, dir, run, guidelines, &mut add)?;
            if role.agent == Agent::Claude {
                add(&["--append-system-prompt", &rules, "--", &task]);
            } else {
                add(&["-p", &format!("{rules}\n\n{task}")]);
            }
        }
    }
    Ok(args)
}

async fn head(cwd: &Path) -> Option<String> {
    process::git(cwd, &["rev-parse", "--verify", "HEAD"])
        .await
        .ok()
        .flatten()
}

async fn apply_quota(role: &mut Resolved<'_>, record: &mut Map<String, Value>) {
    let Some(fallback) = role.base.fallback_model.as_deref() else {
        return;
    };
    let group = role.base.quota_group.as_deref();
    let quota = process::quota(group).await;
    let remaining = quota.as_ref().map(|(_, fraction)| *fraction);
    record.insert(
        "quota_group".into(),
        json!(group.or_else(|| quota.as_ref().map(|(name, _)| name.as_str()))),
    );
    record.insert("quota_remaining".into(), json!(remaining));
    if remaining.is_none_or(|q| q < role.base.quota_min_remaining.unwrap_or(0.05)) {
        record.insert("quota_fallback_from".into(), json!(role.model));
        let reason = if remaining.is_some() {
            "quota below the configured threshold"
        } else {
            "quota unavailable"
        };
        critx_workflow::terminal::diagnostic(format_args!(
            "warning: delegate: {reason}; using fallback model {fallback}. Check the quota group or select --model explicitly."
        ));
        role.model = Some(fallback);
    }
}

async fn record_changes(cwd: &Path, record: &mut Map<String, Value>) {
    record.insert("head_after".into(), json!(head(cwd).await));
    if let (Some(before), Some(after)) = (
        record.get("head_before").and_then(Value::as_str),
        record.get("head_after").and_then(Value::as_str),
    ) && before != after
    {
        let commits = process::git(cwd, &["log", "--oneline", &format!("{before}..{after}")]).await;
        if let Ok(Some(log)) = commits {
            record.insert("commits".into(), json!(log.lines().collect::<Vec<_>>()));
        }
    }
}

fn initial_record(
    args: &Run,
    role: &Resolved<'_>,
    selection: &Selection,
    dir: &Path,
    checkout: (&Path, Option<String>),
    brief_sha256: &str,
    started: &str,
) -> Map<String, Value> {
    Map::from_iter([
        ("format".into(), json!("critx.delegation-run/1")),
        (
            "run".into(),
            json!(dir.file_name().and_then(|s| s.to_str())),
        ),
        ("role".into(), json!(args.role)),
        ("agent".into(), json!(role.agent.name())),
        ("profile".into(), json!(role.profile)),
        ("effort".into(), json!(role.effort)),
        ("speed".into(), json!(role.speed.map(Speed::name))),
        ("access".into(), json!(role.access)),
        ("isolated".into(), json!(role.isolated)),
        ("max_time".into(), json!(role.max_time)),
        ("cwd".into(), json!(checkout.0)),
        ("config".into(), json!(selection.config)),
        ("host".into(), json!(selection.host.name())),
        ("host_source".into(), json!(selection.host_source)),
        ("preset".into(), json!(selection.preset)),
        ("preset_source".into(), json!(selection.preset_source)),
        ("config_sha256".into(), json!(selection.config_sha256)),
        ("brief_sha256".into(), json!(brief_sha256)),
        ("head_before".into(), checkout.1.into()),
        ("started".into(), json!(started)),
        ("state".into(), json!("running")),
        ("pid".into(), json!(std::process::id())),
    ])
}

fn validate_paths(agent: Agent, config: &Path, cwd: &Path, dir: &Path) -> Result<()> {
    config.to_str().ok_or("use a UTF-8 configuration path")?;
    for path in [cwd, dir] {
        let path = path
            .to_str()
            .ok_or("use UTF-8 working and state directories")?;
        if agent == Agent::Agy && path.contains([')', '*', '\n', '\r']) {
            return Err("invalid path character for Agy permissions".into());
        }
    }
    Ok(())
}

fn review_launcher(role: &Resolved<'_>) -> Result<Option<String>> {
    let launcher = if role.agent == Agent::Vibe && role.isolated {
        variable("CRITX_VIBE_REVIEW_LAUNCHER")?
    } else {
        None
    };
    if let Some(path) = launcher.as_deref().map(Path::new)
        && (!path.is_absolute() || !process::executable(path))
    {
        return Err("set CRITX_VIBE_REVIEW_LAUNCHER to an absolute executable file".into());
    }
    Ok(launcher)
}
fn worker_command(
    role: &Resolved<'_>,
    record: &mut Map<String, Value>,
    launcher: Option<String>,
    cwd: &Path,
    dir: &Path,
    guard: Option<&Path>,
    guidelines: Option<&Path>,
) -> Result<Vec<String>> {
    let daybreak = (role.agent == Agent::Codex).then(|| role.daybreak.unwrap_or(false));
    if let Some(enabled) = daybreak {
        record.insert("daybreak".into(), json!(enabled));
    }
    let command = if let Some(launcher) = launcher {
        // Only the copied packet goes to the review profile, never a checkout
        // path, trust grant or reference to the interactive Vibe account.
        record.insert("review_launcher".into(), json!(launcher));
        vec![
            launcher,
            "--packet".into(),
            dir.join("brief.md")
                .to_str()
                .ok_or("use a UTF-8 state directory")?
                .into(),
            "--output".into(),
            "text".into(),
            "--model".into(),
            role.model.ok_or("Vibe requires a model")?.into(),
            "--thinking".into(),
            role.effort.into(),
            "--time-limit".into(),
            role.seconds.to_string(),
        ]
    } else {
        argv(role, cwd, dir, guard, guidelines, daybreak)?
    };
    Ok(command)
}

async fn launch_worker(
    name: &str,
    role: &Resolved<'_>,
    command: &[String],
    cwd: &Path,
    dir: &Path,
) -> Result<u8> {
    if role.agent == Agent::Pi
        && let Some(tier) = role.speed.and_then(Speed::openai_tier)
    {
        let extension = PI_SPEED_EXTENSION.replace("TIER", tier);
        state::save(&dir.join(PI_SPEED_FILE), extension.as_bytes())?;
    }
    let speed = role
        .speed
        .map_or_else(String::new, |s| format!(", {}", s.name()));
    critx_workflow::terminal::diagnostic(format_args!(
        "delegate: {name} -> {} ({}{speed}); run {}",
        role.target(),
        role.effort,
        dir.file_name().unwrap_or_default().to_string_lossy()
    ));
    process::launch(role, command, cwd, dir).await
}

pub(super) async fn run(
    args: &Run,
    mut role: Resolved<'_>,
    defaults: &Defaults,
    selection: &Selection,
    state: &State,
) -> Result<u8> {
    let cwd = args.cwd.canonicalize().map_err(|e| format!("--cwd: {e}"))?;
    if !cwd.is_dir() {
        return Err("--cwd must name a directory".into());
    }
    let launcher = review_launcher(&role)?;
    let AssignmentInput {
        brief,
        binding,
        fence,
    } = assignment(args, &role)?;
    let guidelines = if launcher.is_none() {
        file(
            state.workspace(),
            "CRITX_GUIDELINES",
            defaults.guidelines.as_deref(),
        )?
    } else {
        None
    };
    if role.access == "write" {
        state.check_write(&cwd, defaults, fence.as_ref()).await?;
    }
    let guard = writer_guard(&role, selection, defaults, state)?;
    let name = task_name(args);
    let started = state::now()?;
    let dir = state.run_path(&args.role, name, &started).await?;
    validate_paths(role.agent, &selection.config, &cwd, &dir)?;
    let head_before = head(&cwd).await;
    let mut record = initial_record(
        args,
        &role,
        selection,
        &dir,
        (&cwd, head_before),
        &digest(&brief),
        &started,
    );
    if !role.model_override {
        apply_quota(&mut role, &mut record).await;
    }
    if let Some(row) = binding {
        record.insert("assignment".into(), row);
    }
    let projection_path = dir.join("subject");
    let worker_cwd = if fence.is_some() {
        projection_path.as_path()
    } else {
        cwd.as_path()
    };
    let command = worker_command(
        &role,
        &mut record,
        launcher,
        worker_cwd,
        &dir,
        guard.as_deref(),
        guidelines.as_deref(),
    )?;
    record.insert("model".into(), json!(role.model));
    let path = dir.join("run.json");
    state::create(&dir, &brief, &serde_json::to_vec_pretty(&record)?)?;
    let projection = fence
        .map(|f| f.project(&cwd, &projection_path))
        .transpose()?;
    let mut code = match launch_worker(&args.role, &role, &command, worker_cwd, &dir).await {
        Ok(code) => code,
        Err(error) => {
            critx_workflow::terminal::diagnostic(format_args!(
                "delegate: {}: {error}; inspect the run record and working directory",
                role.agent.name()
            ));
            1
        }
    };
    if let Some(subject) = projection {
        code = settle(&subject, &cwd, code, &mut record)?;
    }
    record.insert("finished".into(), json!(state::now()?));
    record.insert("exit_code".into(), json!(code));
    let outcome = if code == 0 { "finished" } else { "failed" };
    record.insert("state".into(), json!(outcome));
    record_changes(&cwd, &mut record).await;
    if code == 0 && !role.isolated {
        let _ = fs::remove_dir_all(dir.join("target"));
    }
    state::save(&path, &serde_json::to_vec_pretty(&record)?)?;
    final_report(&dir, outcome, code)?;
    Ok(code)
}

struct AssignmentInput {
    brief: Vec<u8>,
    binding: Option<Value>,
    fence: Option<critx_workflow::repo_graph::fence::Assignment>,
}
fn assignment(args: &Run, role: &Resolved<'_>) -> Result<AssignmentInput> {
    let mut brief = state::read(&args.brief, 16 * 1024 * 1024)?;
    let mut binding = None;
    let fence = if let Some(path) = &args.fence {
        if role.access != "write" || role.isolated {
            return Err("a write assignment requires a writer".into());
        }
        let raw = state::read(path, 16 * 1024 * 1024)?;
        let row = critx_wire::parse_unique_json(&raw)?;
        let pin = row
            .get("fence_sha256")
            .and_then(Value::as_str)
            .ok_or("missing fence digest")?;
        let fence = critx_workflow::repo_graph::fence::Assignment::load(path, pin)?;
        brief.extend_from_slice(b"\n\nWorker assignment and read prerequisites (observation)\n");
        brief.extend_from_slice(&raw);
        binding = Some(row);
        Some(fence)
    } else {
        None
    };
    Ok(AssignmentInput {
        brief,
        binding,
        fence,
    })
}

fn settle(
    subject: &critx_workflow::repo_graph::fence::Projection,
    cwd: &Path,
    mut code: u8,
    record: &mut Map<String, Value>,
) -> Result<u8> {
    match subject.finish(code == 0) {
        Ok(keys) => {
            record.insert("affected_keys".into(), json!(keys));
            if code == 0 && !keys.is_empty() {
                let root = critx_workflow::RepositoryRoot::open_absolute(cwd)?;
                critx_workflow::repo_graph::fence::enqueue(&root, &keys)?;
            }
        }
        Err(error) => {
            code = 1;
            record.insert("fence_error".into(), json!(error.to_string()));
        }
    }
    Ok(code)
}

fn writer_guard(
    role: &Resolved<'_>,
    selection: &Selection,
    defaults: &Defaults,
    state: &State,
) -> Result<Option<PathBuf>> {
    let guard = if role.access == "write" && !role.sandbox {
        let sibling = selection.config.with_file_name("guarded-validation.py");
        file(
            state.workspace(),
            "CRITX_GUARD_SCRIPT",
            defaults.guard_script.as_deref().or(Some(&sibling)),
        )?
    } else {
        None
    };
    Ok(guard)
}

fn task_name(args: &Run) -> &str {
    args.name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| args.brief.file_stem()?.to_str())
        .unwrap_or("task")
}

fn final_report(dir: &Path, outcome: &str, code: u8) -> Result<()> {
    let (label, file) = if dir.join("report.md").is_file() {
        ("report", "report.md")
    } else {
        ("output", "output.log")
    };
    table_line!(
        "delegate: {outcome} (exit {code}); {label} {}",
        dir.join(file).display()
    );
    Ok(())
}
