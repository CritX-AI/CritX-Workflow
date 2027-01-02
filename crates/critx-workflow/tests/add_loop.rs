#![cfg(feature = "cli")]
//! End-to-end ADD gates, closure and transport parity on disposable originals.
#[cfg(feature = "mcp")]
mod git_env;
#[cfg(feature = "mcp")]
mod mcp_client;
#[path = "support/readonly.rs"]
mod readonly;
use critx_protocol::add::AddBundle;
use critx_wire::{Bytes, Key, Limits, inventory_bytes, read_inventory, sha256_digest, sha256_hex};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SOURCE: &str = "//! Implements: REQ-01\npub fn run() {}\n/// Verifies: REQ-01\n#[test]\nfn test_one() { run(); }\n";
const GRAPH: &str = ".critx/repo-graph.json";
const CASE: &str = "assurance-case.json";
const DEFER: &str = "J-DEFERRED: This change has no format conversions.";

fn run(root: &Path, args: &[&str], code: i32) -> Test<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .current_dir(root)
        .args(args)
        .output()?;
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    let value = serde_json::from_slice(&output.stdout)?;
    if args.first() == Some(&"add") {
        let mut canonical = critx_wire::canonical_json_bytes(&value)?;
        canonical.push(b'\n');
        assert_eq!(canonical, output.stdout);
    }
    Ok(value)
}

fn gate(result: &Value, id: &str) -> Test<Value> {
    Ok(result
        .get("gates")
        .and_then(Value::as_array)
        .ok_or("no gates")?
        .iter()
        .find(|row| row.get("rule_id") == Some(&json!(format!("CX-ADD-{id}"))))
        .and_then(|row| row.get("status"))
        .ok_or("missing gate")?
        .clone())
}

fn fixture(ws: &Path) -> Test<Value> {
    fs::create_dir_all(ws.join("src"))?;
    fs::create_dir_all(ws.join(".critx"))?;
    fs::write(ws.join("src/lib.rs"), SOURCE)?;
    fs::write(ws.join("design.txt"), "A counterexample")?;
    fs::write(ws.join("bounds.txt"), "One writer")?;
    fs::write(
        ws.join("critx-guidelines.lock"),
        include_bytes!("../../../critx-guidelines.lock"),
    )?;
    let case = json!({
        "format":"critx.assurance-case/2",
        "case":{"id":"fixture","title":"Test","subject":"Run","root_goal":"G1",
            "revision":{"number":1,"predecessor_sha256":null},"modules":[]},
        "authority_boundary":{"domain_acceptance":false,"external_authority":false},
        "nodes":[
            {"id":"G1","kind":"goal","claim_kind":"design_goal","statement":"The run has an entry point.","status":"supported","undeveloped":false,"uninstantiated":false},
            {"id":"C","kind":"context","statement":"One process.","status":"supported","undeveloped":false,"uninstantiated":false,
             "cites":[{"path":"bounds.txt","sha256":sha256_digest(b"One writer")}]},
            {"id":"A","kind":"assumption","statement":"A trusted checkout.","status":"supported","undeveloped":false,"uninstantiated":false},
            {"id":"CG","kind":"goal","claim_kind":"hypothesis","statement":"The caller may be missing.","status":"supported","undeveloped":false,"uninstantiated":false},
            {"id":"Sn","kind":"solution","statement":"The source calls run.","status":"supported","undeveloped":false,"uninstantiated":false,
             "evidence":{"path":"src/lib.rs","sha256":sha256_digest(SOURCE.as_bytes()),"kind":"design","dimension":"evidence_linked","class":"design_record"}},
            {"id":"CSn","kind":"solution","statement":"Counterexample design.","status":"supported","undeveloped":false,"uninstantiated":false,
             "evidence":{"path":"design.txt","sha256":sha256_digest(b"A counterexample"),"kind":"design","dimension":"evidence_linked","class":"design_record"}}
        ],
        "links":[
            {"id":"context","kind":"in_context_of","from":"G1","to":"C"},
            {"id":"assume","kind":"in_context_of","from":"G1","to":"A"},
            {"id":"support","kind":"supported_by","from":"G1","to":"Sn"},
            {"id":"attack","kind":"challenges","from":"CG","to":"G1","defeated":true},
            {"id":"scenario","kind":"supported_by","from":"CG","to":"CSn"},
            {"id":"answer","kind":"challenges","from":"Sn","to":"attack"}
        ]
    });
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    Ok(case)
}

fn review() -> Test<Value> {
    Ok(serde_json::from_slice(include_bytes!(
        "../../critx-review/tests/fixtures/review-r1.json"
    ))?)
}

fn clean_review() -> Test<Value> {
    let mut saved = review()?;
    for pointer in ["/dispositions", "/remarks", "/judgements/0/remarks"] {
        *saved.pointer_mut(pointer).ok_or("review")? = json!([]);
    }
    *saved
        .pointer_mut("/judgements/0/verdict")
        .ok_or("verdict")? = json!("clean");
    Ok(saved)
}

fn project(ws: &Path) -> Test {
    fs::create_dir_all(ws.join("docs"))?;
    fs::write(
        ws.join("docs/regen.project.json"),
        br#"{"format":"regen.project/2","input":"a.md","output":"a.html"}"#,
    )?;
    fs::write(ws.join("docs/a.md"), "# A")?;
    fs::write(ws.join("docs/a.html"), "<h1>A</h1>")?;
    Ok(())
}

#[test]
fn bundle_closes_all_citations_and_rejects_resealed_omissions() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    fs::write(
        ws.join("review.json"),
        serde_json::to_vec(&clean_review()?)?,
    )?;
    let check = run(ws, &["add", "check", "--auto-graph"], 0)?;
    assert!(!ws.join(GRAPH).exists());
    assert_eq!(
        check.get("trace_summary"),
        Some(
            &json!({"requirements_total":1,"implemented_count":1,"verified_count":1,"stale_overlay_notes":0,"unresolved_challenges":0})
        )
    );
    for id in [
        "CLAIM-FIRST",
        "CHALLENGE",
        "GRAPH-IMPACT",
        "TRANSFORM",
        "SEPARATION",
        "BUNDLE-GATE",
    ] {
        assert_eq!(gate(&check, id)?, "pass");
    }
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--id",
        "sample",
        "--output",
        "out",
        "--review",
        "review.json",
    ];
    let result = run(ws, &seal, 0)?;
    assert!(ws.join(GRAPH).is_file());
    let output = ws.join("out");
    let bytes = fs::read(output.join("add-bundle.json"))?;
    let limits = Limits::default();
    let mut bundle = AddBundle::decode(&bytes, &limits)?;
    assert_eq!(bundle.encode()?, bytes);
    assert_eq!(bundle.id, "sample");
    assert_eq!(bundle.reviews.len(), 1);
    assert_eq!(bundle.transformations.len(), 1);
    assert!(
        !bundle.authority_boundary.release_authorized
            && !bundle.authority_boundary.domain_acceptance
    );
    let inventory = fs::read(output.join("inventory.json"))?;
    let mut entries = read_inventory(&inventory, &limits)?;
    assert!(entries.is_sorted_by(|a, b| a.key < b.key));
    assert_eq!(entries.len(), bundle.all_bindings()?.len() + 1);
    assert_eq!(
        result.get("inventory_sha256"),
        Some(&json!(sha256_hex(&inventory)))
    );
    for key in [
        "bounds.txt",
        "src/lib.rs",
        "design.txt",
        "docs/a.md",
        "docs/a.html",
        "docs/regen.project.json",
        "review.json",
        CASE,
        GRAPH,
        "critx-guidelines.lock",
    ] {
        let original = fs::read(ws.join(key))?;
        assert_eq!(fs::read(output.join(key))?, original);
        assert!(entries.contains(&Bytes::of(Key::parse(key)?, &original)));
    }
    run(ws, &seal, 2)?;
    fs::remove_file(ws.join("design.txt"))?;
    let status = ["add", "status", "--bundle", "out"];
    run(ws, &status, 0)?;
    fs::remove_file(output.join("design.txt"))?;
    run(ws, &status, 1)?;
    entries.retain(|e| e.key.as_str() != "design.txt");
    fs::write(
        output.join("inventory.json"),
        inventory_bytes(&entries, &limits)?,
    )?;
    run(ws, &status, 1)?;
    bundle.trace_summary.stale_overlay_notes = 1;
    assert!(bundle.validate().is_err());
    bundle.trace_summary.stale_overlay_notes = 0;
    bundle.authority_boundary.release_authorized = true;
    assert!(bundle.encode().is_err());
    Ok(())
}

#[test]
fn fresh_graph_cannot_hide_stale_notes_incomplete_trace_or_missing_evidence() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    fs::write(ws.join("src/other.rs"), "pub fn other() {}")?;
    run(
        ws,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "src/other.rs",
            "--author",
            "agent",
            "--summary",
            "Precondition",
        ],
        0,
    )?;
    run(ws, &["repo-graph", "build"], 0)?;
    let check = ["add", "check", "--defer-transform", DEFER];
    assert_eq!(gate(&run(ws, &check, 0)?, "TRANSFORM")?, "deferred");
    fs::write(
        ws.join("src/other.rs"),
        "//! Implements: REQ-02\npub fn changed() {}",
    )?;
    let stale = run(ws, &check, 1)?;
    assert_eq!(
        stale.pointer("/trace_summary/stale_overlay_notes"),
        Some(&json!(1))
    );
    assert_eq!(gate(&stale, "GRAPH-IMPACT")?, "unmet");
    let blocked = run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "release",
            "--defer-transform",
            DEFER,
        ],
        1,
    )?;
    assert!(!ws.join("release").exists());
    assert_eq!(
        blocked.pointer("/trace_summary/requirements_total"),
        Some(&json!(2))
    );
    assert_eq!(
        blocked.pointer("/trace_summary/verified_count"),
        Some(&json!(1))
    );
    assert_eq!(gate(&blocked, "BUNDLE-GATE")?, "unmet");
    fs::write(ws.join("design.txt"), "changed")?;
    assert_eq!(gate(&run(ws, &check, 1)?, "CLAIM-FIRST")?, "unmet");
    Ok(())
}

#[test]
fn linked_set_and_infrastructure_bind_their_relative_originals() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let module = ws.join("arguments");
    fixture(&module)?;
    fs::copy(
        module.join("critx-guidelines.lock"),
        ws.join("critx-guidelines.lock"),
    )?;
    let bytes = fs::read(module.join(CASE))?;
    let set = json!({"format":"critx.assurance-set/1","root":"fixture",
        "cases":[{"id":"fixture","key":"arguments/assurance-case.json","byte_len":bytes.len(),"sha256":sha256_hex(&bytes)}]});
    fs::write(ws.join("set.json"), serde_json::to_vec(&set)?)?;
    fs::write(module.join("set.json"), serde_json::to_vec(&set)?)?;
    let rejected = run(ws, &["add", "check", "--case", "arguments/set.json"], 2)?;
    assert_eq!(
        rejected.pointer("/error/where/key"),
        Some(&json!("arguments/set.json"))
    );
    assert!(
        rejected
            .pointer("/error/next")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("workspace root"))
    );
    fs::create_dir(ws.join("infra"))?;
    fs::write(ws.join("infra/service.yml"), "services: {}")?;
    fs::write(
        ws.join("infra/inventory.json"),
        inventory_bytes(
            &[Bytes::of(Key::parse("service.yml")?, b"services: {}")],
            &Limits::default(),
        )?,
    )?;
    review_originals(ws)?;
    fs::write(
        ws.join("review.json"),
        serde_json::to_vec(&rejection("reviewer")?)?,
    )?;
    let args = [
        "add",
        "bundle",
        "--allow-design-only",
        "--review",
        "review.json",
        "--case",
        "set.json",
        "--auto-graph",
        "--output",
        "out",
        "--infra",
        "infra/inventory.json",
    ];
    run(ws, &args, 0)?;
    for item in [
        "arguments/assurance-case.json",
        "arguments/design.txt",
        "arguments/bounds.txt",
        "arguments/src/lib.rs",
        "infra/inventory.json",
        "infra/service.yml",
    ] {
        assert!(ws.join("out").join(item).is_file(), "{item}");
    }
    run(ws, &["add", "status", "--bundle", "out"], 0)?;
    examine_if_selected(&ws.join("out"))?;
    fs::write(ws.join("infra/service.yml"), "modified")?;
    let check = run(
        ws,
        &["add", "check", "--case", "set.json", "--infra", "infra"],
        1,
    )?;
    assert_eq!(gate(&check, "SEPARATION")?, "unmet");
    Ok(())
}

#[test]
fn challenge_policy_and_transform_are_independent() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    let check = ["add", "check", "--auto-graph"];
    let missing = run(ws, &check, 1)?;
    assert_eq!(gate(&missing, "TRANSFORM")?, "unmet");
    run(
        ws,
        &["add", "check", "--defer-transform", "J-DEFERRED: "],
        2,
    )?;
    project(ws)?;
    fs::write(ws.join("docs/a.html"), "")?;
    fs::write(
        ws.join("critx-guidelines.lock"),
        br#"{"version":"1.3.0-rc.1"}"#,
    )?;
    *case.pointer_mut("/nodes/0/status").ok_or("goal")? = json!("challenged");
    case.get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .pop();
    case.pointer_mut("/links/3")
        .and_then(Value::as_object_mut)
        .ok_or("attack")?
        .remove("defeated");
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    let blocked = run(ws, &check, 1)?;
    assert_eq!(
        blocked.pointer("/trace_summary/unresolved_challenges"),
        Some(&json!(1))
    );
    for id in ["CHALLENGE", "TRANSFORM", "SEPARATION", "BUNDLE-GATE"] {
        assert_eq!(gate(&blocked, id)?, "unmet");
    }
    *case
        .pointer_mut("/authority_boundary/domain_acceptance")
        .ok_or("authority")? = true.into();
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    run(ws, &check, 2)?;
    run(ws, &["add", "check", "--case", "../another.json"], 2)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_inputs_and_output_ancestors() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    std::os::unix::fs::symlink(ws.join("src"), ws.join("alias"))?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--output",
            "alias/out",
            "--auto-graph",
            "--defer-transform",
            DEFER,
        ],
        2,
    )?;
    run(ws, &["add", "check", "--case", "alias/lib.rs"], 2)?;
    assert!(!ws.join("src/out").exists());
    std::os::unix::fs::symlink(ws.join(CASE), ws.join(".critx/alias.json"))?;
    run(ws, &["add", "check"], 2)?;
    Ok(())
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_uses_the_same_closed_actions_and_root() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?;
    fixture(&ws)?;
    project(&ws)?;
    let (client, mut child) =
        mcp_client::connect(&["--root".as_ref(), ws.as_os_str()], &ws).await?;
    let tool = "critx_workflow_add";
    fs::create_dir(ws.join(".critx/foo.json"))?;
    let args = json!({"action":"check","auto_graph":true});
    let (content, error) = mcp_client::called(&client, tool, args).await?;
    assert!(!error, "{content}");
    assert_eq!(
        serde_json::from_str::<Value>(&content)?,
        run(&ws, &["add", "check", "--auto-graph"], 0)?
    );
    let seal = json!({"action":"bundle","allow_design_only":true,"auto_graph":true,"output":"out"});
    let (content, error) = mcp_client::called(&client, tool, seal).await?;
    assert!(!error, "{content}");
    assert!(
        !mcp_client::called(&client, tool, json!({"action":"status","bundle":"out"}))
            .await?
            .1
    );
    let oversized = ws.join("oversize.json");
    let ceiling = Limits::default().artifacts.max_file_bytes;
    fs::File::create(oversized)?.set_len(ceiling + 1)?;
    for (args, request) in [
        (
            ["add", "bundle", "--output", "../escape"],
            json!({"action":"bundle","output":"../escape"}),
        ),
        (
            ["add", "check", "--case", "oversize.json"],
            json!({"action":"check","case":"oversize.json"}),
        ),
    ] {
        let cli = run(&ws, &args, 2)?;
        let (body, error) = mcp_client::called(&client, tool, request).await?;
        assert!(error);
        assert_eq!(serde_json::from_str::<Value>(&body)?, cli);
        for field in ["code", "message", "where", "next"] {
            assert!(cli.pointer(&format!("/error/{field}")).is_some());
        }
        if args.last() == Some(&"oversize.json") {
            assert_eq!(cli.pointer("/error/code"), Some(&json!("limit_exceeded")));
            assert_eq!(cli.pointer("/error/where/ceiling"), Some(&json!(ceiling)));
            assert_eq!(
                cli.pointer("/error/where/observed"),
                Some(&json!(ceiling + 1))
            );
        }
    }
    for action in ["check", "bundle", "status"] {
        let mut request = json!({"action":action,"other":"ignored"});
        if action == "bundle" {
            request
                .as_object_mut()
                .ok_or("request")?
                .insert("output".into(), json!("out"));
        }
        assert!(serde_json::from_value::<critx_workflow::add_loop::Request>(request).is_err());
    }
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

#[test]
fn shared_critic_verdict_counts_only_after_protocol_decoding() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    without_challenges(&mut case)?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    let check = ["add", "check", "--auto-graph", "--defer-transform", DEFER];
    assert_eq!(gate(&run(ws, &check, 1)?, "CHALLENGE")?, "unmet");
    let path = ws.join(".critx/decision.json");
    let bytes = include_bytes!("../../critx-state/tests/fixtures/lifecycle/critic-verdict.json");
    fs::write(&path, bytes)?;
    assert_eq!(gate(&run(ws, &check, 0)?, "CHALLENGE")?, "pass");
    let mut verdict: Value = serde_json::from_slice(bytes)?;
    *verdict.get_mut("verdict").ok_or("verdict")? = json!("revise");
    *verdict.get_mut("findings").ok_or("findings")? =
        json!([{"id":"F1","issue":"gap","target":"G1","action":"revise"}]);
    fs::write(&path, serde_json::to_vec(&verdict)?)?;
    let blocked = run(ws, &check, 1)?;
    assert_eq!(
        blocked.pointer("/trace_summary/unresolved_challenges"),
        Some(&json!(1))
    );
    verdict.as_object_mut().ok_or("verdict")?.remove("plan");
    fs::write(path, serde_json::to_vec(&verdict)?)?;
    run(ws, &check, 2)?;
    Ok(())
}

#[test]
fn output_is_repeatable_and_status_never_rebuilds_an_original() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    let summary = run(ws, &["add", "status"], 1)?;
    assert_eq!(summary.get("gates_checked"), Some(&json!(false)));
    run(
        ws,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "src/lib.rs",
            "--author",
            "agent",
            "--summary",
            "Called",
        ],
        0,
    )?;
    let seal = |dir| {
        run(
            ws,
            &[
                "add",
                "bundle",
                "--allow-design-only",
                "--output",
                dir,
                "--auto-graph",
                "--defer-transform",
                DEFER,
            ],
            0,
        )
    };
    let first = seal("out/first")?;
    fs::create_dir(ws.join("out/second"))?;
    let second = seal("out/second")?;
    for field in ["inventory_sha256", "bundle_sha256"] {
        assert_eq!(first.get(field), second.get(field));
    }
    assert!(
        ws.join("out/second/.critx/repo-graph.overlay.json")
            .is_file()
    );
    run(ws, &["add", "status"], 0)?;
    let bundle = ws.join("out/first");
    let args = ["add", "status", "--bundle", "out/first"];
    fs::write(bundle.join("extra.txt"), "unlisted")?;
    run(ws, &args, 1)?;
    fs::remove_file(bundle.join("extra.txt"))?;
    fs::write(bundle.join("src/lib.rs"), "changed")?;
    run(ws, &args, 1)?;
    assert_eq!(fs::read(bundle.join("src/lib.rs"))?, b"changed");
    Ok(())
}

#[test]
fn projection_and_receipt_have_to_match_the_selected_originals() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    let check = ["add", "check", "--auto-graph"];
    let book = run(ws, &["assurance-case-project", CASE], 0)?;
    fs::write(ws.join("projection.json"), serde_json::to_vec(&book)?)?;
    run(ws, &check, 0)?;
    let key = ".critx/transformation.json";
    let receipt = json!({"format":"regen.transformation-receipt/1",
        "inputs":[Bytes::of(Key::parse("bounds.txt")?,b"One writer")],
        "outputs":[Bytes::of(Key::parse("table.md")?,b"One writer\n")]});
    fs::write(ws.join(key), serde_json::to_vec(&receipt)?)?;
    assert_eq!(gate(&run(ws, &check, 1)?, "TRANSFORM")?, "unmet");
    fs::write(ws.join("table.md"), b"One writer\n")?;
    run(ws, &check, 0)?;
    fs::write(ws.join("table.md"), b"Bad writer\n")?;
    assert_eq!(gate(&run(ws, &check, 1)?, "TRANSFORM")?, "unmet");
    Ok(())
}

#[test]
fn nested_case_and_regen_metrics_keep_their_own_binding_bases() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    for (field, path) in [
        ("/nodes/1/cites/0/path", "../bounds.txt"),
        ("/nodes/4/evidence/path", "../src/lib.rs"),
        ("/nodes/5/evidence/path", "../design.txt"),
    ] {
        *case.pointer_mut(field).ok_or("missing citation")? = json!(path);
    }
    let dir = ws.join("docs");
    fs::create_dir(&dir)?;
    fs::remove_file(ws.join(CASE))?;
    fs::write(dir.join(CASE), serde_json::to_vec(&case)?)?;
    let originals =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/packet/delivery/after");
    for (source, key) in [
        ("receive-metrics.json", "regen-metrics.json"),
        ("delivery.reqif", "input"),
        ("received.rst", "received.rst"),
    ] {
        fs::copy(originals.join(source), dir.join(key))?;
    }
    let args = [
        "add",
        "bundle",
        "--allow-design-only",
        "--case",
        "docs/assurance-case.json",
        "--graph",
        ".critx/custom.json",
        "--auto-graph",
        "--output",
        "out/metric",
    ];
    run(ws, &args, 0)?;
    for file in [
        "docs/input",
        "docs/received.rst",
        "docs/regen-metrics.json",
        "src/lib.rs",
        "design.txt",
        "bounds.txt",
        ".critx/custom.json",
    ] {
        assert!(ws.join("out/metric").join(file).is_file(), "{file}");
    }
    fs::write(dir.join("received.rst"), b"other output")?;
    let check = run(
        ws,
        &[
            "add",
            "check",
            "--case",
            "docs/assurance-case.json",
            "--auto-graph",
        ],
        1,
    )?;
    assert_eq!(gate(&check, "TRANSFORM")?, "unmet");
    run(ws, &["add", "status", "--bundle", "out/metric"], 0)?;
    Ok(())
}

fn set_field(doc: &mut Value, pointer: &str, value: Value) -> Test {
    *doc.pointer_mut(pointer)
        .ok_or_else(|| format!("missing {pointer}"))? = value;
    Ok(())
}

fn without_challenges(case: &mut Value) -> Test {
    case.get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .retain(|n| !matches!(n.get("id").and_then(Value::as_str), Some("CG" | "CSn")));
    case.get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .truncate(3);
    Ok(())
}

#[test]
fn claim_requires_supported_root_context_and_confidence() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let original = fixture(ws)?;
    project(ws)?;
    let check = ["add", "check", "--auto-graph"];
    for (node, status) in [
        (0, "planned"),
        (1, "in_progress"),
        (2, "not_run"),
        (4, "planned"),
    ] {
        let mut case = original.clone();
        set_field(&mut case, &format!("/nodes/{node}/status"), json!(status))?;
        fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
        assert_eq!(gate(&run(ws, &check, 1)?, "CLAIM-FIRST")?, "unmet");
    }
    let mut case = original.clone();
    case.pointer_mut("/nodes/1")
        .and_then(Value::as_object_mut)
        .ok_or("context")?
        .insert(
            "claim_point".into(),
            json!({"id":"CP","confidence":"Confidence"}),
        );
    let mut confidence = case.pointer("/nodes/0").ok_or("goal")?.clone();
    set_field(&mut confidence, "/id", json!("Confidence"))?;
    set_field(&mut confidence, "/status", json!("planned"))?;
    case.get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .push(confidence);
    case.get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .push(json!({"id":"basis","kind":"supported_by","from":"Confidence","to":"CSn"}));
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    assert_eq!(gate(&run(ws, &check, 1)?, "CLAIM-FIRST")?, "unmet");
    set_field(&mut case, "/nodes/6/status", json!("supported"))?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    run(ws, &check, 0)?;

    // An undeveloped goal is a leaf. Keep this a valid draft, so a structural
    // refusal cannot be mistaken for an unmet gate.
    let mut draft = original;
    without_challenges(&mut draft)?;
    draft
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .pop();
    draft
        .get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .pop();
    set_field(&mut draft, "/nodes/0/status", json!("unknown"))?;
    set_field(&mut draft, "/nodes/0/undeveloped", json!(true))?;
    fs::write(ws.join(CASE), serde_json::to_vec(&draft)?)?;
    assert_eq!(gate(&run(ws, &check, 1)?, "CLAIM-FIRST")?, "unmet");
    Ok(())
}

#[test]
fn incomplete_away_goal_blocks_a_supported_root() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut root = fixture(ws)?;
    project(ws)?;
    let mut child = root.clone();
    without_challenges(&mut child)?;
    set_field(&mut child, "/case/id", json!("child"))?;
    set_field(
        &mut root,
        "/case/modules",
        json!([{"id":"child","title":"Child"}]),
    )?;
    root.get_mut("nodes").and_then(Value::as_array_mut).ok_or("nodes")?
        .push(json!({"id":"Away","kind":"away_goal","away":{"module":"child","goal":"G1"},
        "statement":"The child has an entry point.","status":"supported","undeveloped":false,"uninstantiated":false}));
    root.get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .push(json!({"id":"external","kind":"supported_by","from":"G1","to":"Away"}));
    let check = ["add", "check", "--auto-graph", "--case", "set.json"];
    for (status, exit, expected) in [("planned", 1, "unmet"), ("supported", 0, "pass")] {
        set_field(&mut child, "/nodes/0/status", json!(status))?;
        let mut pins = Vec::new();
        for (id, key, case) in [("fixture", CASE, &root), ("child", "child.json", &child)] {
            let bytes = serde_json::to_vec(case)?;
            fs::write(ws.join(key), &bytes)?;
            pins.push(
                json!({"key":key,"id":id,"byte_len":bytes.len(),"sha256":sha256_hex(&bytes)}),
            );
        }
        let set = json!({"format":"critx.assurance-set/1","root":"fixture","cases":pins});
        fs::write(ws.join("set.json"), serde_json::to_vec(&set)?)?;
        assert_eq!(gate(&run(ws, &check, exit)?, "CLAIM-FIRST")?, expected);
    }
    Ok(())
}

#[test]
fn failed_preflight_and_unmet_gates_leave_the_workspace_graph_untouched() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--output",
        "out",
    ];
    assert_eq!(gate(&run(ws, &seal, 1)?, "TRANSFORM")?, "unmet");
    assert!(!ws.join(GRAPH).exists());
    project(ws)?;
    run(ws, &["repo-graph", "build"], 0)?;
    let before = fs::read(ws.join(GRAPH))?;
    fs::write(ws.join("src/other.rs"), "pub fn changed() {}")?;
    fs::write(ws.join("projection.json"), "{")?;
    run(ws, &seal, 2)?;
    assert_eq!(fs::read(ws.join(GRAPH))?, before);
    fs::remove_file(ws.join("projection.json"))?;
    let lock = ws.join("critx-guidelines.lock");
    let valid: Value = serde_json::from_slice(&fs::read(&lock)?)?;
    for field in ["commit", "policy_sha256", "inventory_sha256"] {
        let mut doc = valid.clone();
        doc.as_object_mut().ok_or("lock")?.remove(field);
        fs::write(&lock, serde_json::to_vec(&doc)?)?;
        assert_eq!(gate(&run(ws, &seal, 1)?, "SEPARATION")?, "unmet");
        run(ws, &["add", "status"], 1)?;
        assert_eq!(fs::read(ws.join(GRAPH))?, before);
        set_field(&mut doc, "/version", json!("1.3.0"))?;
        doc.as_object_mut()
            .ok_or("lock")?
            .insert(field.into(), json!("invalid"));
        fs::write(&lock, serde_json::to_vec(&doc)?)?;
        assert_eq!(
            gate(
                &run(ws, &["add", "check", "--auto-graph"], 1)?,
                "SEPARATION"
            )?,
            "unmet"
        );
    }
    fs::write(&lock, serde_json::to_vec(&valid)?)?;
    // The reserved name is discovered only when forming the final inventory.
    fs::copy(&lock, ws.join("inventory.json"))?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--output",
            "out",
            "--auto-graph",
            "--lock",
            "inventory.json",
        ],
        2,
    )?;
    assert_eq!(fs::read(ws.join(GRAPH))?, before);
    assert!(!ws.join("out").exists());
    Ok(())
}

// The caller may select an independent ADD reader for the same disposable
// originals. A source-only test installation has no external tool dependency.
fn examine_bundle(dir: &Path, exit: i32) -> Test<Option<Value>> {
    let Some(cert) = std::env::var_os("CRITX_CERT_BIN") else {
        return Ok(None);
    };
    let output = Command::new(cert)
        .current_dir(dir)
        .args([
            "verify",
            "add-bundle.json",
            "--reader",
            "critx.add-bundle/2",
            "--input",
            "inventory.json",
            "--format",
            "json",
        ])
        .output()?;
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    Ok(Some(serde_json::from_slice(&output.stdout)?))
}

fn examine_if_selected(dir: &Path) -> Test {
    let Some(report) = examine_bundle(dir, 0)? else {
        return Ok(());
    };
    let rows = report
        .get("obligations")
        .and_then(Value::as_array)
        .ok_or("obligations")?;
    assert_eq!(rows.len(), 7);
    for row in rows {
        assert!(
            row.get("criterion")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("add-"))
        );
        assert_eq!(row.get("outcome"), Some(&json!("pass")));
    }
    Ok(())
}

fn review_originals(ws: &Path) -> Test {
    fs::create_dir_all(ws.join("originals"))?;
    fs::write(
        ws.join("source.json"),
        include_bytes!("../../critx-review/tests/fixtures/source.json"),
    )?;
    fs::write(
        ws.join("originals/draft-1.md"),
        include_bytes!("../../critx-review/tests/fixtures/draft.md"),
    )?;
    Ok(())
}

fn rejection(actor: &str) -> Test<Value> {
    let mut saved = review()?;
    set_field(&mut saved, "/dispositions/0/actor", json!(actor))?;
    set_field(
        &mut saved,
        "/dispositions/0/action",
        json!({"reject":{"reason":"The example intentionally marks this cell blocked."}}),
    )?;
    Ok(saved)
}

#[test]
fn clean_judgements_supply_challenge_credit_without_counter_goals() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    without_challenges(&mut case)?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    project(ws)?;
    let mut saved = clean_review()?;
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--output",
        "out",
        "--review",
        "review.json",
    ];
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    let check = ["add", "check", "--auto-graph", "--review", "review.json"];
    let draft = "originals/draft-1.md";
    review_originals(ws)?;
    fs::remove_file(ws.join(draft))?;
    for stale in [false, true] {
        if stale {
            fs::write(ws.join(draft), "changed")?;
        }
        for args in [check.as_slice(), seal.as_slice()] {
            let result = run(ws, args, 1)?;
            assert_eq!(gate(&result, "CHALLENGE")?, "unmet");
            assert_eq!(
                result.pointer("/review_coverage/approved_reviews"),
                Some(&json!(0))
            );
        }
        assert!(!ws.join("out").exists());
    }
    review_originals(ws)?;
    for args in [check.as_slice(), seal.as_slice()] {
        let result = run(ws, args, 0)?;
        assert_eq!(gate(&result, "CHALLENGE")?, "pass");
        assert_eq!(
            result.pointer("/review_coverage/covered_units"),
            Some(&json!(0))
        );
    }
    let out = ws.join("out");
    let inventory = read_inventory(&fs::read(out.join("inventory.json"))?, &Limits::default())?;
    for key in [draft, "source.json"] {
        assert!(inventory.contains(&Bytes::of(Key::parse(key)?, &fs::read(ws.join(key))?)));
    }
    run(ws, &["add", "status", "--bundle", "out"], 0)?;
    examine_if_selected(&out)?;

    // A refused bundle leaves no output. Give CERT the same two defects
    // independently in the previously sealed handoff.
    fs::remove_file(out.join(draft))?;
    for stale in [false, true] {
        if stale {
            fs::write(out.join(draft), "changed")?;
        }
        assert_unverified(ws)?;
        if let Some(report) = examine_bundle(&out, 1)? {
            let rows = report
                .get("obligations")
                .and_then(Value::as_array)
                .ok_or("obligations")?;
            assert!(
                rows.iter().any(
                    |row| row.get("criterion") == Some(&json!("add-gates-complete"))
                        && row.get("outcome") == Some(&json!("fail"))
                ),
                "{report}"
            );
        }
    }
    set_field(&mut saved, "/judgements", json!([]))?;
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    assert_eq!(gate(&run(ws, &check, 1)?, "CHALLENGE")?, "unmet");
    Ok(())
}

#[test]
fn challenge_accepts_inventory_bound_originals_from_earlier_writers() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    without_challenges(&mut case)?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    project(ws)?;
    fs::write(
        ws.join("review.json"),
        serde_json::to_vec(&clean_review()?)?,
    )?;
    // Keep the graph from before either original was supplied for the defective export.
    run(ws, &["repo-graph", "build"], 0)?;
    let incomplete = fs::read(ws.join(GRAPH))?;
    review_originals(ws)?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "out",
            "--review",
            "review.json",
        ],
        0,
    )?;
    let out = ws.join("out");
    let entries = || -> Test<usize> {
        Ok(read_inventory(&fs::read(out.join("inventory.json"))?, &Limits::default())?.len())
    };
    let complete = || -> Test {
        assert_eq!(entries()?, 13);
        run(ws, &["add", "status", "--bundle", "out"], 0)?;
        examine_if_selected(&out)
    };
    complete()?;
    // The graph still binds both originals. Only CHALLENGE omitted them.
    let originals = ["originals/draft-1.md", "source.json"];
    reseal(&out, |doc| {
        let gates = doc
            .get_mut("gates")
            .and_then(Value::as_array_mut)
            .ok_or("gates")?;
        let challenge = gates
            .iter_mut()
            .find(|r| r.get("rule_id") == Some(&json!("CX-ADD-CHALLENGE")))
            .ok_or("challenge gate")?;
        let evidence = challenge
            .get_mut("evidence")
            .and_then(Value::as_array_mut)
            .ok_or("evidence")?;
        evidence.retain(|b| {
            !originals
                .iter()
                .any(|key| b.get("key") == Some(&json!(key)))
        });
        Ok(())
    })?;
    complete()?;
    for key in originals {
        reseal(&out, |doc| omit(doc, key))?;
        fs::remove_file(out.join(key))?;
    }
    fs::remove_dir(out.join("originals"))?;
    rebind_original(&out, GRAPH, &incomplete)?;
    assert_eq!(entries()?, 11);
    assert_unverified(ws)?;
    examine_bundle(&out, 1)?;
    Ok(())
}

#[test]
fn blocking_reviews_need_entitled_closure_and_sealed_witnesses() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--output",
        "out",
        "--review",
        "review.json",
    ];
    fs::write(
        ws.join("review.json"),
        include_bytes!("../../critx-review/tests/fixtures/review-r1.json"),
    )?;
    let blocked = run(ws, &seal, 1)?;
    assert_eq!(gate(&blocked, "CHALLENGE")?, "unmet");
    assert_eq!(
        blocked.pointer("/trace_summary/unresolved_challenges"),
        Some(&json!(0))
    );
    fs::write(
        ws.join("review.json"),
        serde_json::to_vec(&rejection("reviewer")?)?,
    )?;
    assert_eq!(gate(&run(ws, &seal, 1)?, "CHALLENGE")?, "unmet");
    review_originals(ws)?;
    for (actor, exit) in [("editor", 1), ("reviewer", 0)] {
        fs::write(
            ws.join("review.json"),
            serde_json::to_vec(&rejection(actor)?)?,
        )?;
        let result = run(ws, &seal, exit)?;
        assert_eq!(
            gate(&result, "CHALLENGE")?,
            if exit == 0 { "pass" } else { "unmet" }
        );
    }
    let out = ws.join("out");
    let limits = Limits::default();
    let inventory = read_inventory(&fs::read(out.join("inventory.json"))?, &limits)?;
    let bundle = AddBundle::decode(&fs::read(out.join("add-bundle.json"))?, &limits)?;
    let row = bundle
        .gates
        .iter()
        .find(|row| row.rule_id == "CX-ADD-CHALLENGE")
        .ok_or("challenge gate")?;
    for key in ["source.json", "originals/draft-1.md"] {
        let binding = Bytes::of(Key::parse(key)?, &fs::read(ws.join(key))?);
        assert!(inventory.contains(&binding) && row.evidence.contains(&binding));
    }
    examine_if_selected(&out)?;
    run(ws, &["add", "status", "--bundle", "out"], 0)?;
    reseal(&out, |doc| omit(doc, "originals/draft-1.md"))?;
    fs::remove_file(out.join("originals/draft-1.md"))?;
    fs::remove_dir(out.join("originals"))?;
    assert_unverified(ws)
}

// Recompute every enclosing binding so that the semantic check, not a byte
// mismatch in the outer envelope, must detect the changed original.
fn reseal(dir: &Path, change: impl FnOnce(&mut Value) -> Test) -> Test {
    let path = dir.join("add-bundle.json");
    let limits = Limits::default();
    let mut doc = serde_json::to_value(AddBundle::decode(&fs::read(&path)?, &limits)?)?;
    change(&mut doc)?;
    let bundle = AddBundle::from_payload(doc)?;
    let encoded = bundle.encode()?;
    fs::write(&path, &encoded)?;
    let mut entries = bundle.all_bindings()?;
    entries.push(Bytes::of(Key::parse("add-bundle.json")?, &encoded));
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    fs::write(
        dir.join("inventory.json"),
        inventory_bytes(&entries, &limits)?,
    )?;
    Ok(())
}

fn omit(doc: &mut Value, key: &str) -> Test {
    for gate in doc
        .get_mut("gates")
        .and_then(Value::as_array_mut)
        .ok_or("gates")?
    {
        gate.get_mut("evidence")
            .and_then(Value::as_array_mut)
            .ok_or("evidence")?
            .retain(|b| b.get("key") != Some(&json!(key)));
    }
    Ok(())
}

fn rebind(dir: &Path, key: &str, data: &Value) -> Test {
    rebind_original(dir, key, &serde_json::to_vec(data)?)
}

fn rebind_original(dir: &Path, key: &str, bytes: &[u8]) -> Test {
    fn replace(value: &mut Value, pin: &Bytes) -> Test {
        match value {
            Value::Array(items) => {
                for item in items {
                    replace(item, pin)?;
                }
            }
            Value::Object(object) if object.get("key") == Some(&json!(pin.key)) => {
                object.insert("byte_len".into(), json!(pin.byte_len));
                object.insert("sha256".into(), json!(pin.sha256));
            }
            Value::Object(object) => {
                for child in object.values_mut() {
                    replace(child, pin)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let pin = Bytes::of(Key::parse(key)?, bytes);
    fs::write(dir.join(key), bytes)?;
    reseal(dir, |doc| replace(doc, &pin))
}

fn assert_unverified(ws: &Path) -> Test {
    let report = run(ws, &["add", "status", "--bundle", "out"], 1)?;
    assert_eq!(report.get("verified"), Some(&json!(false)));
    assert_eq!(report.get("ok"), Some(&json!(false)));
    Ok(())
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: reseal independent mutations of a common inventory to check each inner binding"
)]
fn status_rechecks_inner_claims_after_resealing() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let case = fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    fs::write(
        ws.join("review.json"),
        serde_json::to_vec(&clean_review()?)?,
    )?;
    run(
        ws,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "src/lib.rs",
            "--author",
            "agent",
            "--summary",
            "Called",
        ],
        0,
    )?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--review",
            "review.json",
            "--output",
            "out",
        ],
        0,
    )?;
    let dir = ws.join("out");
    let status = ["add", "status", "--bundle", "out"];
    run(ws, &status, 0)?;
    for (key, pointer, value) in [
        ("critx-guidelines.lock", "/commit", json!("bad")),
        ("critx-guidelines.lock", "/inventory_sha256", json!(null)),
        ("critx-guidelines.lock", "/policy_sha256", json!(null)),
        (CASE, "/nodes/0/status", json!("planned")),
        (GRAPH, "/complete", json!(false)),
        (GRAPH, "/omitted_sources", json!(["missing.rs"])),
        (
            ".critx/repo-graph.overlay.json",
            "/annotations/0/bound_sha256",
            json!("b".repeat(64)),
        ),
    ] {
        let original = fs::read(dir.join(key))?;
        let mut modified: Value = serde_json::from_slice(&original)?;
        set_field(&mut modified, pointer, value)?;
        rebind(&dir, key, &modified)?;
        assert_unverified(ws)?;
        rebind_original(&dir, key, &original)?;
        run(ws, &status, 0)?;
    }
    let mut graph: Value = serde_json::from_slice(&fs::read(dir.join(GRAPH))?)?;
    let original = graph.clone();
    let node = graph
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .iter_mut()
        .find(|n| n.get("kind") == Some(&json!("module")))
        .ok_or("module")?;
    set_field(node, "/source/sha256", json!("a".repeat(64)))?;
    rebind(&dir, GRAPH, &graph)?;
    assert_unverified(ws)?;
    rebind(&dir, GRAPH, &original)?;
    rebind(&dir, "review.json", &review()?)?;
    assert_unverified(ws)?;
    rebind(&dir, "review.json", &clean_review()?)?;
    reseal(&dir, |doc| {
        set_field(doc, "/trace_summary/implemented_count", json!(2))?;
        set_field(doc, "/trace_summary/verified_count", json!(2))?;
        set_field(doc, "/trace_summary/requirements_total", json!(2))
    })?;
    assert_unverified(ws)?;
    reseal(&dir, |doc| {
        set_field(doc, "/trace_summary/implemented_count", json!(1))?;
        set_field(doc, "/trace_summary/verified_count", json!(1))?;
        set_field(doc, "/trace_summary/requirements_total", json!(1))
    })?;
    run(ws, &status, 0)?;
    let mut no_challenges = case.clone();
    without_challenges(&mut no_challenges)?;
    rebind(&dir, CASE, &no_challenges)?;
    let mut empty = clean_review()?;
    set_field(&mut empty, "/judgements", json!([]))?;
    rebind(&dir, "review.json", &empty)?;
    assert_unverified(ws)?;
    rebind(&dir, "review.json", &clean_review()?)?;
    // The graph also binds the case original. Replacing just the review cannot restore it.
    assert_unverified(ws)?;
    rebind(&dir, CASE, &case)?;
    run(ws, &status, 0)?;
    Ok(())
}

#[test]
fn status_rejects_noncanonical_bytes_even_with_a_matching_inventory() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "out",
        ],
        0,
    )?;
    let dir = ws.join("out");
    let file = dir.join("add-bundle.json");
    let mut bytes = fs::read(&file)?;
    bytes.push(b'\n');
    fs::write(file, &bytes)?;
    let limits = Limits::default();
    let manifest = dir.join("inventory.json");
    let mut entries = read_inventory(&fs::read(&manifest)?, &limits)?;
    let pin = entries
        .iter_mut()
        .find(|b| b.key.as_str() == "add-bundle.json")
        .ok_or("bundle")?;
    *pin = Bytes::of(pin.key.clone(), &bytes);
    fs::write(manifest, inventory_bytes(&entries, &limits)?)?;
    assert_unverified(ws)
}

#[test]
fn missing_solution_with_consistent_outer_bindings_fails_verification() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "out",
        ],
        0,
    )?;
    let dir = ws.join("out");
    reseal(&dir, |doc| omit(doc, "design.txt"))?;
    fs::remove_file(dir.join("design.txt"))?;
    assert_unverified(ws)
}

#[test]
fn rejection_entitlement_follows_the_disposition_chain_to_its_root() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    let mut saved = review()?;
    let mut earlier = saved.pointer("/remarks/0").ok_or("remark")?.clone();
    set_field(&mut earlier, "/id", json!("earlier"))?;
    set_field(&mut earlier, "/severity", json!("minor"))?;
    saved
        .get_mut("remarks")
        .and_then(Value::as_array_mut)
        .ok_or("remarks")?
        .push(earlier);
    set_field(
        &mut saved,
        "/dispositions/0/action",
        json!({"resolve":{"reason":"The same issue was reviewed.","support":{"disposition":"prior"}}}),
    )?;
    saved.get_mut("dispositions").and_then(Value::as_array_mut).ok_or("dispositions")?.push(
        json!({"id":"prior","actor":"editor","remark":"earlier","action":{"reject":{"reason":"This status is intentional."}}}));
    let check = ["add", "check", "--auto-graph", "--review", "review.json"];
    for (actor, exit, expected) in [("editor", 1, "unmet"), ("reviewer", 0, "pass")] {
        set_field(&mut saved, "/dispositions/1/actor", json!(actor))?;
        fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
        assert_eq!(gate(&run(ws, &check, exit)?, "CHALLENGE")?, expected);
    }
    Ok(())
}

#[test]
fn origin_inventory_seals_additional_witnesses_and_rejects_stale_bytes() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    let limits = Limits::default();
    let mut rows = read_inventory(&fs::read(ws.join("source.json"))?, &limits)?;
    let extra = Bytes::of(Key::parse("witness.txt")?, b"observed");
    rows.push(extra.clone());
    let source = inventory_bytes(&rows, &limits)?;
    let mut saved = rejection("reviewer")?;
    set_field(
        &mut saved,
        "/origins/0/source/byte_len",
        json!(source.len()),
    )?;
    set_field(
        &mut saved,
        "/origins/0/source/sha256",
        json!(sha256_hex(&source)),
    )?;
    fs::write(ws.join("source.json"), source)?;
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--output",
        "out",
        "--review",
        "review.json",
    ];
    fs::write(ws.join("witness.txt"), b"altered")?;
    assert_eq!(gate(&run(ws, &seal, 1)?, "CHALLENGE")?, "unmet");
    fs::write(ws.join("witness.txt"), b"observed")?;
    run(ws, &seal, 0)?;
    assert!(read_inventory(&fs::read(ws.join("out/inventory.json"))?, &limits)?.contains(&extra));
    run(ws, &["add", "status", "--bundle", "out"], 0)?;
    examine_if_selected(&ws.join("out"))
}

#[test]
fn a_graph_with_no_requirements_cannot_support_a_handoff() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    project(ws)?;
    let source = b"pub fn run() {}";
    fs::write(ws.join("src/lib.rs"), source)?;
    set_field(
        &mut case,
        "/nodes/4/evidence/sha256",
        json!(sha256_digest(source)),
    )?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    let report = run(ws, &["add", "check", "--auto-graph"], 1)?;
    assert_eq!(gate(&report, "GRAPH-IMPACT")?, "unmet");
    assert_eq!(
        report.pointer("/trace_summary/requirements_total"),
        Some(&json!(0))
    );
    Ok(())
}

#[test]
fn status_cannot_upgrade_a_deferral_or_ignore_missing_transform_outputs() -> Test {
    for deferred in [true, false] {
        let tmp = tempfile::tempdir()?;
        let ws = tmp.path();
        fixture(ws)?;
        let mut args = vec![
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "out",
        ];
        if deferred {
            args.extend(["--defer-transform", DEFER]);
        } else {
            project(ws)?;
        }
        let result = run(ws, &args, 0)?;
        assert_eq!(result.get("all_gates_pass"), Some(&json!(!deferred)));
        run(ws, &["add", "status", "--bundle", "out"], 0)?;
        let dir = ws.join("out");
        if deferred {
            reseal(&dir, |doc| {
                let gate = doc
                    .get_mut("gates")
                    .and_then(Value::as_array_mut)
                    .ok_or("gates")?
                    .iter_mut()
                    .find(|row| row.get("rule_id") == Some(&json!("CX-ADD-TRANSFORM")))
                    .ok_or("transform")?;
                gate.as_object_mut().ok_or("gate")?.remove("note");
                set_field(gate, "/status", json!("pass"))
            })?;
        } else {
            reseal(&dir, |doc| omit(doc, "docs/a.html"))?;
            fs::remove_file(dir.join("docs/a.html"))?;
        }
        assert_unverified(ws)?;
    }
    Ok(())
}

#[test]
fn case_and_overlay_follow_the_examiners_named_record_bounds() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    project(ws)?;
    let check = ["add", "check", "--auto-graph"];
    let overlay = ws.join(".critx/repo-graph.overlay.json");
    fs::write(&overlay, br#"["critx.repo-graph-overlay/1",[],[],[]]"#)?;
    run(ws, &check, 2)?;
    fs::remove_file(overlay)?;
    let modules: Vec<_> = (0..257)
        .map(|id| json!({"id":format!("M{id}"),"title":"module"}))
        .collect();
    set_field(&mut case, "/case/modules", json!(modules))?;
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    assert_eq!(
        run(ws, &check, 2)?.pointer("/error/code"),
        Some(&json!("limit_exceeded"))
    );
    case.pointer_mut("/case/modules")
        .and_then(Value::as_array_mut)
        .ok_or("modules")?
        .pop();
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    run(ws, &check, 0)?;
    case.pointer_mut("/case/revision")
        .and_then(Value::as_object_mut)
        .ok_or("revision")?
        .remove("predecessor_sha256");
    fs::write(ws.join(CASE), serde_json::to_vec(&case)?)?;
    run(ws, &check, 2)?;
    Ok(())
}

#[test]
fn edit_closure_requires_both_retained_revisions_of_the_logical_subject() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    let mut saved = review()?;
    let after = include_bytes!("../../critx-review/tests/fixtures/fixed.md");
    let new_pin = Bytes::of(Key::parse("originals/draft-2.md")?, after);
    let old_pin = saved
        .pointer("/subjects/0/original")
        .ok_or("subject")?
        .clone();
    let target = saved
        .pointer("/units/0/anchor/target")
        .ok_or("target")?
        .clone();
    set_field(&mut saved, "/subjects/0/original", json!(new_pin))?;
    set_field(
        &mut saved,
        "/edits",
        json!([{"id":"fix","actor":"reviewer","document":"repo/draft.md",
        "before":old_pin,"after":new_pin,"replacements":[{"target":target,"replacement":"ready"}]}]),
    )?;
    set_field(
        &mut saved,
        "/dispositions/0/action",
        json!({"resolve":{"reason":"Updated the state.","support":{"edit":"fix"}}}),
    )?;
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    let seal = [
        "add",
        "bundle",
        "--allow-design-only",
        "--auto-graph",
        "--output",
        "out",
        "--review",
        "review.json",
    ];
    fs::write(ws.join(new_pin.key.as_str()), b"another change")?;
    assert_eq!(gate(&run(ws, &seal, 1)?, "CHALLENGE")?, "unmet");
    fs::write(ws.join(new_pin.key.as_str()), after)?;
    run(ws, &seal, 0)?;
    run(ws, &["add", "status", "--bundle", "out"], 0)?;
    examine_if_selected(&ws.join("out"))
}

#[test]
fn graph_publication_cannot_change_a_selected_directory() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    fs::create_dir(ws.join("docs/public"))?;
    fs::rename(ws.join("docs/a.html"), ws.join("docs/public/a.html"))?;
    let path = ws.join("docs/regen.project.json");
    fs::write(
        &path,
        br#"{"format":"regen.project/2","input":"a.md","output":"public"}"#,
    )?;
    for graph in ["OUT/graph.json", "docs/public/graph.json"] {
        run(
            ws,
            &[
                "add",
                "bundle",
                "--allow-design-only",
                "--auto-graph",
                "--graph",
                graph,
                "--output",
                "out",
            ],
            2,
        )?;
        assert!(!ws.join(graph).exists() && !ws.join("out").exists());
    }
    fs::write(path, br#"{"format":"regen.project/2","input":"a.md"}"#)?;
    assert_eq!(
        gate(&run(ws, &["add", "check", "--auto-graph"], 1)?, "TRANSFORM")?,
        "unmet"
    );
    Ok(())
}

fn assess_policy_bundle_offline(
    dir: &Path,
    subject: Option<(&str, &str)>,
) -> Test<critx_cert::Examination> {
    let schema_json: Value = serde_json::from_slice(critx_cert::POLICY_SCHEMA)?;
    let validator = jsonschema::validator_for(&schema_json)?;
    let policy_bytes = fs::read(dir.join("policy.json"))?;
    let policy_doc: Value = serde_json::from_slice(&policy_bytes)?;
    assert!(
        validator.is_valid(&policy_doc),
        "generated policy.json failed POLICY_SCHEMA validation: {policy_doc}"
    );
    assert_eq!(
        policy_doc.get("format"),
        Some(&json!("critx-cert-policy/1"))
    );
    assert_eq!(policy_doc.get("release"), Some(&json!("Hephaestus")));

    let limits = Limits::default();
    let inv_bytes = fs::read(dir.join("inventory.json"))?;
    let entries = read_inventory(&inv_bytes, &limits)?;
    let mut bodies: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len() + 1);
    for entry in &entries {
        let k = entry.key.to_string();
        let b = fs::read(dir.join(&k))?;
        bodies.push((k, b));
    }
    bodies.push(("inventory.json".to_owned(), inv_bytes.clone()));

    let mut sealed: Vec<critx_cert::SealedArtifact<'_>> = bodies
        .iter()
        .map(|(k, b)| critx_cert::SealedArtifact {
            key: k.as_str(),
            bytes: b.as_slice(),
        })
        .collect();
    for &(k, b) in critx_protocol::BUILTIN_PROFILES {
        if !bodies.iter().any(|(ek, _)| ek == k) {
            sealed.push(critx_cert::SealedArtifact { key: k, bytes: b });
        }
    }
    let set = critx_cert::ArtifactSet::new(&sealed, limits.artifacts)?;
    let mut views = critx_cert::BindingViews::default();
    views.sets.insert(critx_cert::ViewId::Delivery, set);

    let inv_ref = critx_cert::RecordRef {
        key: Key::parse("inventory.json")?,
        byte_len: inv_bytes.len() as u64,
        sha256: sha256_hex(&inv_bytes),
        format: critx_wire::INVENTORY_FORMAT.to_owned(),
    };
    let pol_ref = critx_cert::RecordRef {
        key: Key::parse("policy.json")?,
        byte_len: policy_bytes.len() as u64,
        sha256: sha256_hex(&policy_bytes),
        format: "critx-cert-policy/1".to_owned(),
    };
    let mut subjects = Vec::new();
    if let Some((subj_key, subj_fmt)) = subject {
        let subj_bytes = fs::read(dir.join(subj_key))?;
        subjects.push(critx_cert::RecordRef {
            key: Key::parse(subj_key)?,
            byte_len: subj_bytes.len() as u64,
            sha256: sha256_hex(&subj_bytes),
            format: subj_fmt.to_owned(),
        });
    }
    let selection = critx_cert::Selection {
        inventory: Some(inv_ref),
        policy: Some(pol_ref),
        subjects,
        ..critx_cert::Selection::default()
    };
    let exam = critx_cert::on_examination_stack(move || {
        critx_cert::examine(critx_cert::Purpose::Assess, &selection, views, &limits)
    })??;

    if let Some(cert_bin) = std::env::var_os("CRITX_CERT_BIN") {
        let mut cmd = Command::new(cert_bin);
        cmd.current_dir(dir).arg("assess");
        if let Some((subj_key, subj_fmt)) = subject {
            cmd.arg(subj_key).args(["--reader", subj_fmt]);
        }
        cmd.args([
            "--input",
            "inventory.json",
            "--policy",
            "policy.json",
            "--format",
            "json",
        ]);
        let out = cmd.output()?;
        assert_eq!(
            out.status.code(),
            Some(i32::from(!exam.complete())),
            "CRITX_CERT_BIN assess mismatch: {out:?}"
        );
    }
    Ok(exam)
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: exercises add policy across requirement-set, plan, and ReGen sysml/rst-needs plus fail-closed unstructured refusals"
)]
fn policy_from_requirements_and_plans_passes_offline_cert_and_refuses_unstructured() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fs::create_dir_all(ws.join("tools"))?;

    // 1. Verifiable regen.requirement-set/1 succeeds and passes offline CERT assess.
    let spec_bytes = b"| ID | Shall | Acceptance | Strength |\n| --- | --- | --- | --- |\n| REQ-01 | Gate voltage. | Rejects > 5V. | V2 |\n";
    fs::write(ws.join("spec.md"), spec_bytes)?;
    let req_set = json!({
        "format": "regen.requirement-set/1",
        "sources": [{
            "key": "spec.md",
            "byte_len": spec_bytes.len(),
            "sha256": sha256_hex(spec_bytes),
        }],
        "requirements": [{
            "id": "REQ-01",
            "shall": "Gate voltage.",
            "acceptance": "Rejects > 5V.",
            "strength": "V2",
            "domain": "power",
            "targets": ["aarch64-apple-darwin"]
        }]
    });
    fs::write(
        ws.join("req-set.json"),
        serde_json::to_vec_pretty(&req_set)?,
    )?;
    let res = run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "req-set.json",
            "--output",
            "out/req-set",
        ],
        0,
    )?;
    assert_eq!(res.get("command"), Some(&json!("add.policy")));
    assert_eq!(
        res.pointer("/preflight_examination/complete"),
        Some(&json!(true))
    );
    let exam = assess_policy_bundle_offline(&ws.join("out/req-set"), None)?;
    assert!(exam.complete());

    // Unstructured-only regen.requirement-set/1 is refused fail-closed.
    let unstructured_set = json!({
        "format": "regen.requirement-set/1",
        "sources": [{
            "key": "spec.md",
            "byte_len": spec_bytes.len(),
            "sha256": sha256_hex(spec_bytes),
        }],
        "requirements": [{
            "id": "REQ-PROSE-1",
            "text": "Narrative background note without verification acceptance or strength."
        }]
    });
    fs::write(
        ws.join("unstructured.json"),
        serde_json::to_vec_pretty(&unstructured_set)?,
    )?;
    let refused = run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "unstructured.json",
            "--output",
            "out/refused-unstructured",
        ],
        2,
    )?;
    assert_eq!(refused.get("ok"), Some(&json!(false)));
    assert!(!ws.join("out/refused-unstructured").exists());

    // 2. Plan with explicit verification checks succeeds; owner-only plan without checks refuses fail-closed.
    let subj = br#"{"heading":"Record"}"#;
    let tool = b"id = \"json-syntax\"\n";
    let tool_pol = br#"{"format":"critx-cert-policy/1","release":"Hephaestus","criteria":[{"id":"c1","check":"binding_matches","path":"subject.json"}]}"#;
    fs::write(ws.join("subject.json"), subj)?;
    fs::write(ws.join("tools/json-syntax.toml"), tool)?;
    fs::write(ws.join("tools/no-error.policy.json"), tool_pol)?;
    let plan = json!({
        "work_id": "heading",
        "id": "plan",
        "objective": "Validate heading syntax.",
        "domain_owner": "editor",
        "scope": {
            "subjects": [{
                "key": "subject.json",
                "byte_len": subj.len(),
                "sha256": sha256_hex(subj)
            }],
            "outputs": ["subject.json"],
            "in": ["heading"],
            "out": [],
            "constraints": [],
            "effects": [],
            "reversibility": "git checkout"
        },
        "criteria": [{
            "id": "AC-1",
            "subject": "subject.json",
            "condition": "Parses cleanly.",
            "basis": "evidence",
            "claim": {
                "property": "syntax",
                "domain": "document",
                "strength": "V2"
            },
            "checks": [{
                "id": "syntax",
                "definition": {
                    "key": "tools/json-syntax.toml",
                    "byte_len": tool.len(),
                    "sha256": sha256_hex(tool)
                },
                "policy": {
                    "key": "tools/no-error.policy.json",
                    "byte_len": tool_pol.len(),
                    "sha256": sha256_hex(tool_pol),
                    "format": "critx-cert-policy/1"
                },
                "predicate": "no-error-findings"
            }]
        }],
        "routes": []
    });
    fs::write(ws.join("plan.json"), serde_json::to_vec_pretty(&plan)?)?;
    run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "plan.json",
            "--output",
            "out/plan",
        ],
        0,
    )?;
    let plan_exam = assess_policy_bundle_offline(&ws.join("out/plan"), None)?;
    assert!(plan_exam.complete());

    let owner_only = json!({
        "work_id": "chapter",
        "id": "plan",
        "objective": "Editorial review only.",
        "domain_owner": "editor",
        "scope": {"subjects": [], "outputs": ["spec.md"], "in": ["spec"], "out": [], "constraints": [], "effects": [], "reversibility": "revert"},
        "criteria": [{
            "id": "AC-1",
            "basis": "owner",
            "condition": "Readable prose.",
            "subject": "spec.md",
            "claim": "Clear heading.",
            "checks": []
        }],
        "routes": []
    });
    fs::write(
        ws.join("owner-plan.json"),
        serde_json::to_vec_pretty(&owner_only)?,
    )?;
    run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "owner-plan.json",
            "--output",
            "out/owner-refused",
        ],
        2,
    )?;

    // 3. External ReGen formats (SysML and rst-needs) when regen is available on PATH.
    fs::write(
        ws.join("lock.sysml"),
        include_bytes!("../../critx-regen/tests/fixtures/import/lock.sysml"),
    )?;
    fs::write(
        ws.join("lock.rst"),
        include_bytes!("../../critx-regen/tests/fixtures/import/lock.rst"),
    )?;
    fs::write(
        ws.join("ubproject.toml"),
        include_bytes!("../../critx-regen/tests/fixtures/import/ubproject.toml"),
    )?;
    run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "lock.sysml",
            "--from",
            "sysml",
            "--output",
            "out/sysml",
        ],
        0,
    )?;
    assert!(assess_policy_bundle_offline(&ws.join("out/sysml"), None)?.complete());

    run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "lock.rst",
            "--from",
            "rst-needs",
            "--needs-config",
            "ubproject.toml",
            "--output",
            "out/rst",
        ],
        0,
    )?;
    assert!(assess_policy_bundle_offline(&ws.join("out/rst"), None)?.complete());

    // Unstructured rst-needs with zero verification links or acceptance/strength refuses fail-closed.
    fs::write(
        ws.join("prose-only.rst"),
        "Notes\n=====\n\n.. req::\n   :id: NOTE-1\n\n   Informational context without test links or verification attributes.\n",
    )?;
    run(
        ws,
        &[
            "add",
            "policy",
            "--requirements",
            "prose-only.rst",
            "--from",
            "rst-needs",
            "--needs-config",
            "ubproject.toml",
            "--output",
            "out/prose-refused",
        ],
        2,
    )?;
    Ok(())
}

#[test]
fn policy_from_deployment_pins_digests_rootfs_and_ports_and_refuses_unpinned_images() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();

    let pinned_compose = "\
services:
  runner:
    image: ghcr.io/critx-ai/critx-runners:0.2.0@sha256:4c9f8b7a6d5e4c3b2a1908f7e6d5c4b3a291807f6e5d4c3b2a1908f7e6d5c4b3
    read_only: true
    ports:
      - \"127.0.0.1:55432:5432/tcp\"
";
    fs::write(ws.join("compose.yaml"), pinned_compose)?;
    let out = run(
        ws,
        &[
            "add",
            "policy",
            "--deployment",
            "compose.yaml",
            "--from",
            "compose",
            "--output",
            "out/deploy",
        ],
        0,
    )?;
    assert!(ws.join("out/deploy/workload.json").is_file());
    assert!(ws.join("out/deploy/policy.json").is_file());
    assert!(ws.join("out/deploy/inventory.json").is_file());
    assert_eq!(
        out.pointer("/sources/deployment/workload_format"),
        Some(&json!("critx.workload-spec/2"))
    );

    let exam = assess_policy_bundle_offline(&ws.join("out/deploy"), None)?;
    assert!(exam.complete());

    // Tampering with workload.json port or image digest and re-sealing inventory fails CERT policy criteria!
    let deploy_dir = ws.join("out/deploy");
    let mut workload_doc: Value =
        serde_json::from_slice(&fs::read(deploy_dir.join("workload.json"))?)?;
    set_field(
        &mut workload_doc,
        "/services/runner/ports/0/published",
        json!(9999),
    )?;
    let drifted_bytes = serde_json::to_vec_pretty(&workload_doc)?;
    fs::write(deploy_dir.join("workload.json"), &drifted_bytes)?;
    let limits = Limits::default();
    let mut entries = read_inventory(&fs::read(deploy_dir.join("inventory.json"))?, &limits)?;
    for entry in &mut entries {
        if entry.key.as_str() == "workload.json" {
            *entry = Bytes::of(Key::parse("workload.json")?, &drifted_bytes);
        }
    }
    fs::write(
        deploy_dir.join("inventory.json"),
        inventory_bytes(&entries, &limits)?,
    )?;
    let drifted_exam = assess_policy_bundle_offline(&deploy_dir, None)?;
    assert!(!drifted_exam.complete());
    assert!(
        drifted_exam
            .obligations
            .iter()
            .any(|o| o.outcome == critx_cert::Outcome::Fail)
    );

    // Refuses :latest and digest-less images fail-closed.
    for (name, bad_image) in [
        ("latest.yaml", "ghcr.io/critx-ai/critx-runners:latest"),
        (
            "latest-digest.yaml",
            "ghcr.io/critx-ai/critx-runners:latest@sha256:4c9f8b7a6d5e4c3b2a1908f7e6d5c4b3a291807f6e5d4c3b2a1908f7e6d5c4b3",
        ),
        ("tag-only.yaml", "ghcr.io/critx-ai/critx-runners:0.2.0"),
    ] {
        fs::write(
            ws.join(name),
            format!("services:\n  runner:\n    image: {bad_image}\n    read_only: true\n"),
        )?;
        let out_dir = format!("out/bad-{name}");
        run(
            ws,
            &[
                "add",
                "policy",
                "--deployment",
                name,
                "--from",
                "compose",
                "--output",
                &out_dir,
            ],
            2,
        )?;
        assert!(!ws.join(&out_dir).exists());
    }
    Ok(())
}

fn assess_case_policy(ws: &Path) -> Test<critx_cert::Examination> {
    let res = run(
        ws,
        &[
            "add",
            "policy",
            "--case",
            CASE,
            "--output",
            "out/case-policy",
        ],
        0,
    )?;
    assert_eq!(
        res.pointer("/preflight_examination/complete"),
        Some(&json!(true))
    );
    let policy_doc: Value =
        serde_json::from_slice(&fs::read(ws.join("out/case-policy/policy.json"))?)?;
    let checks: Vec<&str> = policy_doc
        .get("criteria")
        .and_then(Value::as_array)
        .ok_or("criteria")?
        .iter()
        .filter_map(|c| c.get("check").and_then(Value::as_str))
        .collect();
    for required in [
        "artifact_valid",
        "assurance_case_structure",
        "assurance_case_evidence_binding",
        "assurance_case_completeness",
        "binding_matches",
    ] {
        assert!(
            checks.contains(&required),
            "missing {required} in {checks:?}"
        );
    }
    let case_exam = assess_policy_bundle_offline(
        &ws.join("out/case-policy"),
        Some((CASE, "critx.assurance-case/2")),
    )?;
    assert!(case_exam.complete());

    Ok(case_exam)
}

fn cite_bundle_evidence(ws: &Path, disc_bytes: &[u8], exam_bytes: &[u8]) -> Test {
    let mut case_doc: Value = serde_json::from_slice(&fs::read(ws.join(CASE))?)?;
    case_doc
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .extend([
            json!({
                "id": "SnDisc",
                "kind": "solution",
                "statement": "Bound test-discovery population.",
                "status": "supported",
                "undeveloped": false,
                "uninstantiated": false,
                "evidence": {
                    "path": "discovery.json",
                    "sha256": sha256_digest(disc_bytes),
                    "kind": "observed",
                    "dimension": "observed_execution",
                    "class": "technical_check",
                    "property": "Discovered and skipped test suites are enumerated."
                }
            }),
            json!({
                "id": "SnExam",
                "kind": "solution",
                "statement": "Bound CERT policy examination.",
                "status": "supported",
                "undeveloped": false,
                "uninstantiated": false,
                "evidence": {
                    "path": "examination.json",
                    "sha256": sha256_digest(exam_bytes),
                    "kind": "observed",
                    "dimension": "independently_reviewed",
                    "class": "technical_check",
                    "property": "Generated policy obligations pass offline examination."
                }
            }),
        ]);
    case_doc
        .get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .extend([
            json!({"id": "sup-disc", "kind": "supported_by", "from": "G1", "to": "SnDisc"}),
            json!({"id": "sup-exam", "kind": "supported_by", "from": "G1", "to": "SnExam"}),
        ]);
    fs::write(ws.join(CASE), serde_json::to_vec(&case_doc)?)?;

    Ok(())
}

#[test]
fn policy_from_case_and_bundle_evidence_enrichment_work_end_to_end() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;

    let case_exam = assess_case_policy(ws)?;
    let discovery_doc = json!({
        "format": "critx.test-discovery/1",
        "producer": "cargo-nextest@0.9",
        "suites": [
            {
                "suite": "unit-core",
                "status": "listed",
                "cases": [
                    {"classname": "lib", "name": "test_one", "ignored": false},
                    {"classname": "lib", "name": "test_slow", "ignored": true}
                ]
            },
            {
                "suite": "hw-hil",
                "status": "skipped",
                "cases": []
            }
        ]
    });
    let disc_bytes = serde_json::to_vec_pretty(&discovery_doc)?;
    fs::write(ws.join("discovery.json"), &disc_bytes)?;
    let exam_bytes = case_exam.canonical_bytes()?;
    fs::write(ws.join("examination.json"), &exam_bytes)?;

    let enriched_check = run(
        ws,
        &[
            "add",
            "check",
            "--auto-graph",
            "--discovery",
            "discovery.json",
            "--examination",
            "examination.json",
        ],
        0,
    )?;
    assert_eq!(
        enriched_check.pointer("/test_discovery/listed_suites"),
        Some(&json!(1))
    );
    assert_eq!(
        enriched_check.pointer("/test_discovery/skipped_suites"),
        Some(&json!(1))
    );
    assert_eq!(
        enriched_check.pointer("/test_discovery/required_cases"),
        Some(&json!(1))
    );
    assert_eq!(
        enriched_check.pointer("/test_discovery/ignored_cases"),
        Some(&json!(1))
    );
    assert_eq!(
        enriched_check.pointer("/examination/complete"),
        Some(&json!(true))
    );
    assert_eq!(
        enriched_check.pointer("/examination/failed"),
        Some(&json!(0))
    );
    assert_eq!(
        enriched_check.pointer("/requirement_trace/verified_count"),
        Some(&json!(1))
    );

    cite_bundle_evidence(ws, &disc_bytes, &exam_bytes)?;
    run(
        ws,
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--auto-graph",
            "--output",
            "out/sealed",
        ],
        0,
    )?;
    let bundle_status = run(ws, &["add", "status", "--bundle", "out/sealed"], 0)?;
    assert_eq!(bundle_status.get("verified"), Some(&json!(true)));
    assert_eq!(
        bundle_status.pointer("/test_discovery/skipped_suites"),
        Some(&json!(1))
    );
    assert_eq!(
        bundle_status.pointer("/examination/complete"),
        Some(&json!(true))
    );
    assert_eq!(
        bundle_status.pointer("/requirement_trace/requirements_total"),
        Some(&json!(1))
    );
    Ok(())
}

#[cfg(feature = "mcp")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_add_policy_parity_and_regen_override_refusal() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path().canonicalize()?.join("ws");
    let cfg = tmp.path().join("cfg");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&cfg)?;
    fixture(&ws)?;

    let (client, mut child) =
        mcp_client::connect(&[std::ffi::OsStr::new("--root"), ws.as_os_str()], &cfg).await?;
    let (ok_raw, is_err) = mcp_client::called(
        &client,
        "critx_workflow_add",
        json!({
            "action": "policy",
            "case": CASE,
            "output": "out/mcp-policy"
        }),
    )
    .await?;
    assert!(!is_err, "{ok_raw}");
    let body: Value = serde_json::from_str(&ok_raw)?;
    assert_eq!(body.get("command"), Some(&json!("add.policy")));
    assert_eq!(body.get("ok"), Some(&json!(true)));
    assert!(
        assess_policy_bundle_offline(
            &ws.join("out/mcp-policy"),
            Some((CASE, "critx.assurance-case/2")),
        )?
        .complete()
    );

    let (_refused_raw, refused_err) = mcp_client::called(
        &client,
        "critx_workflow_add",
        json!({
            "action": "policy",
            "case": CASE,
            "regen": "/bin/sh",
            "output": "out/mcp-refused"
        }),
    )
    .await?;
    assert!(refused_err);
    assert!(!ws.join("out/mcp-refused").exists());
    client.cancel().await?;
    let _ = child.wait().await?;
    Ok(())
}

/// Verifies: AC-13-1.
#[test]
fn overlay_seals_subject_sources_and_external_graph() -> Test {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let subject = base.join("subject");
    let overlay = base.join("state");
    fixture(&subject)?;
    fs::create_dir(&overlay)?;
    for name in [CASE, "critx-guidelines.lock", "bounds.txt"] {
        fs::rename(subject.join(name), overlay.join(name))?;
    }
    let frozen = readonly::Subject::freeze(&subject)?;
    for args in [
        &["repo-graph", "build"][..],
        &["assurance-case-inspect", CASE],
        &["add", "check", "--defer-transform", DEFER],
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--defer-transform",
            DEFER,
            "--auto-graph",
            "--output",
            "bundle",
        ][..],
        &["add", "policy", "--case", CASE, "--output", "policy"],
        &["repo-graph", "build", "--output", "custom.json"],
        &[
            "add",
            "bundle",
            "--allow-design-only",
            "--defer-transform",
            DEFER,
            "--graph",
            "custom.json",
            "--output",
            "selected",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(&subject)
            .args(args)
            .arg("--overlay")
            .arg(&overlay)
            .output()?;
        assert!(output.status.success(), "{args:?} {output:?}");
        frozen.check()?;
    }
    let graph = fs::read_to_string(overlay.join(GRAPH))?;
    assert!(graph.contains("gsn-solution:Sn") && graph.contains("bound in assurance-case.json"));
    for path in [
        "bundle/inventory.json",
        "bundle/assurance-case.json",
        "bundle/bounds.txt",
        "bundle/src/lib.rs",
        GRAPH,
        "policy/inventory.json",
        "custom.json",
        "selected/custom.json",
    ] {
        assert!(overlay.join(path).is_file(), "{path}");
        assert!(!subject.join(path).exists(), "{path}");
    }
    Ok(())
}

#[test]
fn counter_goal_alone_requires_explicit_design_sealing() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    let args = ["add", "bundle", "--auto-graph", "--output", "out"];
    let result = run(ws, &args, 1)?;
    assert_eq!(result.get("readiness_scope"), Some(&json!("design_only")));
    assert_eq!(
        result.pointer("/review_coverage/candidate_review_satisfied"),
        Some(&json!(false))
    );
    assert!(!ws.join("out").exists());
    fs::write(ws.join("src/large.rs"), vec![b' '; 2_097_153])?;
    let mut design = args.to_vec();
    design.push("--allow-design-only");
    let refused = run(ws, &design, 2)?;
    assert_eq!(
        refused.pointer("/error/code"),
        Some(&json!("limit_exceeded"))
    );
    assert!(!ws.join(GRAPH).exists());
    fs::remove_file(ws.join("src/large.rs"))?;
    run(ws, &design, 0)?;
    let status = run(ws, &["add", "status", "--bundle", "out"], 0)?;
    assert_eq!(status.get("readiness_scope"), Some(&json!("design_only")));
    Ok(())
}

fn delivery_review(ws: &Path, mut saved: Value) -> Test {
    set_field(&mut saved, "/purpose", json!("delivered_change"))?;
    // The draft fixture also has a waived title. Review the status unit alone.
    let status = saved.pointer("/units/0").ok_or("status unit")?.clone();
    set_field(&mut saved, "/units", json!([status]))?;
    set_field(&mut saved, "/waivers", json!([]))?;
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    Ok(())
}

fn review_delivery_subjects(ws: &Path, partial: bool) -> Test {
    use critx_protocol::review::{Subject, derive_requirements};
    use critx_wire::{ArtifactSet, SealedArtifact};
    let names = [
        CASE,
        "bounds.txt",
        "critx-guidelines.lock",
        "design.txt",
        "src/lib.rs",
    ];
    let originals = names
        .iter()
        .map(|name| fs::read(ws.join(name)))
        .collect::<Result<Vec<_>, _>>()?;
    let limits = Limits::default();
    let files = names
        .iter()
        .zip(&originals)
        .map(|(key, bytes)| SealedArtifact { key, bytes })
        .collect::<Vec<_>>();
    let set = ArtifactSet::new(&files, limits.artifacts)?;
    let subjects = names
        .iter()
        .zip(&originals)
        .map(|(name, bytes)| {
            let path = Key::parse(name)?;
            Ok(Subject {
                original: Bytes::of(path.clone(), bytes),
                path,
            })
        })
        .collect::<Test<Vec<_>>>()?;
    let requirements = derive_requirements((&subjects, &set), None, &[])?;
    let mut units = Vec::new();
    let mut judgments = Vec::new();
    for mut item in requirements.units {
        let unit = &mut item.unit;
        if partial && unit.subject.as_str() == "src/lib.rs" {
            unit.anchor.target =
                serde_json::from_value(json!({"kind":"span","span":{"start":0,"end":3}}))?;
            unit.item_sha256 = sha256_hex(b"//!");
        }
        judgments.push(
            json!({"origin":"draft-review","unit":unit.id,"revision":unit.anchor.revision,
            "item_sha256":unit.item_sha256,"verdict":"clean","remarks":[]}),
        );
        units.push(item.unit);
    }
    let entries = subjects
        .iter()
        .map(|s| s.original.clone())
        .collect::<Vec<_>>();
    let source = inventory_bytes(&entries, &limits)?;
    fs::write(ws.join("source.json"), &source)?;
    let mut saved = clean_review()?;
    set_field(
        &mut saved,
        "/origins/0/source",
        json!({"key":"source.json","format":"critx.inventory/1",
        "sha256":sha256_hex(&source),"byte_len":source.len()}),
    )?;
    set_field(&mut saved, "/purpose", json!("delivered_change"))?;
    set_field(&mut saved, "/subjects", json!(subjects))?;
    set_field(
        &mut saved,
        "/scope",
        json!({"subjects":names,"criteria":[]}),
    )?;
    set_field(&mut saved, "/units", json!(units))?;
    set_field(&mut saved, "/judgements", json!(judgments))?;
    for pointer in ["/waivers", "/comments", "/observations"] {
        set_field(&mut saved, pointer, json!([]))?;
    }
    fs::write(ws.join("review.json"), serde_json::to_vec(&saved)?)?;
    Ok(())
}

#[test]
fn candidate_delivery_requires_current_units_and_all_other_gates() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    fs::copy(ws.join("originals/draft-1.md"), ws.join("draft.md"))?;
    delivery_review(ws, clean_review()?)?;
    let check = ["add", "check", "--auto-graph", "--review", "review.json"];
    let seal = [
        "add",
        "bundle",
        "--auto-graph",
        "--review",
        "review.json",
        "--output",
        "out",
    ];
    for (name, covered) in [("draft", 0), ("partial", 4)] {
        if name == "partial" {
            review_delivery_subjects(ws, true)?;
        }
        let mut design = seal.to_vec();
        let dir = format!("out/{name}");
        *design.last_mut().ok_or("output")? = &dir;
        let refused = run(ws, &design, 1)?;
        assert!(!ws.join(&dir).exists());
        design.push("--allow-design-only");
        for result in [
            refused,
            run(ws, &check, 0)?,
            run(ws, &design, 0)?,
            run(ws, &["add", "status", "--bundle", &dir], 0)?,
        ] {
            assert_eq!(
                result.get("readiness_scope"),
                Some(&json!("design_only")),
                "{result}"
            );
            assert_eq!(
                result.pointer("/review_coverage/required_units"),
                Some(&json!(5))
            );
            assert_eq!(
                result.pointer("/review_coverage/covered_units"),
                Some(&json!(covered))
            );
            assert_eq!(
                result.pointer("/review_coverage/candidate_review_satisfied"),
                Some(&json!(false))
            );
            assert!(
                result
                    .pointer("/review_coverage/missing_subjects")
                    .and_then(Value::as_array)
                    .is_some_and(|paths| paths.contains(&json!("src/lib.rs")))
            );
        }
        fs::remove_dir_all(ws.join("out"))?;
    }
    review_delivery_subjects(ws, false)?;
    for result in [
        run(ws, &check, 0)?,
        run(ws, &seal, 0)?,
        run(ws, &["add", "status", "--bundle", "out"], 0)?,
    ] {
        assert_eq!(
            result.get("readiness_scope"),
            Some(&json!("candidate_delivery"))
        );
        assert_eq!(
            result.pointer("/review_coverage/candidate_review_satisfied"),
            Some(&json!(true))
        );
        assert_eq!(
            result.get("authority_boundary"),
            Some(&json!({"domain_acceptance":false,"release_authorized":false}))
        );
        assert_eq!(gate(&result, "CHALLENGE")?, "pass");
    }
    examine_if_selected(&ws.join("out"))?;
    fs::remove_file(ws.join("critx-guidelines.lock"))?;
    let unmet = run(ws, &check, 1)?;
    assert_eq!(gate(&unmet, "SEPARATION")?, "unmet");
    assert_eq!(unmet.get("readiness_scope"), Some(&json!("unverified")));
    assert_eq!(
        unmet.pointer("/review_coverage/candidate_review_satisfied"),
        Some(&json!(false))
    );
    Ok(())
}

#[test]
fn delivery_refuses_open_blockers_and_stale_logical_subjects() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    fixture(ws)?;
    project(ws)?;
    review_originals(ws)?;
    let draft = fs::read_to_string(ws.join("originals/draft-1.md"))?;
    for (saved, bytes) in [
        (review()?, draft.clone()),
        (clean_review()?, draft.replace("blocked", "changed")),
    ] {
        delivery_review(ws, saved)?;
        fs::write(ws.join("draft.md"), bytes)?;
        let result = run(
            ws,
            &[
                "add",
                "bundle",
                "--auto-graph",
                "--review",
                "review.json",
                "--output",
                "out",
            ],
            1,
        )?;
        assert_eq!(gate(&result, "CHALLENGE")?, "unmet");
        assert_eq!(result.get("readiness_scope"), Some(&json!("unverified")));
        assert_eq!(
            result.pointer("/review_coverage/candidate_review_satisfied"),
            Some(&json!(false))
        );
        assert!(!ws.join("out").exists());
    }
    Ok(())
}

#[cfg(all(feature = "lcm", any(target_os = "linux", target_os = "macos")))]
mod captures {
    use super::{
        Path, Test, Value, clean_review, examine_if_selected, fixture, fs, json, project, run,
        set_field, sha256_hex,
    };
    use critx_context::{
        Archive, Binding, Completeness, PiCaptureMode, Storage, SummaryDag, SummaryNode,
        begin_observation, capture_pi_jsonl,
        native::NativeStorage,
        summary_dag::{KeepRecord, SourceSpan},
    };
    use critx_wire::canonical_json_bytes;
    use std::{os::unix::fs::PermissionsExt, process::Command};

    // Write one valid archive entry with repeated, non-uniform chunks.
    fn nonuniform(root: &Path) -> Test<(Archive<NativeStorage>, String)> {
        let mut store = NativeStorage::open(root, "raw")?;
        let binding: Binding =
            serde_json::from_slice(&store.read("binding.json", 128 << 10)?.ok_or("binding")?)?;
        let parts = ["[", r#"{"text":"#, "\"", "abc", "\"", "}]"];
        let raw = parts.concat();
        let mut chunks = vec![];
        for part in parts {
            let id = sha256_hex(part.as_bytes());
            store.put_immutable(&format!("{id}.chunk"), part.as_bytes())?;
            chunks.push(json!({"id":id,"bytes":part.len()}));
        }
        let raw_pin = sha256_hex(raw.as_bytes());
        let manifest = canonical_json_bytes(
            &json!({"format":"critx.context.capture/1","origin":binding.scope,
            "raw_sha256":raw_pin,"bytes":raw.len(),"messages":1,"chunks":chunks}),
        )?;
        let id = sha256_hex(&manifest).to_string();
        store.put_immutable(&format!("{id}.manifest"), &manifest)?;
        let entry = canonical_json_bytes(&json!({"previous":null,"ordinal":1,"capture":{
            "manifest":id,"bytes":raw.len(),"raw_sha256":raw_pin,"messages":1}}))?;
        let head = sha256_hex(&entry);
        store.put_immutable(&format!("{head}.entry"), &entry)?;
        store.replace_head(&canonical_json_bytes(&json!({"latest":head,"count":1}))?)?;
        Ok((Archive::open_bound(store, &binding)?, id))
    }

    fn sources(root: &Path) -> Test<(String, String, String)> {
        let (mut archive, id) = nonuniform(root)?;
        let original = archive.resolve(&id)?;
        let pi=capture_pi_jsonl(&mut archive,br#"{"type":"session","version":3,"id":"pi","timestamp":"2026-01-02T03:04:05Z","cwd":"/project"}
{"id":"a","type":"message","parentId":null,"message":{"role":"user","content":"needle"}}
"#,PiCaptureMode::FullTree)?;
        let mut writer = begin_observation(&mut archive)?;
        writer.append(b"observed bytes")?;
        let receipt = writer.finish(Some(0), Completeness::Complete)?;
        let observation = archive.resolve(&receipt.manifest)?;
        let mut spans = vec![
            SourceSpan::messages(&archive, &original, 0..1)?,
            SourceSpan::messages(&archive, &pi.raw, 0..1)?,
            SourceSpan::observation(&archive, &observation, 0..8)?,
        ];
        spans.sort_by(|a, b| b.capture.manifest.cmp(&a.capture.manifest));
        let mut dag = SummaryDag::default();
        let key = dag.insert(SummaryNode::leaf(
            spans,
            "a".repeat(64),
            "fixture".into(),
            KeepRecord::default(),
            "summary".into(),
        ))?;
        Ok((dag.save(&mut archive)?, key, id))
    }

    #[test]
    fn exported_capture_pi_and_observation_are_offline_add_originals() -> Test {
        let tmp = tempfile::tempdir()?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
        let session = tmp.path().join("session");
        let context = |args: &[&str]| -> Test {
            let out = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
                .current_dir(tmp.path())
                .env_remove("OMP_PROFILE")
                .env_remove("PI_PROFILE")
                .env_remove("CRITX_NATIVE_MEMORY")
                .env_remove("CRITX_MEMORY_MODE")
                .args(args)
                .args(["--native", "--root"])
                .arg(&session)
                .args([
                    "--mission",
                    "monitor",
                    "--session",
                    "replay",
                    "--backend",
                    "file",
                    "--store",
                    "notes",
                ])
                .output()?;
            assert!(out.status.success(), "{out:?}");
            Ok(())
        };
        context(&["memory", "init"])?;
        let (dag, key, manifest) = sources(&session)?;
        context(&[
            "context",
            "summary-dag",
            "export",
            &dag,
            &key,
            "--output",
            "ws",
        ])?;
        let ws = &tmp.path().join("ws");
        assert_eq!(
            fs::read_dir(ws.join(format!("captures/{manifest}/chunks")))?.count(),
            5
        );
        let export: Value = serde_json::from_slice(&fs::read(ws.join("citations.json"))?)?;
        let citations = export.get("citations").ok_or("citations")?;
        assert_eq!(citations.as_array().ok_or("array")?.len(), 3);
        fixture(ws)?;
        project(ws)?;
        super::review_originals(ws)?;
        fs::write(
            ws.join("review.json"),
            serde_json::to_vec(&clean_review()?)?,
        )?;
        run(
            ws,
            &[
                "repo-graph",
                "overlay",
                "annotate",
                "--target",
                "src/lib.rs",
                "--author",
                "agent",
                "--summary",
                "Sources",
            ],
            0,
        )?;
        let path = ws.join(".critx/repo-graph.overlay.json");
        let mut overlay: Value = serde_json::from_slice(&fs::read(&path)?)?;
        set_field(&mut overlay, "/annotations/0/citations", citations.clone())?;
        fs::write(path, canonical_json_bytes(&overlay)?)?;
        run(
            ws,
            &[
                "add",
                "bundle",
                "--auto-graph",
                "--review",
                "review.json",
                "--allow-design-only",
                "--output",
                "out",
            ],
            0,
        )?;
        run(ws, &["add", "status", "--bundle", "out"], 0)?;
        examine_if_selected(&ws.join("out"))
    }
}

#[test]
fn brief_tracks_the_selected_profile_host_and_prior_challenges() -> Test {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let mut case = fixture(ws)?;
    let named =
        |case: &Value| serde_json::to_string(case).map(|s| s.replace("\"G1\"", "\"Launch\""));
    fs::write(ws.join(CASE), named(&case)?)?;
    fs::write(
        ws.join(".critx/workflow.json"),
        br#"{"profile":"quick","path_floors":{"src/**":"severe"},"rules":["rules.json"]}"#,
    )?;
    fs::write(ws.join("rules.json"), br#"[{"id":"CX-LOCAL"}]"#)?;
    let mut host: Value =
        serde_json::from_slice(include_bytes!("../assets/hosts/critx-host.json"))?;
    host.as_object_mut().ok_or("host")?.insert(
        "guard".into(),
        json!({"id":"guard","memory_mib":2048,"seconds":45}),
    );
    fs::write(ws.join("critx-host.json"), serde_json::to_vec(&host)?)?;
    run(
        ws,
        &[
            "repo-graph",
            "overlay",
            "annotate",
            "--target",
            "src/lib.rs",
            "--author",
            "agent",
            "--role",
            "critic",
            "--summary",
            "Review the caller.",
        ],
        0,
    )?;
    let brief = || run(ws, &["repo-graph", "brief"], 0);
    let initial = brief()?;
    assert_eq!(initial, brief()?);
    assert_eq!(initial.pointer("/build/memory_mib"), Some(&json!(2048)));
    assert_eq!(initial.pointer("/build/seconds"), Some(&json!(45)));
    assert_eq!(
        initial.pointer("/build/feature_sets/0/id"),
        Some(&json!("host:critx-workflow"))
    );
    assert!(
        initial
            .get("protected_paths")
            .and_then(Value::as_array)
            .ok_or("paths")?
            .iter()
            .any(|r| r.get("pattern") == Some(&json!("src/**"))
                && r.get("floor") == Some(&json!("severe")))
    );
    let ids = initial
        .get("invariants")
        .and_then(Value::as_array)
        .ok_or("rules")?;
    assert!(ids.contains(&json!("CX-LOCAL")) && ids.contains(&json!("CX-RUST-BOUNDS")));
    let roots = initial
        .pointer("/assurance/roots")
        .and_then(Value::as_array)
        .ok_or("roots")?;
    for id in ["Launch", "CG"] {
        assert!(roots.iter().any(|r| r.get("id") == Some(&json!(id))));
    }
    let before = fs::read(ws.join(".critx/cache/repo-brief.json"))?;
    let original = case.clone();
    *case.pointer_mut("/nodes/0/status").ok_or("root")? = json!("challenged");
    case.get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .pop();
    case.pointer_mut("/links/3")
        .and_then(Value::as_object_mut)
        .ok_or("attack")?
        .remove("defeated");
    let changed = format!("{SOURCE}\n");
    fs::write(ws.join("src/lib.rs"), &changed)?;
    *case
        .pointer_mut("/nodes/4/evidence/sha256")
        .ok_or("source")? = json!(sha256_digest(changed.as_bytes()));
    fs::write(ws.join(CASE), named(&case)?)?;
    let open = brief()?;
    assert_eq!(
        open.get("baseline_sha256"),
        Some(&json!(sha256_hex(&before)))
    );
    assert_eq!(open.pointer("/assurance/opened"), Some(&json!(["attack"])));
    assert_eq!(
        open.pointer("/assurance/newly_stale/0"),
        initial.pointer("/assurance/notes/0/id")
    );
    assert!(open.pointer("/assurance/newly_stale/0").is_some());
    assert_eq!(open, brief()?);
    fs::write(ws.join(CASE), named(&original)?)?;
    fs::write(ws.join("src/lib.rs"), SOURCE)?;
    let closed = brief()?;
    assert_eq!(
        closed.pointer("/assurance/resolved"),
        Some(&json!(["attack"]))
    );
    assert_eq!(closed, brief()?);
    Ok(())
}
