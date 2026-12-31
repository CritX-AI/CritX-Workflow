#![cfg(feature = "cli")]
mod git_env;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .envs(git_env::ENV)
        .current_dir(repo)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .map_err(|error| format!("could not run git {args:?}; put Git on PATH: {error}"))?;
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}
fn commit(repo: &Path) -> Result<()> {
    git(repo, &["add", "."])?;
    git(repo, &["commit", "-qm", "fixture"])
}

fn copy_source_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_source_tree(&path, &target)?;
        } else if kind.is_file() {
            fs::copy(&path, &target)?;
        } else {
            return Err(format!("unsupported policy source entry: {}", path.display()).into());
        }
    }
    Ok(())
}

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const LINT: &str = "[workspace.lints.clippy]\ntodo = \"deny\"\nunwrap_used = \"warn\"\n";

fn policy_fixture(consumer: &Path) -> Result<std::path::PathBuf> {
    let policy = consumer.join("policy");
    fs::create_dir_all(policy.join("lints"))?;
    fs::create_dir_all(policy.join("chapters"))?;
    fs::write(policy.join("lints/workspace-lints.toml"), LINT)?;
    fs::write(policy.join("chapters/use.md"), "chapter")?;
    fs::write(
        policy.join("classes.json"),
        br#"{"classes":[{"id":"J-TEST"}]}"#,
    )?;
    fs::write(policy.join("guidelines.json"),json!({"format":"critx.guidelines/2","version":"1.0.0","records":{"justifications":"classes.json"},"lints":"lints/workspace-lints.toml","chapters":["chapters/use.md"]}).to_string())?;
    git(&policy, &["init", "-q", "--template="])?;
    commit(&policy)?;
    Ok(policy)
}

fn update(consumer: &Path, check: bool) -> Result<Value> {
    update_from(consumer, Path::new("policy"), check)
}

fn update_from(consumer: &Path, source: &Path, check: bool) -> Result<Value> {
    let mut c = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
    c.envs(git_env::ENV);
    c.current_dir(consumer)
        .args(["guidelines", "update", "--from"])
        .arg(source);
    if check {
        c.arg("--check");
    }
    let output = c.output()?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

const WORKSPACE: &str =
    "[workspace.lints.clippy]\npedantic={level='warn',priority=-1}\ntodo='deny'\n";
const ADJUSTMENT: &str = "[workspace.metadata.critx-guidelines.binary-only.lints.clippy]\npedantic={level='allow',priority=-1}\n";
const ADJUSTED: &str = "[lints.clippy]\npedantic={level='allow',priority=-1}\ntodo='deny'\n";
const PACKAGE: &str = "[package]\nname='example'\nversion='1.0.0'\n";

fn member_fixture(root: &Path, adjustment: &str) -> Result<std::path::PathBuf> {
    let policy = policy_fixture(root)?;
    fs::write(
        policy.join("lints/workspace-lints.toml"),
        format!("{WORKSPACE}{adjustment}"),
    )?;
    commit(&policy)?;
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nmembers=['app']\n{WORKSPACE}"),
    )?;
    fs::create_dir_all(root.join("app/src"))?;
    Ok(root.join("app/Cargo.toml"))
}

#[test]
fn binary_member_can_copy_either_baseline_and_declare_a_further_deviation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let manifest = member_fixture(root, ADJUSTMENT)?;
    fs::write(root.join("app/src/main.rs"), "fn main() {}")?;
    let deviation = "[package.metadata.critx-guidelines.deviations.clippy.pedantic]\nvalue='deny'\nreason='J-TEST: exercise all pedantic checks'\n";
    let plain = WORKSPACE.replace("workspace.lints", "lints");
    for settings in [
        ADJUSTED.to_owned(),
        format!(
            "{deviation}{}",
            ADJUSTED.replace("{level='allow',priority=-1}", "'deny'")
        ),
        plain.clone(),
        "[lints]\nworkspace=true\n".to_owned(),
    ] {
        let text = format!("{PACKAGE}{settings}");
        fs::write(&manifest, &text)?;
        for check in [false, true] {
            let result = update(root, check)?;
            assert_eq!(result.get("ok"), Some(&json!(true)), "{result}");
            assert_eq!(fs::read_to_string(&manifest)?, text);
        }
    }
    for copy in [plain.as_str(), ADJUSTED] {
        let workspace = format!("[workspace]\nmembers=['app']\n{WORKSPACE}");
        fs::write(
            root.join("Cargo.toml"),
            workspace.replace("todo='deny'", "todo='warn'"),
        )?;
        fs::write(
            &manifest,
            format!("{PACKAGE}{}", copy.replace("todo='deny'", "todo='warn'")),
        )?;
        let result = update(root, false)?;
        assert_eq!(result.get("ok"), Some(&json!(true)), "{result}");
        let updated = fs::read_to_string(&manifest)?;
        assert_eq!(updated.contains("allow"), copy == ADJUSTED);
        assert_eq!(update(root, true)?, result);
    }
    Ok(())
}

#[test]
fn binary_adjustment_must_lower_an_existing_workspace_setting() -> Result<()> {
    for (group, lint, value) in [
        ("rust", "unsafe_code", "'forbid'"),
        ("clippy", "todo", "'forbid'"),
        ("clippy", "todo", "'deny'"),
        ("clippy", "pedantic", "'allow'"),
        ("clippy", "todo", "{level='warn',check-cfg=[]}"),
    ] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let adjustment = format!(
            "[workspace.metadata.critx-guidelines.binary-only.lints.{group}]\n{lint}={value}\n"
        );
        let manifest = member_fixture(root, &adjustment)?;
        fs::write(manifest, format!("{PACKAGE}[lints]\nworkspace=true\n"))?;
        for check in [true, false] {
            let result = update(root, check)?;
            let error = result
                .pointer("/error/message")
                .and_then(Value::as_str)
                .ok_or("expected policy refusal")?;
            assert!(error.contains(&format!(
                "{group}.{lint}: a binary-only adjustment may only lower a workspace lint setting"
            )), "{error}");
            assert!(!root.join("critx-guidelines.lock").exists());
        }
    }
    Ok(())
}

#[test]
fn only_packages_without_a_library_target_get_the_adjustment() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let manifest = member_fixture(root, ADJUSTMENT)?;
    let main = root.join("app/src/main.rs");
    let lib = root.join("app/src/lib.rs");
    fs::write(&lib, "")?;
    fs::write(root.join("app/alternate.rs"), "")?;
    for (extra, binary, default_lib, accepted) in [
        ("", false, true, false),
        ("", true, true, false),
        ("autolib=false\n", true, true, true),
        (
            "autolib=false\n[lib]\npath='alternate.rs'\n",
            true,
            false,
            false,
        ),
    ] {
        if binary {
            fs::write(&main, "fn main() {}")?;
        }
        if !default_lib {
            fs::remove_file(&lib)?;
        }
        fs::write(&manifest, format!("{PACKAGE}{extra}{ADJUSTED}"))?;
        for check in [false, true] {
            let result = update(root, check)?;
            assert_eq!(result.get("ok"), Some(&json!(accepted)), "{result}");
            if !accepted {
                let error = result
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .ok_or("expected difference")?;
                assert!(
                    error.contains("library baseline") && error.contains("clippy.pedantic"),
                    "{error}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn without_a_policy_adjustment_binary_members_compare_against_the_workspace_copy() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let manifest = member_fixture(root, "")?;
    fs::write(root.join("app/src/main.rs"), "fn main() {}")?;
    fs::write(manifest, format!("{PACKAGE}{ADJUSTED}"))?;
    for check in [false, true] {
        let result = update(root, check)?;
        let error = result
            .pointer("/error/message")
            .and_then(Value::as_str)
            .ok_or("expected difference")?;
        assert!(
            error.contains("binary-only baseline")
                && error.contains("clippy.pedantic")
                && error.contains("warn"),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn ac_10_3_normative_digest_and_member_deviation_survive_a_chapter_edit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let policy = policy_fixture(tmp.path())?;
    let root = tmp.path().join("consumer");
    fs::create_dir(&root)?;
    let consumer = root.as_path();
    let update = |check| update_from(consumer, Path::new("../policy"), check);
    fs::create_dir(consumer.join("member"))?;
    fs::write(
        consumer.join("Cargo.toml"),
        format!("[workspace]\nmembers=['member']\n{LINT}"),
    )?;
    let member = consumer.join("member/Cargo.toml");
    let declared = "[package]\nname='fixture'\nversion='1.0.0'\n[package.metadata.critx-guidelines.deviations.clippy]\nunwrap_used={value=\"deny\",reason='J-TEST: fixture only',authority='test policy',revisit='fixture changes'}\n[lints.clippy]\ntodo = \"deny\"\nunwrap_used = \"deny\"\n";
    for reason in ["fixture", "J-UNKNOWN: fixture", "J-TEST: "] {
        fs::write(&member, declared.replace("J-TEST: fixture only", reason))?;
        assert!(
            update(false)?
                .pointer("/error/message")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("justification class"))
        );
    }
    fs::write(&member, declared)?;
    let first = update(false)?;
    assert_eq!(first.get("ok"), Some(&json!(true)), "{first}");
    git(consumer, &["init", "-q", "--template=", "-b", "main"])?;
    commit(consumer)?;
    git(
        consumer,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    )?;
    fs::write(policy.join("chapters/use.md"), "corrected")?;
    assert_eq!(first, update(true)?);
    commit(&policy)?;
    let next = update(false)?;
    assert_eq!(next.get("ok"), Some(&json!(true)), "{next}");
    for (field, unchanged) in [
        ("/result/commit", false),
        ("/result/policy_sha256", true),
        ("/result/inventory_sha256", false),
    ] {
        let before = first.pointer(field).and_then(Value::as_str).ok_or(field)?;
        let after = next.pointer(field).and_then(Value::as_str).ok_or(field)?;
        assert_eq!(before == after, unchanged, "{field}");
    }
    let quick = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .current_dir(consumer)
        .env("XDG_CONFIG_HOME", tmp.path().join("config"))
        .env("XDG_STATE_HOME", tmp.path().join("state"))
        .args(["work", "quick", "--work-id", "chapter"])
        .output()?;
    let refused: Value = serde_json::from_slice(&quick.stdout)?;
    assert_eq!(quick.status.code(), Some(2), "{refused}");
    let reason = refused
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected policy classification")?;
    assert!(
        reason.contains("plan required") && reason.contains("policy input: critx-guidelines.lock"),
        "{reason}"
    );
    let text = fs::read_to_string(&member)?;
    let mut document: toml_edit::DocumentMut = text.parse()?;
    let clippy = document
        .get_mut("lints")
        .and_then(|t| t.get_mut("clippy"))
        .ok_or("missing clippy settings")?;
    assert_eq!(
        clippy.get("unwrap_used").and_then(toml_edit::Item::as_str),
        Some("deny")
    );
    *clippy.get_mut("todo").ok_or("missing todo lint")? = toml_edit::value("warn");
    *clippy
        .get_mut("unwrap_used")
        .ok_or("missing unwrap_used lint")? = toml_edit::value("allow");
    fs::write(&member, document.to_string())?;
    let lock = consumer.join("critx-guidelines.lock");
    fs::write(&lock, "old lock")?;
    let refusal = update(true)?;
    let message = refusal
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected lint difference")?;
    assert!(message.contains("clippy.todo") && message.contains("clippy.unwrap_used"));
    assert!(message.contains("member/Cargo.toml") || message.contains(r"member\Cargo.toml"));
    assert!(message.contains("package.metadata.critx-guidelines.deviations"));
    assert_eq!(update(false)?.get("ok"), Some(&Value::Bool(false)));
    assert_eq!(fs::read_to_string(member)?, document.to_string());
    assert_eq!(fs::read_to_string(lock)?, "old lock");
    Ok(())
}

#[test]
fn standalone_package_refuses_undeclared_lint_deviation_on_update() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    policy_fixture(root)?;
    let manifest = root.join("Cargo.toml");
    let original =
        format!("{PACKAGE}[workspace]\n[lints.clippy]\ntodo='warn'\nunwrap_used='warn'\n");
    fs::write(&manifest, &original)?;

    let refusal = update(root, false)?;
    assert_eq!(refusal.get("ok"), Some(&json!(false)));
    let message = refusal
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected lint difference")?;
    assert!(message.contains("clippy.todo"), "{message}");
    assert_eq!(fs::read_to_string(manifest)?, original);
    assert!(!root.join("critx-guidelines.lock").try_exists()?);
    Ok(())
}

#[test]
fn single_package_updates_both_tables_before_the_lock() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    policy_fixture(root)?;
    let manifest = root.join("Cargo.toml");
    let lock = root.join("critx-guidelines.lock");
    let old = "[package]\nname='example'\nversion='1.0.0'\n[workspace]\n[workspace.lints.clippy]\ntodo='warn'\n[lints.clippy]\ntodo='warn'\n";
    fs::write(&manifest, old)?;
    let stale = update(root, true)?;
    let message = stale
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected refusal")?;
    assert!(
        message.contains("Cargo.toml")
            && message.contains("clippy.todo")
            && message.contains("critx-guidelines.lock")
    );
    fs::create_dir(&lock)?;
    assert_eq!(update(root, false)?.get("ok"), Some(&Value::Bool(false)));
    assert_eq!(fs::read_to_string(&manifest)?, old);
    fs::remove_dir(lock)?;
    #[cfg(target_os = "linux")]
    let watch = {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        inotify::add_watch(&fd, root, WatchFlags::MOVED_TO)?;
        fd
    };
    let result = update(root, false)?;
    assert_eq!(result.get("ok"), Some(&Value::Bool(true)), "{result}");
    #[cfg(target_os = "linux")]
    {
        let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = rustix::fs::inotify::Reader::new(watch, &mut buffer);
        for name in ["Cargo.toml", "critx-guidelines.lock"] {
            assert_eq!(
                events.next()?.file_name().map(std::ffi::CStr::to_bytes),
                Some(name.as_bytes())
            );
        }
    }
    let updated: toml_edit::DocumentMut = fs::read_to_string(manifest)?.parse()?;
    for row in [
        updated.get("lints"),
        updated.get("workspace").and_then(|v| v.get("lints")),
    ] {
        assert_eq!(
            row.and_then(|v| v.get("clippy"))
                .and_then(|v| v.get("todo"))
                .and_then(toml_edit::Item::as_str),
            Some("deny")
        );
    }
    assert_eq!(update(root, true)?, result);
    Ok(())
}

#[test]
fn manifest_free_consumer_checks_the_committed_policy_without_adding_lints() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let policy = policy_fixture(root)?;
    let lock = root.join("critx-guidelines.lock");
    fs::create_dir(root.join("rust"))?;
    fs::write(root.join("rust/Cargo.toml"), "[workspace]\n")?;
    let first = update(root, false)?;
    assert_eq!(first.get("ok"), Some(&Value::Bool(true)), "{first}");
    assert!(
        first
            .pointer("/result/lints")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("not checked"))
    );
    assert_eq!(first, update(root, true)?);
    let prior = fs::read(&lock)?;
    fs::write(policy.join("chapters/use.md"), "new chapter")?;
    commit(&policy)?;
    let stale = update(root, true)?;
    assert!(
        stale
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("critx-guidelines.lock"))
    );
    assert_eq!(fs::read(&lock)?, prior);
    fs::remove_file(policy.join("chapters/use.md"))?;
    commit(&policy)?;
    let refusal = update(root, false)?;
    assert!(
        refusal
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("chapters/use.md"))
    );
    assert_eq!(fs::read(lock)?, prior);
    assert!(!root.join("Cargo.toml").exists());
    Ok(())
}

#[test]
fn operator_selects_a_sibling_or_absolute_checkout() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = policy_fixture(tmp.path())?;
    let consumer = tmp.path().join("consumer");
    fs::create_dir(&consumer)?;
    let first = update_from(&consumer, Path::new("../policy"), false)?;
    assert_eq!(first.get("ok"), Some(&json!(true)), "{first}");
    assert_eq!(update_from(&consumer, &source, true)?, first);
    #[cfg(unix)]
    {
        fs::rename(source.join("lints"), source.join("original"))?;
        std::os::unix::fs::symlink("original", source.join("lints"))?;
        let refused = update_from(&consumer, &source, true)?;
        assert_eq!(refused.get("ok"), Some(&json!(false)), "{refused}");
        commit(&source)?;
        let refused = update_from(&consumer, &source, true)?;
        assert_eq!(refused.get("ok"), Some(&json!(false)), "{refused}");
    }
    Ok(())
}

#[test]
fn declared_members_respect_components_and_excludes_not_default_members() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    policy_fixture(root)?;
    let nested = "crates/critx-runners/catalog/fixtures/rust-smoke";
    let other_workspace = "crates/critx-review/proofs/kani";
    fs::create_dir_all(root.join("crates/other"))?;
    for path in [nested, other_workspace, "crates/excluded"] {
        fs::create_dir_all(root.join(path))?;
        fs::write(root.join(path).join("Cargo.toml"), "[workspace]\n")?;
    }
    fs::write(
        root.join("crates/critx-runners/Cargo.toml"),
        "lints = { workspace = true }\n",
    )?;
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        format!(
            "[workspace]\nmembers=['crates/*']\nexclude=['crates/excluded','{nested}']\ndefault-members=['crates/critx-runners']\n{LINT}"
        ),
    )?;
    let member = root.join("crates/other/Cargo.toml");
    fs::write(&member, "[package]\nname='other'\n")?;
    assert!(
        update(root, false)?
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("other"))
    );
    fs::write(member, "lints = { workspace = true }\n")?;
    assert_eq!(update(root, false)?.get("ok"), Some(&json!(true)));
    fs::write(manifest, "[package]\nname='single'\n")?;
    let refused = update(root, false)?;
    let reason = refused
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected single-crate instructions")?;
    assert!(
        reason.contains("[workspace]")
            && reason.contains("[workspace.lints]")
            && reason.contains("[lints] workspace = true")
    );
    Ok(())
}

#[test]
fn guidelines_checkout_matches_its_bound_inventory_entries() -> Result<()> {
    fn named(value: &Value, key: &str) -> bool {
        match value {
            Value::String(s) => s == key,
            Value::Array(a) => a.iter().any(|v| named(v, key)),
            Value::Object(m) => m.values().any(|v| named(v, key)),
            _ => false,
        }
    }
    let tmp = tempfile::tempdir()?;
    git(tmp.path(), &["--version"])?;
    let source = if let Some(path) = std::env::var_os("CRITX_GUIDELINES_SOURCE") {
        std::path::PathBuf::from(path)
    } else {
        let sibling = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../critx-guidelines");
        if !sibling.try_exists()? {
            eprintln!("skipped: no sibling critx-guidelines checkout or CRITX_GUIDELINES_SOURCE");
            return Ok(());
        }
        sibling
    };
    let source = if source.join(".git").try_exists()? {
        source
    } else {
        // A source export has the policy bytes but no committed blobs for the CLI to read.
        let fixture = tmp.path().join("policy");
        copy_source_tree(&source, &fixture)?;
        git(&fixture, &["init", "-q", "--template="])?;
        commit(&fixture)?;
        fixture
    };
    let result = update_from(tmp.path(), &source.canonicalize()?, false)?;
    // This invocation selects committed objects. A checkout can simultaneously carry a
    // different working-tree index and inventory under review.
    let rev = result
        .pointer("/result/commit")
        .and_then(Value::as_str)
        .ok_or("commit")?;
    let committed = |name| -> Result<Value> {
        let out = Command::new("git")
            .envs(git_env::ENV)
            .current_dir(&source)
            .args([
                "--no-replace-objects",
                "cat-file",
                "blob",
                &format!("{rev}:{name}"),
            ])
            .output()?;
        assert!(out.status.success(), "missing committed {name}");
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let index = committed("guidelines.json")?;
    let cert = committed("cert-input.json")?;
    let entries = cert
        .get("entries")
        .and_then(Value::as_array)
        .ok_or("missing CERT inventory")?;
    let mut normative = Vec::new();
    for field in [
        "/records/rules",
        "/records/justifications",
        "/records/verification",
        "/release_policy",
        "/profiles",
        "/lints",
        "/checks/policy",
        "/upstream/file",
        "/upstream/decisions",
    ] {
        normative.push(index.pointer(field).ok_or(field)?);
    }
    for field in ["policy_sha256", "inventory_sha256"] {
        let selected: Vec<_> = entries
            .iter()
            .filter(|row| {
                row.get("key").and_then(Value::as_str).is_some_and(|key| {
                    if field == "policy_sha256" {
                        normative.iter().any(|v| named(v, key))
                    } else {
                        key == "guidelines.json" || named(&index, key)
                    }
                })
            })
            .collect();
        let bytes = critx_wire::canonical_json_bytes(
            &json!({"entries":selected,"format":"critx.inventory/1"}),
        )?;
        assert_eq!(
            result.pointer(&format!("/result/{field}")),
            Some(&json!(critx_wire::sha256_hex(&bytes))),
            "{result}"
        );
    }
    Ok(())
}

#[test]
fn working_tree_binds_uncommitted_index_policy_and_chapters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let consumer = dir.path();
    let policy = policy_fixture(consumer)?;
    let committed = update(consumer, false)?;
    let index = policy.join("guidelines.json");
    let mut document: Value = serde_json::from_slice(&fs::read(&index)?)?;
    *document.get_mut("version").ok_or("version")? = json!("1.3.0");
    *document
        .pointer_mut("/records/justifications")
        .ok_or("classes")? = json!("new.json");
    fs::write(&index, serde_json::to_vec(&document)?)?;
    let classes = policy.join("new.json");
    fs::write(&classes, br#"{"classes":[{"id":"J-NEW"}]}"#)?;
    assert_eq!(update(consumer, true)?, committed);
    let read = |check: bool| -> Result<Value> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
        cmd.current_dir(consumer).envs(git_env::ENV).args([
            "guidelines",
            "update",
            "--from",
            "policy",
            "--working-tree",
        ]);
        if check {
            cmd.arg("--check");
        }
        Ok(serde_json::from_slice(&cmd.output()?.stdout)?)
    };
    let locked = read(false)?;
    assert_eq!(locked.pointer("/result/working_tree"), Some(&json!(true)));
    assert_eq!(locked.pointer("/result/version"), Some(&json!("1.3.0")));
    assert_eq!(
        locked.pointer("/result/commit"),
        committed.pointer("/result/commit")
    );
    assert_eq!(read(true)?, locked);
    let path = consumer.join("critx-guidelines.lock");
    let expected = fs::read(&path)?;
    fs::write(policy.join("chapters/use.md"), "changed")?;
    assert_eq!(read(true)?.get("ok"), Some(&json!(false)));
    assert_eq!(fs::read(&path)?, expected);
    let edited = read(false)?;
    assert_ne!(
        edited.pointer("/result/inventory_sha256"),
        locked.pointer("/result/inventory_sha256")
    );
    assert_eq!(
        edited.pointer("/result/policy_sha256"),
        locked.pointer("/result/policy_sha256")
    );
    fs::write(&classes, br#"{"classes":[{"id":"J-OTHER"}]}"#)?;
    assert_ne!(
        read(false)?.pointer("/result/policy_sha256"),
        locked.pointer("/result/policy_sha256")
    );
    fs::remove_file(&classes)?;
    assert_eq!(read(false)?.get("ok"), Some(&json!(false)));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("classes.json", &classes)?;
        assert_eq!(read(false)?.get("ok"), Some(&json!(false)));
    }
    Ok(())
}

#[cfg(feature = "mcp")]
mod mcp_client;

#[cfg(feature = "mcp")]
#[tokio::test]
async fn working_tree_mcp_is_rooted_and_checks_the_same_lock() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let source = policy_fixture(&root)?;
    fs::write(source.join("chapters/use.md"), "uncommitted")?;
    let (client, mut child) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], &root).await?;
    for missing in ["../missing", "no-such-source/policy"] {
        let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(&root)
            .envs(git_env::ENV)
            .args(["guidelines", "update", "--from", missing, "--working-tree"])
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        let cli: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(cli, update_from(&root, Path::new(missing), false)?);
        let (body, error) = mcp_client::called(
            &client,
            "critx_workflow_guidelines_update",
            json!({"from":missing,"working_tree":true}),
        )
        .await?;
        assert!(error);
        assert_eq!(cli, serde_json::from_str::<Value>(&body)?);
    }
    let tool = "critx_workflow_guidelines_update";
    let args = json!({"from":"policy","working_tree":true});
    let (result, error) = mcp_client::called(&client, tool, args).await?;
    assert!(!error, "{result}");
    assert_eq!(
        serde_json::from_str::<Value>(&result)?.pointer("/result/working_tree"),
        Some(&json!(true))
    );
    let args = json!({"from":"policy","working_tree":true,"check":true});
    assert!(!mcp_client::called(&client, tool, args.clone()).await?.1);
    fs::write(source.join("chapters/use.md"), "changed again")?;
    assert!(mcp_client::called(&client, tool, args).await?.1);
    assert!(
        mcp_client::called(
            &client,
            tool,
            json!({"from":"../policy","working_tree":true})
        )
        .await?
        .1
    );
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

#[test]
fn working_tree_accepts_absolute_temporary_parents_and_refuses_checkout_links() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let checkout = policy_fixture(tmp.path())?;
    let update = |path: &Path| -> Result<Value> {
        let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(tmp.path())
            .envs(git_env::ENV)
            .args(["guidelines", "update", "--working-tree", "--from"])
            .arg(path)
            .output()?;
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    assert_eq!(update(&checkout)?.get("ok"), Some(&json!(true)));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&checkout, tmp.path().join("alias"))?;
        assert_eq!(update(Path::new("alias"))?.get("ok"), Some(&json!(false)));
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("linked-parent"))?;
        assert_eq!(
            update(Path::new("linked-parent/policy"))?.get("ok"),
            Some(&json!(false))
        );
    }
    Ok(())
}

/// Verifies: AC-12-1.
#[test]
fn init_selects_committed_guidelines_and_overlay_updates_only_the_lock() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let policy = policy_fixture(&base)?;
    let project = base.join("project");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .envs(git_env::ENV)
            .env_remove("CRITX_OVERLAY_DIR")
            .arg("--root")
            .arg(&project)
            .args(args)
            .arg(&policy)
            .output()
    };
    let result = run(&[
        "project",
        "init",
        "--lang",
        "rust",
        "--domain",
        "tool",
        "--guidelines",
    ])?;
    assert!(result.status.success(), "{result:?}");
    let lock = fs::read(project.join("critx-guidelines.lock"))?;
    let recipe: Value =
        serde_json::from_slice(&fs::read(project.join("verification-recipe.json"))?)?;
    assert_eq!(
        recipe.get("guidelines_policy_sha256"),
        serde_json::from_slice::<Value>(&lock)?.get("policy_sha256")
    );
    let overlay = base.join("overlay");
    fs::write(project.join("Cargo.toml"), "unrelated manifest")?;
    let result = run(&[
        "--overlay",
        overlay.to_str().ok_or("overlay")?,
        "guidelines",
        "update",
        "--from",
    ])?;
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(overlay.join("critx-guidelines.lock"))?, lock);
    assert_eq!(
        fs::read_to_string(project.join("Cargo.toml"))?,
        "unrelated manifest"
    );
    Ok(())
}

#[test]
fn nested_workspace_lints_are_checked_and_updated() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let policy = policy_fixture(root)?;
    fs::write(
        policy.join("lints/workspace-lints.toml"),
        format!("{WORKSPACE}{ADJUSTMENT}"),
    )?;
    commit(&policy)?;
    let manifest = format!("[workspace]\nmembers=[]\n{WORKSPACE}");
    let stale = manifest.replace("todo='deny'", "todo='warn'");
    let stale_root = stale.replace("[workspace]", "[workspace]\nexclude=['isolated/demo']");
    fs::write(root.join("Cargo.toml"), &stale_root)?;
    for dir in ["extensions/regen-inspector", "fixtures/other"] {
        fs::create_dir_all(root.join(dir))?;
        fs::write(root.join(dir).join("Cargo.toml"), &stale)?;
    }
    let skipped = ["tests/support/lint-demo", "isolated/demo"];
    for dir in skipped {
        fs::create_dir_all(root.join(dir))?;
        fs::write(root.join(dir).join("Cargo.toml"), "[workspace]\n")?;
    }
    fs::create_dir_all(root.join("guide/src"))?;
    fs::write(root.join("guide/src/main.rs"), "fn main() {}")?;
    let guide = root.join("guide/Cargo.toml");
    let package = "[package]\nname='guide'\nversion='1.0.0'\n[workspace]\nresolver='3'\n";
    let expected = format!("{package}{ADJUSTED}");
    let undeclared = expected.replace("todo='deny'", "todo='allow'");
    fs::write(&guide, &undeclared)?;
    assert_eq!(update(root, false)?.get("ok"), Some(&json!(false)));
    assert_eq!(fs::read_to_string(&guide)?, undeclared);
    assert_eq!(fs::read_to_string(root.join("Cargo.toml"))?, stale_root);

    let copied = expected.replace("todo='deny'", "todo='warn'");
    fs::write(&guide, &copied)?;
    let result = update(root, true)?;
    let message = result
        .pointer("/error/message")
        .and_then(Value::as_str)
        .ok_or("expected stale guide lints")?;
    assert!(
        message.contains("guide/Cargo.toml") || message.contains(r"guide\Cargo.toml"),
        "{message}"
    );
    assert_eq!(fs::read_to_string(&guide)?, copied);
    assert_eq!(update(root, false)?.get("ok"), Some(&json!(true)));
    assert_eq!(update(root, true)?.get("ok"), Some(&json!(true)));
    for (path, target) in [
        (guide, expected),
        (root.join("extensions/regen-inspector/Cargo.toml"), manifest),
    ] {
        assert_eq!(
            toml::from_str::<toml::Table>(&fs::read_to_string(path)?)?,
            toml::from_str::<toml::Table>(&target)?
        );
    }
    for dir in skipped {
        assert_eq!(
            fs::read_to_string(root.join(dir).join("Cargo.toml"))?,
            "[workspace]\n"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("fixtures/other/Cargo.toml"))?,
        stale
    );
    Ok(())
}
