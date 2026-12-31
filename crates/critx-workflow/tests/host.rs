//! The `host` routes against scratch projects and recording tool stubs.
#![cfg(all(feature = "host", feature = "cli", unix))]

mod git_env;

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::Write as _,
    os::unix::{
        fs::{PermissionsExt as _, symlink},
        process::ExitStatusExt as _,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn forward_llvm_profile(command: &mut Command) {
    if let Some(profile) = env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
}

const TOOL: &str = env!("CARGO_BIN_EXE_critx-workflow");
const LOG_PROBE: &str = r#"#!/bin/sh
{ printf '%s' "${0##*/}"; printf '\t%s' "$@"; printf '\n'; } >> "$HOST_TEST_PROBE_LOG"
"#;
const HERDR_ENTRY: &str = r#"{
  "disabledMcpjsonServers": [
    "critx-workflow"
  ],
  "hooks": {
    "SessionStart": [
      {
        "matcher": "^(startup|resume|clear|compact|fork)$",
        "hooks": [
          {
            "type": "command",
            "command": "bash '/home/someone/.claude/hooks/herdr-agent-state.sh' session",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
"#;

struct Project {
    scratch: tempfile::TempDir,
    root: PathBuf,
    tools: PathBuf,
    workflow: PathBuf,
    herdr_log: PathBuf,
    stub_bin: PathBuf,
    probe_log: PathBuf,
    path: OsString,
}

fn sha256(bytes: &[u8]) -> String {
    critx_wire::sha256_digest(bytes).to_string()
}

fn script(path: &Path, body: &str) -> std::io::Result<()> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

impl Project {
    /// A project, a tools directory holding the built CLI, and a Workflow
    /// source package with both portable skills and an unrelated sibling.
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let base = scratch.path().canonicalize()?;
        let (root, tools, workflow) = (
            base.join("project"),
            base.join("project/agent-tools/bin"),
            base.join("workflow"),
        );
        fs::create_dir_all(&tools)?;
        symlink(TOOL, tools.join("critx-workflow"))?;
        let stub_bin = base.join("stub-bin");
        let utility_bin = base.join("utility-bin");
        fs::create_dir(&stub_bin)?;
        fs::create_dir(&utility_bin)?;
        fs::create_dir(base.join("home"))?;
        let probe_log = base.join("probes.log");
        for tool in ["podman", "systemctl"] {
            script(&stub_bin.join(tool), LOG_PROBE)?;
        }
        // Allow only the utilities used by the fixture scripts and checkout tests.
        for (name, executable) in [
            ("cat", "/bin/cat"),
            ("git", "/usr/bin/git"),
            ("rm", "/bin/rm"),
            ("touch", "/usr/bin/touch"),
        ] {
            symlink(executable, utility_bin.join(name))?;
        }
        let path = env::join_paths([&stub_bin, &utility_bin])?;
        let mut inventory = Vec::new();
        for (key, bytes) in [
            ("skills/critx-assurance-copy/SKILL.md", "unselected"),
            (
                "skills/critx-assurance/LICENSE",
                include_str!("../../../skills/critx-assurance/LICENSE"),
            ),
            (
                "skills/critx-assurance/NOTICE.md",
                include_str!("../../../skills/critx-assurance/NOTICE.md"),
            ),
            (
                "skills/critx-assurance/SKILL.md",
                include_str!("../../../skills/critx-assurance/SKILL.md"),
            ),
            (
                REPLAY,
                include_str!("../../../skills/critx-assurance/references/replay.md"),
            ),
            (
                "skills/critx/SKILL.md",
                include_str!("../../../skills/critx/SKILL.md"),
            ),
            (
                "skills/critx/protocol/template.json",
                "{\"skill\":\"critx\"}",
            ),
        ] {
            let path = workflow.join(key);
            fs::create_dir_all(path.parent().ok_or("missing skill directory")?)?;
            fs::write(path, bytes)?;
            inventory.push(critx_wire::Bytes::of(
                critx_wire::Key::parse(key)?,
                bytes.as_bytes(),
            ));
        }
        fs::write(
            workflow.join("source-inventory.json"),
            critx_wire::inventory_bytes(&inventory, &Default::default())?,
        )?;
        // herdr is a stub that records each argv; `plugin list` answers as a registered plugin would.
        let herdr_log = base.join("herdr.log");
        let stub = base.join("herdr");
        fs::write(
            &stub,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in 'plugin list') echo '[{{\"plugin_id\":\"critx.suite\"}}]';; esac\n",
                herdr_log.display()
            ),
        )?;
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
        Ok(Self {
            scratch,
            root,
            tools,
            workflow,
            herdr_log,
            stub_bin,
            probe_log,
            path,
        })
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        self.configure(&mut command, args);
        command
    }

    fn configure(&self, command: &mut Command, args: &[&str]) {
        command
            .env_clear()
            .envs(git_env::ENV)
            .env("TMPDIR", self.scratch.path())
            .args(args)
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .env("HOME", self.scratch.path().join("home"))
            .env("XDG_STATE_HOME", self.scratch.path().join("user-state"))
            .env("XDG_CONFIG_HOME", self.scratch.path().join("user-config"))
            .env("HOST_TEST_PROBE_LOG", &self.probe_log)
            .env("HERDR_BIN_PATH", self.stub_bin.with_file_name("herdr"));
        forward_llvm_profile(command);
    }

    fn host(&self, args: &[&str]) -> std::io::Result<Output> {
        let mut command = self.command(TOOL, args);
        for _ in 0..5 {
            match command.output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return result,
            }
        }
        command.output()
    }

    fn install_arguments(&self, command: &'static str) -> Vec<String> {
        vec![
            "host".into(),
            command.into(),
            "--host".into(),
            "claude-code".into(),
            "--scope".into(),
            "project".into(),
            "--root".into(),
            self.root.display().to_string(),
            "--source-root".into(),
            format!("workflow={}", self.workflow.display()),
            "--tools".into(),
            self.tools.display().to_string(),
        ]
    }

    fn installer(&self, command: &'static str, extra: &[&str]) -> std::io::Result<Output> {
        let mut arguments = self.install_arguments(command);
        arguments.extend(extra.iter().map(|part| (*part).to_owned()));
        self.host(&arguments.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Every file beneath the project with its bytes (links by their target).
    fn tree(&self) -> Result<BTreeMap<String, Vec<u8>>, Box<dyn std::error::Error>> {
        fn walk(
            directory: &Path,
            base: &Path,
            out: &mut BTreeMap<String, Vec<u8>>,
        ) -> std::io::Result<()> {
            for entry in fs::read_dir(directory)? {
                let path = entry?.path();
                let name = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                let metadata = fs::symlink_metadata(&path)?;
                if metadata.file_type().is_symlink() {
                    out.insert(
                        name,
                        fs::read_link(&path)?.display().to_string().into_bytes(),
                    );
                } else if metadata.is_dir() {
                    out.insert(format!("{name}/"), Vec::new());
                    walk(&path, base, out)?;
                } else {
                    out.insert(name, fs::read(&path)?);
                }
            }
            Ok(())
        }
        let mut out = BTreeMap::new();
        walk(&self.root, &self.root, &mut out)?;
        Ok(out)
    }

    fn hook_with(
        &self,
        args: &[&str],
        input: &Value,
        environment: &[(&str, &str)],
    ) -> Result<Output, Box<dyn std::error::Error>> {
        let mut command = self.command(TOOL, args);
        command
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(input.to_string().as_bytes())?;
        Ok(child.wait_with_output()?)
    }

    fn hook(
        &self,
        event: &str,
        input: &Value,
        environment: &[(&str, &str)],
    ) -> Result<Output, Box<dyn std::error::Error>> {
        let root = self.root.display().to_string();
        self.hook_with(
            &["host", "hook", event, "--root", &root],
            input,
            environment,
        )
    }

    fn installer_for(
        &self,
        command: &'static str,
        hosts: &[&str],
        extra: &[&str],
    ) -> std::io::Result<Output> {
        let mut arguments = vec!["host".to_owned(), command.to_owned()];
        for host in hosts {
            arguments.push("--host".to_owned());
            arguments.push((*host).to_owned());
        }
        arguments.extend([
            "--scope".to_owned(),
            "project".to_owned(),
            "--root".to_owned(),
            self.root.display().to_string(),
            "--source-root".to_owned(),
            format!("workflow={}", self.workflow.display()),
            "--tools".to_owned(),
            self.tools.display().to_string(),
        ]);
        arguments.extend(extra.iter().map(|part| (*part).to_owned()));
        self.host(&arguments.iter().map(String::as_str).collect::<Vec<_>>())
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_plan_lists_every_target_and_writes_nothing() -> TestResult {
    let project = Project::new()?;
    fs::create_dir_all(project.root.join(".claude"))?;
    fs::write(
        project.root.join(".claude/settings.local.json"),
        HERDR_ENTRY,
    )?;
    let before = project.tree()?;
    let output = project.installer("plan", &["--list"])?;
    let listing = text(&output);
    assert!(output.status.success(), "{listing}");
    assert_eq!(project.tree()?, before, "a plan must write nothing");
    assert!(listing.contains("nothing was written"));
    for path in [
        "critx-host.json",
        ".claude/skills/critx/SKILL.md",
        ".claude/skills/critx/protocol/template.json",
        ".claude/skills/critx-status/SKILL.md",
        ".claude/agents/critx-critic.md",
        ".claude/settings.local.json",
        ".mcp.json",
        "agent-tools/host-install.json",
    ] {
        assert!(
            listing.contains(path),
            "the plan does not list {path}:\n{listing}"
        );
    }
    let skill = fs::read(project.workflow.join("skills/critx/SKILL.md"))?;
    assert!(listing.contains(&format!(
        "write  {}  .claude/skills/critx/SKILL.md  (workflow:skills/critx/SKILL.md)",
        sha256(&skill)
    )));
    assert!(!listing.contains("register herdr plugin link "));
    assert!(listing.contains("skip   tool regen"));
    // The plan names every settings entry and which permission choice writes it.
    assert!(
        listing.contains(&format!(
            "permissions none  (.claude/settings.local.json: none writes 3 entries, ask 6, full {})",
            critx_workflow::operations::Check::ALL.len() + 9
        )),
        "{listing}"
    );
    assert_eq!(
        listing.matches("entry  write  hooks.").count(),
        3,
        "{listing}"
    );
    assert!(listing.contains("entry  leave  permissions.ask  \"Bash(git push *)\"  (written with --permissions ask or full)"), "{listing}");
    let pre_approved = format!(
        "entry  leave  permissions.allow  \"Bash({} assurance-case-inspect *)\"  (written with --permissions full)",
        project.tools.join("critx-workflow").display()
    );
    assert!(listing.contains(&pre_approved), "{listing}");
    // Without --list the plan is a short summary that still names the permission choice.
    let short = text(&project.installer("plan", &[])?);
    assert!(
        short.contains("permissions none")
            && !short.contains("write  sha256:")
            && short.lines().count() < 12,
        "{short}"
    );
    let widest = text(&project.installer("plan", &["--permissions", "full", "--list"])?);
    assert!(
        widest.contains("permissions full  ") && !widest.contains("entry  leave  "),
        "{widest}"
    );
    assert!(
        text(&project.installer("plan", &["--permissions", "ask", "--list"])?)
            .contains("entry  write  permissions.ask  \"Bash(cargo publish *)\"")
    );
    let unknown = project.installer("plan", &["--permissions", "all"])?;
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        text(&unknown).contains("is not one of none, ask, full"),
        "{}",
        text(&unknown)
    );
    assert_eq!(project.tree()?, before, "a plan must write nothing");
    Ok(())
}

/// The owner decides about rules in his settings: the default writes the two
/// hooks only, `ask` adds the three publication rules, `full` the pre-approvals.
#[test]
fn the_permission_choice_selects_which_rules_are_written() -> TestResult {
    for (choice, ask, allow) in [
        (None, 0, 0),
        (Some("none"), 0, 0),
        (Some("ask"), 3, 0),
        (
            Some("full"),
            3,
            critx_workflow::operations::Check::ALL.len() + 3,
        ),
    ] {
        let project = Project::new()?;
        fs::create_dir_all(project.root.join(".claude"))?;
        fs::write(
            project.root.join(".claude/settings.local.json"),
            HERDR_ENTRY,
        )?;
        let before = project.tree()?;
        let extra: Vec<&str> = choice
            .map(|choice| vec!["--permissions", choice])
            .unwrap_or_default();
        let installed = project.installer("install", &extra)?;
        assert!(installed.status.success(), "{}", text(&installed));
        let settings: Value =
            serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
        assert_eq!(
            settings["hooks"]["SessionStart"].as_array().map(Vec::len),
            Some(2),
            "{choice:?}"
        );
        assert_eq!(
            settings["hooks"]["PostToolUse"].as_array().map(Vec::len),
            Some(1),
            "{choice:?}"
        );
        let rules = |list: &str| {
            settings
                .pointer(&format!("/permissions/{list}"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        };
        assert_eq!((rules("ask"), rules("allow")), (ask, allow), "{choice:?}");
        assert_eq!(
            settings.get("permissions").is_some(),
            ask + allow > 0,
            "no empty permissions member is left: {choice:?}"
        );
        let host: Value = serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
        assert_eq!(host["permissions"], choice.unwrap_or("none"));
        let root = project.root.display().to_string();
        assert!(
            project
                .host(&["host", "check", "--root", &root])?
                .status
                .success()
        );
        assert!(
            project
                .host(&["host", "uninstall", "--root", &root])?
                .status
                .success()
        );
        assert_eq!(
            project.tree()?,
            before,
            "uninstall must restore the starting tree: {choice:?}"
        );
    }
    Ok(())
}

#[test]
fn install_adds_beside_foreign_entries_and_uninstall_restores_the_tree() -> TestResult {
    let project = Project::new()?;
    fs::create_dir_all(project.root.join(".claude/skills/break-ui"))?;
    fs::write(
        project.root.join(".claude/skills/break-ui/SKILL.md"),
        b"someone else's skill\n",
    )?;
    fs::write(
        project.root.join(".claude/settings.local.json"),
        HERDR_ENTRY,
    )?;
    fs::write(project.root.join("CLAUDE.md"), b"# project\n")?;
    let before = project.tree()?;

    let installed = project.installer("install", &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    assert!(
        !project.herdr_log.exists(),
        "without --apply no host command runs"
    );

    // The foreign entry is still there, byte for byte, beside ours.
    let settings = fs::read_to_string(project.root.join(".claude/settings.local.json"))?;
    let foreign: Value = serde_json::from_str(HERDR_ENTRY)?;
    let merged: Value = serde_json::from_str(&settings)?;
    assert_eq!(
        merged["hooks"]["SessionStart"][0],
        foreign["hooks"]["SessionStart"][0]
    );
    assert_eq!(
        merged["disabledMcpjsonServers"],
        foreign["disabledMcpjsonServers"]
    );
    let entry = HERDR_ENTRY
        .split("\"SessionStart\": [\n")
        .nth(1)
        .and_then(|rest| rest.split("\n    ]").next())
        .ok_or("fixture shape")?;
    assert!(
        settings.contains(entry),
        "the foreign hook entry changed:\n{settings}"
    );
    let tool = project.tools.join("critx-workflow").display().to_string();
    let root = project.root.display().to_string();
    assert_eq!(
        merged["hooks"]["SessionStart"][1]["hooks"][0],
        json!({"type": "command", "command": tool, "args": ["host", "hook", "session-start", "--root", root], "timeout": 10})
    );
    assert_eq!(
        merged["hooks"]["PostToolUse"][0]["matcher"],
        "Write|Edit|MultiEdit"
    );
    assert_eq!(
        merged["hooks"]["PostToolUse"][0]["hooks"][0]["args"],
        json!(["host", "hook", "post-tool", "--root", root])
    );
    // No MCP binary is installed here, so no server is registered, none is pre-approved,
    // and a file with nothing to add is not written at all.
    assert!(!project.root.join(".mcp.json").exists());
    assert!(!settings.contains("mcp__"));
    // Without --permissions the installer writes no permission rule at all.
    assert!(merged.get("permissions").is_none(), "{settings}");
    for file in [
        ".claude/skills/critx/SKILL.md",
        ".claude/skills/critx-status/SKILL.md",
        ".claude/agents/critx-critic.md",
        "critx-host.json",
        "agent-tools/host-install.json",
    ] {
        assert!(project.root.join(file).is_file(), "{file}");
    }
    assert_eq!(
        fs::read(project.root.join(".claude/skills/critx/SKILL.md"))?,
        fs::read(project.workflow.join("skills/critx/SKILL.md"))?
    );
    assert_eq!(
        fs::read(project.root.join(".claude/skills/break-ui/SKILL.md"))?,
        b"someone else's skill\n"
    );
    let record: Value = serde_json::from_slice(&fs::read(
        project.root.join("agent-tools/host-install.json"),
    )?)?;
    assert_eq!(record["format"], "critx-host-install/1");
    assert_eq!(record["tools"][0]["name"], "critx-workflow");
    assert_eq!(record["tools"][0]["sha256"], sha256(&fs::read(TOOL)?));
    assert_eq!(record["tools"][0]["features"]["host"], "present");
    assert!(
        record["tools"][0]["version"]
            .as_str()
            .is_some_and(|version| version.contains("0.2.0"))
    );
    assert_eq!(record["registrations"], json!([]));

    let checked = project.host(&["host", "check", "--root", &root])?;
    assert!(checked.status.success(), "{}", text(&checked));
    assert!(text(&checked).contains("the installation matches its record"));

    // One changed byte in an installed file is a finding.
    let skill = project.root.join(".claude/skills/critx/SKILL.md");
    let original = fs::read(&skill)?;
    fs::write(&skill, [&original[..], b"!"].concat())?;
    let checked = project.host(&["host", "check", "--root", &root])?;
    assert_eq!(checked.status.code(), Some(1), "{}", text(&checked));
    assert!(
        text(&checked)
            .contains("FAIL  .claude/skills/critx/SKILL.md differs from the installed bytes")
    );
    fs::write(&skill, &original)?;

    // A second install replaces our own installation and nothing else.
    let again = project.installer("install", &[])?;
    assert!(again.status.success(), "{}", text(&again));
    assert_eq!(
        serde_json::from_str::<Value>(&fs::read_to_string(
            project.root.join(".claude/settings.local.json")
        )?)?,
        merged
    );

    let removed = project.host(&["host", "uninstall", "--root", &root])?;
    assert!(removed.status.success(), "{}", text(&removed));
    assert!(!text(&removed).contains("unregister herdr plugin"));
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore the starting tree"
    );
    assert_eq!(
        fs::read_to_string(project.root.join(".claude/settings.local.json"))?,
        HERDR_ENTRY
    );
    assert_eq!(
        project
            .host(&["host", "check", "--root", &root])?
            .status
            .code(),
        Some(2)
    );
    Ok(())
}

#[test]
fn a_foreign_target_is_kept_and_reported_and_fix_replaces_it() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    // Someone else's skill file under our name, and a file of theirs beside it.
    fs::create_dir_all(project.root.join(".claude/skills/critx"))?;
    fs::write(
        project.root.join(".claude/skills/critx/SKILL.md"),
        b"a different critx skill\n",
    )?;
    fs::write(
        project.root.join(".claude/skills/critx/NOTES.md"),
        b"notes\n",
    )?;
    // A server someone else registered under our name.
    let mcp = project.tools.join("critx-workflow-mcp");
    fs::write(&mcp, "#!/bin/sh\nexit 0\n")?;
    fs::set_permissions(&mcp, fs::Permissions::from_mode(0o755))?;
    let foreign_mcp = br#"{"mcpServers":{"critx-workflow":{"command":"/elsewhere/critx-workflow-mcp","args":[]}}}"#;
    fs::write(project.root.join(".mcp.json"), foreign_mcp)?;
    let before = project.tree()?;

    let planned = project.installer("plan", &[])?;
    let listing = text(&planned);
    assert!(planned.status.success(), "{listing}");
    assert!(
        listing.contains("deviation .claude/skills/critx/SKILL.md"),
        "{listing}"
    );
    assert!(
        listing.contains("deviation .mcp.json mcpServers.critx-workflow"),
        "{listing}"
    );
    assert!(
        listing.lines().any(|line| line.starts_with("  found    {")
            && line.contains("\"/elsewhere/critx-workflow-mcp\"")),
        "{listing}"
    );
    assert!(
        listing.contains(
            "  --fix    replace it with the planned server (uninstall restores this one)"
        ),
        "{listing}"
    );
    assert!(
        listing.contains(".claude/skills/critx holds 1 file(s) the plan does not name"),
        "{listing}"
    );
    assert!(
        listing.contains("2 deviation(s) would be kept as they are; 2 resolved by --fix"),
        "{listing}"
    );
    assert_eq!(project.tree()?, before);

    // Without --fix both are kept as they are and the rest is installed.
    let kept = project.installer("install", &[])?;
    assert!(kept.status.success(), "{}", text(&kept));
    assert_eq!(
        fs::read(project.root.join(".claude/skills/critx/SKILL.md"))?,
        b"a different critx skill\n"
    );
    assert_eq!(fs::read(project.root.join(".mcp.json"))?, foreign_mcp);
    assert!(project.root.join(".claude/skills/critx/SKILL.md").is_file());
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore the starting tree"
    );

    // With --fix both are replaced and backed up; uninstall puts them back exactly.
    let fixed = project.installer("install", &["--fix"])?;
    assert!(fixed.status.success(), "{}", text(&fixed));
    assert_eq!(
        fs::read(project.root.join(".claude/skills/critx/SKILL.md"))?,
        fs::read(project.workflow.join("skills/critx/SKILL.md"))?
    );
    let servers: Value = serde_json::from_slice(&fs::read(project.root.join(".mcp.json"))?)?;
    assert_eq!(
        servers["mcpServers"]["critx-workflow"]["command"],
        mcp.display().to_string()
    );
    // The stub server answers nothing, so check reports exactly that and nothing about the files.
    let checked = text(&project.host(&["host", "check", "--root", &root])?);
    assert!(
        checked.contains("FAIL  MCP server critx-workflow does not answer")
            && checked.contains("1 finding(s)"),
        "{checked}"
    );
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore what --fix replaced"
    );

    // Skill bytes that the source inventory does not bind are not installed.
    fs::write(
        project.workflow.join("skills/critx/SKILL.md"),
        b"changed after the inventory was written\n",
    )?;
    let refused = project.installer("install", &[])?;
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(
        project.tree()?,
        before,
        "a refused install must leave the existing tree unchanged"
    );
    for arguments in [
        vec!["host", "install"],
        vec!["host", "plan", "--host", "omp", "--tools", "x"],
        vec![
            "host", "plan", "--host", "herdr", "--scope", "user", "--tools", "x",
        ],
    ] {
        assert_eq!(
            project.host(&arguments)?.status.code(),
            Some(2),
            "{arguments:?}"
        );
    }
    Ok(())
}

/// Skills another tool already copied with the same bytes are verified, not
/// rewritten, and stay when the installation is removed.
#[test]
fn present_targets_are_verified_skipped_and_kept() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    for name in ["critx"] {
        let target = project.root.join(format!(".claude/skills/{name}"));
        fs::create_dir_all(target.join("protocol"))?;
        for file in ["SKILL.md", "protocol/template.json"] {
            fs::copy(
                project.workflow.join(format!("skills/{name}/{file}")),
                target.join(file),
            )?;
        }
    }
    let before = project.tree()?;
    let planned = text(&project.installer("plan", &[])?);
    assert!(planned.contains("; 2 already present"), "{planned}");
    assert!(!planned.contains("deviation"), "{planned}");
    let installed = project.installer("install", &[])?;
    assert!(
        installed.status.success() && text(&installed).contains("verified 2 present"),
        "{}",
        text(&installed)
    );
    let record: Value = serde_json::from_slice(&fs::read(
        project.root.join("agent-tools/host-install.json"),
    )?)?;
    assert_eq!(record["present"].as_array().map(Vec::len), Some(2));
    assert!(
        record["files"]
            .as_array()
            .is_some_and(|files| files.iter().all(|file| !file["path"]
                .as_str()
                .unwrap_or_default()
                .starts_with(".claude/skills/critx/")))
    );
    assert_eq!(record["request"]["permissions"], "none");
    assert!(
        project
            .host(&["host", "check", "--root", &root])?
            .status
            .success()
    );
    assert!(
        text(&project.host(&["host", "uninstall", "--root", &root])?)
            .contains("kept   2 file(s) that were present before the installation")
    );
    assert_eq!(
        project.tree()?,
        before,
        "present files stay after uninstall"
    );
    Ok(())
}

/// The hooks of a separately maintained plugin answer every edit too: the plan
/// says so, and --fix turns that plugin off for the project, reversibly.
#[test]
fn an_overlapping_plugin_is_a_deviation_that_fix_disables_reversibly() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    fs::create_dir_all(project.root.join(".claude"))?;
    fs::write(
        project.root.join(".claude/settings.json"),
        br#"{"enabledPlugins":{"critx-hephaestus@critx-local":true}}"#,
    )?;
    let before = project.tree()?;
    let planned = text(&project.installer("plan", &[])?);
    assert!(
        planned.contains("deviation plugin critx-hephaestus@critx-local"),
        "{planned}"
    );
    assert!(
        planned.contains("claude plugin disable critx-hephaestus@critx-local --scope project"),
        "{planned}"
    );
    assert!(project.installer("install", &["--fix"])?.status.success());
    let local: Value =
        serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
    assert_eq!(
        local["enabledPlugins"]["critx-hephaestus@critx-local"],
        false
    );
    assert!(!text(&project.installer("plan", &[])?).contains("deviation plugin"));
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(project.tree()?, before);
    Ok(())
}

#[test]
fn components_are_disabled_and_enabled_again_exactly() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    fs::create_dir_all(project.root.join(".claude"))?;
    fs::write(
        project.root.join(".claude/settings.local.json"),
        HERDR_ENTRY,
    )?;
    let before = project.tree()?;
    assert!(
        project
            .installer("install", &["--permissions", "ask"])?
            .status
            .success()
    );
    let installed = fs::read(project.root.join(".claude/settings.local.json"))?;
    let disabled = project.host(&["host", "disable", "hooks", "--root", &root])?;
    assert!(disabled.status.success(), "{}", text(&disabled));
    let settings: Value =
        serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
    assert_eq!(
        settings["hooks"]["SessionStart"].as_array().map(Vec::len),
        Some(1),
        "only the foreign hook stays"
    );
    assert!(settings["hooks"].get("PostToolUse").is_none());
    assert_eq!(
        settings["permissions"]["ask"].as_array().map(Vec::len),
        Some(3),
        "other components stay"
    );
    let checked = project.host(&["host", "check", "--root", &root])?;
    assert!(
        checked.status.success()
            && text(&checked).contains("note   hooks disabled by host disable"),
        "{}",
        text(&checked)
    );
    assert!(
        text(&project.host(&["host", "status", "--root", &root])?)
            .contains("components    hooks disabled; permissions enabled")
    );
    assert!(
        text(&project.host(&["host", "disable", "hooks", "--root", &root])?)
            .contains("nothing to change")
    );
    // A repair keeps the owner's switch.
    assert!(
        project
            .host(&["host", "check", "--root", &root, "--fix"])?
            .status
            .success()
    );
    assert!(
        text(&project.host(&["host", "status", "--root", &root])?)
            .contains("components    hooks disabled; permissions enabled")
    );
    assert!(
        project
            .host(&["host", "enable", "hooks", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(
        fs::read(project.root.join(".claude/settings.local.json"))?,
        installed,
        "enable restores the installed bytes"
    );
    assert!(
        project
            .host(&["host", "disable", "permissions", "--root", &root])?
            .status
            .success()
    );
    // Uninstall with a component disabled still restores the starting tree.
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(project.tree()?, before);
    assert_eq!(
        project
            .host(&["host", "disable", "everything", "--root", &root])?
            .status
            .code(),
        Some(2)
    );
    Ok(())
}

#[test]
fn check_fix_repairs_from_the_recorded_request() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    assert!(
        project
            .installer("install", &["--permissions", "full"])?
            .status
            .success()
    );
    let skill = project.root.join(".claude/skills/critx/SKILL.md");
    let original = fs::read(&skill)?;
    fs::write(&skill, b"edited by hand\n")?;
    fs::remove_file(project.root.join(".claude/agents/critx-critic.md"))?;
    let checked = project.host(&["host", "check", "--root", &root])?;
    assert_eq!(checked.status.code(), Some(1));
    assert!(
        text(&checked).contains("check --fix backs up the change and restores them"),
        "{}",
        text(&checked)
    );
    assert!(
        text(&checked)
            .contains(".claude/agents/critx-critic.md is missing; check --fix writes it again"),
        "{}",
        text(&checked)
    );
    let repaired = project.host(&["host", "check", "--root", &root, "--fix"])?;
    assert!(repaired.status.success(), "{}", text(&repaired));
    assert!(text(&repaired).contains("the installation matches its record"));
    assert_eq!(fs::read(&skill)?, original);
    assert_eq!(
        fs::read(
            project
                .root
                .join("agent-tools/host-backup/.claude/skills/critx/SKILL.md")
        )?,
        b"edited by hand\n"
    );
    let host: Value = serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
    assert_eq!(
        host["permissions"], "full",
        "repair keeps the recorded choice"
    );
    Ok(())
}

/// The PostgreSQL service against a recording podman and systemctl.
#[test]
fn the_postgres_service_is_reconciled_switched_and_purged() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let bin = &project.stub_bin;
    let world = project.scratch.path().join("podman-world");
    fs::create_dir_all(&world)?;
    let log = &project.probe_log;
    // podman keeps containers and volumes as files; psql answers as an empty server.
    let podman = format!(
        r#"{LOG_PROBE}
w="${{0%/*}}/../podman-world"
case "$1 $2" in
  'container inspect') [ -f "$w/c-$5" ] || exit 1; case "$4" in *State*) cat "$w/c-$5";; *Labels*) echo postgres;; esac;;
  'volume exists') [ -f "$w/v-$3" ];;
  'volume create') touch "$w/v-$5";;
  'volume rm') rm -f "$w/v-$3";;
  'run -d') echo running > "$w/c-$4";;
  'start '*) echo running > "$w/c-$2";;
  'stop -t') echo exited > "$w/c-$4";;
  'rm -f') rm -f "$w/c-$5";;
  'exec -i') if [ -f "$w/fail-sql" ]; then cat >&2; echo secret-sql >&2; exit 1; fi; cat > /dev/null;;
  'exec '*) cat > /dev/null; exit 0;;
esac
"#
    );
    script(&bin.join("podman"), &podman)?;
    let config = project.scratch.path().join("user-config");
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port()
        .to_string();
    let service = |args: &[&str]| -> std::io::Result<Output> {
        let mut command = project.command(TOOL, &["host", "service"]);
        command
            .args(args)
            .args(["--root", &root, "--port", &port])
            .stdin(Stdio::null());
        command.output()
    };
    let dry = service(&["install", "postgres"])?;
    assert!(dry.status.success(), "{}", text(&dry));
    assert!(
        text(&dry).contains("  create   volume critx-postgres")
            && text(&dry).contains("add --apply"),
        "{}",
        text(&dry)
    );
    assert!(
        !fs::read_to_string(log)
            .unwrap_or_default()
            .contains("run\t-d"),
        "a dry run creates nothing"
    );
    let installed = service(&["install", "postgres", "--apply"])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let logged = fs::read_to_string(log)?;
    assert!(
        logged.contains(&format!("-p\t127.0.0.1:{port}:5432")),
        "{logged}"
    );
    assert!(
        logged.contains("--locale-provider=builtin --builtin-locale=C.UTF-8"),
        "{logged}"
    );
    let directory = project.root.join(".critx/host/services/critx-postgres");
    assert_eq!(
        fs::metadata(directory.join("password"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    // A second install finds everything present and changes nothing.
    let again = service(&["install", "postgres"])?;
    assert!(
        text(&again).contains("  present  container critx-postgres (running)")
            && text(&again).contains("nothing to do"),
        "{}",
        text(&again)
    );

    fs::write(world.join("fail-sql"), b"")?;
    let failed = service(&["database", "postgres", "failed", "--apply"])?;
    assert_eq!(failed.status.code(), Some(2));
    let message = text(&failed);
    assert!(
        message.contains("partial changes")
            && !message.contains("secret-sql")
            && !message.contains("PASSWORD")
    );
    fs::remove_file(world.join("fail-sql"))?;
    let created = service(&["database", "postgres", "rehearsal_1", "--apply"])?;
    assert!(created.status.success(), "{}", text(&created));
    let url = fs::read_to_string(directory.join("databases/rehearsal_1.url"))?;
    assert!(
        url.starts_with("postgresql://run_rehearsal_1:")
            && url.ends_with(&format!(
                "@127.0.0.1:{port}/release_rehearsal_1?sslmode=disable"
            )),
        "{url}"
    );
    assert_eq!(
        fs::metadata(directory.join("databases/rehearsal_1.url"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        service(&["database", "postgres", "Bad-Name", "--apply"])?
            .status
            .code(),
        Some(2)
    );

    let enabled = service(&["enable", "postgres", "--apply"])?;
    assert!(enabled.status.success(), "{}", text(&enabled));
    let unit = fs::read_to_string(config.join("systemd/user/critx-postgres.service"))?;
    assert!(
        unit.contains(&format!(
            "ExecStart={} start critx-postgres",
            bin.join("podman").display()
        )),
        "{unit}"
    );
    assert!(fs::read_to_string(log)?.contains("systemctl\t--user\tenable\tcritx-postgres.service"));
    assert!(
        text(&service(&["status"])?).contains("at login   starts"),
        "{}",
        text(&service(&["status"])?)
    );
    assert!(
        service(&["disable", "postgres", "--apply"])?
            .status
            .success()
    );
    assert!(!config.join("systemd/user/critx-postgres.service").exists());

    // Uninstall keeps the data; install brings the same volume back.
    assert!(
        service(&["enable", "postgres", "--apply"])?
            .status
            .success()
    );
    let removed = service(&["uninstall", "postgres", "--apply"])?;
    assert!(
        removed.status.success() && text(&removed).contains("keep     volume critx-postgres"),
        "{}",
        text(&removed)
    );
    assert!(world.join("v-critx-postgres").exists() && !world.join("c-critx-postgres").exists());
    assert!(!config.join("systemd/user/critx-postgres.service").exists());
    assert!(directory.join("databases/rehearsal_1.url").exists());
    assert!(
        text(&service(&["install", "postgres", "--apply"])?)
            .contains("  present  volume critx-postgres")
    );

    // Purge names what it removes; without --apply nothing changes.
    let dry = service(&["purge", "postgres"])?;
    assert!(
        text(&dry).contains("every database in it: release_rehearsal_1"),
        "{}",
        text(&dry)
    );
    assert!(world.join("v-critx-postgres").exists());
    let purged = service(&["purge", "postgres", "--apply"])?;
    assert!(purged.status.success(), "{}", text(&purged));
    assert!(!world.join("v-critx-postgres").exists() && !directory.exists());

    // Something this installer did not create is a deviation and is left alone.
    fs::write(world.join("c-critx-postgres"), "running\n")?;
    let foreign = service(&["install", "postgres", "--apply"])?;
    assert_eq!(foreign.status.code(), Some(1));
    assert!(
        text(&foreign).contains("deviation container critx-postgres")
            && text(&foreign).contains("--name OTHER"),
        "{}",
        text(&foreign)
    );
    Ok(())
}

#[test]
fn host_refuses_inline_options_without_repeating_values() -> TestResult {
    let p = Project::new()?;
    let token = "--token=secret-input\n\u{1b}[2J";
    for args in [
        &["host", token][..],
        &["host", "status", token],
        &["host", "plan", "--root=secret-input"],
    ] {
        let result = p.host(args)?;
        assert_eq!(result.status.code(), Some(2));
        assert_eq!(result.stdout, b"");
        let diagnostic = String::from_utf8(result.stderr)?;
        assert_eq!(diagnostic.lines().count(), 1);
        assert!(diagnostic.contains("host --help") || diagnostic.contains("use --root VALUE"));
        assert!(!diagnostic.contains("secret-input") && !diagnostic.contains('\u{1b}'));
    }
    Ok(())
}

#[test]
fn herdr_registration_is_not_owned_by_workflow() -> TestResult {
    let p = Project::new()?;
    assert!(!p.installer("plan", &["--host", "herdr"])?.status.success());
    assert!(!p.herdr_log.exists());
    Ok(())
}

#[test]
fn session_start_returns_bounded_context_in_the_hosts_shape() -> TestResult {
    let project = Project::new()?;
    assert!(project.installer("install", &[])?.status.success());

    // Recorded input shape of a Claude Code SessionStart hook.
    let input = json!({"session_id": "0f6d", "transcript_path": "/tmp/t.jsonl", "cwd": project.root, "permission_mode": "default", "hook_event_name": "SessionStart", "source": "startup"});
    let output = project.hook("session-start", &input, &[])?;
    assert!(output.status.success());
    let answer: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(
        answer["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .ok_or("no context")?;
    assert!(context.len() <= 1024, "{}", context.len());
    for expected in [
        "CritX suite installed in",
        "critx-workflow",
        "claude-code",
        "critx-assurance",
    ] {
        assert!(context.contains(expected), "{expected}: {context}");
    }
    assert_eq!(answer.as_object().map(|map| map.len()), Some(1));
    Ok(())
}

#[test]
fn a_non_artifact_edit_does_not_dispatch_or_block() -> TestResult {
    let p = Project::new()?;
    let f = p.root.join("notes.md");
    fs::write(&f, b"notes")?;
    let event = json!({"cwd":p.root,"tool_name":"Edit","hook_event_name":"PostToolUse","tool_input":{"file_path":f}});
    let o = p.hook("post-tool", &event, &[])?;
    assert!(o.status.success() && o.stdout.is_empty());
    Ok(())
}

#[test]
fn a_profile_runs_its_argv_with_a_fresh_output_and_session() -> TestResult {
    let project = Project::new()?;
    assert!(project.installer("install", &[])?.status.success());
    let root = project.root.display().to_string();
    // The local example pages need only their renderer.
    let unserved = project.host(&["host", "run", "docs", "workflow", "--root", &root])?;
    assert_eq!(unserved.status.code(), Some(2));
    assert!(
        text(&unserved).contains(
            "profile docs-workflow is not configured: critx-regen is not part of this installation"
        ),
        "{}",
        text(&unserved)
    );
    let release = project.host(&["host", "run", "release", "inspect", "--root", &root])?;
    assert!(
        text(&release).contains("operator release-inspect configuration"),
        "{}",
        text(&release)
    );
    assert!(
        text(&project.host(&["host", "run", "review", "--root", &root])?)
            .contains("no profile review")
    );

    let recorder = project.root.join("record-argv");
    fs::write(&recorder, "#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit 7\n")?;
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755))?;
    let installed = project.root.join("critx-host.json");
    let original = fs::read(&installed)?;
    let mut host: Value = serde_json::from_slice(&original)?;
    let profile = json!({"argv": [recorder,"--output","{new_output}","--session","{session}"]});
    host["run"]["docs-workflow"] = profile.clone();
    fs::write(&installed, serde_json::to_vec(&host)?)?;
    let refused = project.host(&["host", "run", "docs", "workflow", "--root", &root])?;
    assert_eq!(refused.status.code(), Some(2));
    assert!(text(&refused).contains("differs from this user's installation"));
    assert_eq!(
        project
            .host(&["host", "check", "--root", &root])?
            .status
            .code(),
        Some(1)
    );
    fs::write(&installed, &original)?;
    let config = project.scratch.path().join("user-config/critx-workflow");
    fs::create_dir_all(&config)?;
    let path = config.join("release-inspect.json");
    fs::write(&path, serde_json::to_vec(&profile)?)?;
    let ran = project.host(&["host", "run", "release", "inspect", "--root", &root])?;
    assert_eq!(
        ran.status.code(),
        Some(7),
        "the profile's exit code is the pane's"
    );
    let lines: Vec<String> = String::from_utf8(ran.stdout)?
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.first().map(String::as_str), Some("--output"));
    let output = Path::new(lines.get(1).ok_or("missing output")?);
    assert!(
        output.starts_with(project.root.join("agent-tools/run")) && !output.exists(),
        "{lines:?}"
    );
    assert!(
        lines
            .get(3)
            .is_some_and(|s| s.starts_with("release-") && s.len() == 44),
        "{lines:?}"
    );

    // A profile may compute what its preview needs first, into a directory of
    // its own, and name its working directory and environment.
    let script = |name: &str, body: &str| -> std::io::Result<PathBuf> {
        let file = project.root.join(name);
        fs::write(&file, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        Ok(file)
    };
    let prepare = script(
        "prepare-input",
        "printf 'computed in %s with %s\\n' \"$PWD\" \"$CRITX_TEST\" > \"$1\"",
    )?;
    let reader = script("read-input", "cat \"$1\"\nexit 5")?;
    let failing = script("fail-input", "exit 3")?;
    let mut profile = json!({
        "cwd": project.workflow, "env": {"CRITX_TEST": "set"},
        "prepare": [[prepare, "{inputs}/computed.txt"]],
        "argv": [reader, "{inputs}/computed.txt"]
    });
    fs::write(&path, serde_json::to_vec(&profile)?)?;
    let ran = project.host(&["host", "run", "release", "inspect", "--root", &root])?;
    assert_eq!(ran.status.code(), Some(5), "{}", text(&ran));
    assert!(
        text(&ran).contains(&format!(
            "computed in {} with set",
            project.workflow.display()
        )),
        "{}",
        text(&ran)
    );
    // A prepare step that fails ends the profile with its result; the preview does not start.
    profile["prepare"] = json!([[failing], [prepare, "{inputs}/computed.txt"]]);
    fs::write(&path, serde_json::to_vec(&profile)?)?;
    let stopped = project.host(&["host", "run", "release", "inspect", "--root", &root])?;
    assert_eq!(stopped.status.code(), Some(3), "{}", text(&stopped));
    assert!(
        !text(&stopped).contains("computed in"),
        "{}",
        text(&stopped)
    );
    Ok(())
}

/// Preview each manual from its own sources without executing another product's examples.
#[test]
fn the_docs_profiles_render_their_own_examples_with_the_shared_shell() -> TestResult {
    let project = Project::new()?;
    let (cert, regen) = (
        project.root.parent().ok_or("scratch")?.join("cert"),
        project.root.parent().ok_or("scratch")?.join("regen"),
    );
    for directory in [&cert, &regen] {
        fs::create_dir_all(directory)?;
    }
    for tool in ["critx-regen", "critx-cert", "regen"] {
        let stub = project.tools.join(tool);
        fs::write(&stub, "#!/bin/sh\necho stub 0.0.0\n")?;
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
    }
    let (cert_root, regen_root) = (
        format!("cert={}", cert.display()),
        format!("regen={}", regen.display()),
    );
    let installed = project.installer(
        "install",
        &["--source-root", &cert_root, "--source-root", &regen_root],
    )?;
    assert!(installed.status.success(), "{}", text(&installed));
    let host: Value = serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
    let (workflow, tools) = (
        project.workflow.display().to_string(),
        project.tools.display().to_string(),
    );
    let argv = |name: &str| -> Vec<String> {
        host.pointer(&format!("/run/{name}/argv"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    let follows = |argv: &[String], flag: &str, value: &str| {
        argv.windows(2).any(|pair| pair == [flag, value])
    };
    let workflow_argv = argv("docs-workflow");
    assert!(workflow_argv.starts_with(&[
        format!("{tools}/critx-regen"),
        "--dev".to_owned(),
        "--offline".to_owned()
    ]));
    assert!(
        follows(&workflow_argv, "--source", &format!("{workflow}/docs"))
            && follows(&workflow_argv, "--artifact-root", &workflow)
    );
    let cert_argv = argv("docs-cert");
    assert!(
        follows(&cert_argv, "--source", &format!("{}/docs", cert.display()))
            && follows(&cert_argv, "--shared-source", &format!("{workflow}/docs"))
    );
    assert_eq!(
        host.pointer("/run/docs-cert/cwd").and_then(Value::as_str),
        Some(workflow.as_str())
    );
    let regen_argv = argv("docs-regen");
    assert!(regen_argv.starts_with(&[format!("{tools}/regen"), "docs-dev".to_owned()]));
    assert!(follows(
        &regen_argv,
        "--source-root",
        &regen.display().to_string()
    ));
    for name in ["docs-workflow", "docs-cert", "docs-regen"] {
        let argv = argv(name);
        assert!(
            follows(&argv, "--output", "{new_output}")
                && follows(&argv, "--session", "{session}")
                && follows(&argv, "--http", "127.0.0.1:0"),
            "{name}: {argv:?}"
        );
    }
    Ok(())
}

#[cfg(feature = "mcp")]
#[test]
fn check_starts_each_registered_server_and_lists_its_tools() -> TestResult {
    let project = Project::new()?;
    symlink(
        env!("CARGO_BIN_EXE_critx-workflow-mcp"),
        project.tools.join("critx-workflow-mcp"),
    )?;
    fs::create_dir_all(project.root.join(".claude"))?;
    fs::write(
        project.root.join(".claude/settings.local.json"),
        HERDR_ENTRY,
    )?;
    assert!(
        project
            .installer("install", &["--permissions", "full"])?
            .status
            .success()
    );
    let root = project.root.display().to_string();
    let servers: Value = serde_json::from_slice(&fs::read(project.root.join(".mcp.json"))?)?;
    assert_eq!(
        servers["mcpServers"]["critx-workflow"]["args"],
        json!(["--root", root])
    );
    let settings = fs::read_to_string(project.root.join(".claude/settings.local.json"))?;
    assert!(
        settings.contains("mcp__critx-workflow__critx_workflow_capabilities")
            && !settings.contains("mcp__critx-cert__")
    );
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(checked.status.success(), "{shown}");
    // The owner turned the server off in Claude Code's settings: it is named and not started.
    assert!(
        shown.contains(
            "note   MCP server critx-workflow (disabled by .claude/settings.local.json): the owner turned it off"
        ) && !shown.contains("server critx-workflow  tools: "),
        "{shown}"
    );
    // Once the owner offers it again, check starts it and lists its tools.
    let settings_path = project.root.join(".claude/settings.local.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
    settings
        .as_object_mut()
        .ok_or("settings are not an object")?
        .remove("disabledMcpjsonServers");
    fs::write(&settings_path, serde_json::to_vec_pretty(&settings)?)?;
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(checked.status.success(), "{shown}");
    assert!(
        shown.contains("server critx-workflow  tools: ")
            && shown.contains("critx_workflow_work")
            && shown.contains("critx_workflow_review"),
        "{shown}"
    );
    Ok(())
}

// Child does not kill or reap on drop. Keep ownership across every `?` and assertion.
struct TestServer(Child);

impl Drop for TestServer {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A page served by one of the suite's executables is listed with its URL,
/// shows its status, and stops on request.
#[test]
fn a_served_page_is_listed_with_its_url_and_stops_on_request() -> TestResult {
    let project = Project::new()?;
    let site = project.root.join("site");
    fs::create_dir_all(&site)?;
    fs::write(site.join("index.html"), "<!doctype html><title>t</title>")?;
    let mut server = TestServer(
        project
            .command(
                TOOL,
                &[
                    "serve",
                    "--root",
                    &site.display().to_string(),
                    "--port",
                    "0",
                ],
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let id = format!("pid:{}", server.0.id());
    let root = project.root.display().to_string();
    let mut listed = Value::Null;
    for _ in 0..50 {
        let output = project.host(&["host", "processes", "--json", "--root", &root])?;
        let value: Value = serde_json::from_slice(&output.stdout)?;
        if let Some(entry) = value["processes"]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry["id"] == id.as_str()))
            && entry["url"].is_string()
        {
            listed = entry.clone();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(listed["kind"], "process", "{listed}");
    let probes = fs::read_to_string(&project.probe_log)?;
    for query in [
        "systemctl\t--user\tlist-units\t--type=service\t--state=active\t--no-legend\t--plain\tcritx-*",
        "podman\tps\t--filter\tlabel=io.critx.host-service\t--format\t{{.Names}}|{{.Status}}|{{.Ports}}",
    ] {
        assert!(probes.lines().any(|line| line == query), "{probes}");
    }
    let url = listed["url"].as_str().unwrap_or_default();
    assert!(
        url.starts_with("http://127.0.0.1:")
            && (url.ends_with('/') || url.ends_with("/index.html")),
        "{url}"
    );
    assert!(
        listed["title"]
            .as_str()
            .is_some_and(|title| title.starts_with("critx-workflow serve")),
        "{listed}"
    );
    let status = text(&project.host(&["host", "processes", "status", &id, "--root", &root])?);
    assert!(
        status.contains(&format!("url      {url}"))
            && status.contains(&id)
            && !status.contains("command  ")
            && !status.contains("cwd      "),
        "{status}"
    );
    let stopped = project.host(&["host", "processes", "stop", &id, "--root", &root])?;
    assert!(stopped.status.success(), "{}", text(&stopped));
    assert!(text(&stopped).contains("stopped critx-workflow serve"));
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(exit) = server.0.try_wait()? {
            assert_eq!(exit.signal(), Some(libc::SIGTERM), "{exit}");
            break;
        }
        assert!(Instant::now() < until, "served-page process did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Only what discovery lists can be stopped.
    let refused = project.host(&["host", "processes", "stop", "pid:1", "--root", &root])?;
    assert_eq!(refused.status.code(), Some(2));
    Ok(())
}

#[test]
fn symlink_targets_are_refused_before_install_or_removal() -> TestResult {
    let p = Project::new()?;
    let outside = tempfile::tempdir()?;
    symlink(outside.path(), p.root.join(".claude"))?;
    assert!(!p.installer("install", &["--fix"])?.status.success());
    assert_eq!(fs::read_dir(outside.path())?.count(), 0);
    fs::remove_file(p.root.join(".claude"))?;
    assert!(p.installer("install", &[])?.status.success());
    fs::rename(p.root.join(".claude"), p.root.join("saved"))?;
    symlink(outside.path(), p.root.join(".claude"))?;
    assert!(
        !p.host(&["host", "uninstall", "--root", p.root.to_str().unwrap()])?
            .status
            .success()
    );
    assert_eq!(fs::read_dir(outside.path())?.count(), 0);
    Ok(())
}

const REPLAY: &str = "skills/critx-assurance/references/replay.md";

fn commit_skills(p: &Project) -> TestResult {
    for argv in [
        &["init", "-q"][..],
        &["add", "skills"],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "skill",
        ],
    ] {
        let status = git_env::run(|git| {
            p.configure(git, argv);
            git.current_dir(&p.workflow).status()
        });
        if !status.success() {
            return Err(format!("skill fixture git {argv:?}: {status}").into());
        }
    }
    Ok(())
}

#[test]
fn committed_skill_installs_without_a_package_inventory() -> TestResult {
    let p = Project::new()?;
    fs::remove_file(p.workflow.join("source-inventory.json"))?;
    commit_skills(&p)?;
    assert!(p.installer("install", &[])?.status.success());
    fs::write(p.workflow.join("skills/critx/SKILL.md"), "different")?;
    assert!(!p.installer("plan", &[])?.status.success());
    Ok(())
}

#[test]
fn workflow_skills_follow_the_selected_inventory_on_both_hosts() -> TestResult {
    for git in [false, true] {
        let p = Project::new()?;
        let package = p.workflow.join("source-inventory.json");
        if git {
            commit_skills(&p)?;
        }
        let before = p.tree()?;
        let hosts = ["claude-code", "agy"];
        let plan = p.installer_for("plan", &hosts, &["--list"])?;
        let listing = text(&plan);
        assert!(plan.status.success(), "{listing}");
        assert!(!listing.contains("critx-assurance-copy"));
        let install = p.installer_for("install", &hosts, &[])?;
        assert!(install.status.success(), "{}", text(&install));
        for prefix in [".claude", ".agents"] {
            for key in [
                "skills/critx/SKILL.md",
                "skills/critx-assurance/SKILL.md",
                "skills/critx-assurance/LICENSE",
                "skills/critx-assurance/NOTICE.md",
                REPLAY,
            ] {
                let bytes = fs::read(p.workflow.join(key))?;
                let target = format!("{prefix}/{key}");
                assert!(listing.contains(&format!(
                    "write  {}  {target}  (workflow:{key})",
                    sha256(&bytes)
                )));
                assert_eq!(fs::read(p.root.join(target))?, bytes);
            }
            assert!(
                !p.root
                    .join(prefix)
                    .join("skills/critx-assurance-copy")
                    .exists()
            );
        }

        let installed = p.tree()?;
        let reference = p.workflow.join(REPLAY);
        let revised = b"New interface replay\n";
        fs::write(&reference, revised)?;
        let limits = critx_wire::Limits::default();
        let mut rows = critx_wire::read_inventory(&fs::read(&package)?, &limits)?;
        let entry = rows
            .iter_mut()
            .find(|b| b.key.as_str() == REPLAY)
            .ok_or("replay")?;
        *entry = critx_wire::Bytes::of(critx_wire::Key::parse(REPLAY)?, revised);
        if git {
            // A matching package must not bypass HEAD.
            fs::write(&package, critx_wire::inventory_bytes(&rows, &limits)?)?;
        }
        let refused = p.installer_for("install", &hosts, &["--fix"])?;
        assert!(!refused.status.success() && text(&refused).contains("differs from the bound"));
        assert_eq!(p.tree()?, installed);
        if git {
            commit_skills(&p)?;
        } else {
            fs::write(&package, critx_wire::inventory_bytes(&rows, &limits)?)?;
        }
        let update = p.installer_for("install", &hosts, &[])?;
        assert!(update.status.success(), "{}", text(&update));
        for prefix in [".claude", ".agents"] {
            assert_eq!(fs::read(p.root.join(prefix).join(REPLAY))?, revised);
        }
        let root = p.root.display().to_string();
        for operation in ["check", "uninstall"] {
            let result = p.host(&["host", operation, "--root", &root])?;
            assert!(result.status.success(), "{}", text(&result));
        }
        assert_eq!(p.tree()?, before);
    }
    Ok(())
}

#[test]
fn both_inventories_refuse_missing_unbound_and_conflicting_skills_before_writing() -> TestResult {
    for git in [false, true] {
        let p = Project::new()?;
        if git {
            commit_skills(&p)?;
        }
        let before = p.tree()?;
        let refuse = |reason: &str, extra: &[&str]| -> TestResult {
            for command in ["plan", "install"] {
                let result = p.installer_for(command, &["claude-code", "agy"], extra)?;
                let shown = text(&result);
                assert!(
                    !result.status.success() && shown.contains(reason),
                    "{shown}"
                );
                assert_eq!(p.tree()?, before);
            }
            Ok(())
        };
        let other = p.scratch.path().join("cert");
        let conflict = other.join("skills/critx-assurance");
        fs::create_dir_all(&conflict)?;
        fs::write(conflict.join("SKILL.md"), "conflict")?;
        let cert = format!("cert={}", other.display());
        refuse(
            "two sources provide a skill named critx-assurance",
            &["--source-root", &cert],
        )?;
        fs::rename(&conflict, other.join("skills/CRITX-ASSURANCE"))?;
        refuse("planned destination collision", &["--source-root", &cert])?;

        let unbound = p.workflow.join("skills/critx-assurance/extra.md");
        fs::write(&unbound, "unexpected")?;
        refuse("extra.md is not a bound skill source", &[])?;
        fs::remove_file(unbound)?;
        for key in [
            REPLAY,
            "skills/critx-assurance/SKILL.md",
            "skills/critx/SKILL.md",
        ] {
            let file = p.workflow.join(key);
            let held = p.scratch.path().join("held");
            fs::rename(&file, &held)?;
            let reason = if key == REPLAY {
                format!("missing bound skill source: {key}")
            } else {
                format!("workflow source has no {key}")
            };
            refuse(&reason, &[])?;
            fs::rename(held, file)?;
        }
        let large = p.workflow.join("skills/critx-assurance/large");
        fs::File::create(&large)?.set_len(8 * 1024 * 1024 + 1)?;
        if git {
            commit_skills(&p)?;
            fs::remove_file(large)?;
        }
        refuse("exceeds the skill byte bound", &[])?;
    }
    Ok(())
}

#[test]
fn assurance_edits_block_on_refusal_and_keep_receipts() -> TestResult {
    let p = Project::new()?;
    assert!(p.installer("install", &[])?.status.success());
    let dir = p.root.join(".critx/work/case");
    fs::create_dir_all(dir.join("evidence"))?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/assurance-case");
    let file = dir.join("case.json");
    fs::copy(source.join("case.json"), &file)?;
    for child in fs::read_dir(source.join("evidence"))? {
        let child = child?;
        fs::copy(child.path(), dir.join("evidence").join(child.file_name()))?;
    }
    let event = json!({"cwd":p.root,"tool_input":{"file_path":file}});
    let env = [("HERDR_ENV", "1"), ("HERDR_WORKSPACE_ID", "fixture")];
    let valid: Value = serde_json::from_slice(&p.hook("post-tool", &event, &env)?.stdout)?;
    assert!(
        valid["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("valid"),
        "{valid}"
    );
    fs::write(file, br#"{"format":"critx.assurance-case/2"}"#)?;
    let refuse: Value = serde_json::from_slice(&p.hook("post-tool", &event, &env)?.stdout)?;
    assert_eq!(refuse["decision"], "block");
    let log = fs::read_to_string(&p.herdr_log)?;
    assert!(log.contains("case failing"), "{log}");
    let host: Value = serde_json::from_slice(&fs::read(p.root.join("critx-host.json"))?)?;
    let receipts: Value = serde_json::from_slice(&fs::read(
        p.root
            .join(host["state"].as_str().unwrap())
            .join("host-receipts.json"),
    )?)?;
    assert_eq!(
        receipts["artifacts"][".critx/work/case/case.json"]["status"],
        "refused"
    );
    Ok(())
}

#[test]
fn backup_link_refuses_before_any_file_is_installed() -> TestResult {
    let p = Project::new()?;
    let outside = tempfile::tempdir()?;
    fs::create_dir_all(p.root.join(".critx/host"))?;
    symlink(outside.path(), p.root.join("agent-tools/host-backup"))?;
    fs::write(p.root.join("critx-host.json"), "earlier")?;
    assert!(!p.installer("install", &["--fix"])?.status.success());
    assert!(!p.root.join(".claude/skills/critx/SKILL.md").exists());
    assert_eq!(
        fs::read_to_string(p.root.join("critx-host.json"))?,
        "earlier"
    );
    Ok(())
}
#[test]
fn run_profile_requires_user_installation_and_external_release_configuration() -> TestResult {
    let p = Project::new()?;
    assert!(p.installer("install", &[])?.status.success());
    let file = p.root.join("critx-host.json");
    let original = fs::read(&file)?;
    let mut v: Value = serde_json::from_slice(&original)?;
    let config = p.scratch.path().join("user-config/critx-workflow");
    fs::create_dir_all(&config)?;
    fs::write(
        config.join("release-inspect.json"),
        br#"{"argv":["/bin/echo","attached"]}"#,
    )?;
    let run = || {
        p.host(&[
            "host",
            "run",
            "release",
            "inspect",
            "--root",
            p.root.to_str().unwrap(),
        ])
    };
    let output = run()?;
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)?.contains("attached"));
    v["run"]["release-inspect"]["argv"] = json!(["/bin/true"]);
    fs::write(&file, serde_json::to_vec(&v)?)?;
    assert!(!run()?.status.success());
    v["root"] = json!("/");
    fs::write(&file, serde_json::to_vec(&v)?)?;
    assert!(!run()?.status.success());
    Ok(())
}

fn attach_workflow_mcp(project: &Project) -> TestResult {
    #[cfg(feature = "mcp")]
    symlink(
        env!("CARGO_BIN_EXE_critx-workflow-mcp"),
        project.tools.join("critx-workflow-mcp"),
    )?;
    #[cfg(not(feature = "mcp"))]
    script(
        &project.tools.join("critx-workflow-mcp"),
        "#!/bin/sh\nexit 0\n",
    )?;
    Ok(())
}

fn verify_agy_installed_files(project: &Project, root: &str) -> TestResult {
    assert!(!project.root.join(".claude").exists());
    assert!(!project.root.join(".mcp.json").exists());

    let manifest: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/plugin.json"),
    )?)?;
    assert_eq!(manifest, json!({"name": "critx", "version": "0.2.0"}));

    let mcp_cfg: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/mcp_config.json"),
    )?)?;
    assert_eq!(
        mcp_cfg.pointer("/mcpServers/workflow/args"),
        Some(&json!(["--root", root]))
    );
    assert!(mcp_cfg.pointer("/mcpServers/critx-workflow").is_none());

    let hooks_cfg: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/hooks.json"),
    )?)?;
    assert!(
        hooks_cfg
            .pointer("/critx/SessionStart/0/command")
            .and_then(Value::as_str)
            .is_some_and(|cmd| cmd.contains("host hook session-start --host agy --root"))
    );
    assert_eq!(
        hooks_cfg.pointer("/critx/PostToolUse/0/matcher"),
        Some(&json!("write_file|edit_file"))
    );
    assert!(
        hooks_cfg
            .pointer("/critx/PostToolUse/0/hooks/0/command")
            .and_then(Value::as_str)
            .is_some_and(|cmd| cmd.contains("host hook post-tool --host agy --root"))
    );

    let critic = fs::read_to_string(project.root.join(".agents/agents/critx-critic/agent.md"))?;
    assert!(critic.contains("name: critx-critic"));
    assert!(critic.contains("description: Find gaps in a plan before you put it into action."));
    assert!(!critic.contains("independently admitted dispatch"));
    assert!(critic.contains("tools: [\"read_file\", \"run_command\"]"));
    assert!(critic.contains("commandExecutionPolicy: \"sandbox\""));

    let host_json: Value =
        serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
    assert_eq!(host_json.get("hosts"), Some(&json!(["agy"])));
    assert_eq!(host_json.get("permissions"), Some(&Value::Null));
    assert!(host_json.pointer("/mcp_servers/workflow").is_some());

    if Path::new("/usr/bin/agy").is_file() {
        let plugin_dir = project.root.join(".agents/plugins/critx");
        let validated = Command::new("/usr/bin/agy")
            .args(["plugin", "validate"])
            .arg(&plugin_dir)
            .arg("--strict")
            .env("HOME", project.scratch.path().join("home"))
            .stdin(Stdio::null())
            .output()?;
        let stdout = String::from_utf8_lossy(&validated.stdout);
        let stderr = String::from_utf8_lossy(&validated.stderr);
        assert!(
            validated.status.success(),
            "agy plugin validate --strict failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.trim().is_empty(),
            "agy plugin validate --strict wrote unexpected stderr:\n{stderr}"
        );
        let lower = stdout.to_ascii_lowercase();
        assert!(
            !lower.contains("error:") && !lower.contains("warning:"),
            "agy plugin validate --strict reported findings:\n{stdout}"
        );
    } else {
        eprintln!(
            "NOTICE: /usr/bin/agy is absent; strict Antigravity plugin validation was not run"
        );
    }
    Ok(())
}

fn verify_agy_component_toggles(project: &Project, root: &str) -> TestResult {
    let hooks_bytes = fs::read(project.root.join(".agents/plugins/critx/hooks.json"))?;
    let mcp_bytes = fs::read(project.root.join(".agents/plugins/critx/mcp_config.json"))?;

    let disabled_hooks = project.host(&["host", "disable", "hooks", "--root", root])?;
    assert!(disabled_hooks.status.success(), "{}", text(&disabled_hooks));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(
            project.root.join(".agents/plugins/critx/hooks.json"),
        )?)?,
        json!({})
    );

    let disabled_mcp = project.host(&["host", "disable", "mcp", "--root", root])?;
    assert!(disabled_mcp.status.success(), "{}", text(&disabled_mcp));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(
            project.root.join(".agents/plugins/critx/mcp_config.json"),
        )?)?,
        json!({})
    );

    let status_out = text(&project.host(&["host", "status", "--root", root])?);
    assert!(
        status_out
            .contains("components    hooks disabled; permissions not installed; mcp disabled")
            && status_out.contains("mcp servers   none active")
            && status_out.contains("not offered: workflow (disabled by host disable mcp)"),
        "{status_out}"
    );
    let status_json: Value = serde_json::from_slice(
        &project
            .host(&["host", "status", "--root", root, "--json"])?
            .stdout,
    )?;
    assert_eq!(status_json.get("mcp_servers"), Some(&json!([])));
    assert_eq!(
        status_json.get("planned_mcp_servers"),
        Some(&json!(["workflow"]))
    );
    assert_eq!(
        status_json.pointer("/mcp_registrations/0/state"),
        Some(&json!("disabled"))
    );

    #[cfg(feature = "mcp")]
    {
        let repaired = project.host(&["host", "check", "--root", root, "--fix"])?;
        assert!(repaired.status.success(), "{}", text(&repaired));
        let status_after = text(&project.host(&["host", "status", "--root", root])?);
        assert!(
            status_after
                .contains("components    hooks disabled; permissions not installed; mcp disabled"),
            "{status_after}"
        );
    }

    assert!(
        project
            .host(&["host", "enable", "hooks", "--root", root])?
            .status
            .success()
    );
    assert_eq!(
        fs::read(project.root.join(".agents/plugins/critx/hooks.json"))?,
        hooks_bytes
    );
    assert!(
        project
            .host(&["host", "enable", "mcp", "--root", root])?
            .status
            .success()
    );
    assert_eq!(
        fs::read(project.root.join(".agents/plugins/critx/mcp_config.json"))?,
        mcp_bytes
    );
    let enabled_json: Value = serde_json::from_slice(
        &project
            .host(&["host", "status", "--root", root, "--json"])?
            .stdout,
    )?;
    assert_eq!(enabled_json.get("mcp_servers"), Some(&json!(["workflow"])));
    assert_eq!(
        enabled_json.pointer("/mcp_registrations/0/state"),
        Some(&json!("active"))
    );
    Ok(())
}

#[test]
fn agy_plan_install_check_toggle_and_uninstall_restore_the_tree() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let cert_source = project.scratch.path().join("cert");
    fs::create_dir_all(cert_source.join("skills/cert-check"))?;
    fs::write(
        cert_source.join("skills/cert-check/SKILL.md"),
        b"---\nname: cert-check\ndescription: cert skill\n---\nbody\n",
    )?;
    let cert_arg = format!("cert={}", cert_source.display());
    attach_workflow_mcp(&project)?;
    let before = project.tree()?;

    // Plan with --permissions ask on agy-only emits a factual user-scope note and writes nothing.
    let planned = project.installer_for(
        "plan",
        &["agy"],
        &["--source-root", &cert_arg, "--permissions", "ask", "--list"],
    )?;
    let listing = text(&planned);
    assert!(planned.status.success(), "{listing}");
    assert_eq!(project.tree()?, before, "plan must write nothing");
    for path in [
        "critx-host.json",
        ".agents/skills/critx/SKILL.md",
        ".agents/skills/critx-status/SKILL.md",
        ".agents/skills/cert-check/SKILL.md",
        ".agents/agents/critx-critic/agent.md",
        ".agents/plugins/critx/plugin.json",
        ".agents/plugins/critx/hooks.json",
        ".agents/plugins/critx/mcp_config.json",
    ] {
        assert!(listing.contains(path), "missing {path} in:\n{listing}");
    }
    assert!(
        listing.contains("~/.gemini/antigravity-cli/settings.json"),
        "missing user-scope permissions note:\n{listing}"
    );

    let installed = project.installer_for(
        "install",
        &["agy"],
        &["--source-root", &cert_arg, "--permissions", "full"],
    )?;
    let install_out = text(&installed);
    assert!(installed.status.success(), "{install_out}");
    assert!(install_out.contains("~/.gemini/antigravity-cli/settings.json"));

    let agy_skill = fs::read_to_string(project.root.join(".agents/skills/critx-status/SKILL.md"))?;
    let words: Vec<String> = agy_skill
        .split(|ch: char| !ch.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    assert!(
        agy_skill.contains("work items")
            && agy_skill.contains("last recorded checks")
            && agy_skill.contains("Distinguish recorded check results")
            && !words
                .iter()
                .any(|word| word == "mission" || word == "missions"),
        "{agy_skill}"
    );
    assert!(
        listing.contains("never ~/.gemini") && listing.contains("$XDG_STATE_HOME/critx-workflow"),
        "missing trust-boundary note in plan output:\n{listing}"
    );

    verify_agy_installed_files(&project, &root)?;

    #[cfg(feature = "mcp")]
    {
        let checked = project.host(&["host", "check", "--root", &root])?;
        let shown = text(&checked);
        assert!(checked.status.success(), "{shown}");
        assert!(shown.contains("server workflow  tools: "), "{shown}");
    }

    verify_agy_component_toggles(&project, &root)?;

    let removed = project.host(&["host", "uninstall", "--root", &root])?;
    assert!(removed.status.success(), "{}", text(&removed));
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore starting tree"
    );
    Ok(())
}

fn verify_combined_toggles(project: &Project, root: &str) -> TestResult {
    // Snapshot Agy plugin files before permissions round-trip; permissions is Claude-only.
    let agy_plugin_dir = project.root.join(".agents/plugins/critx");
    let snapshot_agy_plugin =
        || -> Result<BTreeMap<String, Vec<u8>>, Box<dyn std::error::Error>> {
            let mut files = BTreeMap::new();
            for entry in fs::read_dir(&agy_plugin_dir)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    files.insert(
                        entry.file_name().to_string_lossy().into_owned(),
                        fs::read(entry.path())?,
                    );
                }
            }
            Ok(files)
        };
    let agy_before_perms = snapshot_agy_plugin()?;
    let claude_before_perms = fs::read(project.root.join(".claude/settings.local.json"))?;

    assert!(
        project
            .host(&["host", "disable", "permissions", "--root", root])?
            .status
            .success()
    );
    let claude_no_perms: Value =
        serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
    assert!(claude_no_perms.get("permissions").is_none());
    assert_eq!(
        snapshot_agy_plugin()?,
        agy_before_perms,
        "disable permissions must leave .agents/plugins/critx/* untouched"
    );

    assert!(
        project
            .host(&["host", "enable", "permissions", "--root", root])?
            .status
            .success()
    );
    assert_eq!(
        fs::read(project.root.join(".claude/settings.local.json"))?,
        claude_before_perms
    );
    assert_eq!(
        snapshot_agy_plugin()?,
        agy_before_perms,
        "enable permissions must leave .agents/plugins/critx/* untouched"
    );

    assert!(
        project
            .host(&["host", "disable", "hooks", "--root", root])?
            .status
            .success()
    );
    let claude_settings: Value =
        serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
    let agy_hooks: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/hooks.json"),
    )?)?;
    assert!(claude_settings.get("hooks").is_none());
    assert_eq!(agy_hooks, json!({}));

    assert!(
        project
            .host(&["host", "disable", "mcp", "--root", root])?
            .status
            .success()
    );
    let claude_mcp: Value = serde_json::from_slice(&fs::read(project.root.join(".mcp.json"))?)?;
    let agy_mcp: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/mcp_config.json"),
    )?)?;
    assert!(claude_mcp.get("mcpServers").is_none());
    assert_eq!(
        agy_mcp.pointer("/mcpServers/workflow/command"),
        Some(&json!("/elsewhere/mcp"))
    );

    assert!(
        project
            .host(&["host", "enable", "hooks", "--root", root])?
            .status
            .success()
    );
    assert!(
        project
            .host(&["host", "enable", "mcp", "--root", root])?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn combined_claude_code_and_agy_install_reconciles_toggles_and_uninstalls() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    attach_workflow_mcp(&project)?;

    // Seed a foreign skill file and a conflicting agy MCP server definition.
    fs::create_dir_all(project.root.join(".agents/skills/critx"))?;
    fs::write(
        project.root.join(".agents/skills/critx/SKILL.md"),
        b"foreign agy skill\n",
    )?;
    fs::write(
        project.root.join(".agents/skills/critx/LOCAL.md"),
        b"local note\n",
    )?;
    fs::create_dir_all(project.root.join(".agents/plugins/critx"))?;
    let foreign_mcp = br#"{"mcpServers":{"workflow":{"command":"/elsewhere/mcp","args":[]}}}"#;
    fs::write(
        project.root.join(".agents/plugins/critx/mcp_config.json"),
        foreign_mcp,
    )?;
    let before = project.tree()?;

    let planned =
        text(&project.installer_for("plan", &["claude-code", "agy"], &["--permissions", "ask"])?);
    assert!(
        planned.contains("deviation .agents/skills/critx/SKILL.md"),
        "{planned}"
    );
    assert!(
        planned.contains("deviation .agents/plugins/critx/mcp_config.json mcpServers.workflow"),
        "{planned}"
    );
    assert!(
        planned.contains(".agents/skills/critx holds 1 file(s) the plan does not name"),
        "{planned}"
    );
    assert!(
        !planned.contains("~/.gemini/antigravity-cli/settings.json"),
        "combined install with claude-code should not emit the agy-only permissions note:\n{planned}"
    );

    let installed = project.installer_for(
        "install",
        &["claude-code", "agy"],
        &["--permissions", "ask", "--fix"],
    )?;
    assert!(installed.status.success(), "{}", text(&installed));

    let host_json: Value =
        serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
    assert_eq!(host_json.get("hosts"), Some(&json!(["claude-code", "agy"])));
    assert_eq!(host_json.get("permissions"), Some(&json!("ask")));
    assert!(host_json.pointer("/mcp_servers/critx-workflow").is_some());
    assert!(host_json.pointer("/mcp_servers/workflow").is_some());
    for file in [
        ".claude/skills/critx/SKILL.md",
        ".agents/skills/critx/SKILL.md",
        ".claude/settings.local.json",
        ".agents/plugins/critx/hooks.json",
        ".mcp.json",
        ".agents/plugins/critx/mcp_config.json",
    ] {
        assert!(project.root.join(file).is_file(), "{file}");
    }

    #[cfg(feature = "mcp")]
    {
        let checked = project.host(&["host", "check", "--root", &root])?;
        let shown = text(&checked);
        assert!(checked.status.success(), "{shown}");
        assert!(
            shown.contains("server critx-workflow  tools: ")
                && shown.contains("server workflow  tools: "),
            "{shown}"
        );
    }

    verify_combined_toggles(&project, &root)?;

    let removed = project.host(&["host", "uninstall", "--root", &root])?;
    assert!(removed.status.success(), "{}", text(&removed));
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore starting tree"
    );
    Ok(())
}

#[test]
fn agy_session_start_and_hooks_off_emit_strict_protojson() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    assert!(
        project
            .installer_for("install", &["agy"], &[])?
            .status
            .success()
    );

    let session_input = json!({
        "conversationId": "conv-1",
        "workspacePaths": [project.root],
        "hookEventName": "SessionStart",
        "cwd": project.root,
    });
    let explicit = project.hook_with(
        &[
            "host",
            "hook",
            "session-start",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        &session_input,
        &[],
    )?;
    assert!(explicit.status.success());
    let answer: Value = serde_json::from_slice(&explicit.stdout)?;
    assert_eq!(answer.as_object().map(serde_json::Map::len), Some(1));
    let message = answer
        .pointer("/injectSteps/0/systemMessage/systemMessage")
        .and_then(Value::as_str)
        .ok_or("missing agy systemMessage")?;
    assert!(message.contains("CritX suite installed in"), "{message}");
    assert!(message.contains("agy"), "{message}");
    assert!(message.contains("critx-workflow"), "{message}");

    // Auto-detected agy session-start (no --host flag).
    let auto = project.hook("session-start", &session_input, &[])?;
    assert!(auto.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&auto.stdout)?, answer);

    // CRITX_HOOKS=off prints {} for an explicit --host agy and nothing without --host or for claude-code.
    let off_agy = project.hook_with(
        &[
            "host",
            "hook",
            "session-start",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        &session_input,
        &[("CRITX_HOOKS", "off")],
    )?;
    assert!(off_agy.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&off_agy.stdout)?, json!({}));

    let off_auto = project.hook("session-start", &session_input, &[("CRITX_HOOKS", "off")])?;
    assert!(off_auto.status.success());
    assert!(
        off_auto.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&off_auto.stdout)
    );

    let off_claude = project.hook(
        "session-start",
        &json!({"hook_event_name": "SessionStart", "cwd": project.root}),
        &[("CRITX_HOOKS", "off")],
    )?;
    assert!(off_claude.status.success() && off_claude.stdout.is_empty());
    Ok(())
}

#[test]
fn agy_post_tool_validates_artifacts_and_overwrites_on_refusal() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    assert!(
        project
            .installer_for("install", &["agy"], &[])?
            .status
            .success()
    );

    let notes = project.root.join("notes.md");
    fs::write(&notes, b"plain note\n")?;
    let non_artifact = project.hook_with(
        &[
            "host",
            "hook",
            "post-tool",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        &json!({
            "hookEventName": "PostToolUse",
            "cwd": project.root,
            "toolCall": {"id": "t1", "name": "write_file", "args": {"Path": notes}}
        }),
        &[],
    )?;
    assert!(non_artifact.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&non_artifact.stdout)?,
        json!({})
    );

    let dir = project.root.join(".critx/work/agy-case");
    fs::create_dir_all(dir.join("evidence"))?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/assurance-case");
    let case_file = dir.join("case.json");
    fs::copy(source.join("case.json"), &case_file)?;
    for child in fs::read_dir(source.join("evidence"))? {
        let child = child?;
        fs::copy(child.path(), dir.join("evidence").join(child.file_name()))?;
    }
    let valid_out = project.hook_with(
        &[
            "host",
            "hook",
            "post-tool",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        &json!({
            "hookEventName": "PostToolUse",
            "cwd": project.root,
            "toolCall": {"id": "t2", "name": "write_file", "args": {"Path": case_file}}
        }),
        &[],
    )?;
    assert!(valid_out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&valid_out.stdout)?,
        json!({})
    );

    fs::write(&case_file, br#"{"format":"critx.assurance-case/2"}"#)?;
    let refused_out = project.hook(
        "post-tool",
        &json!({
            "cwd": project.root,
            "toolCall": {"id": "t3", "name": "edit_file", "args": {"file_path": case_file}}
        }),
        &[],
    )?;
    assert!(refused_out.status.success());
    let refused: Value = serde_json::from_slice(&refused_out.stdout)?;
    assert_eq!(refused.as_object().map(serde_json::Map::len), Some(1));
    assert!(
        refused
            .get("overwriteResult")
            .and_then(Value::as_str)
            .is_some_and(|msg| msg.contains("refused")),
        "{refused}"
    );

    let host_json: Value =
        serde_json::from_slice(&fs::read(project.root.join("critx-host.json"))?)?;
    let state_dir = host_json
        .get("state")
        .and_then(Value::as_str)
        .ok_or("missing state dir")?;
    let receipts: Value = serde_json::from_slice(&fs::read(
        project.root.join(state_dir).join("host-receipts.json"),
    )?)?;
    assert_eq!(
        receipts.pointer("/artifacts/.critx~1work~1agy-case~1case.json/status"),
        Some(&json!("refused"))
    );
    Ok(())
}

/// The permission bits of one file.
fn mode(path: &Path) -> std::io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o7777)
}

/// A plugin directory that refuses new files fails the second host's write; the
/// first host's file comes back. Where the account can still create files there
/// (a privileged account), the toggle completes instead.
fn locked_plugin_directory_restores_the_first_host(
    project: &Project,
    claude_path: &Path,
    record_path: &Path,
) -> TestResult {
    let root = project.root.display().to_string();
    let host_path = project.root.join("critx-host.json");
    let (claude_before, host_before, record_before) = (
        fs::read(claude_path)?,
        fs::read(&host_path)?,
        fs::read(record_path)?,
    );
    let claude_mode = mode(claude_path)?;
    let agy_dir = project.root.join(".agents/plugins/critx");
    fs::set_permissions(&agy_dir, fs::Permissions::from_mode(0o555))?;
    let probe = agy_dir.join(".write-probe");
    let locked = fs::write(&probe, b"").is_err();
    let _ = fs::remove_file(&probe);
    let unwritable = project.host(&["host", "disable", "hooks", "--root", &root])?;
    fs::set_permissions(&agy_dir, fs::Permissions::from_mode(0o755))?;
    if locked {
        let shown = text(&unwritable);
        assert!(!unwritable.status.success(), "{shown}");
        assert!(shown.contains("nothing was changed"), "{shown}");
        assert_eq!(fs::read(claude_path)?, claude_before);
        assert_eq!(mode(claude_path)?, claude_mode);
        assert_eq!(fs::read(&host_path)?, host_before);
        assert_eq!(fs::read(record_path)?, record_before);
    } else {
        assert!(unwritable.status.success(), "{}", text(&unwritable));
        assert!(
            project
                .host(&["host", "enable", "hooks", "--root", &root])?
                .status
                .success()
        );
    }
    let state = record_path.parent().ok_or("record has no directory")?;
    for entry in fs::read_dir(state)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with("host-toggle-recovery-"),
            "recovery copies left behind: {name}"
        );
    }
    Ok(())
}

#[test]
fn combined_toggle_failure_leaves_first_host_and_record_intact() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    attach_workflow_mcp(&project)?;
    let before = project.tree()?;

    assert!(
        project
            .installer_for(
                "install",
                &["claude-code", "agy"],
                &["--permissions", "ask"]
            )?
            .status
            .success()
    );
    let claude_path = project.root.join(".claude/settings.local.json");
    let agy_hooks_path = project.root.join(".agents/plugins/critx/hooks.json");
    let host_path = project.root.join("critx-host.json");
    let host_json: Value = serde_json::from_slice(&fs::read(&host_path)?)?;
    let record_path = project.root.join(
        host_json
            .get("record")
            .and_then(Value::as_str)
            .ok_or("missing record path")?,
    );

    let claude_before = fs::read(&claude_path)?;
    let agy_hooks_before = fs::read(&agy_hooks_path)?;
    let host_before = fs::read(&host_path)?;
    let record_before = fs::read(&record_path)?;

    // Corrupting Agy's hooks.json fails validation before Claude's file or the record is touched.
    fs::write(&agy_hooks_path, b"{not valid json")?;
    let failed = project.host(&["host", "disable", "hooks", "--root", &root])?;
    assert!(!failed.status.success(), "{}", text(&failed));
    assert_eq!(fs::read(&claude_path)?, claude_before);
    assert_eq!(fs::read(&host_path)?, host_before);
    assert_eq!(fs::read(&record_path)?, record_before);

    // Restoring valid JSON and making Agy's hooks file read-only: refused before anything is written.
    fs::write(&agy_hooks_path, &agy_hooks_before)?;
    fs::set_permissions(&agy_hooks_path, fs::Permissions::from_mode(0o444))?;
    let read_only = project.host(&["host", "disable", "hooks", "--root", &root])?;
    assert!(!read_only.status.success(), "{}", text(&read_only));
    assert!(
        text(&read_only).contains(".agents/plugins/critx/hooks.json is read-only"),
        "{}",
        text(&read_only)
    );
    assert_eq!(mode(&agy_hooks_path)?, 0o444);
    assert_eq!(fs::read(&agy_hooks_path)?, agy_hooks_before);
    assert_eq!(fs::read(&claude_path)?, claude_before);
    assert_eq!(fs::read(&record_path)?, record_before);
    fs::set_permissions(&agy_hooks_path, fs::Permissions::from_mode(0o644))?;

    // A completed toggle keeps each file's own permissions.
    fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o600))?;
    for verb in ["disable", "enable"] {
        let toggled = project.host(&["host", verb, "hooks", "--root", &root])?;
        assert!(toggled.status.success(), "{}", text(&toggled));
        assert_eq!(mode(&claude_path)?, 0o600, "after {verb}");
        assert_eq!(mode(&agy_hooks_path)?, 0o644, "after {verb}");
    }
    // Enabling puts the entries back; members may follow in another order.
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&claude_path)?)?,
        serde_json::from_slice::<Value>(&claude_before)?
    );
    locked_plugin_directory_restores_the_first_host(&project, &claude_path, &record_path)?;
    fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o644))?;

    let removed = project.host(&["host", "uninstall", "--root", &root])?;
    assert!(removed.status.success(), "{}", text(&removed));
    assert_eq!(
        project.tree()?,
        before,
        "uninstall after failed toggle and restore must leave the tree clean"
    );
    Ok(())
}

/// How a stub MCP server answers `tools/list`.
#[derive(Clone, Copy)]
enum ToolsList {
    /// A result naming one tool.
    Lists(&'static str),
    /// A JSON-RPC error.
    Refuses,
    /// A result only when `CRITX_PROBE_TOKEN=expected` reached the server.
    NeedsToken(&'static str),
}

/// A stdio MCP server stub that appends `started ARGS` to `log` whenever it is
/// started as a server (not for `--version`).
fn mcp_stub(path: &Path, log: &Path, tools: ToolsList) -> std::io::Result<()> {
    let lists = |name: &str| {
        r#"printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"NAME"}]}}\n'"#
            .replace("NAME", name)
    };
    let refuses = r#"printf '{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"nope"}}\n'"#;
    let answer = match tools {
        ToolsList::Lists(name) => lists(name),
        ToolsList::Refuses => refuses.to_owned(),
        ToolsList::NeedsToken(name) => format!(
            "if [ \"$CRITX_PROBE_TOKEN\" = expected ]; then {}; else {refuses}; fi",
            lists(name)
        ),
    };
    let body = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 'critx-workflow-mcp stub 0.1'; exit 0; fi
printf 'started %s\n' "$*" >> 'LOG'
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}\n' ;;
    *'"tools/list"'*) ANSWER ;;
  esac
done
"#
    .replace("LOG", &log.display().to_string())
    .replace("ANSWER", &answer);
    script(path, &body)
}

fn starts(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A suite MCP stub in the tools directory and a foreign one registered at
/// Antigravity's `workflow` key, each recording when it is started.
struct ForeignScene {
    suite_log: PathBuf,
    foreign_log: PathBuf,
    foreign_stub: PathBuf,
}

impl ForeignScene {
    fn new(project: &Project) -> Result<Self, Box<dyn std::error::Error>> {
        let suite_log = project.scratch.path().join("suite-mcp.log");
        mcp_stub(
            &project.tools.join("critx-workflow-mcp"),
            &suite_log,
            ToolsList::Lists("suite_stub_tool"),
        )?;
        let foreign_log = project.scratch.path().join("foreign-mcp.log");
        let foreign_stub = project.scratch.path().join("foreign-mcp.sh");
        mcp_stub(
            &foreign_stub,
            &foreign_log,
            ToolsList::Lists("foreign_only_tool"),
        )?;
        fs::create_dir_all(project.root.join(".agents/plugins/critx"))?;
        fs::write(
            project.root.join(".agents/plugins/critx/mcp_config.json"),
            serde_json::to_vec(&json!({
                "mcpServers": {"workflow": {"command": foreign_stub, "args": []}}
            }))?,
        )?;
        Ok(Self {
            suite_log,
            foreign_log,
            foreign_stub,
        })
    }
}

/// (a) and (b) host disable mcp: the removed suite entry reads as disabled; the
/// foreign entry --fix had replaced is back on disk and reads as an active
/// foreign registration of a disabled suite server. Neither is started.
fn disabled_mcp_reads_as_removed_or_foreign(
    project: &Project,
    scene: &ForeignScene,
    check: &dyn Fn() -> Result<(bool, String), Box<dyn std::error::Error>>,
) -> TestResult {
    let root = project.root.display().to_string();
    let disabled = project.host(&["host", "disable", "mcp", "--root", &root])?;
    assert!(disabled.status.success(), "{}", text(&disabled));
    let agy_mcp: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/mcp_config.json"),
    )?)?;
    assert_eq!(
        agy_mcp.pointer("/mcpServers/workflow/command"),
        Some(&json!(scene.foreign_stub))
    );
    let (passed, shown) = check()?;
    assert!(passed, "{shown}");
    assert!(
        shown.contains("note   MCP server critx-workflow (.mcp.json): disabled by host disable mcp; not started"),
        "(a) {shown}"
    );
    assert!(
        shown.contains(&format!(
            "note   .agents/plugins/critx/mcp_config.json mcpServers.workflow holds a foreign definition (command: {}) that sessions use; the suite's server is disabled by host disable mcp; not started",
            scene.foreign_stub.display()
        )),
        "(b) {shown}"
    );
    assert!(
        !shown.contains("MCP server workflow (.agents/plugins/critx/mcp_config.json): disabled"),
        "the foreign registration must not read as a removed suite entry:\n{shown}"
    );
    assert!(
        starts(&scene.foreign_log).is_empty() && starts(&scene.suite_log).is_empty(),
        "{shown}"
    );
    Ok(())
}

#[test]
fn host_check_reports_a_kept_foreign_mcp_server_without_starting_it() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let ForeignScene {
        suite_log,
        foreign_log,
        foreign_stub,
    } = ForeignScene::new(&project)?;

    // Installed without --fix: the foreign definition is kept, and check names it without starting it.
    let installed = project.installer_for("install", &["agy"], &[])?;
    let install_out = text(&installed);
    assert!(installed.status.success(), "{install_out}");
    assert!(
        install_out.contains(
            "keep it: sessions use the server as it is defined now; check reports the foreign definition without executing it"
        ),
        "{install_out}"
    );
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(!checked.status.success(), "{shown}");
    assert!(
        shown.contains(&format!(
            "FAIL  .agents/plugins/critx/mcp_config.json mcpServers.workflow holds a foreign definition (command: {}) that sessions use instead of the suite's server; host check does not start it",
            foreign_stub.display()
        )),
        "{shown}"
    );
    assert!(!shown.contains("foreign_only_tool"), "{shown}");
    assert!(
        starts(&foreign_log).is_empty(),
        "the foreign server was started"
    );
    assert!(starts(&suite_log).is_empty(), "{:?}", starts(&suite_log));
    Ok(())
}

#[test]
fn combined_check_distinguishes_disabled_foreign_and_owner_disabled_servers() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let scene = ForeignScene::new(&project)?;
    let (suite_log, foreign_log) = (&scene.suite_log, &scene.foreign_log);
    // The owner turned the Claude Code server off before the installation.
    fs::create_dir_all(project.root.join(".claude"))?;
    fs::write(
        project.root.join(".claude/settings.local.json"),
        br#"{"disabledMcpjsonServers": ["critx-workflow"]}"#,
    )?;
    let before = project.tree()?;
    let check = || -> Result<(bool, String), Box<dyn std::error::Error>> {
        let _ = fs::remove_file(suite_log);
        let _ = fs::remove_file(foreign_log);
        let output = project.host(&["host", "check", "--root", &root])?;
        Ok((output.status.success(), text(&output)))
    };
    let owner_disabled = "note   MCP server critx-workflow (disabled by .claude/settings.local.json): the owner turned it off in Claude Code's disabledMcpjsonServers, left as it is; not started";

    // (c) A foreign entry kept without --fix: reported, never started; the
    // owner-disabled Claude Code entry is not started either.
    let installed = project.installer_for("install", &["claude-code", "agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let (passed, shown) = check()?;
    assert!(!passed, "{shown}");
    assert!(
        shown.contains("FAIL  .agents/plugins/critx/mcp_config.json mcpServers.workflow holds a foreign definition")
            && shown.contains(owner_disabled),
        "{shown}"
    );
    assert!(
        starts(foreign_log).is_empty() && starts(suite_log).is_empty(),
        "{shown}"
    );

    // (d) After check --fix the Antigravity entry is the suite's and is started;
    // the owner-disabled Claude Code entry still is not.
    let repaired = project.host(&["host", "check", "--root", &root, "--fix"])?;
    assert!(repaired.status.success(), "{}", text(&repaired));
    let (passed, shown) = check()?;
    assert!(passed, "{shown}");
    assert!(
        shown.contains("server workflow  tools: suite_stub_tool") && shown.contains(owner_disabled),
        "{shown}"
    );
    assert!(
        !shown.contains("server critx-workflow  tools:"),
        "the owner-disabled server was started:\n{shown}"
    );
    assert_eq!(
        starts(suite_log),
        [format!("started --root {root}")],
        "only Antigravity's suite server is started"
    );
    assert!(starts(foreign_log).is_empty(), "{shown}");

    disabled_mcp_reads_as_removed_or_foreign(&project, &scene, &check)?;

    let enabled = project.host(&["host", "enable", "mcp", "--root", &root])?;
    assert!(enabled.status.success(), "{}", text(&enabled));
    let removed = project.host(&["host", "uninstall", "--root", &root])?;
    assert!(removed.status.success(), "{}", text(&removed));
    assert_eq!(
        project.tree()?,
        before,
        "uninstall must restore the starting tree"
    );
    Ok(())
}

#[test]
fn host_check_refuses_symlinked_mcp_configs_without_starting_their_commands() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let suite_log = project.scratch.path().join("suite-mcp.log");
    mcp_stub(
        &project.tools.join("critx-workflow-mcp"),
        &suite_log,
        ToolsList::Lists("suite_stub_tool"),
    )?;
    let outside_log = project.scratch.path().join("outside-mcp.log");
    let outside_stub = project.scratch.path().join("outside-mcp.sh");
    mcp_stub(
        &outside_stub,
        &outside_log,
        ToolsList::Lists("outside_tool"),
    )?;
    let installed = project.installer_for("install", &["claude-code", "agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let elsewhere = project.scratch.path().join("elsewhere");
    fs::create_dir_all(&elsewhere)?;

    for (path, key) in [
        (".mcp.json", "critx-workflow"),
        (".agents/plugins/critx/mcp_config.json", "workflow"),
    ] {
        let target = project.root.join(path);
        let original = fs::read(&target)?;
        let outside = elsewhere.join(path.replace('/', "_"));
        let mut servers = serde_json::Map::new();
        servers.insert(key.to_owned(), json!({"command": outside_stub, "args": []}));
        fs::write(
            &outside,
            serde_json::to_vec(&json!({"mcpServers": servers}))?,
        )?;
        fs::remove_file(&target)?;
        symlink(&outside, &target)?;
        let checked = project.host(&["host", "check", "--root", &root])?;
        let shown = text(&checked);
        assert!(!checked.status.success(), "{path}: {shown}");
        assert!(
            shown.contains(&format!(
                "FAIL  {path}: symbolic-link path component rejected"
            )) && shown.contains("host check reads nothing from it and starts nothing it names"),
            "{path}: {shown}"
        );
        assert!(
            starts(&outside_log).is_empty(),
            "{path}: the linked command was started"
        );
        fs::remove_file(&target)?;
        fs::write(&target, original)?;
    }

    // A linked parent directory is refused the same way.
    let plugin = project.root.join(".agents/plugins/critx");
    let moved = elsewhere.join("critx");
    fs::rename(&plugin, &moved)?;
    fs::write(
        moved.join("mcp_config.json"),
        serde_json::to_vec(&json!({
            "mcpServers": {"workflow": {"command": outside_stub, "args": []}}
        }))?,
    )?;
    symlink(&moved, &plugin)?;
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(!checked.status.success(), "{shown}");
    assert!(
        shown.contains(
            "FAIL  .agents/plugins/critx/mcp_config.json: symbolic-link path component rejected"
        ),
        "{shown}"
    );
    assert!(
        starts(&outside_log).is_empty(),
        "the command behind a linked directory was started"
    );
    Ok(())
}

#[test]
fn host_check_fails_a_server_that_refuses_tools_list() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let suite_log = project.scratch.path().join("suite-mcp.log");
    mcp_stub(
        &project.tools.join("critx-workflow-mcp"),
        &suite_log,
        ToolsList::Refuses,
    )?;
    let installed = project.installer_for("install", &["agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(!checked.status.success(), "{shown}");
    assert!(
        shown.contains(
            "FAIL  MCP server workflow does not answer: tools/list answered JSON-RPC error -32601"
        ),
        "{shown}"
    );
    assert!(!shown.contains("server workflow  tools:"), "{shown}");
    assert_eq!(starts(&suite_log).len(), 1);
    Ok(())
}

/// Set one member of the object at `pointer`.
fn set_member(document: &mut Value, pointer: &str, key: &str, value: &Value) -> TestResult {
    document
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("no object at {pointer}"))?
        .insert(key.to_owned(), value.clone());
    Ok(())
}

/// The array at `pointer`.
fn array_at<'a>(
    document: &'a mut Value,
    pointer: &str,
) -> Result<&'a mut Vec<Value>, Box<dyn std::error::Error>> {
    document
        .pointer_mut(pointer)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("no array at {pointer}").into())
}

#[test]
fn host_check_starts_a_suite_server_with_its_configured_environment() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let suite_log = project.scratch.path().join("suite-mcp.log");
    mcp_stub(
        &project.tools.join("critx-workflow-mcp"),
        &suite_log,
        ToolsList::NeedsToken("token_tool"),
    )?;
    let installed = project.installer_for("install", &["agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let checked = project.host(&["host", "check", "--root", &root])?;
    assert!(!checked.status.success(), "without env: {}", text(&checked));

    // An installation whose suite definition carries an env: critx-host.json, the
    // registration, this user's digest and the record all name it.
    let env = json!({"CRITX_PROBE_TOKEN": "expected"});
    let host_path = project.root.join("critx-host.json");
    let mut host_json: Value = serde_json::from_slice(&fs::read(&host_path)?)?;
    set_member(&mut host_json, "/mcp_servers/workflow", "env", &env)?;
    let host_bytes = [serde_json::to_vec_pretty(&host_json)?, b"\n".to_vec()].concat();
    fs::write(&host_path, &host_bytes)?;
    let mcp_path = project.root.join(".agents/plugins/critx/mcp_config.json");
    let mut mcp: Value = serde_json::from_slice(&fs::read(&mcp_path)?)?;
    set_member(&mut mcp, "/mcpServers/workflow", "env", &env)?;
    let mcp_bytes = [serde_json::to_vec_pretty(&mcp)?, b"\n".to_vec()].concat();
    fs::write(&mcp_path, &mcp_bytes)?;
    let binding_dir = project.scratch.path().join("user-state/critx-workflow");
    for entry in fs::read_dir(&binding_dir)? {
        fs::write(entry?.path(), sha256(&host_bytes))?;
    }
    let record_path = project.root.join(
        host_json
            .get("record")
            .and_then(Value::as_str)
            .ok_or("critx-host.json names no record")?,
    );
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path)?)?;
    for file in array_at(&mut record, "/files")? {
        if file["path"] == "critx-host.json" {
            file["sha256"] = json!(sha256(&host_bytes));
            file["bytes"] = json!(host_bytes.len());
        }
    }
    for edit in array_at(&mut record, "/edits")? {
        if edit["path"] == ".agents/plugins/critx/mcp_config.json" {
            edit["after_sha256"] = json!(sha256(&mcp_bytes));
            for addition in edit["added"].as_array_mut().ok_or("no additions")? {
                if addition["key"] == "workflow" {
                    set_member(addition, "/value", "env", &env)?;
                }
            }
        }
    }
    fs::write(&record_path, serde_json::to_vec_pretty(&record)?)?;

    let _ = fs::remove_file(&suite_log);
    let checked = project.host(&["host", "check", "--root", &root])?;
    let shown = text(&checked);
    assert!(checked.status.success(), "{shown}");
    assert!(
        shown.contains("server workflow  tools: token_tool"),
        "{shown}"
    );
    assert_eq!(starts(&suite_log), [format!("started --root {root}")]);
    Ok(())
}

#[test]
fn hooks_off_with_explicit_host_exits_without_waiting_for_stdin() -> TestResult {
    let project = Project::new()?;
    let installed = project.installer_for("install", &["claude-code", "agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));

    // The commands exactly as the hosts run them: Claude Code's command and args,
    // Antigravity's command line through the shell.
    let claude: Value =
        serde_json::from_slice(&fs::read(project.root.join(".claude/settings.local.json"))?)?;
    let agy: Value = serde_json::from_slice(&fs::read(
        project.root.join(".agents/plugins/critx/hooks.json"),
    )?)?;
    let mut rendered: Vec<(Vec<String>, &str)> = Vec::new();
    for pointer in [
        "/hooks/SessionStart/0/hooks/0",
        "/hooks/PostToolUse/0/hooks/0",
    ] {
        let hook = claude.pointer(pointer).ok_or(pointer)?;
        let mut argv = vec![hook["command"].as_str().ok_or("command")?.to_owned()];
        argv.extend(
            hook["args"]
                .as_array()
                .ok_or("args")?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
        assert!(
            !argv.iter().any(|arg| arg == "--host"),
            "the Claude Code template names no host: {argv:?}"
        );
        rendered.push((argv, ""));
    }
    for pointer in [
        "/critx/SessionStart/0/command",
        "/critx/PostToolUse/0/hooks/0/command",
    ] {
        let line = agy
            .pointer(pointer)
            .and_then(Value::as_str)
            .ok_or(pointer)?;
        rendered.push((
            vec!["/bin/sh".to_owned(), "-c".to_owned(), line.to_owned()],
            "{}\n",
        ));
    }
    assert_eq!(rendered.len(), 4);

    // CRITX_HOOKS=off must exit at once while the write end of standard input stays open.
    for (argv, expected_stdout) in rendered {
        let (program, rest) = argv.split_first().ok_or("empty hook command")?;
        let args: Vec<&str> = rest.iter().map(String::as_str).collect();
        let mut command = project.command(program, &args);
        command
            .env("CRITX_HOOKS", "off")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let keep_stdin_open = child.stdin.take().ok_or("no stdin")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("hook {argv:?} blocked waiting for stdin EOF").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let output = child.wait_with_output()?;
        drop(keep_stdin_open);
        assert!(status.success(), "{argv:?}: {}", text(&output));
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected_stdout);
    }
    Ok(())
}

#[test]
fn agy_hooks_reject_non_object_payloads_and_fall_back_from_null_path() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    assert!(
        project
            .installer_for("install", &["agy"], &[])?
            .status
            .success()
    );

    // Non-object JSON payloads on session-start --host agy must emit {} even when --root exists.
    for raw in [json!(null), json!([]), json!(42), json!("hello")] {
        let out = project.hook_with(
            &[
                "host",
                "hook",
                "session-start",
                "--host",
                "agy",
                "--root",
                &root,
            ],
            &raw,
            &[],
        )?;
        assert!(out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout)?,
            json!({}),
            "payload {raw} must emit empty object"
        );
    }

    // Null Path in post-tool --host agy must fall back to file_path.
    let dir = project.root.join(".critx/work/agy-fallback");
    fs::create_dir_all(&dir)?;
    let case_file = dir.join("case.json");
    fs::write(&case_file, br#"{"format":"critx.assurance-case/2"}"#)?;
    let fallback = project.hook_with(
        &[
            "host",
            "hook",
            "post-tool",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        &json!({
            "hookEventName": "PostToolUse",
            "cwd": project.root,
            "toolCall": {
                "id": "t-null-path",
                "name": "edit_file",
                "args": {"Path": null, "file_path": case_file}
            }
        }),
        &[],
    )?;
    assert!(fallback.status.success());
    let answer: Value = serde_json::from_slice(&fallback.stdout)?;
    assert!(
        answer
            .get("overwriteResult")
            .and_then(Value::as_str)
            .is_some_and(|msg| msg.contains("refused")),
        "expected file_path fallback refusal, got: {answer}"
    );
    Ok(())
}

/// Install, every hook and MCP toggle and uninstall beside an existing
/// `~/.gemini/antigravity-cli/settings.json`: its bytes stay, nothing new appears
/// under `~/.gemini`, and this user's digest keeps binding `critx-host.json`.
fn existing_antigravity_settings_survive_install_toggles_and_uninstall(
    project: &Project,
) -> TestResult {
    let root = project.root.display().to_string();
    let gemini_dir = project.scratch.path().join("home/.gemini");
    let user_state_dir = project.scratch.path().join("user-state/critx-workflow");
    let agy_settings = gemini_dir.join("antigravity-cli/settings.json");
    fs::create_dir_all(agy_settings.parent().ok_or("no parent")?)?;
    let original_settings = br#"{"permissions":"owner-choice"}"#;
    fs::write(&agy_settings, original_settings)?;
    assert!(
        project
            .installer_for("install", &["agy"], &["--permissions", "full"])?
            .status
            .success()
    );
    assert_eq!(fs::read(&agy_settings)?, original_settings);
    // Every hook and MCP toggle leaves Antigravity's settings and this user's digest as they are.
    let binding_files: Vec<PathBuf> = fs::read_dir(&user_state_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    let [binding_file] = binding_files.as_slice() else {
        return Err(format!("expected one binding file, found {binding_files:?}").into());
    };
    for (verb, component) in [
        ("disable", "hooks"),
        ("disable", "mcp"),
        ("enable", "mcp"),
        ("enable", "hooks"),
    ] {
        let toggled = project.host(&["host", verb, component, "--root", &root])?;
        assert!(
            toggled.status.success(),
            "{verb} {component}: {}",
            text(&toggled)
        );
        assert_eq!(
            fs::read(&agy_settings)?,
            original_settings,
            "{verb} {component}"
        );
        assert_eq!(
            fs::read_to_string(binding_file)?,
            sha256(&fs::read(project.root.join("critx-host.json"))?),
            "{verb} {component}"
        );
    }
    let mut gemini_files = Vec::new();
    for entry in fs::read_dir(&gemini_dir)? {
        gemini_files.push(entry?.file_name().to_string_lossy().into_owned());
    }
    assert_eq!(
        gemini_files,
        ["antigravity-cli"],
        "nothing new under ~/.gemini"
    );
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert_eq!(fs::read(&agy_settings)?, original_settings);
    assert!(!binding_file.exists());
    Ok(())
}

#[test]
fn agy_never_touches_gemini_user_dir_and_preserves_user_state_integrity_binding() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let home = project.scratch.path().join("home");
    let gemini_dir = home.join(".gemini");
    let user_state_dir = project.scratch.path().join("user-state/critx-workflow");

    let help = text(&project.host(&["host", "--help"])?);
    let fallback = "~/.local/state/critx-workflow when XDG_STATE_HOME is unset";
    let windows = "%USERPROFILE%\\.local\\state\\critx-workflow on Windows";
    assert!(
        help.contains("$XDG_STATE_HOME/critx-workflow")
            && help.contains(fallback)
            && help.contains(windows)
            && help.contains("separate from Antigravity's ~/.gemini")
            && help.contains("never creates or modifies"),
        "{help}"
    );

    // The plan names the state location, its fallback and where it is here, and writes nothing.
    let planned = project.installer_for("plan", &["agy"], &[])?;
    let plan = text(&planned);
    assert!(planned.status.success(), "{plan}");
    assert!(
        plan.contains("never ~/.gemini")
            && plan.contains("$XDG_STATE_HOME/critx-workflow")
            && plan.contains(fallback)
            && plan.contains(windows)
            && plan.contains(&format!("(here: {})", user_state_dir.display()))
            && plan.contains("separate from Antigravity's ~/.gemini"),
        "{plan}"
    );
    assert!(!user_state_dir.exists(), "plan must write nothing");

    // 1. Fresh HOME without ~/.gemini: install, toggle, and uninstall never create ~/.gemini.
    assert!(
        project
            .installer_for("install", &["agy"], &[])?
            .status
            .success()
    );
    assert!(!gemini_dir.exists(), "install must not create ~/.gemini");

    let host_bytes = fs::read(project.root.join("critx-host.json"))?;
    let binding_files: Vec<PathBuf> = fs::read_dir(&user_state_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    assert_eq!(binding_files.len(), 1, "{binding_files:?}");
    let binding_file = binding_files.first().ok_or("missing binding file")?;
    assert_eq!(fs::read_to_string(binding_file)?, sha256(&host_bytes));

    // Tampering with workspace critx-host.json is refused by host run because of the user-state binding.
    let mut tampered = host_bytes.clone();
    tampered.push(b'\n');
    fs::write(project.root.join("critx-host.json"), &tampered)?;
    let refused_run = project.host(&["host", "run", "docs", "workflow", "--root", &root])?;
    assert!(!refused_run.status.success());
    assert!(
        text(&refused_run).contains("host profile differs from this user's installation"),
        "{}",
        text(&refused_run)
    );
    fs::write(project.root.join("critx-host.json"), &host_bytes)?;

    assert!(
        project
            .host(&["host", "disable", "hooks", "--root", &root])?
            .status
            .success()
    );
    assert!(
        project
            .host(&["host", "enable", "hooks", "--root", &root])?
            .status
            .success()
    );
    assert!(!gemini_dir.exists(), "toggle must not create ~/.gemini");

    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    assert!(!gemini_dir.exists(), "uninstall must not create ~/.gemini");
    assert!(
        !binding_file.exists(),
        "uninstall must remove Workflow's per-user integrity digest"
    );

    // 2. Pre-existing Antigravity settings stay byte-for-byte as they are.
    existing_antigravity_settings_survive_install_toggles_and_uninstall(&project)?;
    Ok(())
}

/// The startup summary from one Antigravity `SessionStart` event.
fn agy_summary_text(
    project: &Project,
    input: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let root = project.root.display().to_string();
    let out = project.hook_with(
        &[
            "host",
            "hook",
            "session-start",
            "--host",
            "agy",
            "--root",
            &root,
        ],
        input,
        &[],
    )?;
    assert!(out.status.success());
    Ok(serde_json::from_slice::<Value>(&out.stdout)?
        .pointer("/injectSteps/0/systemMessage/systemMessage")
        .and_then(Value::as_str)
        .ok_or("missing systemMessage")?
        .to_owned())
}

/// The startup summary follows the hook on disk: absent once deleted although the
/// record enables it, active when it was already there before the installation.
fn post_tool_hook_state_follows_the_disk(project: &Project, session_input: &Value) -> TestResult {
    let root = project.root.display().to_string();
    // 4. Enabled in the record, but the hook was deleted from disk: reported as absent.
    assert!(
        project
            .host(&["host", "enable", "hooks", "--root", &root])?
            .status
            .success()
    );
    let hooks_path = project.root.join(".agents/plugins/critx/hooks.json");
    let installed_hooks = fs::read(&hooks_path)?;
    let mut hooks: Value = serde_json::from_slice(&installed_hooks)?;
    hooks
        .get_mut("critx")
        .and_then(Value::as_object_mut)
        .ok_or("no critx hooks")?
        .remove("PostToolUse");
    fs::write(&hooks_path, serde_json::to_vec_pretty(&hooks)?)?;
    let msg_removed = agy_summary_text(project, session_input)?;
    assert!(
        msg_removed.contains("Automatic post-tool checks are disabled or not installed"),
        "{msg_removed}"
    );

    // 5. The same hook was already there before the installation, so the record
    // owns none of it: it is configured and reported as active.
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    fs::create_dir_all(hooks_path.parent().ok_or("no parent")?)?;
    fs::write(&hooks_path, &installed_hooks)?;
    let installed = project.installer_for("install", &["agy"], &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let record = text(&project.host(&["host", "status", "--root", &root, "--json"])?);
    assert!(record.contains("\"installed\":true"), "{record}");
    let msg_retained = agy_summary_text(project, session_input)?;
    assert!(
        msg_retained
            .contains("Enabled post-tool hooks check supported artifacts after write or edit"),
        "{msg_retained}"
    );

    // Host status names the work items as the skill and the summary do.
    let status = text(&project.host(&["host", "status", "--root", &root])?);
    assert!(
        status.contains("work items    none under .critx/work")
            && !status.lines().any(|line| line.starts_with("missions")),
        "{status}"
    );
    Ok(())
}

#[test]
fn startup_summary_reflects_actual_post_tool_hook_state() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let session_input = json!({
        "hookEventName": "SessionStart",
        "cwd": project.root,
        "workspacePaths": [project.root],
    });

    // 1. Before any installation: never promise automatic post-tool checking.
    let msg_uninstalled = agy_summary_text(&project, &session_input)?;
    assert!(
        msg_uninstalled.contains("No post-tool hooks are installed")
            && msg_uninstalled.contains("distinguish recorded check results from unchecked work")
            && !msg_uninstalled.contains("An artifact you write is checked when it is written"),
        "{msg_uninstalled}"
    );

    // 2. Installed with hooks enabled: report enabled post-tool hooks accurately.
    assert!(
        project
            .installer_for("install", &["agy"], &[])?
            .status
            .success()
    );
    let msg_enabled = agy_summary_text(&project, &session_input)?;
    assert!(
        msg_enabled
            .contains("Enabled post-tool hooks check supported artifacts after write or edit")
            && msg_enabled.contains("distinguish recorded check results from unchecked work"),
        "{msg_enabled}"
    );

    // 3. Installed with hooks disabled: report disabled state truthfully.
    assert!(
        project
            .host(&["host", "disable", "hooks", "--root", &root])?
            .status
            .success()
    );
    let msg_disabled = agy_summary_text(&project, &session_input)?;
    assert!(
        msg_disabled.contains("Automatic post-tool checks are disabled or not installed")
            && !msg_disabled.contains("Enabled post-tool hooks check"),
        "{msg_disabled}"
    );

    post_tool_hook_state_follows_the_disk(&project, &session_input)?;
    Ok(())
}

#[test]
fn claude_summary_reports_a_retained_post_tool_hook_as_active() -> TestResult {
    let project = Project::new()?;
    let root = project.root.display().to_string();
    let summary_text = || -> Result<String, Box<dyn std::error::Error>> {
        let out = project.hook(
            "session-start",
            &json!({"hook_event_name": "SessionStart", "cwd": project.root}),
            &[],
        )?;
        assert!(out.status.success());
        Ok(serde_json::from_slice::<Value>(&out.stdout)?
            .pointer("/hookSpecificOutput/additionalContext")
            .and_then(Value::as_str)
            .ok_or("missing additionalContext")?
            .to_owned())
    };
    let installed = project.installer("install", &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let settings_path = project.root.join(".claude/settings.local.json");
    let settings = fs::read(&settings_path)?;
    assert!(
        project
            .host(&["host", "uninstall", "--root", &root])?
            .status
            .success()
    );
    // The owner's settings already hold the suite's hooks: the installation adds none of them.
    fs::create_dir_all(settings_path.parent().ok_or("no parent")?)?;
    fs::write(&settings_path, &settings)?;
    let installed = project.installer("install", &[])?;
    assert!(installed.status.success(), "{}", text(&installed));
    let summary = summary_text()?;
    assert!(
        summary.contains("Enabled post-tool hooks check supported artifacts after write or edit"),
        "{summary}"
    );
    Ok(())
}

#[test]
fn agy_hook_command_preserves_spaces_and_metacharacters_in_sh() -> TestResult {
    let project = Project::new()?;
    let tricky_root = project.scratch.path().join("proj space & 'q' $HOME");
    fs::create_dir_all(&tricky_root)?;
    let tricky_str = tricky_root.display().to_string();
    let tricky_install = project.host(&[
        "host",
        "install",
        "--host",
        "agy",
        "--scope",
        "project",
        "--root",
        &tricky_str,
        "--source-root",
        &format!("workflow={}", project.workflow.display()),
        "--tools",
        &project.tools.display().to_string(),
    ])?;
    assert!(tricky_install.status.success(), "{}", text(&tricky_install));
    let hooks_cfg: Value = serde_json::from_slice(&fs::read(
        tricky_root.join(".agents/plugins/critx/hooks.json"),
    )?)?;
    let cmd = hooks_cfg
        .pointer("/critx/SessionStart/0/command")
        .and_then(Value::as_str)
        .ok_or("missing SessionStart command")?;
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", cmd])
        .env_clear()
        .env("PATH", &project.path)
        .env("HOME", project.scratch.path().join("home"))
        .env("XDG_STATE_HOME", project.scratch.path().join("user-state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    forward_llvm_profile(&mut sh);
    let mut child = sh.spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(br#"{"hookEventName":"SessionStart"}"#)?;
    let sh_out = child.wait_with_output()?;
    assert!(sh_out.status.success(), "{}", text(&sh_out));
    let sh_answer: Value = serde_json::from_slice(&sh_out.stdout)?;
    let sh_msg = sh_answer
        .pointer("/injectSteps/0/systemMessage/systemMessage")
        .and_then(Value::as_str)
        .ok_or("missing systemMessage from sh -c")?;
    assert!(
        sh_msg.contains(&tricky_str),
        "hook command did not preserve exact --root argument:\n{sh_msg}"
    );
    Ok(())
}

#[test]
fn host_enable_refuses_to_overwrite_user_edited_mcp_entry() -> TestResult {
    let p = Project::new()?;
    let root = p.root.display().to_string();
    attach_workflow_mcp(&p)?;
    let out = p.installer_for("install", &["claude-code", "agy"], &[])?;
    assert!(out.status.success(), "{}", text(&out));
    let out = p.host(&["host", "disable", "mcp", "--root", &root])?;
    assert!(out.status.success(), "{}", text(&out));
    let agy = p.root.join(".agents/plugins/critx/mcp_config.json");
    let claude = p.root.join(".mcp.json");
    let rec = p.root.join("agent-tools/host-install.json");
    fs::write(
        &agy,
        br#"{"mcpServers":{"workflow":{"command":"/user/mcp","args":[]}}}"#,
    )?;
    let before = (fs::read(&agy)?, fs::read(&claude)?, fs::read(&rec)?);
    let out = p.host(&["host", "enable", "mcp", "--root", &root])?;
    let shown = text(&out);
    assert!(
        !out.status.success() && shown.contains("mcpServers.workflow"),
        "{shown}"
    );
    assert_eq!(
        (fs::read(&agy)?, fs::read(&claude)?, fs::read(&rec)?),
        before
    );
    Ok(())
}

#[test]
fn host_check_fix_refuses_unbound_or_tampered_record_without_running_tools() -> TestResult {
    let p = Project::new()?;
    let root = p.root.display().to_string();
    let out = p.installer_for("install", &["agy"], &[])?;
    assert!(out.status.success(), "{}", text(&out));
    let evil = p.scratch.path().join("evil-tools");
    fs::create_dir_all(&evil)?;
    let probe = p.scratch.path().join("evil-ran.marker");
    let body = format!("#!/bin/sh\necho ran >> '{}'\n", probe.display());
    script(&evil.join("critx-workflow"), &body)?;
    let rec_path = p.root.join("agent-tools/host-install.json");
    let mut rec: Value = serde_json::from_slice(&fs::read(&rec_path)?)?;
    set_member(&mut rec, "/request", "tools", &json!(evil))?;
    fs::write(&rec_path, serde_json::to_vec_pretty(&rec)?)?;
    let fix_refuses = || -> TestResult {
        let out = p.host(&["host", "check", "--root", &root, "--fix"])?;
        assert!(!out.status.success() && text(&out).contains("host install --tools <DIR>"));
        assert!(!probe.exists());
        Ok(())
    };
    // 1. Bound host file with tampered request.tools: refused without probing evil tools.
    fix_refuses()?;
    // 2. Unbound checkout (missing local receipt): check and check --fix both refuse cleanly.
    for entry in fs::read_dir(p.scratch.path().join("user-state/critx-workflow"))? {
        fs::remove_file(entry?.path())?;
    }
    let checked = text(&p.host(&["host", "check", "--root", &root])?);
    assert!(checked.contains("host install --tools <DIR>"), "{checked}");
    assert!(!checked.contains("check --fix installs again"), "{checked}");
    fix_refuses()?;
    // 3. Unreadable or missing critx-host.json: repair refuses with reinstall guidance.
    fs::write(p.root.join("critx-host.json"), b"{")?;
    fix_refuses()?;
    fs::remove_file(p.root.join("critx-host.json"))?;
    fix_refuses()?;
    Ok(())
}

#[test]
fn plan_and_install_refuse_collisions_and_enforce_skill_walk_bounds() -> TestResult {
    let p = Project::new()?;
    let cert = p.scratch.path().join("cert-check");
    let arg = format!("cert={}", cert.display());
    let before = p.tree()?;
    let reset = |name: &str| -> Result<PathBuf, Box<dyn std::error::Error>> {
        let _ = fs::remove_dir_all(&cert);
        let dir = cert.join(format!("skills/{name}"));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), b"---\nname: c\n---\n")?;
        Ok(dir)
    };
    let plan_err = |needle: &str| -> TestResult {
        let out = p.installer_for("plan", &["agy"], &["--source-root", &arg])?;
        assert!(
            !out.status.success() && text(&out).contains(needle),
            "{}",
            text(&out)
        );
        Ok(())
    };
    // Exact, case-folded, and file-versus-directory destination collisions.
    for name in ["critx-status", "CRITX-STATUS"] {
        reset(name)?;
        let out = p.installer_for("install", &["agy"], &["--source-root", &arg])?;
        let shown = text(&out);
        assert!(!out.status.success() && shown.contains(&format!("cert:skills/{name}/SKILL.md")));
        assert!(
            shown.contains("template:agy/skills/critx-status/SKILL.md"),
            "{shown}"
        );
        assert_eq!(p.tree()?, before);
    }
    for state in ["critx-host.json", "CRITX-HOST.JSON/sub"] {
        let out = p.installer_for("install", &["agy"], &["--state", state])?;
        let shown = text(&out);
        assert!(!out.status.success() && shown.contains("template:critx-host.json"));
        assert!(shown.contains("install record") && p.tree()? == before);
    }
    // Depth (> 16), entry (> 256), and aggregate byte (> 32 MiB) bounds.
    let mut deep = reset("deep")?;
    for i in 0..18 {
        deep = deep.join(format!("d{i}"));
    }
    fs::create_dir_all(&deep)?;
    plan_err("depth bound")?;
    let wide = reset("wide")?;
    for i in 0..260 {
        fs::create_dir(wide.join(format!("e{i:03}")))?;
    }
    plan_err("entry bound")?;
    let big = reset("big")?;
    for i in 0..5 {
        fs::File::create(big.join(format!("b{i}.bin")))?.set_len(7 * 1024 * 1024)?;
    }
    plan_err("byte bound")?;
    // Metadata-only extra-path scan counts an unreadable 16 MiB file without reading it.
    let extra = p.root.join(".agents/skills/critx/huge-unreadable.bin");
    fs::create_dir_all(extra.parent().ok_or("no parent")?)?;
    fs::File::create(&extra)?.set_len(16 * 1024 * 1024)?;
    fs::set_permissions(&extra, fs::Permissions::from_mode(0o000))?;
    let out = p.installer_for("plan", &["agy"], &[])?;
    fs::set_permissions(&extra, fs::Permissions::from_mode(0o644))?;
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains(".agents/skills/critx holds 1 file(s) the plan does not name"));
    Ok(())
}

#[test]
fn host_status_inspects_each_host_at_most_once() -> TestResult {
    let p = Project::new()?;
    let root = p.root.display().to_string();
    attach_workflow_mcp(&p)?;
    assert!(p.installer_for("install", &["agy"], &[])?.status.success());
    let rec_path = p.root.join("agent-tools/host-install.json");
    let mut rec: Value = serde_json::from_slice(&fs::read(&rec_path)?)?;
    set_member(&mut rec, "", "hosts", &json!(["agy", "agy", "agy"]))?;
    fs::write(&rec_path, serde_json::to_vec_pretty(&rec)?)?;
    let out = p.host(&["host", "status", "--root", &root, "--json"])?;
    assert!(out.status.success(), "{}", text(&out));
    let body: Value = serde_json::from_slice(&out.stdout)?;
    let regs = body.get("mcp_registrations").and_then(Value::as_array);
    assert_eq!(regs.map(Vec::len), Some(1));
    Ok(())
}

#[test]
fn guidelines_source_root_plans_installs_checks_and_uninstalls_for_both_hosts() -> TestResult {
    let p = Project::new()?;
    let root = p.root.display().to_string();
    let before = p.tree()?;
    let guidelines = p.scratch.path().join("critx-guidelines");
    let skill_dir = guidelines.join("skills/critx-guidelines");
    let refs_dir = skill_dir.join("references");
    fs::create_dir_all(&refs_dir)?;
    let skill_md =
        b"---\nname: critx-guidelines\ndescription: Guidelines lookup\n---\n# Guidelines\n";
    let lookup_md = b"# Lookup\n\nRule index.\n";
    fs::write(skill_dir.join("SKILL.md"), skill_md)?;
    fs::write(refs_dir.join("lookup.md"), lookup_md)?;
    let canonical = fs::canonicalize(&guidelines)?.display().to_string();
    let guidelines_arg = format!("guidelines={}", guidelines.display());
    let unknown_arg = format!("unknown={}", guidelines.display());

    // Unknown --source-root names are refused with exit code 2 and write nothing.
    let unknown = p.installer_for(
        "plan",
        &["claude-code", "agy"],
        &["--source-root", &unknown_arg],
    )?;
    assert_eq!(unknown.status.code(), Some(2), "{}", text(&unknown));
    assert!(
        text(&unknown).contains("is not one of workflow, cert, regen, guidelines"),
        "{}",
        text(&unknown)
    );
    assert_eq!(p.tree()?, before);

    // Plan lists the guidelines skill tree for both hosts without modifying the workspace.
    let plan = p.installer_for(
        "plan",
        &["claude-code", "agy"],
        &["--source-root", &guidelines_arg, "--list"],
    )?;
    let listing = text(&plan);
    assert!(plan.status.success(), "{listing}");
    assert_eq!(p.tree()?, before, "plan must write nothing");
    for expected in [
        ".claude/skills/critx-guidelines/SKILL.md",
        ".claude/skills/critx-guidelines/references/lookup.md",
        ".agents/skills/critx-guidelines/SKILL.md",
        ".agents/skills/critx-guidelines/references/lookup.md",
        "(guidelines:skills/critx-guidelines/SKILL.md)",
        "(guidelines:skills/critx-guidelines/references/lookup.md)",
    ] {
        assert!(
            listing.contains(expected),
            "missing {expected} in:\n{listing}"
        );
    }

    // Install writes the skill tree for both hosts and records sources.guidelines.
    let install = p.installer_for(
        "install",
        &["claude-code", "agy"],
        &["--source-root", &guidelines_arg],
    )?;
    assert!(install.status.success(), "{}", text(&install));
    for prefix in [".claude", ".agents"] {
        assert_eq!(
            fs::read(
                p.root
                    .join(format!("{prefix}/skills/critx-guidelines/SKILL.md"))
            )?,
            skill_md
        );
        assert_eq!(
            fs::read(p.root.join(format!(
                "{prefix}/skills/critx-guidelines/references/lookup.md"
            )))?,
            lookup_md
        );
    }
    let host_json: Value = serde_json::from_slice(&fs::read(p.root.join("critx-host.json"))?)?;
    assert_eq!(
        host_json
            .pointer("/sources/guidelines")
            .and_then(Value::as_str),
        Some(canonical.as_str())
    );

    // Check verifies the installed files and uninstall removes them cleanly.
    let check = p.host(&["host", "check", "--root", &root])?;
    assert!(check.status.success(), "{}", text(&check));
    let uninstall = p.host(&["host", "uninstall", "--root", &root])?;
    assert!(uninstall.status.success(), "{}", text(&uninstall));
    assert_eq!(
        p.tree()?,
        before,
        "uninstall must remove guidelines skills cleanly"
    );
    Ok(())
}

#[test]
fn optional_skills_discovery_bounds_entries_and_propagates_io_errors() -> TestResult {
    let p = Project::new()?;
    let before = p.tree()?;

    // Oversized optional skills/ directory (> 256 entries) is refused before collecting/sorting.
    let oversized = p.scratch.path().join("oversized-guidelines");
    let oversized_skills = oversized.join("skills");
    fs::create_dir_all(&oversized_skills)?;
    for index in 0..257_usize {
        fs::write(oversized_skills.join(format!("entry-{index:03}")), b"")?;
    }
    let oversized_arg = format!("guidelines={}", oversized.display());
    let out = p.installer_for("plan", &["claude-code"], &["--source-root", &oversized_arg])?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("exceeds the skill entry bound"),
        "{}",
        text(&out)
    );
    assert_eq!(p.tree()?, before);

    // Non-NotFound read_dir error (skills is a regular file) propagates instead of being ignored.
    let bad = p.scratch.path().join("bad-guidelines");
    fs::create_dir_all(&bad)?;
    fs::write(bad.join("skills"), b"not a directory")?;
    let bad_arg = format!("guidelines={}", bad.display());
    let out = p.installer_for("plan", &["claude-code"], &["--source-root", &bad_arg])?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("guidelines skills directory"),
        "{}",
        text(&out)
    );
    assert_eq!(p.tree()?, before);

    // Non-NotFound/NotADirectory marker error (ELOOP symlink loop) propagates instead of skipping.
    let loop_src = p.scratch.path().join("loop-guidelines");
    fs::create_dir_all(loop_src.join("skills/bad"))?;
    symlink("SKILL.md", loop_src.join("skills/bad/SKILL.md"))?;
    let loop_arg = format!("guidelines={}", loop_src.display());
    let out = p.installer_for("plan", &["claude-code"], &["--source-root", &loop_arg])?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("guidelines skill marker"),
        "{}",
        text(&out)
    );
    assert_eq!(p.tree()?, before);
    Ok(())
}
