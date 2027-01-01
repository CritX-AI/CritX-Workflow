#![cfg(feature = "cli")]

mod git_env;
#[path = "support/readonly.rs"]
mod readonly;

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(root: &Path, overlay: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .env("CRITX_OVERLAY_DIR", overlay)
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
}

fn check_trace(overlay: &Path) -> Result {
    let graph = fs::read_to_string(overlay.join(".critx/repo-graph.json"))?;
    for key in [
        "mod:lib.rs",
        "mod:limits.h",
        "mod:read.c",
        "mod:test.cpp",
        "req:REQ-01",
        "req:REQ-02",
        "req:REQ-03",
    ] {
        assert!(graph.contains(key), "missing {key}");
    }
    assert!(!graph.contains("req:REQ-04"));
    assert!(!graph.contains("req:REQ-FAKE-"), "{graph}");
    let parsed = critx_workflow::repo_graph::RepoGraph::decode(
        graph.as_bytes(),
        &critx_wire::Limits::default(),
    )?;
    for (from, kind, to) in [
        ("mod:read.c", "implements_requirement", "req:REQ-02"),
        ("mod:test.cpp", "verifies_requirement", "req:REQ-02"),
        ("mod:read.c", "implements_requirement", "req:REQ-TRAIL-1"),
        ("mod:read.c", "implements_requirement", "req:REQ-TRAIL-2"),
        ("mod:test.cpp", "verifies_requirement", "req:REQ-MID-3"),
        ("mod:test.cpp", "verifies_requirement", "req:REQ-CONT-8"),
        ("mod:read.c", "implements_requirement", "req:REQ-SPLICE-9"),
    ] {
        assert!(
            parsed.edges.iter().any(|edge| edge.from == from
                && edge.to == to
                && serde_json::json!(edge.kind) == kind),
            "missing {from} {kind} {to}"
        );
    }
    Ok(())
}

fn write_native_sources(root: &Path) -> Result {
    fs::write(root.join("limits.h"), "/* Implements: REQ-01 */")?;
    fs::write(
        root.join("read.c"),
        concat!(
            "/*\n Implements: REQ-02\n */\n// Implements: REQ-01\n",
            "int clamp(int x); // Implements: REQ-TRAIL-1\n",
            "int limit; /**< Implements: REQ-TRAIL-2 */\n",
            "/\\\r\n* Implements: REQ-SPLICE-9 *\\\r\n/",
        ),
    )?;
    fs::write(
        root.join("test.cpp"),
        r#"/**
 * Verifies: REQ-01, REQ-02.
 * Implements: REQ-03 */
const char *doc = "Verifies: REQ-04.";
const char *s = R"(
/* Verifies: REQ-FAKE-4 */
// Implements: REQ-FAKE-5
)";
const char *t = "hdr\
// Verifies: REQ-FAKE-6
/* Implements: REQ-FAKE-7 */";
void test_clamp(void) { /*
 * Verifies: REQ-MID-3
 */ }
const auto source = u8R"abcdefghijklmnop(
)" /* Verifies: REQ-FAKE-8 */
)abcdefghijklmnop";
const char *escaped = "\" /* Implements: REQ-FAKE-9 */";
char quote = '\''; int n = 0xff'ff; // continued \
 Verifies: REQ-CONT-8"#,
    )?;
    Ok(())
}

/// Verifies: AC-13-1.
#[test]
fn graph_and_add_keep_subject_read_only() -> Result {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let root = base.join("subject");
    let overlay = base.join("state");
    fs::create_dir(&root)?;
    fs::write(root.join("lib.rs"), "pub fn evaluate() {}")?;
    write_native_sources(&root)?;
    let subject = readonly::Subject::freeze(&root)?;
    let result = run(&root, &overlay, &["repo-graph", "build"])?;
    assert!(result.status.success(), "{result:?}");
    let other = base.join("other");
    fs::create_dir(&other)?;
    assert_eq!(
        run(&other, &overlay, &["repo-graph", "build"])?
            .status
            .code(),
        Some(2)
    );
    check_trace(&overlay)?;
    let result = run(
        &root,
        &overlay,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "lib.rs",
            "--author",
            "agent",
            "--summary",
            "Review input bounds",
        ],
    )?;
    assert!(result.status.success(), "{result:?}");
    assert!(overlay.join(".critx/repo-graph.overlay.json").is_file());
    let result = run(
        &root,
        &overlay,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "bundle",
        ],
    )?;
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(!overlay.join("bundle").exists());
    for destination in [root.clone(), root.join("child/nested"), base.clone()] {
        assert_eq!(
            run(&root, &destination, &["repo-graph", "build"])?
                .status
                .code(),
            Some(2)
        );
    }
    let inside = root.join("views");
    let inside = inside.to_str().ok_or("non-UTF-8")?;
    for args in [
        &["repo-graph", "build", "--render-dir", inside][..],
        &["add", "bundle", "--allow-design-only", "--output", inside],
        &["repo-graph", "build", "--output", "../subject/graph.json"],
    ] {
        assert_eq!(run(&root, &overlay, args)?.status.code(), Some(2));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, overlay.join("link"))?;
        assert_eq!(
            run(&root, &overlay.join("link/state"), &["repo-graph", "build"])?
                .status
                .code(),
            Some(2)
        );
        assert_eq!(
            run(
                &root,
                &overlay,
                &["repo-graph", "build", "--output", "link/new.json"]
            )?
            .status
            .code(),
            Some(2)
        );
    }
    assert_eq!(fs::read_dir(&root)?.count(), 4);
    assert_eq!(
        fs::read_to_string(root.join("lib.rs"))?,
        "pub fn evaluate() {}"
    );
    subject.check()?;
    Ok(())
}

fn initialize_subject(root: &Path) -> Result {
    fs::create_dir(root)?;
    fs::write(root.join("sample.c"), "int sample(void);")?;
    fs::create_dir(root.join(".critx"))?;
    fs::create_dir(root.join("tools"))?;
    fs::write(
        root.join(".critx/workflow.json"),
        r#"{"catalog":["docs.json","tools/json-keys.toml"]}"#,
    )?;
    fs::write(
        root.join(".critx/verification.json"),
        r#"{"format":"critx.guideline-verification/2","activities_by_release_type":[{"id":"documentation","catalog_checks":["json-keys"]}]}"#,
    )?;
    for key in ["tools/json-keys.toml", "tools/json-keys.policy.json"] {
        fs::write(root.join(key), critx_runners::catalog::entry(key)?)?;
    }
    fs::write(
        root.join("docs.json"),
        r#"{"activity":"documentation","inputs":["subject.json"]}"#,
    )?;
    fs::write(root.join("subject.json"), "{}")?;
    fs::write(
        root.join("requirements.md"),
        include_bytes!("fixtures/lifecycle/spec.md"),
    )?;
    for args in [
        &["init", "-q", "--template=", "-b", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    ] {
        assert!(git_env::run(|git| git.args(args).current_dir(root).status()).success());
    }
    fs::write(root.join("subject.json"), r#"{"chapter":"Bounds"}"#)?;
    Ok(())
}

/// Verifies: AC-13-1.
#[test]
fn bare_run_resolves_each_overlay_input() -> Result {
    use critx_protocol::{BUILTIN_PROFILES, Profile};
    use critx_wire::{Bytes, Key, RecordRef};
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("critx-foundation");
    let state = base.join("state");
    let record = b"fixture owner record";
    let owner = critx_cert::reference(
        &Bytes::of(Key::parse("owner.json")?, record),
        "fixture.owner/1",
    );
    let profile = |dir: &Path, name: &str, parent: &RecordRef| -> Result<RecordRef> {
        let key = Key::parse(&format!(".critx/profiles/{name}/1.0.0.json"))?;
        let body = serde_json::to_vec(&serde_json::json!({
            "format": Profile::FORMAT, "name": name, "version": "1.0.0", "extends": parent,
            "steps": {}, "tailorings": [{
                "rule": "risk_class", "scope": ["sample.c"], "reason": "J-TEST: Fixture scope",
                "revisit": "When the scope changes", "owner_ref": owner
            }]
        }))?;
        let path = dir.join(key.as_str());
        fs::create_dir_all(path.parent().ok_or("profile directory")?)?;
        fs::write(path, &body)?;
        Ok(critx_cert::reference(
            &Bytes::of(key, &body),
            Profile::FORMAT,
        ))
    };
    let (key, bytes) = BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .ok_or("quick profile")?;
    let quick = critx_cert::reference(&Bytes::of(Key::parse(key)?, bytes), Profile::FORMAT);
    let parent = profile(&root, "parent", &quick)?;
    fs::write(root.join("owner.json"), record)?;
    fs::write(root.join(".critx/workflow.json"), "[]")?;
    fs::write(
        root.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    let subject = readonly::Subject::freeze(&root)?;
    let refused = |expected: &str| -> Result {
        let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .env_remove("CRITX_OVERLAY_DIR")
            .arg("--root")
            .arg(&root)
            .arg("--overlay")
            .arg(&state)
            .arg("run")
            .output()?;
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(expected),
            "{out:?}"
        );
        subject.check()?;
        Ok(())
    };
    refused("workspace configuration must be an object")?;
    profile(&state, "child", &parent)?;
    // The runner checks path floors only after resolving and validating both profiles.
    fs::write(
        state.join(".critx/workflow.json"),
        r#"{"profile":"child@1.0.0","path_floors":false}"#,
    )?;
    refused("path_floors must map globs to risk classes")?;
    let shadow = state.join(parent.key.as_str());
    fs::create_dir_all(&shadow)?;
    refused("not a regular file")?;
    #[cfg(unix)]
    {
        fs::remove_dir(&shadow)?;
        std::os::unix::fs::symlink(root.join(parent.key.as_str()), &shadow)?;
        refused("symbolic-link path component rejected")?;
    }
    Ok(())
}

/// Verifies: AC-13-1, AC-13-2.
#[test]
fn overlay_keeps_case_work_and_handoff_off_the_subject() -> Result {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("critx-workflow");
    let state = base.join("state");
    initialize_subject(&root)?;
    let subject = readonly::Subject::freeze(&root)?;
    fs::create_dir(&state)?;
    fs::write(
        state.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    let case = "assurance-case.json";
    let success = |args: &[&str]| -> Result {
        let out = run(&root, &state, args)?;
        assert!(out.status.success(), "{args:?} {out:?}");
        subject.check()?;
        Ok(())
    };
    success(&["project", "attach"])?;
    success(&["work", "quick", "--base", "HEAD", "--work-id", "docs"])?;
    let check = run(&root, &state, &["run", "docs"])?;
    let output: serde_json::Value = serde_json::from_slice(&check.stdout)?;
    assert!(check.status.success(), "{output}");
    assert_eq!(
        output
            .pointer("/result/detail/cells/0/suite")
            .and_then(serde_json::Value::as_str),
        Some("json-keys"),
    );
    subject.check()?;
    success(&[
        "gsn",
        "new",
        "--id",
        "sample",
        "--title",
        "Bounds",
        "--subject",
        "C",
        "--goal",
        "The sample fits.",
        "--output",
        case,
    ])?;
    success(&["assurance-case-inspect", case])?;
    success(&[
        "gsn",
        "challenge",
        case,
        "--target",
        "G1",
        "--id",
        "CG1",
        "--statement",
        "The sample may overflow.",
        "--output",
        "dispute.json",
    ])?;
    success(&["gsn", "impact", "dispute.json", "--target", "G1"])?;
    success(&[
        "gsn",
        "inventory",
        "dispute.json",
        "--output",
        "inventory.json",
    ])?;
    success(&[
        "work",
        "change",
        "requirements.md",
        "--base",
        "HEAD",
        "--work-id",
        "sample",
    ])?;
    success(&["handoff", "sample", "--output", "delivery"])?;
    assert_eq!(
        fs::read(state.join("delivery/requirements.md"))?,
        fs::read(root.join("requirements.md"))?
    );
    fs::write(
        state.join(".critx/work/assurance-case.json"),
        fs::read_to_string(state.join(case))?.replace("G1", "G999"),
    )?;
    success(&["repo-graph", "build"])?;
    let graph = fs::read_to_string(state.join(".critx/repo-graph.json"))?;
    assert!(graph.contains("gsn-goal:G1") && graph.contains("gsn-goal:CG1"));
    assert!(!graph.contains("gsn-goal:G999"));
    // An invalid overlay config must stop bare dispatch before any producer starts.
    fs::write(state.join(".critx/workflow.json"), "[]")?;
    let refused = run(&root, &state, &["run"])?;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stdout)
            .contains("workspace configuration must be an object"),
        "{refused:?}"
    );
    subject.check()?;
    Ok(())
}
