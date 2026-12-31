//! Real CLI saves, native proposals, MCP transport and reopened case checks.
#![cfg(all(feature = "mcp", feature = "cli"))]
#![expect(
    clippy::indexing_slicing,
    reason = "J-TEST: select known fields of the fixture and assert ordered trace results"
)]
use critx_wire::{Limits, read_inventory, sha256_digest, sha256_hex};
use critx_workflow::{RepositoryRoot, assurance_case::gsn::Request};
use serde_json::{Value, json};
use std::{error::Error, fs, path::Path, process::Command};
mod git_env;
mod mcp_client;

type Result<T = (), E = Box<dyn Error>> = std::result::Result<T, E>;
const TOOL: &str = "critx_workflow_gsn";
const INSPECT: &str = "critx_workflow_assurance_case_inspect";
const STATEMENT: &str = "Fresh packet numbers can hide repeated acquisitions.";
const NEW: &[&str] = &[
    "gsn",
    "new",
    "--id",
    "replay",
    "--title",
    "Replay",
    "--subject",
    "Adapter",
    "--goal",
    "Repeats never advance recovery.",
];

fn cli(dir: &Path, args: &[&str], output: Option<&str>) -> Result<(Value, bool)> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_critx-workflow"));
    command.arg("--root").arg(dir).args(args);
    if let Some(key) = output {
        command.args(["--output", key]);
    }
    let out = command.output()?;
    assert!(
        out.stderr.is_empty(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let record: Value = serde_json::from_slice(&out.stdout)?;
    assert!(matches!(out.status.code(), Some(0 | 2)), "{record}");
    Ok((record, !out.status.success()))
}

fn decomposition() -> Value {
    json!([
        {"op":"add","kind":"strategy","id":"S1","parent":"G1","link":"basis","statement":"Combine integrity with duplicate detection."},
        {"op":"add","kind":"goal","id":"G2","parent":"S1","link":"integrity","claim_kind":"observed","statement":"Integrity checks pass."},
        {"op":"add","kind":"goal","id":"G3","parent":"S1","link":"duplicate","claim_kind":"observed","statement":"The monitor rejects repeats."}
    ])
}

fn check_open_attack(checked: &Value, proposal: &Value) {
    assert_eq!(checked["ok"], true);
    assert_eq!(checked["complete"], false);
    assert_eq!(checked["case_sha256"], proposal["case_sha256"]);
    assert_eq!(
        proposal["impact"][0]["affected"]["goals"][0],
        json!({"id":"CG1","direct":true,"previous_support":null,"supported":false})
    );
    assert_eq!(checked["defeated"], json!({"elements":[],"links":[]}));
    assert_eq!(
        checked["challenges"][0],
        json!({"id":"challenges-CG1","from":"CG1","to":"S1","target":"element","status":"open"})
    );
}

fn check_saved_inventory(root: &Path, inv: &Value) -> Result {
    let bytes = fs::read(root.join("inventory.json"))?;
    assert_eq!(bytes, inv.to_string().as_bytes());
    let members = read_inventory(&bytes, &Limits::default())?;
    let case = members.first().ok_or("missing case")?;
    assert_eq!(case.key.as_str(), "next.json");
    assert_eq!(case.sha256, sha256_hex(&fs::read(root.join("next.json"))?));
    Ok(())
}

#[tokio::test]
async fn cli_saves_exact_proposals_and_mcp_returns_the_same_records_without_writing() -> Result {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let config = tempfile::tempdir()?;
    let (client, mut server) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], config.path()).await?;
    let call = async |args: &[&str],
                      tool: &'static str,
                      request: Value,
                      output: Option<&str>|
           -> Result<Value> {
        let (body, error) = mcp_client::called(&client, tool, request.clone()).await?;
        let (record, failed) = cli(root, args, output)?;
        assert_eq!(error, failed, "{body}");
        assert_eq!(record.to_string(), body);
        if tool == TOOL {
            let native = serde_json::from_value::<Request>(request)?
                .run(&RepositoryRoot::open_absolute(root)?);
            assert_eq!(native.text(), body);
        }
        Ok(record)
    };
    let first = call(NEW,TOOL,json!({"action":"new","id":"replay","title":"Replay","subject":"Adapter","goal":"Repeats never advance recovery."}),Some("first.json")).await?;
    let original = fs::read(root.join("first.json"))?;
    assert_eq!(first["case_json"], String::from_utf8(original.clone())?);
    assert_eq!(first["case_sha256"], json!(sha256_digest(&original)));
    assert_eq!(first["complete"], false);
    fs::write(root.join("changes.json"), decomposition().to_string())?;
    let edit = call(
        &["gsn", "edit", "first.json", "--changes", "changes.json"],
        TOOL,
        json!({"action":"edit","input":"first.json","changes":"changes.json"}),
        Some("argument.json"),
    )
    .await?;
    assert_eq!(edit["predecessor_sha256"], first["case_sha256"]);
    let expected = edit["case_sha256"].as_str().ok_or("revision")?;
    let challenge = async |target: &str, digest: &str, output: Option<&str>| -> Result<Value> {
        call(&["gsn","challenge","argument.json","--target",target,"--id","CG1","--statement",STATEMENT,"--expected-sha256",digest],TOOL,
            json!({"action":"challenge","input":"argument.json","target":target,"id":"CG1","statement":STATEMENT,"expected_sha256":digest}),output).await
    };
    let stale = challenge("S1", first["case_sha256"].as_str().ok_or("digest")?, None).await?;
    assert_eq!(stale["error"]["code"], "stale_outputs");
    for id in ["absent", "integrity", "replay:S1"] {
        let result = challenge(id, expected, Some("refused.json")).await?;
        assert_eq!(result["ok"], false);
        assert!(result["error"]["next"]["action"].is_string());
        assert!(!root.join("refused.json").exists());
    }
    let proposed = challenge("S1", expected, Some("next.json")).await?;
    assert_eq!(proposed["revision"], 3);
    assert_eq!(proposed["predecessor_sha256"], expected);
    assert_eq!(
        proposed["case_json"],
        fs::read_to_string(root.join("next.json"))?
    );
    let input = json!({"input":"next.json"});
    let checked = call(
        &["assurance-case-inspect", "next.json"],
        INSPECT,
        input.clone(),
        None,
    )
    .await?;
    check_open_attack(&checked, &proposed);
    let plan = call(
        &["assurance-case-plan", "next.json"],
        "critx_workflow_assurance_case_plan",
        input,
        None,
    )
    .await?;
    assert_eq!(plan["goals"][2]["condition"], STATEMENT);
    let impact = call(
        &["gsn", "impact", "next.json", "--target", "CG1"],
        TOOL,
        json!({"action":"impact","input":"next.json","target":"CG1"}),
        None,
    )
    .await?;
    assert_eq!(
        impact["impact"][0]["affected"]["elements"],
        json!(["CG1", "G1", "S1"])
    );
    assert_eq!(
        impact["impact"][0]["affected"]["goals"],
        json!([{"id":"CG1","direct":true,"supported":false},{"id":"G1","direct":false,"supported":false}])
    );
    let inv = call(
        &["gsn", "inventory", "next.json"],
        TOOL,
        json!({"action":"inventory","input":"next.json"}),
        Some("inventory.json"),
    )
    .await?;
    check_saved_inventory(root, &inv)?;
    assert_eq!(fs::read(root.join("first.json"))?, original);
    client.cancel().await?;
    assert!(server.wait().await?.success());
    Ok(())
}

fn index_draft(root: &Path) -> Result<Vec<u8>> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/assurance-case");
    fs::create_dir_all(root.join("evidence"))?;
    for key in ["evidence/schema-check.txt", "evidence/index-run.txt"] {
        fs::copy(source.join(key), root.join(key))?;
    }
    Ok(fs::read(source.join("case.json"))?)
}

fn developed_index(root: &Path) -> Result<Value> {
    let mut case: Value = serde_json::from_slice(&index_draft(root)?)?;
    case["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .retain(|n| n["id"] != "G-restart");
    case["links"]
        .as_array_mut()
        .ok_or("links")?
        .retain(|l| l["to"] != "G-restart");
    Ok(case)
}

#[tokio::test]
async fn bound_qualifiers_and_challenge_refusals_agree_across_transports() -> Result {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let config = tempfile::tempdir()?;
    let (client, mut server) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], config.path()).await?;
    let refuse = async |args: &[&str], request: Value, location: &str| -> Result {
        let (body, error) = mcp_client::called(&client, TOOL, request.clone()).await?;
        let (record, failed) = cli(root, args, Some("refused.json"))?;
        let native =
            serde_json::from_value::<Request>(request)?.run(&RepositoryRoot::open_absolute(root)?);
        assert!(failed && error && native.exit_code == 2, "{body}");
        assert_eq!(native.text(), body);
        assert_eq!(record.to_string(), body);
        assert_eq!(record["error"]["code"], "invalid_document");
        assert_eq!(record["error"]["where"], location, "{body}");
        assert_eq!(record["error"]["next"]["action"], "revise_proposal");
        assert!(!root.join("refused.json").exists());
        Ok(())
    };

    let mut case = developed_index(root)?;
    let bytes = serde_json::to_vec(&case)?;
    fs::write(root.join("case.json"), &bytes)?;
    let inspect = ["assurance-case-inspect", "case.json"];
    assert_eq!(cli(root, &inspect, None)?.0["complete"], true);
    for (id, link) in [
        ("C-scope", "L-2"),
        ("A-snapshot", "L-3"),
        ("J-aspects", "L-4"),
    ] {
        for changes in [
            json!([{"op":"update","id":id,"statement":"Any generator or snapshot."}]),
            json!([{"op":"remove","id":id}]),
            json!([{"op":"move","id":link,"from":"G-structure","to":id}]),
            json!([{"op":"connect","kind":"in_context_of","id":"other","from":"G-structure","to":id},
                   {"op":"remove","id":link}]),
        ] {
            fs::write(root.join("changes.json"), changes.to_string())?;
            refuse(
                &["gsn", "edit", "case.json", "--changes", "changes.json"],
                json!({"action":"edit","input":"case.json","changes":"changes.json"}),
                "changes",
            )
            .await?;
        }
    }
    assert_eq!(fs::read(root.join("case.json"))?, bytes);

    let links = case["links"].as_array_mut().ok_or("links")?;
    links.iter_mut().find(|l| l["id"] == "L-2").ok_or("scope")?["defeated"] = json!(true);
    links.push(json!({"id":"D","kind":"challenges","from":"Sn-run","to":"L-2"}));
    fs::write(root.join("defeated.json"), case.to_string())?;
    for (input, target, id, location) in [
        ("case.json", "absent", "CG", "target"),
        ("case.json", "G-fit", "S-aspects", "id"),
        ("case.json", "G-fit", "L-2", "id"),
        ("defeated.json", "L-2", "CG", "challenge"),
    ] {
        refuse(
            &["gsn","challenge",input,"--target",target,"--id",id,"--statement",STATEMENT],
            json!({"action":"challenge","input":input,"target":target,"id":id,"statement":STATEMENT}),
            location,
        ).await?;
    }
    client.cancel().await?;
    assert!(server.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn draft_inspection_distinguishes_a_gap_from_changed_evidence() -> Result {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let draft = root.join("draft");
    fs::write(draft.join("case.json"), index_draft(&draft)?)?;
    let config = tempfile::tempdir()?;
    let (client, mut server) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], config.path()).await?;
    let input = "draft/case.json";
    let inspect = async |changed: bool| -> Result<Value> {
        let (body, error) = mcp_client::called(&client, INSPECT, json!({"input":input})).await?;
        let (record, failed) = cli(root, &["assurance-case-inspect", input], None)?;
        assert_eq!((failed, error), (changed, changed), "{record}");
        assert_eq!(body, record.to_string());
        assert_eq!(record["command"], "assurance-case-inspect");
        Ok(record)
    };
    let valid = inspect(false).await?;
    assert_eq!(valid["complete"], false);
    assert_eq!(valid["undeveloped_goals"][0]["id"], "G-restart");
    assert_eq!(
        valid["evidence"][0]["key"],
        "draft/evidence/schema-check.txt"
    );

    let retired = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .arg("--root")
        .arg(root)
        .args(["assurance-case-check", input])
        .output()?;
    assert_eq!(retired.status.code(), Some(2));
    assert!(String::from_utf8(retired.stderr)?.contains("unrecognized subcommand"));
    let old = rmcp::model::CallToolRequestParams::new("critx_workflow_assurance_case_check")
        .with_arguments(serde_json::Map::from_iter([("input".into(), json!(input))]));
    assert!(matches!(
        client.call_tool(old).await,
        Err(rmcp::ServiceError::McpError(_))
    ));

    fs::write(draft.join("evidence/index-run.txt"), b"a different run\n")?;
    let refused = inspect(true).await?;
    assert_eq!(refused["error"]["code"], "invalid_document");
    assert_eq!(refused["error"]["where"], input);
    assert_eq!(refused["error"]["next"]["action"], "fix_input");
    client.cancel().await?;
    assert!(server.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn installed_capabilities_and_tool_schema_exclude_writes_and_studio_actions() -> Result {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let config = tempfile::tempdir()?;
    let (client, mut server) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], config.path()).await?;
    let (record, error) =
        mcp_client::called(&client, "critx_workflow_capabilities", json!({})).await?;
    assert!(!error);
    let (caps, failed) = cli(root, &["capabilities"], None)?;
    assert!(!failed);
    assert_eq!(caps.to_string(), record);
    assert_eq!(caps["result"]["features"]["gsn"], true);
    assert_eq!(
        caps["result"]["features"]["studio_mutation"],
        cfg!(feature = "mutate")
    );
    let operations = caps["result"]["operations"]
        .as_array()
        .ok_or("operations")?;
    assert!(operations.contains(&json!("assurance-case-inspect")));
    assert!(!operations.contains(&json!("assurance-case-check")));
    let tools = client.list_tools(None).await?.tools;
    let tool = tools.iter().find(|t| t.name == TOOL).ok_or("GSN tool")?;
    let schema = Value::Object((*tool.input_schema).clone());
    assert_eq!(schema["type"], "object");
    for mut request in [
        json!({"action":"new","id":"case","title":"T","subject":"S","goal":"G"}),
        json!({"action":"challenge","input":"a","target":"G1","id":"CG1","statement":"Failure"}),
        json!({"action":"edit","input":"a","changes":"changes.json"}),
        json!({"action":"inventory","input":"a"}),
        json!({"action":"impact","input":"a","target":"G1","case":"M"}),
    ] {
        let action = request["action"].as_str().ok_or("action")?;
        assert!(operations.contains(&json!(format!("gsn {action}"))));
        assert!(
            jsonschema::is_valid(&schema, &request),
            "{request}: {schema}"
        );
        request["output"] = json!("stolen.json");
        assert!(!jsonschema::is_valid(&schema, &request));
        let result = mcp_client::called(&client, TOOL, request).await;
        assert!(result.is_err() || result.is_ok_and(|(_, error)| error));
    }
    assert!(!jsonschema::is_valid(
        &schema,
        &json!({"action":"apply","input":"a"})
    ));
    assert!(!root.join("stolen.json").exists());
    client.cancel().await?;
    assert!(server.wait().await?.success());
    Ok(())
}

#[test]
fn no_clobber_preserves_bases_and_edit_tracks_both_ends_of_a_move() -> Result {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("case"))?;
    let first = cli(root, NEW, Some("case/start.json"))?.0;
    assert_eq!(first["revision"], 1);
    let original = fs::read(root.join("case/start.json"))?;
    fs::write(root.join("edit.json"), decomposition().to_string())?;
    let edit = ["gsn", "edit", "case/start.json", "--changes", "edit.json"];
    for key in [
        "case/start.json",
        "elsewhere.json",
        "../escape.json",
        "case/CON",
    ] {
        assert!(cli(root, &edit, Some(key))?.1);
    }
    assert_eq!(original, fs::read(root.join("case/start.json"))?);
    assert!(!cli(root, &edit, Some("case/tree.json"))?.1);
    let attach = json!([{"op":"add","kind":"context","id":"C1","parent":"G2","link":"clock","statement":"A common clock."}]);
    fs::write(root.join("edit.json"), attach.to_string())?;
    assert!(
        !cli(
            root,
            &["gsn", "edit", "case/tree.json", "--changes", "edit.json"],
            Some("case/context.json")
        )?
        .1
    );
    let changes = json!([
        {"op":"update","id":"G3","statement":"The duplicate resets the streak."},
        {"op":"connect","id":"shared","kind":"in_context_of","from":"S1","to":"C1"},
        {"op":"move","id":"clock","from":"G3","to":"C1"},
        {"op":"remove","id":"shared"}
    ]);
    fs::write(root.join("edit.json"), changes.to_string())?;
    let revised = cli(
        root,
        &["gsn", "edit", "case/context.json", "--changes", "edit.json"],
        Some("case/next.json"),
    )?
    .0;
    assert_eq!(revised["impact"][1]["target"], "clock");
    assert_eq!(
        revised["impact"][1]["affected"]["elements"],
        json!(["G1", "G2", "G3", "S1"])
    );
    let saved: Value = serde_json::from_slice(&fs::read(root.join("case/next.json"))?)?;
    assert_eq!(saved["links"][3]["from"], "G3");
    assert_eq!(
        saved["nodes"][3]["statement"],
        "The duplicate resets the streak."
    );
    fs::write(root.join("edit.json"), r#"[{"op":"remove","id":"C1"}]"#)?;
    let removed = cli(
        root,
        &["gsn", "edit", "case/next.json", "--changes", "edit.json"],
        None,
    )?
    .0;
    assert_eq!(removed["links"]["removed"][0]["id"], "clock");
    assert_eq!(
        removed["impact"][0]["affected"]["elements"],
        json!(["C1", "G1", "G3", "S1"])
    );
    let inventory = ["gsn", "inventory", "case/next.json"];
    assert!(cli(root, &inventory, Some("case/inventory.json"))?.1);
    assert!(!cli(root, &inventory, Some("inventory.json"))?.1);
    assert!(cli(root, &inventory, Some("inventory.json"))?.1);
    Ok(())
}
