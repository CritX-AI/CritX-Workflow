#![cfg(feature = "cli")]
//! Integration tests for `critx-workflow repo-graph` and `critx_repo_graph`.

mod git_env;

use critx_wire::{
    ArtifactSet, BodyStatus, INVENTORY_FORMAT, Key, Limits, RecordRef, SealedArtifact, sha256_hex,
    verify_inventory,
};
use critx_workflow::repo_graph::{EdgeKind, NodeKind, RepoGraph};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn run_cli(ws: &Path, args: &[&str]) -> TestResult<(Value, i32)> {
    let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .envs(git_env::ENV)
        .current_dir(ws)
        .args(args)
        .output()?;
    let code = out.status.code().unwrap_or(2);
    let parsed: Value = serde_json::from_slice(&out.stdout).map_err(|err| {
        format!(
            "failed to decode stdout JSON for {args:?} (code={code}): {err}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })?;
    Ok((parsed, code))
}

#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: builds a multi-crate polyglot workspace with requirements and a GSN assurance case"
)]
fn create_sample_workspace(ws: &Path) -> TestResult {
    fs::create_dir_all(ws.join("crates/core/src"))?;
    fs::create_dir_all(ws.join("crates/app/src"))?;
    fs::create_dir_all(ws.join("crates/app/tests"))?;
    fs::create_dir_all(ws.join("tools"))?;
    fs::create_dir_all(ws.join("web"))?;
    fs::create_dir_all(ws.join("schemas"))?;
    fs::create_dir_all(ws.join("docs"))?;

    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/core\", \"crates/app\"]\nresolver = \"2\"\n",
    )?;
    fs::write(
        ws.join("crates/core/Cargo.toml"),
        "[package]\nname = \"sample-core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    let engine_src = "//! Deterministic safety limit evaluator.\n//! Implements: REQ-SAFE-01\n\npub struct LimitPolicy {\n    pub ceiling_mv: u32,\n}\n\npub fn check_voltage(mv: u32, policy: &LimitPolicy) -> bool {\n    mv <= policy.ceiling_mv\n}\n";
    fs::write(ws.join("crates/core/src/engine.rs"), engine_src)?;
    fs::write(
        ws.join("crates/core/src/lib.rs"),
        "//! Core safety library.\npub mod engine;\n",
    )?;

    fs::write(
        ws.join("crates/app/Cargo.toml"),
        "[package]\nname = \"sample-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nsample-core = { path = \"../core\" }\n",
    )?;
    fs::write(
        ws.join("crates/app/src/main.rs"),
        "//! Application entrypoint.\nuse sample_core::engine::{LimitPolicy, check_voltage};\n\npub fn run_cycle(mv: u32) -> bool {\n    let policy = LimitPolicy { ceiling_mv: 5000 };\n    check_voltage(mv, &policy)\n}\n\nfn main() {\n    let _ = run_cycle(3300);\n}\n",
    )?;
    let test_src = "//! Integration verification for voltage bounds.\nuse sample_core::engine::{LimitPolicy, check_voltage};\n\n/// Verifies: REQ-SAFE-01\n#[test]\nfn rejects_overvoltage_above_ceiling() {\n    let policy = LimitPolicy { ceiling_mv: 5000 };\n    assert!(!check_voltage(5001, &policy));\n}\n";
    fs::write(ws.join("crates/app/tests/safety.rs"), test_src)?;

    fs::write(
        ws.join("tools/audit.py"),
        "\"\"\"Offline trace helper.\"\"\"\n\ndef summarize_limits(path):\n    return path\n\ndef test_summarize_limits():\n    assert summarize_limits('ok') == 'ok'\n",
    )?;
    fs::write(
        ws.join("web/viewer.ts"),
        "// Status panel renderer.\nexport interface PanelProps {\n  ok: boolean;\n}\nexport function renderPanel(props: PanelProps): string {\n  return String(props.ok);\n}\n",
    )?;
    fs::write(
        ws.join("schemas/telemetry.schema.json"),
        "{\n  \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n  \"title\": \"Telemetry Envelope\",\n  \"type\": \"object\"\n}\n",
    )?;
    fs::write(
        ws.join("docs/requirements.md"),
        "# Requirements\n\n| ID | Shall | Verification |\n| --- | --- | --- |\n| REQ-SAFE-01 | The evaluator shall reject voltages above ceiling_mv. | Test |\n",
    )?;

    let engine_sha = sha256_hex(engine_src.as_bytes()).to_string();
    let test_sha = sha256_hex(test_src.as_bytes()).to_string();
    let case_doc = json!({
        "format": "critx.assurance-case/2",
        "id": "sample-case",
        "title": "Voltage supervisor safety case",
        "top_goal": "G1",
        "elements": [
            {
                "id": "G1",
                "kind": "goal",
                "statement": "The supervisor enforces bounded voltage limits fail-closed."
            },
            {
                "id": "S1",
                "kind": "strategy",
                "statement": "Argue over pure limit evaluation and boundary test verification."
            },
            {
                "id": "G2",
                "kind": "goal",
                "statement": "Overvoltage readings above ceiling_mv are deterministically rejected."
            },
            {
                "id": "Sn1",
                "kind": "solution",
                "statement": "Pure check_voltage implementation.",
                "evidence": {
                    "path": "crates/core/src/engine.rs",
                    "sha256": engine_sha
                }
            },
            {
                "id": "Sn2",
                "kind": "solution",
                "statement": "Overvoltage boundary integration test.",
                "evidence": {
                    "path": "crates/app/tests/safety.rs",
                    "sha256": test_sha
                }
            }
        ],
        "links": [
            {"kind": "supported_by", "from": "G1", "to": "S1"},
            {"kind": "supported_by", "from": "S1", "to": "G2"},
            {"kind": "supported_by", "from": "G2", "to": "Sn1"},
            {"kind": "supported_by", "from": "G2", "to": "Sn2"}
        ]
    });
    fs::write(
        ws.join("assurance-case.json"),
        serde_json::to_vec_pretty(&case_doc)?,
    )?;
    Ok(())
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: verifies full indexing, human/agent forging, SHA-256 stale drift detection, impact blast radius, and shortest path"
)]
fn repo_graph_indexes_overlays_detects_stale_notes_and_computes_blast_radius() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?.join("ws");
    create_sample_workspace(&ws)?;

    let (caps, cap_code) = run_cli(&ws, &["capabilities"])?;
    assert_eq!(cap_code, 0);
    let ops = caps
        .pointer("/result/operations")
        .and_then(Value::as_array)
        .ok_or("missing operations")?;
    assert!(ops.iter().any(|v| v.as_str() == Some("repo-graph")));

    let (built, build_code) = run_cli(&ws, &["repo-graph", "build"])?;
    assert_eq!(build_code, 0);
    assert_eq!(
        built
            .pointer("/result/stats/packages")
            .and_then(Value::as_u64),
        Some(2)
    );
    assert_eq!(
        built
            .pointer("/result/stats/contracts")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        built
            .pointer("/result/stats/requirements")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        built
            .pointer("/result/stats/gsn_goals")
            .and_then(Value::as_u64),
        Some(2)
    );
    assert_eq!(
        built
            .pointer("/result/stats/gsn_solutions")
            .and_then(Value::as_u64),
        Some(2)
    );

    // Human creates an architectural subsystem; agent adds a SHA-256-bound note on engine.rs.
    let (_, sub_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overlay",
            "add-subsystem",
            "--id",
            "safety-core",
            "--title",
            "Safety Limit Core",
            "--summary",
            "Pure fail-closed voltage evaluation boundary.",
            "--invariant",
            "Zero I/O or heap allocation inside check_voltage",
            "--member",
            "crates/core/src",
        ],
    )?;
    assert_eq!(sub_code, 0);

    let (_, ann_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "crates/core/src/engine.rs",
            "--author",
            "agent",
            "--role",
            "critic",
            "--summary",
            "Voltage comparator backing G2 and REQ-SAFE-01.",
            "--invariant",
            "Comparison must remain inclusive (mv <= ceiling_mv)",
        ],
    )?;
    assert_eq!(ann_code, 0);

    let (_, link_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overlay",
            "link",
            "--from",
            "web/viewer.ts",
            "--to",
            "schemas/telemetry.schema.json",
            "--relation",
            "architectural_contract",
            "--rationale",
            "UI status panel consumes validated telemetry envelopes.",
            "--author",
            "human",
        ],
    )?;
    assert_eq!(link_code, 0);

    // Freshness check succeeds before edits.
    let (chk_ok, chk_code) = run_cli(&ws, &["repo-graph", "check"])?;
    assert_eq!(chk_code, 0);
    assert_eq!(
        chk_ok.pointer("/result/fresh").and_then(Value::as_bool),
        Some(true)
    );

    // Symbol query returns exact file:line and authored note.
    let (queried, q_code) = run_cli(&ws, &["repo-graph", "query", "--term", "check_voltage"])?;
    assert_eq!(q_code, 0);
    let first_match = queried
        .pointer("/result/matches/0")
        .ok_or("expected check_voltage match")?;
    assert_eq!(
        first_match.get("id").and_then(Value::as_str),
        Some("mod:crates:core:src:engine.rs")
    );
    assert_eq!(
        first_match
            .pointer("/matched_symbols/0/location")
            .and_then(Value::as_str),
        Some("crates/core/src/engine.rs:8")
    );
    assert_eq!(
        first_match
            .pointer("/overlay_annotation/status")
            .and_then(Value::as_str),
        Some("fresh")
    );

    // Impact analysis on crates/core/src/engine.rs propagates across crates, tests, requirements, GSN goals, and invariants!
    let (impact, imp_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "impact",
            "--changed",
            "crates/core/src/engine.rs",
        ],
    )?;
    assert_eq!(imp_code, 0);
    let imp_mods = impact
        .pointer("/result/affected_modules")
        .and_then(Value::as_array)
        .ok_or("missing affected_modules")?;
    assert!(imp_mods.contains(&json!("mod:crates:app:src:main.rs")));
    assert!(imp_mods.contains(&json!("mod:crates:app:tests:safety.rs")));

    let rec_tests = impact
        .pointer("/result/recommended_tests")
        .and_then(Value::as_array)
        .ok_or("missing recommended_tests")?;
    assert!(
        rec_tests
            .iter()
            .filter_map(Value::as_str)
            .any(|t| t.starts_with("crates/app/tests/safety.rs"))
    );
    assert_eq!(
        impact.pointer("/result/affected_requirements"),
        Some(&json!(["req:REQ-SAFE-01"]))
    );
    let gsn_hit = impact
        .pointer("/result/affected_gsn")
        .and_then(Value::as_array)
        .ok_or("missing affected_gsn")?;
    assert!(gsn_hit.contains(&json!("gsn-solution:Sn1")));
    assert!(gsn_hit.contains(&json!("gsn-goal:G2")));
    assert!(gsn_hit.contains(&json!("gsn-goal:G1")));
    let invs = impact
        .pointer("/result/active_invariants")
        .and_then(Value::as_array)
        .ok_or("missing active_invariants")?;
    assert!(invs.len() >= 2);

    // Shortest path connects engine.rs -> Sn1 -> G2 -> G1.
    let (path_res, path_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "path",
            "--from",
            "crates/core/src/engine.rs",
            "--to",
            "gsn-goal:G1",
        ],
    )?;
    assert_eq!(path_code, 0);
    assert_eq!(
        path_res.pointer("/result/found").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        path_res.pointer("/result/hops").and_then(Value::as_u64),
        Some(3)
    );

    // Edit crates/core/src/engine.rs -> repo-graph check exits 1 and marks authored note `stale`!
    let updated_engine = format!(
        "{}\npub const REVISION: u32 = 2;\n",
        fs::read_to_string(ws.join("crates/core/src/engine.rs"))?
    );
    fs::write(ws.join("crates/core/src/engine.rs"), updated_engine)?;

    let (chk_drift, drift_code) = run_cli(&ws, &["repo-graph", "check"])?;
    assert_eq!(drift_code, 1);
    assert_eq!(
        chk_drift.pointer("/result/fresh").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        chk_drift
            .pointer("/result/stale_annotations/0/status")
            .and_then(Value::as_str),
        Some("stale")
    );

    // Rebuilding updates the graph hashes while preserving the unreviewed authored note as `stale`.
    let (rebuilt, rb_code) = run_cli(&ws, &["repo-graph", "build"])?;
    assert_eq!(rb_code, 0);
    assert_eq!(
        rebuilt
            .pointer("/result/stats/stale_annotations")
            .and_then(Value::as_u64),
        Some(1)
    );
    let (_, still_stale_code) = run_cli(&ws, &["repo-graph", "check"])?;
    assert_eq!(still_stale_code, 1);

    // Human reviews and re-binds the authored note via `overlay verify-note` -> check exits 0 again!
    let (_, verify_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overlay",
            "verify-note",
            "--target",
            "crates/core/src/engine.rs",
            "--author",
            "human",
        ],
    )?;
    assert_eq!(verify_code, 0);

    let (chk_restored, restored_code) = run_cli(&ws, &["repo-graph", "check"])?;
    assert_eq!(restored_code, 0);
    assert_eq!(
        chk_restored
            .pointer("/result/fresh")
            .and_then(Value::as_bool),
        Some(true)
    );
    Ok(())
}

fn find_or_mock_regen(scratch: &Path) -> TestResult<PathBuf> {
    let sibling_regen = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .map(|p| p.join("ReGen/target/release/regen"));
    if let Some(real) = sibling_regen
        && real.is_file()
    {
        return Ok(real);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mock = scratch.join("mock-regen");
        let script = r#"#!/bin/sh
set -eu
subcmd="$1"
shift
out_dir=""
root_dir="."
while [ "$#" -gt 0 ]; do
  case "$1" in
    --output) out_dir="$2"; shift 2 ;;
    --root) root_dir="$2"; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$root_dir/$out_dir"
if [ "$subcmd" = "graph" ]; then
  cp "$root_dir/regen-graph-input.json" "$root_dir/$out_dir/regen-graph.json"
  printf '<!doctype html><title>Ledger</title>' > "$root_dir/$out_dir/index.html"
  printf '<!doctype html><title>Filtered</title>' > "$root_dir/$out_dir/filtered.html"
  printf '<svg xmlns="http://www.w3.org/2000/svg"/>' > "$root_dir/$out_dir/graph.svg"
elif [ "$subcmd" = "diagram" ]; then
  printf '<!doctype html><title>Architecture</title>' > "$root_dir/$out_dir/index.html"
fi
printf '{"ok":true}\n'
"#;
        fs::write(&mock, script)?;
        let mut perms = fs::metadata(&mock)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock, perms)?;
        Ok(mock)
    }
    #[cfg(not(unix))]
    {
        let _ = scratch;
        Err("regen binary unavailable on non-Unix test host".into())
    }
}

fn verify_rendered_inventory(render_dir: &Path) -> TestResult {
    let mut files = BTreeMap::new();
    collect_files(render_dir, render_dir, &mut files)?;
    let inv_bytes = files
        .remove("inventory.json")
        .ok_or("missing inventory.json in render_dir")?;
    let limits = Limits::default();
    let inv_ref = RecordRef {
        key: Key::parse("inventory.json")?,
        format: INVENTORY_FORMAT.to_owned(),
        byte_len: inv_bytes.len() as u64,
        sha256: sha256_hex(&inv_bytes),
    };
    let sealed = [SealedArtifact {
        key: "inventory.json",
        bytes: &inv_bytes,
    }];
    let set = ArtifactSet::new(&sealed, limits.artifacts)?;
    let listed = critx_wire::read_bound_inventory(&inv_ref, &set, &limits)?;
    assert_eq!(listed.len(), files.len());
    let streams = listed.iter().filter_map(|entry| {
        files
            .get(entry.key.as_str())
            .map(|bytes| (entry.key.clone(), std::io::Cursor::new(bytes.as_slice())))
    });
    let statuses = verify_inventory(&inv_ref, &set, streams, &limits)?;
    assert_eq!(statuses.len(), files.len());
    for (_, status) in statuses {
        assert_eq!(status, BodyStatus::Match);
    }
    Ok(())
}

fn collect_files(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_dir() {
            collect_files(base, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(base)?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            out.insert(rel, fs::read(&p)?);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn verify_bubble_books(views_dir: &Path) -> TestResult {
    for (folder, label, technical) in [
        ("bubbles", "schemas", "~1.5 MiB, 1 file"),
        (
            "semantic",
            "schemas/telemetry.schema.json",
            "~1.5 MiB, 1 package",
        ),
    ] {
        let book: Value =
            serde_json::from_slice(&fs::read(views_dir.join(folder).join("bubble-book.json"))?)?;
        assert_eq!(
            book.pointer("/views/0/layout/metric"),
            Some(&json!("bytes"))
        );
        assert!(!book.to_string().contains(" · "));
        let mut found = false;
        for view in book
            .get("views")
            .and_then(Value::as_array)
            .ok_or("missing views")?
        {
            for node in view
                .get("nodes")
                .and_then(Value::as_array)
                .ok_or("missing nodes")?
            {
                let category = node
                    .pointer("/metadata/attributes/bubble_type")
                    .and_then(Value::as_str);
                assert!(
                    matches!(
                        category,
                        Some("rust" | "proof" | "test" | "schema" | "docs" | "tooling")
                    ),
                    "{node}"
                );
                // A symbol view can repeat its parent file's label.
                if node.get("label").and_then(Value::as_str) == Some(label)
                    && node.get("child").is_some()
                {
                    assert_eq!(category, Some("schema"));
                    assert_eq!(
                        node.get("technical").and_then(Value::as_str),
                        Some(technical)
                    );
                    found = true;
                }
            }
        }
        assert!(found, "missing {label} in {folder}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn render_dir_emits_valid_regen_graph_ledger_and_multi_view_architecture_book() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?.join("ws");
    create_sample_workspace(&ws)?;
    let schema = ws.join("schemas/telemetry.schema.json");
    let mut bytes = fs::read(&schema)?;
    bytes.resize(1536 * 1024, b' ');
    fs::write(schema, bytes)?;
    let regen_bin = find_or_mock_regen(tmp.path())?;
    let views_dir = tmp.path().join("rendered-views");

    let (_, sub_code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overlay",
            "add-subsystem",
            "--id",
            "core",
            "--title",
            "Core Supervisor",
            "--summary",
            "Voltage bounding core.",
            "--invariant",
            "Fail closed above ceiling",
            "--member",
            "crates/core",
        ],
    )?;
    assert_eq!(sub_code, 0);

    let regen_str = regen_bin.to_str().ok_or("utf8 regen path")?;
    let views_str = views_dir.to_str().ok_or("utf8 views path")?;
    let (built, code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "build",
            "--render-dir",
            views_str,
            "--regen",
            regen_str,
        ],
    )?;
    assert_eq!(code, 0, "render failed: {built}");

    assert!(views_dir.join("ledger/index.html").is_file());
    assert!(views_dir.join("ledger/graph.svg").is_file());
    assert!(views_dir.join("ledger/regen-graph.json").is_file());
    assert!(views_dir.join("architecture/index.html").is_file());
    assert!(
        built
            .pointer("/result/render/diagram_views")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            >= 3
    );

    let ledger = fs::read_to_string(views_dir.join("ledger/index.html"))?;
    for page in ["sbom/index.html", "bubbles/index.html"] {
        assert!(views_dir.join(page).is_file() && ledger.contains(&format!("../{page}")));
    }
    verify_bubble_books(&views_dir)?;
    let bytes = fs::read(views_dir.join("sbom/sbom.cdx.json"))?;
    assert_eq!(
        built.pointer("/result/render/sbom_sha256"),
        Some(&json!(sha256_hex(&bytes).to_string()))
    );
    verify_rendered_inventory(&views_dir)?;
    Ok(())
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_critx_repo_graph_serves_queries_and_enforces_root_boundaries() -> TestResult {
    use rmcp::{ServiceExt, model::CallToolRequestParams, transport::async_rw::AsyncRwTransport};
    use std::process::Stdio;

    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?.join("ws");
    create_sample_workspace(&ws)?;

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .arg("--root")
        .arg(&ws)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let client = ()
        .serve(AsyncRwTransport::new_client(
            child.stdout.take().ok_or("stdout")?,
            child.stdin.take().ok_or("stdin")?,
        ))
        .await?;

    let call = |args: Value| {
        let map = args.as_object().cloned().unwrap_or_default();
        CallToolRequestParams::new("critx_repo_graph").with_arguments(map)
    };

    // 1. Single-call MCP overview succeeds without pre-built graph.
    let ov_res = client
        .call_tool(call(json!({"action": "overview"})))
        .await?;
    assert_eq!(ov_res.is_error, Some(false));
    let ov_doc = ov_res
        .structured_content
        .ok_or("missing overview content")?;
    assert_eq!(
        ov_doc
            .pointer("/result/stats/packages")
            .and_then(Value::as_u64),
        Some(2)
    );

    let sbom = client.call_tool(call(json!({"action":"sbom"}))).await?;
    assert_eq!(sbom.is_error, Some(false), "{:?}", sbom.structured_content);
    assert_eq!(
        sbom.structured_content
            .as_ref()
            .and_then(|v| v.pointer("/result/sbom/specVersion"))
            .and_then(Value::as_str),
        Some("1.6")
    );
    let escape = client
        .call_tool(call(json!({"action":"sbom","output":"../escape.json"})))
        .await?;
    assert_eq!(escape.is_error, Some(true));
    assert!(!tmp.path().join("escape.json").exists());

    // 2. AoU-6: MCP caller attempting to specify an executable path (`regen`) is refused fail-closed!
    let bad_regen = client
        .call_tool(call(json!({
            "action": "build",
            "regen": "/bin/sh"
        })))
        .await?;
    assert_eq!(bad_regen.is_error, Some(true));
    let err_doc = bad_regen
        .structured_content
        .ok_or("missing refusal content")?;
    assert_eq!(
        err_doc.pointer("/error/code").and_then(Value::as_str),
        Some("mcp_regen_override_refused")
    );

    // 3. AoU-6: MCP caller attempting absolute render_dir outside root is refused!
    let bad_dir = client
        .call_tool(call(json!({
            "action": "build",
            "render_dir": "/tmp/escape"
        })))
        .await?;
    assert_eq!(bad_dir.is_error, Some(true));
    let dir_err = bad_dir
        .structured_content
        .ok_or("missing refusal content")?;
    assert_eq!(
        dir_err.pointer("/error/code").and_then(Value::as_str),
        Some("mcp_render_dir_must_be_relative")
    );

    client.cancel().await?;
    let _ = child.wait().await?;
    Ok(())
}

fn write_overview_evidence(ws: &Path) -> TestResult {
    let discovery = json!({
        "format": "critx.test-discovery/1",
        "producer": "pytest-discovery@1.0",
        "suites": [
            {
                "suite": "safety-suite",
                "status": "listed",
                "cases": [
                    {"classname": "safety", "name": "rejects_overvoltage_above_ceiling", "ignored": false},
                    {"classname": "safety", "name": "bench_soaked_sensor", "ignored": true}
                ]
            },
            {
                "suite": "target-board-hil",
                "status": "unavailable",
                "cases": []
            }
        ]
    });
    fs::write(
        ws.join("discovery.json"),
        serde_json::to_vec_pretty(&discovery)?,
    )?;

    let exam = critx_cert::Examination {
        format: "critx.examination/1".to_owned(),
        purpose: critx_cert::Purpose::Audit,
        basis: critx_cert::Basis::Standalone,
        profile: None,
        policy: None,
        checks: vec![],
        subjects: vec![],
        inventory: None,
        expected: vec![],
        options: BTreeMap::new(),
        readers: vec![],
        checker: "critx-cert@0.2.0".to_owned(),
        obligations: vec![
            critx_cert::Obligation {
                criterion: "bytes".to_owned(),
                check: None,
                target: "crates/core/src/engine.rs".to_owned(),
                required: true,
                outcome: critx_cert::Outcome::Pass,
                reason: "matched".to_owned(),
                evidence: vec![],
                judged: None,
                finding: None,
            },
            critx_cert::Obligation {
                criterion: "suite-population".to_owned(),
                check: None,
                target: "target-board-hil".to_owned(),
                required: true,
                outcome: critx_cert::Outcome::Unknown,
                reason: "suite_unavailable".to_owned(),
                evidence: vec![],
                judged: None,
                finding: None,
            },
        ],
    };
    let exam_bytes = exam.canonical_bytes()?;
    fs::write(ws.join("exam.json"), &exam_bytes)?;
    Ok(())
}

#[test]
fn repo_graph_overview_enriches_test_discovery_and_examination_summaries() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?.join("ws");
    create_sample_workspace(&ws)?;

    write_overview_evidence(&ws)?;

    let (ov, code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "overview",
            "--discovery",
            "discovery.json",
            "--examination",
            "exam.json",
        ],
    )?;
    assert_eq!(code, 0);
    assert_eq!(
        ov.pointer("/result/requirement_trace/requirements_total"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/requirement_trace/implemented_count"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/requirement_trace/verified_count"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/test_discovery/suites_total"),
        Some(&json!(2))
    );
    assert_eq!(
        ov.pointer("/result/test_discovery/listed_suites"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/test_discovery/unavailable_suites"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/test_discovery/required_cases"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/test_discovery/ignored_cases"),
        Some(&json!(1))
    );
    assert_eq!(
        ov.pointer("/result/examination/complete"),
        Some(&json!(false))
    );
    assert_eq!(ov.pointer("/result/examination/passed"), Some(&json!(1)));
    assert_eq!(ov.pointer("/result/examination/unknown"), Some(&json!(1)));
    assert_eq!(ov.pointer("/result/examination/failed"), Some(&json!(0)));

    // Malformed discovery input refuses fail-closed with exit 2.
    fs::write(
        ws.join("bad-disc.json"),
        br#"{"format":"critx.test-discovery/1"}"#,
    )?;
    let (bad, bad_code) = run_cli(
        &ws,
        &["repo-graph", "overview", "--discovery", "bad-disc.json"],
    )?;
    assert_eq!(bad_code, 2);
    assert_eq!(bad.get("ok"), Some(&json!(false)));
    Ok(())
}

#[test]
fn multi_repo_umbrella_namespaces_distinct_gsn_cases_and_connects_away_goals() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let umbrella = tmp.path().canonicalize()?.join("umbrella");
    fs::create_dir_all(umbrella.join("repos/alpha/src"))?;
    fs::create_dir_all(umbrella.join("repos/alpha/docs"))?;
    fs::create_dir_all(umbrella.join("repos/joint"))?;

    fs::write(
        umbrella.join("repos/alpha/Cargo.toml"),
        "[package]\nname = \"alpha-engine\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    let alpha_src = "//! Alpha limit verifier.\n//! Implements: REQ-ALPHA-01\npub fn check_alpha(v: u32) -> bool { v <= 10 }\n/// Verifies: REQ-ALPHA-01\n#[test]\nfn alpha_bounds() { assert!(!check_alpha(11)); }\n";
    fs::write(umbrella.join("repos/alpha/src/lib.rs"), alpha_src)?;
    fs::write(
        umbrella.join("repos/alpha/docs/requirements.md"),
        "| ID | Shall | Verification |\n| --- | --- | --- |\n| REQ-ALPHA-01 | Alpha shall bound inputs to 10. | Test |\n",
    )?;
    let alpha_sha = sha256_hex(alpha_src.as_bytes()).to_string();

    let alpha_case = json!({
        "format": "critx.assurance-case/2",
        "case": { "id": "alpha", "title": "Alpha case", "root_goal": "G1" },
        "nodes": [
            { "id": "G1", "kind": "goal", "statement": "Alpha enforces input bounds." },
            {
                "id": "Sn1",
                "kind": "solution",
                "statement": "Alpha bound check and unit test.",
                "evidence": { "path": "src/lib.rs", "sha256": format!("sha256:{alpha_sha}") }
            }
        ],
        "links": [
            { "kind": "supported_by", "from": "G1", "to": "Sn1" }
        ]
    });
    fs::write(
        umbrella.join("repos/alpha/assurance-case.json"),
        serde_json::to_vec_pretty(&alpha_case)?,
    )?;

    let joint_case = json!({
        "format": "critx.assurance-case/2",
        "case": { "id": "assurance", "title": "Joint release case", "root_goal": "G1" },
        "nodes": [
            { "id": "G1", "kind": "goal", "statement": "The joint suite preserves verified bounds." },
            { "id": "S1", "kind": "strategy", "statement": "Combine member repository arguments." },
            {
                "id": "AG-Alpha",
                "kind": "away_goal",
                "statement": "Alpha enforces input bounds.",
                "module": "alpha",
                "away": { "module": "alpha", "goal": "G1" }
            }
        ],
        "links": [
            { "kind": "supported_by", "from": "G1", "to": "S1" },
            { "kind": "supported_by", "from": "S1", "to": "AG-Alpha" }
        ]
    });
    fs::write(
        umbrella.join("repos/joint/assurance-case.json"),
        serde_json::to_vec_pretty(&joint_case)?,
    )?;

    let (built, code) = run_cli(&umbrella, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(
        built.pointer("/result/stats/gsn_goals"),
        Some(&json!(2)),
        "{built}"
    );
    assert_eq!(
        built.pointer("/result/stats/requirements"),
        Some(&json!(1)),
        "{built}"
    );

    // Verify end-to-end trace path from sub-repo source module all the way to joint `gsn-goal:assurance:G1`!
    let (path_res, path_code) = run_cli(
        &umbrella,
        &[
            "repo-graph",
            "path",
            "--from",
            "mod:repos:alpha:src:lib.rs",
            "--to",
            "gsn-goal:assurance:G1",
        ],
    )?;
    assert_eq!(path_code, 0, "{path_res}");
    assert_eq!(path_res.pointer("/result/found"), Some(&json!(true)));
    assert_eq!(path_res.pointer("/result/hops"), Some(&json!(3)));
    Ok(())
}

fn git_at(dir: &Path, args: &[&str]) {
    assert!(git_env::run(|git| git.current_dir(dir).args(args).status()).success());
}

#[test]
fn brief_prefers_evidence_gaps_and_refreshes_ignored_inputs() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    git_at(ws, &["init", "-q"]);
    fs::write(ws.join(".gitignore"), "evidence/\n")?;
    fs::write(ws.join("lib.rs"), "pub fn example() {}\n")?;
    let check = |expected: Option<(&str, &str)>| -> TestResult {
        let (brief, code) = run_cli(ws, &["repo-graph", "brief"])?;
        assert_eq!(code, 0, "{brief}");
        let missing = brief
            .get("missing")
            .and_then(Value::as_array)
            .ok_or("missing inputs")?;
        assert_eq!(missing.contains(&json!("gaps")), expected.is_none());
        let rows = match expected {
            Some((key, summary)) => json!([{
                "id": format!("gap:{}", sha256_hex(summary.as_bytes())),
                "key": key, "line": 2, "summary": summary
            }]),
            None => json!([]),
        };
        assert_eq!(brief.pointer("/assurance/gaps"), Some(&rows));
        Ok(())
    };
    check(None)?;
    fs::write(ws.join("GAPS.md"), "# Gaps\nLegacy gap\n")?;
    check(Some(("GAPS.md", "Legacy gap")))?;
    fs::create_dir(ws.join("evidence"))?;
    let gaps = ws.join("evidence/gaps.md");
    fs::write(&gaps, "# Gaps\nCurrent gap\n")?;
    check(Some(("evidence/gaps.md", "Current gap")))?;
    fs::write(&gaps, [0xff])?;
    let (error, code) = run_cli(ws, &["repo-graph", "brief"])?;
    assert_eq!(code, 2, "{error}");
    assert_eq!(
        error.pointer("/error/code"),
        Some(&json!("invalid_repo_graph"))
    );
    fs::remove_file(ws.join("GAPS.md"))?;
    fs::write(&gaps, "# Gaps\nRevised gap\n")?;
    check(Some(("evidence/gaps.md", "Revised gap")))?;
    fs::remove_file(gaps)?;
    check(None)
}

fn write_solution_case(ws: &Path, path: &str, evidence: &[u8]) -> TestResult {
    let case = json!({
        "format": "critx.assurance-case/2",
        "case": {"id": "release", "root_goal": "G1"},
        "nodes": [
            {"id": "G1", "kind": "goal", "statement": "Releases run the checks."},
            {"id": "Sn1", "kind": "solution", "statement": "Release checks.",
             "evidence": {"path": path, "sha256": format!("sha256:{}", sha256_hex(evidence))}}
        ],
        "links": [{"kind": "supported_by", "from": "G1", "to": "Sn1"}]
    });
    fs::write(ws.join("assurance-case.json"), serde_json::to_vec(&case)?)?;
    Ok(())
}

fn saved_graph(ws: &Path) -> TestResult<RepoGraph> {
    let graph = RepoGraph::decode(
        &fs::read(ws.join(".critx/repo-graph.json"))?,
        &Limits::default(),
    )?;
    graph.validate()?;
    Ok(graph)
}

fn source_keys(graph: &RepoGraph) -> BTreeSet<&str> {
    graph
        .nodes
        .iter()
        .filter_map(|n| n.source.as_ref().map(|s| s.key.as_str()))
        .collect()
}

#[test]
fn umbrella_uses_git_membership_for_repositories_and_nested_roots() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let a = ws.join("sub-a");
    let b = ws.join("sub-b");
    fs::create_dir_all(a.join(".github/workflows"))?;
    fs::create_dir_all(b.join("nested"))?;
    git_at(&a, &["init", "-q"]);
    git_at(&b, &["init", "-q"]);
    let workflow = ".github/workflows/release.yml";
    let bytes = b"name: Release\n";
    fs::write(a.join(workflow), bytes)?;
    write_solution_case(&a, workflow, bytes)?;
    fs::write(a.join(".gitignore"), "scratch.log\n")?;
    fs::write(a.join("scratch.log"), "ignored")?;
    git_at(&a, &["add", "."]);
    fs::write(b.join(".gitignore"), "*.log\n")?;
    fs::write(b.join("nested/ignored.log"), "ignored")?;
    fs::write(b.join("nested/tracked.rs"), "pub struct Example;\n")?;
    fs::write(b.join("nested-other.rs"), "pub struct Outside;\n")?;
    git_at(&b, &["add", "."]);
    fs::write(b.join("nested/local.txt"), "untracked")?;

    let (built, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "build",
            "--include-root",
            "sub-a",
            "--include-root",
            "sub-b/nested",
        ],
    )?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(built.pointer("/result/complete"), Some(&json!(true)));
    let graph = saved_graph(ws)?;
    assert!(graph.complete && graph.omitted_sources.is_empty());
    let solution = graph
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::GsnSolution)
        .ok_or("missing solution")?;
    let pin = solution.source.as_ref().ok_or("missing evidence")?;
    assert_eq!(pin.key.as_str(), "sub-a/.github/workflows/release.yml");
    assert_eq!(pin.sha256, sha256_hex(bytes));
    assert!(graph.edges.iter().any(|e| e.kind == EdgeKind::EvidencesGoal
        && e.from == solution.id
        && e.to == "gsn-goal:G1"));
    assert_eq!(
        source_keys(&graph),
        BTreeSet::from([
            "sub-a/.github/workflows/release.yml",
            "sub-a/.gitignore",
            "sub-a/assurance-case.json",
            "sub-b/nested/local.txt",
            "sub-b/nested/tracked.rs",
        ])
    );
    Ok(())
}

#[test]
fn umbrella_keeps_linked_worktree_membership_under_a_plain_ancestor() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let repo = ws.join("repo");
    let plain = ws.join("plain");
    let wt = plain.join("wt");
    fs::create_dir_all(repo.join("sub"))?;
    git_at(&repo, &["init", "-q"]);
    fs::write(repo.join(".gitignore"), "*.log\n")?;
    fs::write(repo.join("sub/tracked.rs"), "pub struct Example;\n")?;
    git_at(&repo, &["add", "."]);
    git_at(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    git_at(&repo, &["worktree", "add", "-q", "--detach", "../plain/wt"]);
    assert!(wt.join(".git").is_file());
    fs::write(wt.join("sub/local.txt"), "untracked")?;
    fs::write(wt.join("sub/scratch.log"), "ignored")?;
    fs::write(plain.join("notes.txt"), "plain source")?;

    let (built, code) = run_cli(&plain, &["repo-graph", "build", "--include-root", "wt/sub"])?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(
        source_keys(&saved_graph(&plain)?),
        BTreeSet::from(["wt/sub/local.txt", "wt/sub/tracked.rs"])
    );

    let (built, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "build",
            "--include-root",
            "plain",
            "--include-root",
            "plain/wt/sub",
        ],
    )?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(
        source_keys(&saved_graph(ws)?),
        BTreeSet::from([
            "plain/notes.txt",
            "plain/wt/.gitignore",
            "plain/wt/sub/local.txt",
            "plain/wt/sub/tracked.rs",
        ])
    );
    Ok(())
}

#[test]
fn plain_walk_skips_only_regular_git_markers() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let child = ws.join("child");
    fs::create_dir(&child)?;
    fs::write(child.join(".GiT"), "gitdir: elsewhere\n")?;
    fs::write(child.join(".gitignore"), "*.log\n")?;
    let (built, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(
        source_keys(&saved_graph(ws)?),
        BTreeSet::from(["child/.gitignore"])
    );

    #[cfg(unix)]
    {
        fs::remove_file(child.join(".GiT"))?;
        std::os::unix::fs::symlink(".gitignore", child.join(".git"))?;
        let (error, code) = run_cli(ws, &["repo-graph", "build"])?;
        assert_eq!(code, 2, "{error}");
        assert_eq!(error.pointer("/error/code"), Some(&json!("irregular_file")));
    }
    Ok(())
}

#[test]
fn plain_scope_keeps_metadata_and_leaves_selected_git_children_to_git() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let child = ws.join("plain/child");
    for dir in [".github/workflows", ".cargo", ".config", "child"] {
        fs::create_dir_all(ws.join("plain").join(dir))?;
    }
    let expected = [
        "plain/.github/workflows/release.yml",
        "plain/.cargo/config",
        "plain/.cargo/config.toml",
        "plain/.config/nextest.toml",
        "plain/child/.gitignore",
    ];
    for path in expected {
        fs::write(ws.join(path), "# configuration\n")?;
    }
    git_at(&child, &["init", "-q"]);
    fs::write(child.join(".gitignore"), "scratch.log\n")?;
    fs::write(child.join("scratch.log"), "ignored")?;
    fs::write(ws.join("plain/.cargo/credentials.toml"), "excluded")?;
    let (built, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "build",
            "--include-root",
            "plain",
            "--include-root",
            "plain/child",
        ],
    )?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(source_keys(&saved_graph(ws)?), BTreeSet::from(expected));
    Ok(())
}

#[test]
fn missing_solution_evidence_keeps_an_incomplete_graph_without_the_edge() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let missing = "missing/evidence.json";
    git_at(ws, &["init", "-q"]);
    write_solution_case(ws, missing, b"{}")?;
    let (built, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(built.pointer("/result/complete"), Some(&json!(false)));
    let graph = saved_graph(ws)?;
    assert!(!graph.complete);
    assert_eq!(graph.omitted_sources, [Key::parse(missing)?]);
    assert!(graph.nodes.iter().any(|n| n.id == "gsn-goal:G1"));
    assert!(
        graph
            .nodes
            .iter()
            .any(|n| n.kind == NodeKind::GsnSolution && n.source.is_none())
    );
    assert!(
        !graph
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::EvidencesGoal)
    );
    Ok(())
}

#[test]
fn scoped_graph_refuses_omissions_and_tracks_local_headers() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::create_dir_all(ws.join("app/src"))?;
    fs::create_dir_all(ws.join("adjacent"))?;
    fs::write(ws.join("adjacent/large.rs"), vec![b' '; 2_097_153])?;
    fs::write(ws.join("app/api.h"), "void run();")?;
    fs::write(ws.join("app/src/main.cc"), "#include \"../api.h\"\n")?;
    let (error, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 2);
    assert_eq!(error.pointer("/error/observed"), Some(&json!(2_097_153)));
    let (built, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "build",
            "--include-root",
            "app/src",
            "--include-root",
            "app",
            "--include-root",
            "app",
        ],
    )?;
    assert_eq!(code, 0);
    assert_eq!(
        built.pointer("/result/include_roots"),
        Some(&json!(["app", "app/src"]))
    );
    assert_eq!(run_cli(ws, &["repo-graph", "check"])?.1, 0);
    let impact = |paths: &str| run_cli(ws, &["repo-graph", "impact", "--changed", paths]);
    let (result, code) = impact("app/api.h")?;
    assert_eq!(code, 0);
    assert_eq!(
        result.pointer("/result/dependency_breakdown/inferred_edges"),
        Some(&json!(1))
    );
    let (error, code) = impact("app/api.h,missing.c")?;
    assert_eq!(code, 2);
    assert_eq!(
        error.pointer("/error/unmatched_targets"),
        Some(&json!(["missing.c"]))
    );
    fs::write(ws.join("app/src/bad.c"), [0xff])?;
    assert_eq!(run_cli(ws, &["repo-graph", "check"])?.1, 2);
    Ok(())
}

#[test]
fn graph_preserves_local_package_and_requirement_identity_in_parallel_products() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    for product in ["first", "second"] {
        let path = ws.join(product);
        for dir in ["docs", "data/src", "monitor/src"] {
            fs::create_dir_all(path.join(dir))?;
        }
        fs::write(
            path.join("data/Cargo.toml"),
            "[package]\nname='data'\nversion='1.0.0'\n",
        )?;
        fs::write(
            path.join("monitor/Cargo.toml"),
            "[package]\nname='monitor'\nversion='1.0.0'\n[dependencies]\ndata={path='../data'}\n",
        )?;
        fs::write(path.join("data/src/lib.rs"), "pub fn read() {}\n")?;
        fs::write(
            path.join("monitor/src/lib.rs"),
            "use data::read;\n/// Verifies: AC-1\n#[test]\nfn sample() { read(); }\n",
        )?;
        fs::write(
            path.join("docs/requirements.md"),
            "| ID | Shall |\n| --- | --- |\n| AC-1 | Sample the monitor. |\n| SYS-2 | Reject expired samples. |\n",
        )?;
    }
    let (built, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    assert_eq!(built.pointer("/result/stats/packages"), Some(&json!(4)));
    assert_eq!(built.pointer("/result/stats/requirements"), Some(&json!(4)));
    let impact = |path: &str| run_cli(ws, &["repo-graph", "impact", "--changed", path]);
    let (result, code) = impact("first/data/src/lib.rs")?;
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        result.pointer("/result/affected_modules"),
        Some(&json!([
            "mod:first:data:src:lib.rs",
            "mod:first:monitor:src:lib.rs"
        ]))
    );
    assert_eq!(
        result.pointer("/result/affected_requirements"),
        Some(&json!(["req:first:AC-1"]))
    );
    let (result, code) = impact("second/docs/requirements.md")?;
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        result.pointer("/result/affected_requirements"),
        Some(&json!(["req:second:AC-1", "req:second:SYS-2"]))
    );
    assert_eq!(
        result.pointer("/result/recommended_tests"),
        Some(&json!(["second/monitor/src/lib.rs#sample"]))
    );
    fs::write(
        ws.join("second/docs/requirements.md"),
        "| AC-1 | A |\n| AC-1 | B |\n",
    )?;
    let (error, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 2);
    assert_eq!(
        error.pointer("/error/code"),
        Some(&json!("duplicate_requirement"))
    );
    Ok(())
}

#[test]
fn repeated_test_names_keep_their_own_links_and_bounded_locations() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::create_dir(ws.join("tests"))?;
    let mut source = String::new();
    for i in 0..20 {
        use std::fmt::Write as _;
        writeln!(
            source,
            "mod group_{i} {{\n/// Verifies: AC-{i}\n#[test]\nfn Rejects() {{}}\n}}"
        )?;
    }
    fs::write(ws.join("tests/limits.rs"), source)?;
    let (built, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    let graph: Value = serde_json::from_slice(&fs::read(ws.join(".critx/repo-graph.json"))?)?;
    let edges = graph
        .get("edges")
        .and_then(Value::as_array)
        .ok_or("no edges")?;
    for i in 0..20 {
        let id = format!("test:tests:limits.rs:Rejects:{}", 5 * i + 4);
        let mut verified = edges.iter().filter(|e| e.get("from") == Some(&json!(id)));
        assert_eq!(
            verified.next().and_then(|e| e.get("to")),
            Some(&json!(format!("req:AC-{i}")))
        );
        assert!(verified.next().is_none());
    }
    let (query, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "query",
            "--term",
            "rejects",
            "--kind",
            "module",
        ],
    )?;
    assert_eq!(code, 0, "{query}");
    let symbols = query
        .pointer("/result/matches/0/matched_symbols")
        .and_then(Value::as_array)
        .ok_or("no matched symbols")?;
    assert_eq!(symbols.len(), 16);
    assert_eq!(
        symbols.last().and_then(|s| s.get("location")),
        Some(&json!("tests/limits.rs:79"))
    );
    Ok(())
}

#[test]
fn graph_neighborhoods_follow_directed_cycles_and_enforce_bounds() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::create_dir(ws.join("widgets"))?;
    fs::write(ws.join("shared.ts"), "import { a } from './widgets/a';")?;
    fs::write(ws.join("widgets/a.ts"), "import { b } from './b';")?;
    fs::write(ws.join("widgets/b.ts"), "import { data } from '../shared';")?;
    fs::write(ws.join("shared.py"), "def other(): pass")?;
    let query = |hops: &str, limit: &str| {
        run_cli(
            ws,
            &[
                "repo-graph",
                "query",
                "--node",
                "shared.ts",
                "--neighbors",
                hops,
                "--limit",
                limit,
            ],
        )
    };
    for (hops, expected) in [("0", 0), ("1", 1), ("2", 2), ("3", 3), ("4", 3)] {
        let (response, code) = query(hops, "1")?;
        assert_eq!(code, 0, "{response}");
        for direction in ["incoming", "outgoing"] {
            let edges = response
                .pointer(&format!("/result/matches/0/{direction}"))
                .and_then(Value::as_array)
                .ok_or("missing edges")?;
            assert_eq!(edges.len(), expected, "{response}");
        }
        if expected >= 2 {
            assert_eq!(
                response.pointer("/result/matches/0/outgoing/1/to"),
                Some(&json!("mod:widgets:b.ts"))
            );
            assert_eq!(
                response.pointer("/result/matches/0/incoming/1/from"),
                Some(&json!("mod:widgets:a.ts"))
            );
            assert_eq!(
                response.pointer("/result/matches/0/incoming/1/hop"),
                Some(&json!(2))
            );
        }
    }
    for (hops, limit) in [("0", "0"), ("1", "101"), ("5", "1")] {
        assert_eq!(query(hops, limit)?.1, 2);
    }
    let path = |hops: &str| {
        run_cli(
            ws,
            &[
                "repo-graph",
                "path",
                "--from",
                "shared.ts",
                "--to",
                "widgets/b.ts",
                "--max-hops",
                hops,
            ],
        )
    };
    assert_eq!(path("0")?.1, 2);
    assert_eq!(path("1")?.0.pointer("/result/found"), Some(&json!(false)));
    assert_eq!(path("16")?.0.pointer("/result/hops"), Some(&json!(2)));
    assert_eq!(path("17")?.1, 2);
    Ok(())
}

#[test]
fn graph_freshness_detects_changed_edges_even_when_all_digests_match() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::write(ws.join("clock.h"), "void tick();")?;
    fs::write(ws.join("app.c"), "#include \"clock.h\"\n")?;
    assert_eq!(run_cli(ws, &["repo-graph", "build"])?.1, 0);
    let path = ws.join(".critx/repo-graph.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let edge = saved.pointer_mut("/edges/0").ok_or("no include edge")?;
    edge["from"] = json!("mod:clock.h");
    edge["to"] = json!("mod:app.c");
    fs::write(path, serde_json::to_vec(&saved)?)?;
    let (report, code) = run_cli(ws, &["repo-graph", "check"])?;
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        report.pointer("/result/changed_sections"),
        Some(&json!(["edges"]))
    );
    assert_eq!(report.pointer("/result/fresh"), Some(&json!(false)));
    Ok(())
}

#[test]
fn impact_preserves_git_paths_and_refuses_a_bad_base_even_with_explicit_seeds() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let git = |args: &[&str]| git_env::run(|git| git.current_dir(ws).args(args).output());
    assert!(git(&["init", "-q"]).status.success());
    let base = git(&["write-tree"]);
    assert!(base.status.success());
    let base = std::str::from_utf8(&base.stdout)?.trim();
    let name = "types,λ.h";
    fs::write(ws.join("other.h"), "int other;")?;
    fs::write(ws.join(name), "int before;")?;
    assert!(git(&["add", "--", name]).status.success());
    fs::write(ws.join(name), "int after;")?;
    let (result, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "impact",
            "--git-diff",
            "--base",
            "bad-revision",
            "--changed",
            "other.h",
        ],
    )?;
    assert_eq!(code, 2);
    assert_eq!(
        result.pointer("/error/code"),
        Some(&json!("git_diff_failed"))
    );
    let (result, code) = run_cli(ws, &["repo-graph", "impact", "--git-diff", "--base", base])?;
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        result.pointer("/result/touched_seeds"),
        Some(&json!([
            format!("id:{}", sha256_hex(format!("mod:{name}").as_bytes())),
            "mod:other.h"
        ]))
    );
    Ok(())
}

#[test]
fn graph_build_refuses_invalid_utf8_in_requirements_and_manifests() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::create_dir(ws.join("docs"))?;
    for rel in [
        "docs/requirements.md",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
    ] {
        fs::write(ws.join(rel), [0xff])?;
        let (error, code) = run_cli(ws, &["repo-graph", "build"])?;
        assert_eq!(code, 2, "{rel}: {error}");
        assert_eq!(
            error.pointer("/error/code"),
            Some(&json!("invalid_source_encoding"))
        );
        assert!(!ws.join(".critx/repo-graph.json").exists());
        fs::remove_file(ws.join(rel))?;
    }
    Ok(())
}

#[test]
fn scoped_inventory_and_bubbles_keep_repository_boundaries() -> TestResult {
    use critx_workflow::repo_graph::render::build_regen_bubble_book;
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?;
    fs::create_dir_all(ws.join("app/src/deep"))?;
    fs::create_dir_all(ws.join("core/src"))?;
    fs::write(
        ws.join("app/Cargo.toml"),
        "[package]\nname='app'\nversion='1.0.0'\nlicense-file='COPYING'\n[dependencies]\ncore={path='../core'}\n",
    )?;
    fs::write(
        ws.join("app/COPYING"),
        "SPDX-License-Identifier: Apache-2.0\n",
    )?;
    fs::write(
        ws.join("core/Cargo.toml"),
        "[package]\nname='core'\nversion='1.0.0'\nlicense='MIT'\n",
    )?;
    fs::write(ws.join("core/src/lib.rs"), "pub fn run() {}")?;
    for n in 0..55 {
        fs::write(ws.join(format!("app/src/deep/file{n}.rs")), "fn f() {}")?;
    }
    let (result, code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "sbom",
            "--include-root",
            "app",
            "--include-root",
            "core",
            "--output",
            "inventory.cdx.json",
        ],
    )?;
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        result.pointer("/result/license_summary/by_license/Apache-2.0"),
        Some(&json!(1))
    );
    assert_eq!(
        result.pointer("/result/sbom_sha256"),
        Some(&json!(
            sha256_hex(&fs::read(ws.join("inventory.cdx.json"))?).to_string()
        ))
    );
    let (result, code) = run_cli(
        &ws,
        &[
            "repo-graph",
            "build",
            "--include-root",
            "core",
            "--include-root",
            "app",
        ],
    )?;
    assert_eq!(code, 0, "{result}");
    let graph = critx_workflow::repo_graph::GraphView::new(saved_graph(&ws)?, None)?;
    let book = build_regen_bubble_book(&graph);
    assert_eq!(book, build_regen_bubble_book(&graph));
    let views = book
        .get("views")
        .and_then(Value::as_array)
        .ok_or("missing views")?;
    let root = views.first().ok_or("missing root")?;
    assert_eq!(root.get("id"), Some(&json!("root")));
    assert_eq!(
        root.get("nodes").and_then(Value::as_array).map(Vec::len),
        Some(2)
    );
    assert_eq!(root.pointer("/edges/0/label"), Some(&json!("1 deps")));
    assert_eq!(
        root.pointer("/edges/0/description"),
        Some(&json!("1 depends_on links"))
    );
    assert!(views.len() <= 256);
    let mut tail = false;
    for view in views {
        assert_eq!(view.pointer("/layout/kind"), Some(&json!("bubble_graph")));
        let nodes = view.get("nodes").and_then(Value::as_array).ok_or("nodes")?;
        assert!(nodes.len() <= 32);
        for node in nodes {
            assert!(
                node.get("weight")
                    .and_then(Value::as_f64)
                    .is_some_and(|w| w > 0.0)
            );
            if let Some(child) = node.get("child") {
                assert!(views.iter().any(|v| v.get("id") == Some(child)));
            }
            tail |= node.get("label").and_then(Value::as_str) == Some("other (24 files)");
        }
    }
    assert!(tail);
    Ok(())
}

// Synthetic commit trees share one base. No linked checkout is needed.
#[test]
#[expect(
    clippy::too_many_lines,
    clippy::indexing_slicing,
    reason = "J-TEST: use one shared base and compare the four known fixture rows and worker assignments"
)]
fn plans_distinguish_all_four_tiers_and_hold_finalizers() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let git = |args: &[&str]| -> TestResult<String> {
        let out = Command::new("git")
            .envs(git_env::ENV)
            .current_dir(ws)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    };
    git(&["init", "--template="])?;
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers=['a','b','c','d']\n",
    )?;
    for name in ["a", "b", "c", "d"] {
        fs::create_dir_all(ws.join(name).join("src"))?;
        let deps = if name == "c" {
            "[dependencies]\na={path='../a'}\nb={path='../b'}\n"
        } else {
            ""
        };
        fs::write(
            ws.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\n{deps}"),
        )?;
        fs::write(ws.join(name).join("src/lib.rs"), "pub fn go() {}\n")?;
    }
    git(&["add", "."])?;
    git(&["commit", "-m", "base"])?;
    let base = git(&["rev-parse", "HEAD"])?;
    let (brief, code) = run_cli(ws, &["repo-graph", "brief"])?;
    assert_eq!(code, 0, "{brief}");
    assert_eq!(brief["format"], "critx.repo-brief/1");
    let (summary, code) = run_cli(ws, &["verify", "--incremental", "--suites", "workflow-cli"])?;
    assert_eq!(code, 0, "{summary}");
    assert_eq!(summary["result"], "no_changes");
    let (status, code) = run_cli(ws, &["verify", "status", "latest"])?;
    assert_eq!(code, 0, "{status}");
    assert_eq!(status, summary);
    let branch = |name: &str, body: &str| -> TestResult<String> {
        let key = format!("{name}/src/lib.rs");
        fs::write(ws.join(&key), body)?;
        git(&["add", &key])?;
        let tree = git(&["write-tree"])?;
        let commit = git(&["commit-tree", &tree, "-p", &base, "-m", name])?;
        fs::write(ws.join(&key), "pub fn go() {}\n")?;
        git(&["add", &key])?;
        Ok(commit)
    };
    let a = branch("a", "pub fn left() {}\n")?;
    for (name, tier) in [("d", 0), ("b", 1), ("c", 2), ("a", 3)] {
        let b = branch(name, "pub fn right() {}\n")?;
        let (plan, code) = run_cli(ws, &["repo-graph", "merge-plan", "--base", &base, &a, &b])?;
        assert_eq!(plan["result"]["pairs"][0]["tier"], tier, "{plan}");
        assert_eq!(code, i32::from(tier == 3), "{plan}");
    }
    let (diff, code) = run_cli(ws, &["repo-graph", "diff", &base, &a])?;
    assert_eq!(code, 0, "{diff}");
    assert_eq!(diff["result"]["paths"], json!(["a/src/lib.rs"]));
    fs::write(
        ws.join("tasks.json"),
        serde_json::to_vec(&json!([
        {"id":"a","writes":["a/src/","Cargo.lock"]},{"id":"b","writes":["b/src/"]},
        {"id":"c","writes":["c/src/"],"needs":["a","b"]}]))?,
    )?;
    let (plan, code) = run_cli(
        ws,
        &[
            "repo-graph",
            "partition",
            "--base",
            &base,
            "--tasks",
            "tasks.json",
        ],
    )?;
    assert_eq!(code, 0, "{plan}");
    let rows = &plan["result"]["assignments"];
    assert_eq!(rows[0]["wave"], 1);
    assert_eq!(rows[1]["wave"], 1);
    assert_eq!(rows[2]["wave"], 2);
    let path = ws.join("assignment.json");
    fs::write(&path, serde_json::to_vec(&rows[0])?)?;
    let f = critx_workflow::repo_graph::fence::Assignment::load(
        &path,
        rows[0]["fence_sha256"]
            .as_str()
            .ok_or("missing fence digest")?,
    )?;
    let owned = format!(
        "{}/src/new.rs",
        rows[0]["task_ids"][0].as_str().ok_or("task")?
    );
    f.check(None, Some(&owned))?;
    f.check(Some(&owned), None)?;
    assert!(f.check(Some(&owned), Some("Cargo.lock")).is_err());
    assert!(f.check(Some("elsewhere"), Some(&owned)).is_err());
    Ok(())
}

#[test]
fn legacy_upgrade_retains_multiplicity_and_cannot_rebind_stale_authorship() -> TestResult {
    let temp = tempfile::tempdir()?;
    let ws = temp.path();
    create_sample_workspace(ws)?;
    fs::create_dir_all(ws.join(".critx"))?;
    let legacy = ws.join(".critx/repo-graph.forge.json");
    let new = ws.join(".critx/repo-graph.overlay.json");
    let note = json!({"target_id":"crates/core/src/lib.rs","author":"human","role":"reader","summary":"Preserve this line.","bound_sha256":"a".repeat(64)});
    let original = serde_json::to_vec(
        &json!({"format":"critx.repo-graph-forge/1","annotations":[note,note]}),
    )?;
    fs::write(&legacy, &original)?;
    let (built, code) = run_cli(ws, &["repo-graph", "build"])?;
    assert_eq!(code, 0, "{built}");
    let overlay = fs::read(&new)?;
    let doc: Value = serde_json::from_slice(&overlay)?;
    let notes = doc
        .get("annotations")
        .and_then(Value::as_array)
        .ok_or("missing notes")?;
    let [first, second] = notes.as_slice() else {
        return Err("expected two annotations".into());
    };
    assert_ne!(first["id"], second["id"]);
    for item in notes {
        assert_eq!(item["role"], "reader");
        assert_eq!(item.get("summary"), note.get("summary"));
        assert_eq!(item.get("bound_sha256"), note.get("bound_sha256"));
    }
    assert_eq!(fs::read(&legacy)?, original);
    assert_eq!(run_cli(ws, &["repo-graph", "check"])?.1, 1);
    fs::write(&legacy, "{}")?;
    assert_ne!(run_cli(ws, &["repo-graph", "build"])?.1, 0);
    assert_eq!(fs::read(new)?, overlay);
    Ok(())
}

#[test]
fn runner_verification_inputs_do_not_promote_a_test_to_a_shipping_read() -> TestResult {
    let temp = tempfile::tempdir()?;
    let ws = temp.path();
    let pkg = ws.join("crates/critx-runners");
    for folder in ["src", "tests", "catalog", "resources/native"] {
        fs::create_dir_all(pkg.join(folder))?;
    }
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/critx-runners']\n",
    )?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname='critx-runners'\nversion='0.2.0'\n",
    )?;
    fs::write(pkg.join("build.rs"), "fn main() {}\n")?;
    fs::write(
        pkg.join("src/lib.rs"),
        "pub const CFG:&str=include_str!(\"../catalog/nextest.toml\");\n",
    )?;
    fs::write(pkg.join("catalog/nextest.toml"), "[profile.ci]\n")?;
    fs::write(pkg.join("resources/native/scope-exec.rs"), "fn main() {}\n")?;
    fs::write(pkg.join("tests/check.rs"), "#[test] fn check() {}\n")?;
    for (name, expected) in [
        ("tests/check.rs", false),
        ("catalog/nextest.toml", true),
        ("resources/native/scope-exec.rs", true),
        ("src/lib.rs", true),
    ] {
        let key = format!("crates/critx-runners/{name}");
        let (impact, code) = run_cli(ws, &["repo-graph", "impact", "--changed", &key])?;
        assert_eq!(code, 0, "{impact}");
        let result = impact.get("result").ok_or("missing result")?;
        assert_eq!(
            result["runner_binary_affected"], expected,
            "{name} {result}"
        );
        assert_eq!(result["fallbacks"], json!([]));
        assert!(
            result["affected_gates"]
                .as_array()
                .is_some_and(|gates| gates.contains(&json!("fuzz")))
        );
    }
    Ok(())
}

#[test]
fn cli_preserves_verification_and_task_file_refusals() -> TestResult {
    let tmp = tempfile::tempdir()?;
    fs::write(tmp.path().join("tasks.json"), "[{")?;
    for (command, args) in [
        ("verify", &["verify", "status", "../bad", "--json"][..]),
        (
            "repo-graph-partition",
            &[
                "repo-graph",
                "partition",
                "--base",
                "HEAD",
                "--tasks",
                "tasks.json",
                "--json",
            ],
        ),
    ] {
        let (row, code) = run_cli(tmp.path(), args)?;
        assert_eq!(code, 2);
        assert_eq!(row.get("ok"), Some(&json!(false)));
        assert_eq!(row.get("command"), Some(&json!(command)));
        for field in ["code", "where", "message", "next"] {
            assert!(
                row.get("error")
                    .and_then(|e| e.get(field))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "{row}"
            );
        }
        if command == "verify" {
            assert_eq!(row.get("release_authorized"), Some(&json!(false)));
            assert_eq!(row.get("domain_acceptance"), Some(&json!(false)));
        }
    }
    Ok(())
}
