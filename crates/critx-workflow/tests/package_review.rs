#![cfg(feature = "cli")]
mod git_env;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

fn run(root: &Path, args: &[&str]) -> Result<Output> {
    let state = if root.join(".git").exists() {
        root.parent().ok_or("fixture parent")?
    } else {
        root
    }
    .join("state");
    Ok(Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("XDG_STATE_HOME", state.join("local"))
        .arg("--root")
        .arg(root)
        .arg("review")
        .args(args)
        .output()?)
}

fn success(root: &Path, args: &[&str]) -> Result<String> {
    let output = run(root, args)?;
    assert!(
        output.status.success(),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn git(dir: &Path, args: &[&str]) {
    let output = git_env::run(|cmd| cmd.current_dir(dir).args(args).output());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn checkout(path: &Path) -> Result<()> {
    fs::create_dir_all(path.join("crates/ui"))?;
    fs::create_dir_all(path.join(".critx"))?;
    fs::write(path.join(".critx/local"), "not a subject")?;
    fs::write(path.join("README.md"), "# Package\n")?;
    fs::write(path.join("crates/ui/lib.rs"), "fn f() {}\n")?;
    fs::write(path.join("icon.png"), [0, 255, 1])?;
    git(path, &["init", "-q", "--template=", "-b", "main"]);
    git(path, &["add", "."]);
    git(
        path,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "baseline",
        ],
    );
    fs::write(path.join("ignored"), "not tracked")?;
    Ok(())
}

#[test]
fn one_review_per_checkout_pairs_index_and_working_tree_with_baseline() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("demo");
    checkout(&root)?;
    let saved: Value = serde_json::from_str(&success(&root, &["--package"])?)?;
    assert_eq!(
        saved.pointer("/result/work_id"),
        Some(&Value::from("package-demo"))
    );
    assert_eq!(saved.pointer("/result/unjudged"), Some(&Value::from(3)));
    fs::write(root.join("crates/ui/lib.rs"), "fn g() {}\n")?;
    git(&root, &["rm", "-q", "icon.png"]);
    fs::write(root.join("new.txt"), "added")?;
    git(&root, &["add", "new.txt"]);
    // An untracked replacement for a staged deletion must not reappear.
    fs::write(root.join("icon.png"), "untracked")?;
    let next: Value = serde_json::from_str(&success(&root, &["--package", "--base", "HEAD"])?)?;
    assert_eq!(next.pointer("/result/revision"), Some(&Value::from(2)));
    assert_eq!(next.pointer("/result/unjudged"), Some(&Value::from(4)));
    let record = fs::read(
        root.join(
            next.pointer("/result/review/key")
                .and_then(Value::as_str)
                .ok_or("review path")?,
        ),
    )?;
    let r = critx_protocol::review::decode(&record, &critx_wire::Limits::default())?;
    assert_eq!(
        r.subjects
            .iter()
            .map(|s| s.path.as_str())
            .collect::<Vec<_>>(),
        ["README.md", "crates/ui/lib.rs", "new.txt"]
    );
    assert_eq!(
        r.baselines
            .iter()
            .map(|s| s.path.as_str())
            .collect::<Vec<_>>(),
        ["README.md", "crates/ui/lib.rs", "icon.png"]
    );
    assert_eq!(r.judgements, []);
    assert!(
        !run(&root, &["--package", "--base", "missing"])?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn suite_lists_each_checkout_once_without_starting_an_unselected_studio() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let suite = tmp.path().join("suite");
    for name in ["alpha", "beta"] {
        checkout(&suite.join(name))?;
    }
    let listed = success(
        &suite,
        &[
            "--suite",
            "--studio",
            "--base",
            "alpha=HEAD",
            "--base",
            "beta=HEAD",
        ],
    )?;
    assert_eq!(
        listed
            .matches("review --package --base HEAD --studio")
            .count(),
        2
    );
    assert!(!suite.join("alpha/.critx/work").exists());
    assert!(listed.contains("not saved"));
    success(&suite.join("alpha"), &["--package"])?;
    let table = success(&suite, &["--suite", "--package", "alpha"])?;
    assert!(
        table
            .lines()
            .any(|s| s.starts_with("alpha ") && s.contains("saved r1"))
    );
    assert!(
        table
            .lines()
            .any(|s| s.starts_with("beta ") && s.contains("not saved"))
    );
    for flags in [
        vec!["--suite", "--package", "missing"],
        vec!["--suite", "--base", "HEAD"],
        vec!["--suite", "--base", "alpha=HEAD", "--base", "alpha=HEAD"],
    ] {
        assert!(!run(&suite, &flags)?.status.success());
    }
    Ok(())
}
