#![cfg(feature = "cli")]
#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: isolated fixture setup and assertions on subprocess output"
)]

use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

const FLAT: &str = r#"
[defaults]
host = "agy"
[roles.review]
model = "base"
[roles.critic]
profile = "critx-critic"
[roles.edit]
access = "write"
model = "worker"
[roles.inspect]
agent = "codex"
model = "solo"
[roles.reader]
agent = "claude"
model = "reader"
[roles.vibe_reader]
agent = "vibe"
model = "mistral-5-0-flash"
effort = "off"
[roles.audit]
agent = "agy"
model = "first"
fallback_model = "other"
quota_group = "testing"
quota_min_remaining = 0.1
"#;

const HOSTS: &str = r#"
[hosts.omp]
default = "normal"
[hosts.omp.presets.normal.review]
model = "regular"
[hosts.omp.presets.deep.review]
agent = "codex"
effort = "xhigh"
[hosts.agy]
default = "plain"
[hosts.agy.presets.plain]
[hosts.agy.presets.deep.review]
model = "careful"
[hosts.codex]
default = "plain"
[hosts.codex.presets.plain]
[hosts.claude]
default = "plain"
[hosts.claude.presets.plain]
[hosts.pi]
default = "default"
[hosts.pi.presets.default]
[hosts.pi.presets.deliberate.review]
agent = "pi"
model = "openai/gpt-6-luna"
effort = "off"
[hosts.vibe]
default = "plain"
[hosts.vibe.presets.plain]
"#;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        fs::write(f.at("table.toml"), format!("{FLAT}{HOSTS}")).unwrap();
        fs::write(f.at("brief.md"), b"private task\r\n").unwrap();
        f
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn cli(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
        c.current_dir(self.0.path())
            .arg("delegate")
            .env("CRITX_WORKSPACE", self.0.path())
            .env("CRITX_DELEGATION_CONFIG", self.at("table.toml"));
        for k in [
            "PI_SESSION_ID",
            "PI_CODING_AGENT_DIR",
            "CRITX_CLAUDE_PROXY",
            "CRITX_CLAUDE_PROXY_URL",
            "OMPCODE",
            "OMP_BASH_SESSION",
            "CODEX_THREAD_ID",
            "ANTIGRAVITY_CLI",
            "AGY_SESSION_ID",
            "CLAUDECODE",
            "CRITX_DELEGATION_HOST",
            "CRITX_DELEGATION_PRESET",
            "CRITX_DELEGATION_SPEED",
            "CRITX_GUARD_SCRIPT",
            "CRITX_GUIDELINES",
            "CRITX_VIBE_REVIEW_LAUNCHER",
        ] {
            c.env_remove(k);
        }
        // Never allow a fixture invocation to resolve an installed worker.
        c.env("PATH", self.at("bin"));
        c
    }
}

fn output(c: &mut Command, code: i32) -> String {
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(code), "{c:?}: {o:?}");
    String::from_utf8(o.stdout).unwrap()
}

fn assert_speed_refused(cmd: &mut Command) {
    let result = cmd.output().unwrap();
    assert_eq!(result.status.code(), Some(2), "{cmd:?}: {result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("speed applies only to GPT roles"));
}

#[test]
fn speed_defaults_and_overrides_follow_the_effective_gpt_role() {
    let f = Fixture::new();
    let table = FLAT.replace("[defaults]", "[defaults]\nspeed = 'fast'");
    fs::write(
        f.at("table.toml"),
        format!(
            r#"{table}{HOSTS}
[roles.planner]
model = "gpt-5"
[roles.pi]
agent = "pi"
model = "openai-codex/test"
[roles.proxy]
agent = "claude"
model = "reader"
proxy = "claude-code-proxy"
[roles.direct]
agent = "claude"
model = "codex/test"
[roles.external]
agent = "claude"
model = "codex/test"
proxy = "http://127.0.0.1:8001"
[roles.custom]
model = "openai/test"
speed = "standard"
summary = "Custom speed"
[hosts.agy.presets.mixed.custom]
speed = "ultrafast"
[hosts.agy.presets.mixed.review]
model = "vendor/gpt-5"
[hosts.agy.presets.mixed.proxy]
proxy = ""
"#
        ),
    )
    .unwrap();
    let check = |listing: &str, role: &str, speed: &str| {
        let line = listing
            .lines()
            .find(|l| l.starts_with(&format!("{role} ")))
            .unwrap();
        let mut fields = line.split_whitespace();
        assert!(fields.any(|field| matches!(field, "isolated" | "context")));
        assert_eq!(fields.next(), Some(speed), "{line}");
    };
    let roles = output(f.cli().arg("roles"), 0);
    for role in ["inspect", "planner", "pi", "proxy"] {
        check(&roles, role, "fast");
    }
    assert!(roles.lines().any(|line| line.split_whitespace().eq([
        "custom",
        "omp",
        "openai/test",
        "high",
        "read",
        "isolated",
        "standard",
        "Custom",
        "speed",
    ])));
    let mixed = output(f.cli().args(["roles", "--preset", "mixed"]), 0);
    check(&mixed, "custom", "ultrafast");
    check(&mixed, "review", "fast");
    check(&mixed, "proxy", "-");
    let env = output(
        f.cli()
            .args(["roles", "--preset", "mixed"])
            .env("CRITX_DELEGATION_SPEED", "fast"),
        0,
    );
    check(&env, "custom", "fast");
    for role in ["audit", "vibe_reader", "critic", "reader", "edit"] {
        check(&roles, role, "-");
        check(&env, role, "-");
    }
    let mut listing = f.cli();
    listing
        .arg("roles")
        .env("CRITX_CLAUDE_PROXY", "claude-code-proxy");
    let managed = output(&mut listing, 0);
    check(&managed, "reader", "fast");
    check(&managed, "external", "-");
    let external = output(
        listing.env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:8003"),
        0,
    );
    check(&external, "proxy", "-");
    check(&external, "reader", "-");
    for role in ["direct", "external"] {
        check(&roles, role, "-");
        check(&env, role, "-");
        assert_speed_refused(
            f.cli()
                .args(["run", role, "--brief", "brief.md", "--speed", "fast"]),
        );
    }
    assert!(!f.at("rc-next").exists());
}

#[test]
fn speed_refuses_invalid_modes_and_explicit_non_gpt_requests_before_dispatch() {
    let f = Fixture::new();
    for role in ["audit", "vibe_reader", "critic", "reader", "review"] {
        assert_speed_refused(
            f.cli()
                .args(["run", role, "--brief", "brief.md", "--speed", "standard"]),
        );
    }
    output(
        f.cli().args([
            "run", "inspect", "--brief", "brief.md", "--speed", "priority",
        ]),
        2,
    );
    for value in ["Fast", "", " "] {
        let result = f
            .cli()
            .arg("roles")
            .env("CRITX_DELEGATION_SPEED", value)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("CRITX_DELEGATION_SPEED") && !error.contains("table.toml"),
            "{error}"
        );
    }
    for bad in [
        "[roles.x]\nagent='agy'\nmodel='gpt-5'\nspeed='fast'",
        "[roles.x]\nagent='vibe'\nmodel='other'\nspeed='ultrafast'",
        "[roles.x]\nagent='pi'\nmodel='other'\nspeed='fast'",
        "[roles.x]\nagent='codex'\nmodel='other'\nspeed='turbo'",
        "[roles.x]\nagent='claude'\nmodel='codex/test'\nspeed='fast'",
        "[roles.x]\nagent='claude'\nmodel='reader'\nproxy='http://127.0.0.1:8001'\nspeed='fast'",
        "[hosts.omp.presets.bad.critic]\nspeed='ultrafast'",
        "[hosts.omp.presets.bad.reader]\nspeed='fast'",
    ] {
        fs::write(f.at("table.toml"), format!("{FLAT}{HOSTS}\n{bad}")).unwrap();
        output(f.cli().arg("roles"), 2);
    }
    assert!(!f.at("rc-next").exists());
}

#[test]
fn claude_speed_requires_valid_routing_before_dispatch() {
    let f = Fixture::new();
    let managed = "[roles.managed]\nagent='claude'\nmodel='reader'\nproxy='claude-code-proxy'";
    let invalid = [
        ("CRITX_CLAUDE_PROXY", " "),
        ("CRITX_CLAUDE_PROXY", "invalid"),
        ("CRITX_CLAUDE_PROXY_URL", ""),
        ("CRITX_CLAUDE_PROXY_URL", " "),
        ("CRITX_CLAUDE_PROXY_URL", "https://example.org:443"),
    ];
    fs::write(f.at("table.toml"), format!("{FLAT}{HOSTS}\n{managed}")).unwrap();
    for (key, value) in invalid {
        for role in ["reader", "managed"] {
            assert_speed_refused(
                f.cli()
                    .args(["run", role, "--brief", "brief.md", "--speed", "fast"])
                    .env(key, value),
            );
        }
    }
    // Neither a valid launcher nor a malformed override can repair the static table.
    for bad in [
        "[roles.x]\nagent='claude'\nmodel='reader'\nspeed='fast'",
        "[hosts.omp.presets.bad.reader]\nspeed='fast'",
    ] {
        fs::write(f.at("table.toml"), format!("{FLAT}{HOSTS}\n{bad}")).unwrap();
        for (key, value) in invalid
            .into_iter()
            .chain([("CRITX_CLAUDE_PROXY", "claude-code-proxy")])
        {
            assert_speed_refused(
                f.cli()
                    .args(["run", "inspect", "--brief", "brief.md"])
                    .env(key, value),
            );
        }
    }
    for setting in [
        "speed='fast'",
        "[hosts.agy.presets.plain.managed]\nspeed='fast'",
    ] {
        fs::write(
            f.at("table.toml"),
            format!("{FLAT}{HOSTS}\n{managed}\n{setting}"),
        )
        .unwrap();
        output(f.cli().arg("roles"), 0);
        for args in [&["roles"][..], &["run", "managed", "--brief", "brief.md"]] {
            assert_speed_refused(
                f.cli()
                    .args(args)
                    .env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:8003"),
            );
        }
    }
    assert!(!f.at("rc-next").exists());
}

#[test]
fn host_detection_and_explicit_sources_are_distinct_from_workers() {
    let f = Fixture::new();
    for (marker, host) in [
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "claude"),
        ("ANTIGRAVITY_CLI", "agy"),
        ("AGY_SESSION_ID", "agy"),
        ("CODEX_THREAD_ID", "codex"),
        ("PI_SESSION_ID", "pi"),
        ("PI_CODING_AGENT_DIR", "pi"),
        ("OMPCODE", "omp"),
        ("OMP_BASH_SESSION", "omp"),
    ] {
        let text = output(
            f.cli().arg("roles").env("CLAUDECODE", "1").env(marker, "1"),
            0,
        );
        assert!(text.contains(&format!("host={host} ")), "{text}");
    }
    let mut c = f.cli();
    c.arg("roles")
        .env("OMPCODE", "1")
        .env("CRITX_DELEGATION_HOST", "codex");
    assert!(output(&mut c, 0).contains("host=codex host_source=env"));
    c.env("CRITX_DELEGATION_HOST", "vibe");
    assert!(output(&mut c, 0).contains("host=vibe host_source=env"));
    assert!(output(c.args(["--host", "agy"]), 0).contains("host=agy host_source=cli"));
    fs::write(f.at("flat.toml"), FLAT).unwrap();
    let text = output(f.cli().args(["roles", "--config", "flat.toml"]), 0);
    assert!(text.contains("host=agy host_source=default preset=default"));
    assert!(text.contains("profile critx-critic"));
    output(f.cli().args(["--config", "absent", "roles"]), 2);
    fs::copy(f.at("table.toml"), f.at("delegation.toml")).unwrap();
    output(
        f.cli().env_remove("CRITX_DELEGATION_CONFIG").arg("roles"),
        2,
    );
    assert!(!f.at("rc-next").exists());
}

#[test]
fn host_specific_pins_and_auto_never_merge_presets_or_rewrite_the_table() {
    let f = Fixture::new();
    let role = || {
        let mut c = f.cli();
        c.args(["--host", "omp", "roles"]);
        c
    };
    output(f.cli().args(["models", "deep", "--host", "omp"]), 0);
    let selected = output(&mut role(), 0);
    assert!(selected.contains("preset=deep source=pin"));
    assert!(selected.lines().any(|l| l.starts_with("review ")
        && l.contains("codex")
        && l.contains("base")
        && l.contains("xhigh")));
    assert!(
        output(f.cli().args(["--host", "agy", "models"]), 0)
            .contains("preset=plain source=default")
    );
    assert!(output(role().env("CRITX_DELEGATION_PRESET", "normal"), 0).contains("source=env"));
    assert!(
        output(
            role()
                .env("CRITX_DELEGATION_PRESET", "deep")
                .args(["--preset", "auto"]),
            0
        )
        .contains("preset=normal source=cli")
    );
    fs::copy(f.at("table.toml"), f.at("copy.toml")).unwrap();
    assert!(output(role().args(["--config", "copy.toml"]), 0).contains("source=default"));
    output(f.cli().args(["models", "unknown", "--host", "omp"]), 2);
    assert!(output(&mut role(), 0).contains("source=pin"));
    assert_eq!(
        fs::read_to_string(f.at("table.toml")).unwrap(),
        format!("{FLAT}{HOSTS}")
    );
    fs::write(
        f.at("table.toml"),
        format!("{FLAT}{}", HOSTS.replace(".deep.", ".new.")),
    )
    .unwrap();
    output(&mut role(), 2);
    let old = f.at("rc-next/delegations/2000-before");
    fs::create_dir(&old).unwrap();
    fs::write(
        old.join("run.json"),
        r#"{"run":"2000-before","model":"former"}"#,
    )
    .unwrap();
    let history = || {
        for args in [&["list"][..], &["status", "before"]] {
            let result = f.cli().args(["--host", "omp"]).args(args).output().unwrap();
            assert!(result.status.success() && result.stderr.is_empty());
            assert!(String::from_utf8_lossy(&result.stdout).contains("former"));
        }
    };
    history();
    output(f.cli().args(["--host", "omp", "models", "auto"]), 0);
    history();
    assert!(output(&mut role(), 0).contains("source=default"));
}

#[test]
fn status_preserves_data_but_list_escapes_controls_and_summarizes_skips() -> std::io::Result<()> {
    let f = Fixture::new();
    let runs = f.at("rc-next/delegations");
    for name in ["valid", "bad1", "bad2"] {
        fs::create_dir_all(runs.join(name))?;
    }
    let model = "local\nforged\u{1b}[2J\u{202e}";
    fs::write(
        runs.join("valid/run.json"),
        serde_json::json!({"run":"valid","model":model}).to_string(),
    )?;
    let result = f.cli().arg("list").output()?;
    assert!(result.status.success());
    let listed = String::from_utf8_lossy(&result.stdout);
    assert_eq!(listed.lines().count(), 1);
    assert!(listed.contains("local\\u000aforged\\u001b[2J\\u202e"));
    let warning = String::from_utf8_lossy(&result.stderr);
    assert_eq!(warning.lines().count(), 1);
    assert!(warning.contains("warning:") && warning.contains("skipped 2"));
    assert!(warning.contains("rc-next/delegations") || warning.contains(r"rc-next\delegations"));
    assert!(warning.contains("run.json"));
    assert!(!warning.contains(&*f.0.path().to_string_lossy()));
    let status = f.cli().args(["status", "valid"]).output()?;
    assert!(status.status.success());
    assert_eq!(status.stderr, result.stderr);
    let record: serde_json::Value = serde_json::from_slice(&status.stdout)?;
    assert_eq!(
        record.get("model").and_then(serde_json::Value::as_str),
        Some(model)
    );
    Ok(())
}

#[test]
fn status_prefers_one_exact_run_over_substrings() -> std::io::Result<()> {
    let f = Fixture::new();
    let runs = f.at("rc-next/delegations");
    for name in ["foo", "foo-2", "before-foo"] {
        fs::create_dir_all(runs.join(name))?;
        fs::write(
            runs.join(name).join("run.json"),
            serde_json::json!({"run":name}).to_string(),
        )?;
    }
    let status: serde_json::Value =
        serde_json::from_str(&output(f.cli().args(["status", "foo"]), 0))?;
    assert_eq!(status.get("run"), Some(&serde_json::json!("foo")));
    output(f.cli().args(["status", "fo"]), 2);
    fs::write(runs.join("foo-2/run.json"), r#"{"run":"foo"}"#)?;
    output(f.cli().args(["status", "foo"]), 2);
    Ok(())
}

#[test]
fn malformed_table_does_not_quote_private_source() -> std::io::Result<()> {
    let f = Fixture::new();
    fs::write(f.at("table.toml"), "key = 'private token")?;
    let output = f.cli().arg("roles").output()?;
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("TOML") && error.contains("byte") && !error.contains("private token"));
    Ok(())
}

#[test]
fn invalid_roles_and_unselected_patches_fail_closed_before_dispatch() {
    let f = Fixture::new();
    for bad in [
        "[roles.x]\nmodel='a'\nagent='sh'",
        "[roles.x]\nmodel='a'\ntools='read,bash'",
        "[roles.x]\nmodel='a'\nisolated=false",
        "[roles.x]\nmodel='a'\nagent='claude'\nproxy='http://127.0.0.1:99/redirect'",
        "[roles.x]\nmodel='a'\nagent='pi'\ntools='read,bash'",
        "[roles.x]\nmodel='a'\nagent='pi'\nproxy='claude-code-proxy'",
        "[roles.x]\nmodel='x;$(false)'",
        "[roles.x]\nmodel='a/../b'",
        "[roles.x]\nmodel='/abs'",
        "[roles.x]\nagent='codex'\nmodel='m'\nsandbox=false",
        "[roles.x]\nagent='omp'\nmodel='m'\naccess='write'\nsandbox=true",
        "[roles.x]\nagent='agy'\nmodel='m'\ndaybreak=true",
        "[roles.x]\nmodel='m'\nprofile='p'",
        "[roles.x]\nmodel='m'\nfallback_model='other'",
        "[roles.'../escape']\nmodel='x'",
        "[roles.review-other]\nmodel='m'\naccess='write'",
        "[hosts.omp.presets.bad.missing]\nmodel='x'",
        "[hosts.omp.presets.bad.review]\naccess='write'",
        "[hosts.omp.presets.bad.review]\nisolated=false",
        "[hosts.omp.presets.bad.review]\nprofile='p'",
        "[hosts.omp.presets.bad.critic]\nmodel='other'",
        "[hosts.omp.presets.bad.edit]\nagent='claude'\nproxy='http://example.org:80'",
        "[hosts.omp.presets.auto]",
    ] {
        fs::write(f.at("table.toml"), format!("{FLAT}{HOSTS}\n{bad}")).unwrap();
        output(f.cli().arg("roles"), 2);
    }
    for agent in ["omp", "codex", "agy", "claude", "vibe", "pi"] {
        fs::write(
            f.at("table.toml"),
            format!("{FLAT}{HOSTS}\n[roles.x]\nagent='{agent}'\nmodel='m'\neffort='max'"),
        )
        .unwrap();
        output(f.cli().arg("roles"), 0);
    }
    fs::write(f.at("table.toml"), FLAT).unwrap();
    for (role, option, value) in [
        ("critic", "--model", "x"),
        ("reader", "--effort", "off"),
        ("review", "--max-time", "0"),
        ("review", "--max-time", "1mm"),
        ("review", "--max-time", "999999999999999999999h"),
        ("review", "--preset", "bad"),
        ("review", "--model", ""),
        ("missing", "--model", "m"),
    ] {
        output(
            f.cli()
                .args(["run", role, "--brief", "brief.md", option, value]),
            2,
        );
    }
    output(
        f.cli().env("CRITX_DELEGATION_HOST", "unknown").arg("roles"),
        2,
    );
    output(f.cli().args(["models", "auto", "--preset", "invalid"]), 2);
    assert!(!f.at("rc-next").exists());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        path::Path,
    };

    const WORKER: &str = r#"#!/bin/sh
set -eu
if [ "${1:-}" = usage ]; then printf '%s' "${QUOTA:-invalid}"; exit; fi
printf '%s\n' "$PWD" "${CRITX_HOOKS:-}" "${CLAUDE_CODE_DISABLE_AUTO_MEMORY:-}" "$@" > "$TRACE"
test -z "${GIT_DIR:-}${GIT_WORK_TREE:-}${GIT_CONFIG_COUNT:-}${GIT_CONFIG_KEY_0:-}${GIT_CONFIG_VALUE_0:-}${GIT_COMMON_DIR:-}"
case "${MODE:-}" in
  timeout) /bin/sleep 15 ;;
  cancel) echo "$ANTHROPIC_BASE_URL $$" > "$TRACE.ready"; exec /bin/sleep 10 ;;
  signal) kill -TERM "$$" ;;
  proxy) test "$ANTHROPIC_AUTH_TOKEN/$ANTHROPIC_API_KEY/$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = critx-proxy/critx-proxy/1
         echo "$ANTHROPIC_BASE_URL" >> "$TRACE" ;;
  direct) test -z "${ANTHROPIC_BASE_URL+x}" ;;
  pi) test -z "${NECRO_PI_CONTEXT_MODE+x}" && test "$CRITX_HOOKS/$CRITX_MEMORY_MODE/$CRITX_NATIVE_MEMORY" = off/none/off ;;
  isolated) test "$CRITX_HOOKS/$CRITX_MEMORY_MODE/$CRITX_NATIVE_MEMORY/$OMP_MEMORY_BACKEND" = off/none/off/off ;;
  empty) echo 'diagnostic' >&2; exit 0 ;;
  commit) git -c user.name=Fixture -c user.email=test@example.invalid commit --allow-empty -qm 'fixture change' ;;
esac
if [ -n "${CACHE_RUNS:-}" ]; then
  for run in "$CACHE_RUNS"/*-edit-codex; do
    if [ -d "$run" ]; then
      /bin/mkdir -p "$run/target"
      printf 'cache\n' > "$run/target/CACHEDIR.TAG"
      printf '%s\n' "$run" > "$CACHE_CREATED"
    fi
  done
fi
printf 'completed\n'
exit "${CODE:-0}"
"#;

    fn git(cwd: &Path, args: &[&str]) {
        output(Command::new("git").current_dir(cwd).args(args), 0);
    }

    impl Fixture {
        fn harnesses() -> Self {
            let f = Self::new();
            fs::create_dir(f.at("bin")).unwrap();
            let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|p| p.join("git"))
                .find(|p| p.is_file())
                .unwrap();
            symlink(git, f.at("bin/git")).unwrap();
            for agent in ["omp", "agy", "claude", "codex", "vibe", "pi"] {
                let file = f.at("bin").join(agent);
                fs::write(&file, WORKER).unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
            }
            f
        }
        fn run(&self, role: &str, name: &str) -> Command {
            let mut c = self.cli();
            c.args(["run", role, "--name", name, "--brief", "brief.md"])
                .env("TRACE", self.at("trace"));
            c
        }
        fn record(&self, name: &str) -> Value {
            serde_json::from_str(&output(self.cli().args(["status", name]), 0)).unwrap()
        }
        fn trace(&self) -> String {
            fs::read_to_string(self.at("trace")).unwrap()
        }
    }

    fn text<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
        record.get(key).and_then(Value::as_str)
    }

    #[test]
    fn codex_and_omp_translate_speed_and_record_the_selected_mode() {
        let f = Fixture::harnesses();
        fs::write(
            f.at("table.toml"),
            FLAT.replace("[defaults]", "[defaults]\nspeed = 'fast'"),
        )
        .unwrap();
        for (role, fast) in [("inspect", "fast"), ("review", "priority")] {
            for (speed, tier) in [
                ("fast", Some(fast)),
                ("ultrafast", Some("ultrafast")),
                ("standard", None),
            ] {
                let name = format!("tier-{role}-{speed}");
                let mut cmd = f.run(role, &name);
                cmd.args(["--model", "openai/gpt-5"]);
                if speed != "fast" {
                    cmd.env("CRITX_DELEGATION_SPEED", "ultrafast");
                }
                if speed == "standard" {
                    cmd.args(["--speed", "standard"]);
                }
                let result = cmd.output().unwrap();
                assert!(result.status.success(), "{result:?}");
                let diagnostic = String::from_utf8_lossy(&result.stderr);
                assert!(diagnostic.contains(&format!("(high, {speed})")));
                let trace = f.trace();
                if let Some(tier) = tier {
                    assert!(
                        trace.contains(&format!("\n--service-tier\n{tier}\n")),
                        "{trace}"
                    );
                } else {
                    assert!(!trace.contains("--service-tier"));
                }
                assert_eq!(text(&f.record(&name), "speed"), Some(speed));
                let listed = output(f.cli().arg("list"), 0);
                assert!(
                    listed.lines().any(|line| line.contains(&name)
                        && line.split_whitespace().nth(4) == Some(speed))
                );
            }
        }
        output(
            f.run("critic", "profile")
                .env("CRITX_DELEGATION_SPEED", "fast"),
            0,
        );
        assert_eq!(f.record("profile").get("speed"), Some(&Value::Null));
        assert!(!f.trace().contains("--service-tier"));
    }

    #[test]
    fn pi_speed_loads_only_the_requested_run_extension() {
        let f = Fixture::harnesses();
        for (speed, tier) in [
            (None, None),
            (Some("standard"), None),
            (Some("fast"), Some("priority")),
            (Some("ultrafast"), Some("ultrafast")),
        ] {
            let name = format!("pi-{}", speed.unwrap_or("unset"));
            let mut cmd = f.run("review", &name);
            cmd.args(["--host", "pi", "--preset", "deliberate"]);
            if let Some(speed) = speed {
                cmd.args(["--speed", speed]);
            }
            let result = cmd.output().unwrap();
            assert!(result.status.success(), "{result:?}");
            let record = f.record(&name);
            assert_eq!(record.get("speed"), Some(&serde_json::json!(speed)));
            let path = f
                .at("rc-next/delegations")
                .join(text(&record, "run").unwrap())
                .join("pi-speed.mjs");
            let trace = f.trace();
            if let Some(tier) = tier {
                assert!(trace.contains(&format!(
                    "--no-extensions\n-e\n{}\n--no-context-files",
                    path.canonicalize().unwrap().display()
                )));
                let script = fs::read_to_string(path).unwrap();
                assert!(script.contains(r#"pi.on("before_provider_request","#));
                assert!(script.contains("!Array.isArray(event.payload)"));
                assert!(script.contains(&format!(r#"...event.payload, service_tier: "{tier}""#)));
            } else {
                assert!(!trace.contains("\n-e\n") && !path.exists());
            }
            if speed.is_none() {
                assert!(String::from_utf8_lossy(&result.stderr).contains("(off)"));
            }
        }
    }

    #[test]
    fn pi_write_speed_loads_the_extension_with_worktree_context() {
        let f = Fixture::harnesses();
        let (_, guard) = prepare_write_worktree(&f);
        fs::write(
            f.at("table.toml"),
            format!("{FLAT}\n[roles.writer]\nagent='pi'\naccess='write'\nmodel='openai-codex/gpt-6-luna'"),
        )
        .unwrap();
        output(
            f.run("writer", "pi-write")
                .args(["--cwd", "rc-next/linked", "--speed", "fast"])
                .env("CRITX_GUARD_SCRIPT", guard),
            0,
        );
        let record = f.record("pi-write");
        assert_eq!(text(&record, "speed"), Some("fast"));
        let extension = f
            .at("rc-next/delegations")
            .join(text(&record, "run").unwrap())
            .join("pi-speed.mjs");
        let trace = f.trace();
        assert!(trace.contains(&format!(
            "--no-skills\n--no-extensions\n-e\n{}\n",
            extension.canonicalize().unwrap().display()
        )));
        assert!(!trace.contains("--no-context-files") && !trace.contains("--no-mcp"));
    }

    #[test]
    fn pi_preset_and_isolated_argv() {
        let f = Fixture::harnesses();
        output(
            f.run("review", "pi-read")
                .args(["--host", "pi", "--preset", "deliberate"])
                .env("MODE", "pi")
                .env("NECRO_PI_CONTEXT_MODE", "inherited"),
            0,
        );
        let trace = f.trace();
        assert!(trace.contains("-p\n--offline\n--no-session\n--no-mcp\n--no-extensions\n--no-context-files\n--no-skills\n--no-prompt-templates\n--no-approve\n--model\nopenai/gpt-6-luna\n--thinking\noff\n--tools\nread,grep,find,ls\n--append-system-prompt"));
        assert!(trace.contains("\n--\nCarry out"));
    }

    fn cancel_proxy(f: &Fixture) {
        use rustix::process::{Pid, Signal, kill_process, test_kill_process};
        use std::time::{Duration, Instant};
        let mut delegate = f
            .run("reader", "cancel")
            .env("MODE", "cancel")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let ready = loop {
            let line = fs::read_to_string(f.at("trace.ready")).unwrap_or_default();
            if line.ends_with('\n') {
                break line;
            }
            assert!(Instant::now() < deadline, "worker did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        let (url, pid) = ready.trim().split_once(' ').unwrap();
        let worker = Pid::from_raw(pid.parse().unwrap()).unwrap();
        kill_process(Pid::from_child(&delegate), Signal::TERM).unwrap();
        assert_eq!(delegate.wait().unwrap().code(), Some(130));
        assert_eq!(test_kill_process(worker), Err(rustix::io::Errno::SRCH));
        assert!(std::net::TcpStream::connect(url.strip_prefix("http://").unwrap()).is_err());
    }

    #[test]
    fn claude_proxy_layers_allow_inheritance_reset_and_environment_override() {
        let f = Fixture::harnesses();
        let table = FLAT
            .replace("[defaults]", "[defaults]\nspeed = 'fast'")
            .replace(
                "model = \"reader\"",
                "model = \"reader\"\nproxy = \"http://127.0.0.1:8001\"",
            );
        fs::write(
            f.at("table.toml"),
            format!("{table}{HOSTS}\n[hosts.agy.presets.direct.reader]\nproxy = \"\"\n"),
        )
        .unwrap();
        assert_speed_refused(
            f.run("reader", "external")
                .args(["--preset", "direct", "--speed", "fast"])
                .env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:8003"),
        );
        assert!(!f.at("rc-next").exists());
        output(f.run("reader", "inherited").env("MODE", "proxy"), 0);
        assert_eq!(f.trace().lines().last(), Some("http://127.0.0.1:8001"));
        assert_eq!(f.record("inherited").get("speed"), Some(&Value::Null));
        output(
            f.run("reader", "override")
                .env("MODE", "proxy")
                .env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:8002"),
            0,
        );
        assert_eq!(f.trace().lines().last(), Some("http://127.0.0.1:8002"));
        output(
            f.run("reader", "runtime")
                .args(["--preset", "direct"])
                .env("MODE", "proxy")
                .env("CRITX_CLAUDE_PROXY", "claude-code-proxy")
                .env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:8003"),
            0,
        );
        assert_eq!(f.trace().lines().last(), Some("http://127.0.0.1:8003"));
        assert_eq!(f.record("runtime").get("speed"), Some(&Value::Null));
        output(
            f.run("reader", "direct")
                .args(["--preset", "direct"])
                .args(["--model", "codex/test"])
                .env("MODE", "direct")
                .env("CRITX_DELEGATION_SPEED", "ultrafast")
                .env_remove("ANTHROPIC_BASE_URL"),
            0,
        );
        assert_eq!(f.record("direct").get("speed"), Some(&Value::Null));
        install_proxy(&f);
        output(
            f.run("reader", "managed")
                .args(["--preset", "direct"])
                .env("MODE", "proxy")
                .env("CRITX_CLAUDE_PROXY", "claude-code-proxy"),
            0,
        );
        assert_eq!(text(&f.record("managed"), "speed"), Some("fast"));
        assert_eq!(fs::read_to_string(f.at("trace.tier")).unwrap(), "fast");
    }

    fn install_proxy(f: &Fixture) {
        // Prefer a direct interpreter over Apple's xcrun shim, even if the shim comes first.
        let fallback = Path::new("/usr/bin/python3");
        let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("python3"))
            .filter(|path| !cfg!(target_os = "macos") || path != fallback)
            .find(|path| {
                path.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .unwrap_or_else(|| fallback.to_owned());
        symlink(python, f.at("bin/python3")).unwrap();
        let program = f.at("bin/claude-code-proxy");
        fs::write(
            &program,
            r#"#!/bin/sh
exec python3 - "$@" <<'PY'
import os, socket, sys
assert sys.argv[1:3] == ["serve","--port"] and sys.argv[4:] == ["--no-monitor"]
with open(os.environ["TRACE"] + ".tier", "w") as trace:
    trace.write(os.environ.get("CCP_CODEX_SERVICE_TIER", "unset"))
s = socket.socket()
s.bind(("127.0.0.1",int(sys.argv[3])))
s.listen()
while True:
    s.accept()[0].close()
PY
"#,
        )
        .unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn claude_proxy_speed_replaces_or_removes_the_ambient_tier() {
        let f = Fixture::harnesses();
        install_proxy(&f);
        for (speed, tier) in [
            (None, "unset"),
            (Some("standard"), "unset"),
            (Some("fast"), "fast"),
            (Some("ultrafast"), "ultrafast"),
        ] {
            let name = format!("tier-{}", speed.unwrap_or("none"));
            let mut cmd = f.run("reader", &name);
            cmd.env("MODE", "proxy")
                .env("CRITX_CLAUDE_PROXY", "claude-code-proxy")
                .env("CCP_CODEX_SERVICE_TIER", "ambient");
            if let Some(speed) = speed {
                cmd.args(["--speed", speed]);
            }
            output(&mut cmd, 0);
            assert_eq!(fs::read_to_string(f.at("trace.tier")).unwrap(), tier);
            assert_eq!(
                f.record(&name).get("speed"),
                Some(&serde_json::json!(speed))
            );
        }
    }

    #[test]
    fn claude_proxy_starts_on_loopback_and_drops_with_the_worker() {
        let f = Fixture::harnesses();
        install_proxy(&f);
        fs::write(
            f.at("table.toml"),
            FLAT.replace(
                "model = \"reader\"",
                "model = \"codex/gpt-6.3-astra\"\nproxy = \"claude-code-proxy\"",
            ),
        )
        .unwrap();
        output(
            f.run("reader", "proxy")
                .env("MODE", "proxy")
                .env("CRITX_DELEGATION_SPEED", "fast"),
            0,
        );
        assert_eq!(fs::read_to_string(f.at("trace.tier")).unwrap(), "fast");
        let trace = f.trace();
        assert!(
            trace
                .contains("--safe-mode\n--tools\nRead,Grep,Glob\n--allowedTools\nRead\nGrep\nGlob")
        );
        assert!(!trace.contains("--dangerously-skip-permissions"));
        let address = trace
            .lines()
            .last()
            .unwrap()
            .strip_prefix("http://")
            .unwrap();
        assert!(address.starts_with("127.0.0.1:"));
        assert!(std::net::TcpStream::connect(address).is_err());
        cancel_proxy(&f);
        output(
            f.run("reader", "invalid")
                .env("CRITX_CLAUDE_PROXY_URL", "https://example.org:443"),
            1,
        );
    }

    #[test]
    fn read_workers_receive_fixed_scopes_and_records_keep_private_prompts_out()
    -> Result<(), &'static str> {
        let f = Fixture::harnesses();
        output(
            f.run("review", "A Name!!").args([
                "--host",
                "omp",
                "--preset",
                "deep",
                "--model",
                "openai/gpt-6-luna",
                "--effort",
                "minimal",
                "--max-time",
                "2m",
            ]),
            0,
        );
        let trace = f.trace();
        assert!(
            trace.contains("\noff\n")
                && trace.contains("\nread-only\n")
                && trace.contains("--ignore-user-config")
                && trace.contains("openai/gpt-6-luna")
                && trace.contains("model_reasoning_effort=\"minimal\"")
        );
        assert!(!trace.starts_with(f.0.path().to_str().unwrap()));
        let r = f.record("review-a-name");
        assert_eq!(text(&r, "agent"), Some("codex"));
        assert_eq!(text(&r, "host"), Some("omp"));
        assert_eq!(text(&r, "preset"), Some("deep"));
        assert_eq!(text(&r, "preset_source"), Some("cli"));
        assert_eq!(text(&r, "model"), Some("openai/gpt-6-luna"));
        assert_eq!(text(&r, "state"), Some("finished"));
        let brief_hash = format!("{:x}", Sha256::digest(b"private task\r\n"));
        let config_hash = format!(
            "{:x}",
            Sha256::digest(fs::read(f.at("table.toml")).unwrap())
        );
        assert_eq!(text(&r, "brief_sha256"), Some(brief_hash.as_str()));
        assert_eq!(text(&r, "config_sha256"), Some(config_hash.as_str()));
        let dir = f
            .at("rc-next/delegations")
            .join(text(&r, "run").ok_or("missing run name")?);
        assert_eq!(fs::read(dir.join("brief.md")).unwrap(), b"private task\r\n");
        assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o077, 0);
        assert!(text(&r, "started").is_some_and(|s| s.ends_with('Z')));
        assert!(!r.to_string().contains("read-only tools"));
        output(&mut f.run("critic", "independent"), 0);
        let trace = f.trace();
        assert!(
            trace.contains("--profile\ncritx-critic")
                && trace.contains("--no-extensions")
                && trace.contains("--tools\nread,grep,glob,find")
        );
        assert!(!trace.contains("--model") && !trace.contains("yolo"));
        assert!(!f.record("independent").to_string().contains("AoU-1"));
        output(
            f.run("reader", "check")
                .env("CRITX_GUIDELINES", f.at("brief.md")),
            0,
        );
        let trace = f.trace();
        assert!(
            trace.contains("-reader-check\n")
                && trace.contains("\n1\n-p\n")
                && trace.contains("--safe-mode")
                && trace.contains("Read,Grep,Glob")
                && trace.contains("Full rule text:")
        );
        let work = f.at("subject");
        fs::create_dir(&work).unwrap();
        output(
            f.run("vibe_reader", "scope")
                .args(["--cwd", "subject", "--max-time", "2m"])
                .env("CRITX_GUIDELINES", f.at("brief.md")),
            0,
        );
        let trace = f.trace();
        assert!(!trace.starts_with(f.0.path().to_str().unwrap()));
        assert_eq!(trace.lines().nth(1), Some("off"));
        assert!(trace.contains(&format!(
            "--workdir\n{}\n",
            work.canonicalize().unwrap().display()
        )));
        assert!(trace.contains("--output\ntext\n--model\nmistral-5-0-flash\n--thinking\noff"));
        assert!(trace.contains(
            "--time-limit\n120\n--auto-approve\n--enabled-tools\nread_file\n--add-dir\n"
        ));
        assert!(trace.contains(&format!(
            "-vibe_reader-scope\n--add-dir\n{}\n-p\n",
            f.0.path().canonicalize().unwrap().display()
        )));
        assert!(trace.contains("Use read_file for files and briefs"));
        assert!(!trace.contains("--trust"));
        Ok(())
    }

    #[test]
    fn unavailable_review_launcher_never_opens_interactive_vibe() {
        let f = Fixture::harnesses();
        for path in [PathBuf::from("bin/vibe"), f.at("missing"), f.at("brief.md")] {
            let result = f
                .run("vibe_reader", "private")
                .env("CRITX_VIBE_REVIEW_LAUNCHER", path)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&result.stderr).contains("CRITX_VIBE_REVIEW_LAUNCHER"));
            assert!(!f.at("trace").exists());
            assert!(!f.at("rc-next/delegations").exists());
        }
    }

    #[test]
    fn isolated_workers_override_memory_and_skip_non_executables() {
        let f = Fixture::harnesses();
        let shadow = f.at("shadow");
        fs::create_dir(&shadow).unwrap();
        fs::write(shadow.join("omp"), b"not executable").unwrap();
        let path = std::env::join_paths([shadow, f.at("bin")]).unwrap();
        for role in ["review", "reader", "audit", "inspect", "vibe_reader"] {
            output(
                f.run(role, "isolation")
                    .env("MODE", "isolated")
                    .env("PATH", &path)
                    .env("CRITX_HOOKS", "on")
                    .env("CRITX_MEMORY_MODE", "native")
                    .env("CRITX_NATIVE_MEMORY", "on")
                    .env("OMP_MEMORY_BACKEND", "disk"),
                0,
            );
        }
    }

    #[test]
    fn invalid_worker_paths_leave_no_partial_run() {
        use std::ffi::OsStr;
        #[cfg(target_os = "linux")]
        use std::os::unix::ffi::OsStrExt;
        let f = Fixture::harnesses();
        for name in [
            OsStr::new("workspace)"),
            OsStr::new("workspace*"),
            #[cfg(target_os = "linux")]
            OsStr::from_bytes(b"bad-\xff"),
        ] {
            let path = f.0.path().join(name);
            fs::create_dir(&path).unwrap();
            output(f.run("audit", "bad-path").arg("--cwd").arg(path), 2);
        }
        let runs = f.at("rc-next/delegations");
        assert!(!runs.exists() || runs.read_dir().unwrap().next().is_none());
        assert!(!f.at("trace").exists());
    }

    #[test]
    fn configured_paths_start_at_the_workspace() {
        let f = Fixture::harnesses();
        let (_, guard) = prepare_write_worktree(&f);
        let linked = f.at("rc-next/linked");
        fs::write(
            f.at("table.toml"),
            FLAT.replace(
                "[defaults]",
                "[defaults]\nguard_script = 'guard script.py'\nguidelines = 'brief.md'",
            ),
        )
        .unwrap();
        fs::write(linked.join("brief.md"), b"task").unwrap();
        output(f.run("edit", "relative").current_dir(&linked), 0);
        let trace = f.trace();
        for path in [guard, f.at("brief.md")] {
            assert!(trace.contains(path.canonicalize().unwrap().to_str().unwrap()));
        }
    }

    #[test]
    fn codex_daybreak_defaults_off_and_honors_role_setting() {
        let f = Fixture::harnesses();
        output(
            f.run("review", "default")
                .args(["--host", "omp", "--preset", "deep"]),
            0,
        );
        assert!(f.trace().contains("daybreak=false"));
        assert_eq!(
            f.record("default").get("daybreak").and_then(Value::as_bool),
            Some(false)
        );
        fs::write(
            f.at("table.toml"),
            FLAT.replace("[roles.inspect]", "[roles.inspect]\ndaybreak=true"),
        )
        .unwrap();
        output(&mut f.run("inspect", "explicit-on"), 0);
        assert!(f.trace().contains("daybreak=true"));
        assert_eq!(
            f.record("explicit-on")
                .get("daybreak")
                .and_then(Value::as_bool),
            Some(true)
        );
        fs::write(
            f.at("table.toml"),
            FLAT.replace("[roles.inspect]", "[roles.inspect]\ndaybreak=false"),
        )
        .unwrap();
        output(&mut f.run("inspect", "explicit-off"), 0);
        assert!(f.trace().contains("daybreak=false"));
        assert_eq!(
            f.record("explicit-off")
                .get("daybreak")
                .and_then(Value::as_bool),
            Some(false)
        );
    }

    #[test]
    fn quota_fallback_checks_the_lowest_bucket_and_yields_to_explicit_model() {
        let f = Fixture::harnesses();
        for (name, fraction, expected) in [
            ("low", "0.01", "other"),
            ("enough", "0.1", "first"),
            ("unavailable", "null", "other"),
        ] {
            let usage = format!(
                r#"{{"command":{{"data":{{"groups":[{{"name":"testing","buckets":[{{"remaining_fraction":0.9}},{{"remaining_fraction":{fraction}}}]}}]}}}}}}"#
            );
            let launched = f.run("audit", name).env("QUOTA", usage).output().unwrap();
            assert!(launched.status.success());
            let diagnostics = String::from_utf8_lossy(&launched.stderr);
            assert_eq!(
                diagnostics.contains("warning: delegate:"),
                expected == "other"
            );
            assert!(!diagnostics.contains("remaining_fraction"));
            let r = f.record(name);
            assert_eq!(text(&r, "model"), Some(expected));
            assert_eq!(r.get("quota_fallback_from").is_some(), expected == "other");
            let trace = f.trace();
            assert!(
                trace.contains("--sandbox")
                    && trace.contains("write_file(*)")
                    && trace.contains("\noff\n")
            );
        }
        fs::write(
            f.at("table.toml"),
            format!("{FLAT}{HOSTS}\n[hosts.agy.presets.deep.audit]\nmodel = 'pinned'\n"),
        )
        .unwrap();
        output(
            f.run("audit", "preset")
                .args(["--host", "agy", "--preset", "deep"]),
            0,
        );
        let r = f.record("preset");
        assert_eq!(text(&r, "model"), Some("pinned"));
        assert!(r.get("quota_group").is_none());
        let guidelines = f.at("guidelines");
        fs::create_dir_all(guidelines.join("public/agents")).unwrap();
        let rules = guidelines.join("public/agents/all.txt");
        fs::write(&rules, "Rules").unwrap();
        output(
            f.run("audit", "forced")
                .env("CRITX_GUIDELINES", &guidelines)
                .args(["--model", "chosen"]),
            0,
        );
        assert!(f.trace().contains(rules.to_str().unwrap()));
        let r = f.record("forced");
        assert_eq!(text(&r, "model"), Some("chosen"));
        assert!(r.get("quota_group").is_none());
    }

    #[test]
    fn failures_are_terminal_and_historical_records_stay_readable() {
        let f = Fixture::harnesses();
        let result = f
            .run("inspect", "empty")
            .env("MODE", "empty")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("no answer"));
        assert_eq!(text(&f.record("empty"), "state"), Some("failed"));
        let empty_run = text(&f.record("empty"), "run").unwrap().to_owned();
        assert_eq!(
            fs::read_to_string(
                f.at("rc-next/delegations")
                    .join(empty_run)
                    .join("stderr.log")
            )
            .unwrap(),
            "diagnostic\n"
        );
        output(
            f.run("review", "slow")
                .env("MODE", "timeout")
                .args(["--max-time", "1s"]),
            124,
        );
        assert_eq!(
            f.record("slow").get("exit_code").and_then(Value::as_u64),
            Some(124)
        );
        output(f.run("reader", "signal").env("MODE", "signal"), 143);
        assert_eq!(
            f.record("signal").get("exit_code").and_then(Value::as_u64),
            Some(143)
        );
        output(f.run("reader", "error").env("CODE", "17"), 17);
        assert_eq!(
            f.record("error").get("exit_code").and_then(Value::as_u64),
            Some(17)
        );
        let old = f.at("rc-next/delegations/2000-old");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("run.json"), r#"{"format":"critx.delegation-run/1","run":"2000-old","state":"finished","model":"former","effort":"low"}"#).unwrap();
        assert_eq!(text(&f.record("old"), "model"), Some("former"));
        assert_eq!(
            output(f.cli().args(["list", "--limit", "2"]), 0)
                .lines()
                .count(),
            2
        );
        assert!(output(f.cli().arg("list"), 0).contains("former"));
        output(f.cli().args(["status", "20"]), 2);
        output(f.cli().args(["status", "absent"]), 2);
    }

    #[test]
    fn writes_check_real_worktree_and_guard_before_creating_records() {
        let f = Fixture::harnesses();
        let (primary, guard) = prepare_write_worktree(&f);
        for (agent, flag) in [
            ("omp", "--approval-mode\nyolo"),
            ("agy", "--dangerously-skip-permissions"),
            ("codex", "danger-full-access"),
            ("vibe", "--trust"),
            ("pi", "--no-approve"),
            ("claude", "--dangerously-skip-permissions"),
        ] {
            fs::write(
                f.at("table.toml"),
                FLAT.replace("[roles.edit]", &format!("[roles.edit]\nagent='{agent}'")),
            )
            .unwrap();
            let mut cmd = f.run("edit", agent);
            cmd.args(["--cwd", "rc-next/linked"])
                .env("GIT_DIR", primary.join(".git"))
                .env("GIT_WORK_TREE", &primary)
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "example.name")
                .env("GIT_CONFIG_VALUE_0", "bad");
            cmd.env("CRITX_GUARD_SCRIPT", &guard);
            if agent == "claude" {
                cmd.env("MODE", "proxy")
                    .env("CRITX_CLAUDE_PROXY_URL", "http://127.0.0.1:4343");
            }
            if agent == "omp" || agent == "codex" {
                cmd.env("MODE", "commit");
            }
            if agent == "codex" {
                cmd.env("CACHE_RUNS", f.at("rc-next/delegations"))
                    .env("CACHE_CREATED", f.at("cache-created"));
            }
            output(&mut cmd, 0);
            let trace = f.trace();
            assert!(
                trace.contains(flag) && trace.contains("AoU-6") && trace.contains("never push")
            );
            assert!(trace.contains("guard script.py' --memory-mib 8192 --seconds 1800 -- cargo"));
            assert!(!trace.contains("Leave edits uncommitted"));
            if agent == "pi" || agent == "claude" {
                assert!(
                    trace.starts_with(
                        f.at("rc-next/linked")
                            .canonicalize()
                            .unwrap()
                            .to_str()
                            .unwrap()
                    )
                );
                assert!(!trace.contains("--safe-mode") && !trace.contains("--tools"));
                if agent == "pi" {
                    assert!(trace.contains("-p\n--offline\n--no-session\n--no-skills\n--no-extensions\n--no-prompt-templates\n--no-approve\n--model\nworker\n--thinking\nhigh"));
                } else {
                    assert!(trace.contains("http://127.0.0.1:4343"));
                }
            }
            if agent == "codex" {
                assert!(trace.contains("daybreak=false"));
            }
            let record = f.record(&format!("edit-{agent}"));
            assert!(text(&record, "head_after").is_some());
            if agent == "omp" || agent == "codex" {
                assert_ne!(text(&record, "head_before"), text(&record, "head_after"));
                assert!(
                    record
                        .pointer("/commits/0")
                        .and_then(Value::as_str)
                        .is_some_and(|message| message.contains("fixture change"))
                );
            }
            if agent == "codex" {
                let run = text(&record, "run").unwrap();
                assert_eq!(
                    fs::read_to_string(f.at("cache-created"))
                        .unwrap()
                        .trim_end(),
                    f.at("rc-next/delegations").join(run).to_str().unwrap()
                );
                assert!(
                    !f.at("rc-next/delegations")
                        .join(run)
                        .join("target")
                        .exists()
                );
            }
        }
        assert_codex_sandbox(&f);
    }

    fn prepare_write_worktree(f: &Fixture) -> (PathBuf, PathBuf) {
        git(f.0.path(), &["init", "-q", "-b", "main", "rc-next/main"]);
        let primary = f.at("rc-next/main");
        git(
            &primary,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        );
        git(
            &primary,
            &["worktree", "add", "-q", "-b", "edit", "../linked"],
        );
        git(
            &primary,
            &["worktree", "add", "-q", "-b", "outside", "../../outside"],
        );
        let guard = f.at("guard script.py");
        fs::write(&guard, "").unwrap();
        for cwd in ["rc-next/main", "rc-next", "outside"] {
            output(
                f.run("edit", "wrong")
                    .args(["--cwd", cwd])
                    .env("CRITX_GUARD_SCRIPT", &guard),
                2,
            );
        }
        output(
            f.run("edit", "no-guard").args(["--cwd", "rc-next/linked"]),
            2,
        );
        fs::write(
            f.at("table.toml"),
            FLAT.replace("[roles.edit]", "[roles.edit]\nagent='codex'"),
        )
        .unwrap();
        output(
            f.run("edit", "codex-no-guard")
                .args(["--cwd", "rc-next/linked"]),
            2,
        );
        assert!(!f.at("rc-next/delegations").exists());
        assert!(!f.at("trace").exists());
        (primary, guard)
    }

    fn assert_codex_sandbox(f: &Fixture) {
        fs::write(
            f.at("table.toml"),
            FLAT.replace("[roles.edit]", "[roles.edit]\nagent='codex'\nsandbox=true"),
        )
        .unwrap();
        output(
            f.run("edit", "codex-sandbox")
                .args(["--cwd", "rc-next/linked"]),
            0,
        );
        let trace = f.trace();
        assert!(trace.contains("workspace-write") && trace.contains("Leave edits uncommitted"));
        assert!(!trace.contains("danger-full-access") && !trace.contains("guard script.py"));
    }

    #[test]
    fn implicit_state_stays_outside_normal_and_bare_repositories() {
        let f = Fixture::harnesses();
        git(f.0.path(), &["init", "-q", "repo"]);
        git(f.0.path(), &["init", "-q", "--bare", "bare"]);
        let standalone = || {
            let mut c = f.run("review", "private");
            c.env_remove("CRITX_WORKSPACE").args(["--cwd", "repo"]);
            c
        };
        for path in ["repo/cache", "bare/objects/cache", "repo/.git/cache"] {
            output(standalone().env("XDG_STATE_HOME", f.at(path)), 2);
            assert!(!f.at(path).exists());
        }
        output(
            standalone()
                .env("XDG_STATE_HOME", "relative")
                .env("HOME", f.0.path()),
            0,
        );
        assert!(f.at(".local/state/critx/delegations").is_dir());
        assert!(!f.at("relative").exists());
    }
}
