/// Keep both fixture Git commands and Git started by a tested executable isolated.
pub const ENV: [(&str, &str); 4] = [
    ("GIT_CONFIG_NOSYSTEM", "1"),
    (
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    ),
    ("GIT_TEMPLATE_DIR", ""),
    ("GIT_OPTIONAL_LOCKS", "0"),
];

/// Launch fixture Git, keeping launch failures distinct from Git's exit status.
#[expect(
    clippy::allow_attributes,
    reason = "the fixture module is shared across test targets"
)]
#[allow(dead_code, reason = "some test targets only use ENV")]
#[expect(
    clippy::expect_used,
    reason = "a launch failure must show the Git prerequisite"
)]
#[track_caller]
pub fn run<T>(launch: impl FnOnce(&mut std::process::Command) -> std::io::Result<T>) -> T {
    // A snapshot can include .git immediately after commit. Leave no background writer.
    let mut git = std::process::Command::new("git");
    git.envs(ENV).args([
        "-c",
        "maintenance.auto=false",
        "-c",
        "gc.auto=0",
        "-c",
        "gc.autoDetach=false",
        "-c",
        "core.fsmonitor=false",
    ]);
    launch(&mut git)
        .expect("Git executable unavailable: include Git's installation directory on PATH")
}
