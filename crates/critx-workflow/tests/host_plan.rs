//! Exercise the combined plan on every host, including Windows.
#![cfg(all(feature = "host", feature = "cli"))]

mod git_env;

use std::{path::Path, process::Command};

#[test]
fn combined_plan_lists_portable_repository_paths() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let cli = Path::new(env!("CARGO_BIN_EXE_critx-workflow"));
    let output = Command::new(cli)
        .envs(git_env::ENV)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args([
            "host",
            "plan",
            "--host",
            "claude-code",
            "--host",
            "agy",
            "--root",
        ])
        .arg(root.path())
        .arg("--tools")
        .arg(cli.parent().ok_or("missing tools directory")?)
        .args(["--source-root", "workflow=.", "--list"])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let listing = String::from_utf8(output.stdout)?;
    for path in [
        "record .critx/host/host-install.json",
        ".claude/skills/critx/SKILL.md",
        ".agents/skills/critx/SKILL.md",
    ] {
        assert!(listing.contains(path), "missing {path} in {listing}");
    }
    assert!(root.path().read_dir()?.next().is_none());
    Ok(())
}
