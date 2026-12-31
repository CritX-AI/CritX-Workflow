#![cfg(feature = "mcp")]
mod git_env;
mod mcp_client;

use rmcp::{ServiceExt, transport::async_rw::AsyncRwTransport};
use serde_json::{Value, json};
use std::{fs, path::Path};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[cfg(feature = "review")]
#[tokio::test]
async fn studio_brief_leaves_the_checkout_unchanged() -> Test {
    use std::{collections::BTreeMap, path::PathBuf, time::SystemTime};

    fn snapshot(dir: &Path) -> Test<BTreeMap<PathBuf, (SystemTime, Vec<u8>)>> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            // Windows directory listings can carry cached last-write times.
            let metadata = fs::symlink_metadata(&path)?;
            let bytes = if metadata.is_dir() {
                files.extend(snapshot(&path)?);
                Vec::new()
            } else {
                fs::read(&path)?
            };
            files.insert(path, (metadata.modified()?, bytes));
        }
        Ok(files)
    }

    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let config = tempfile::tempdir()?;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "pub fn example() {}\n")?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )?;
    assert!(git_env::run(|git| git.current_dir(&root).args(["init", "-q"]).status()).success());
    let (client, mut child) = mcp_client::connect_command(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .args([
                "--studio-mcp",
                "critx-workflow",
                env!("CARGO_BIN_EXE_critx-workflow-mcp"),
                "--root",
            ])
            .arg(&root)
            .env_remove("CRITX_REVIEW_TOOL_DIR"),
        config.path(),
    )
    .await?;
    for (legacy, read_only) in [(false, false), (false, true), (true, false), (true, true)] {
        if legacy && !root.join(".critx").exists() {
            fs::create_dir(root.join(".critx"))?;
            fs::write(
                root.join(".critx/repo-graph.forge.json"),
                br#"{"format":"critx.repo-graph-forge/1"}"#,
            )?;
        }
        let before = snapshot(&root)?;
        #[cfg(unix)]
        let mut restore = Vec::new();
        #[cfg(unix)]
        if read_only {
            for path in before.keys().chain([&root]) {
                let mut mode = path.metadata()?.permissions();
                restore.push((path, mode.clone()));
                mode.set_readonly(true);
                fs::set_permissions(path, mode)?;
            }
        }
        let reply =
            mcp_client::called(&client, "critx_repo_graph", json!({"action":"brief"})).await;
        #[cfg(unix)]
        for (path, mode) in restore {
            fs::set_permissions(path, mode)?;
        }
        let (body, error) = reply?;
        assert!(!error, "read_only={read_only}: {body}");
        let record: Value = serde_json::from_str(&body)?;
        assert_eq!(
            record.pointer("/result/format"),
            Some(&json!("critx.repo-brief/1"))
        );
        assert_eq!(record.pointer("/result/overlay_sha256").is_some(), legacy);
        let after = snapshot(&root)?;
        if let Some(path) = before
            .keys()
            .chain(after.keys())
            .find(|path| before.get(*path) != after.get(*path))
        {
            return Err(format!("brief changed {}", path.strip_prefix(&root)?.display()).into());
        }
    }
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

#[test]
fn startup_refusal_and_clean_disconnect_have_distinct_status()
-> Result<(), Box<dyn std::error::Error>> {
    use std::process::Command;
    let bin = env!("CARGO_BIN_EXE_critx-workflow-mcp");
    let refused = Command::new(bin)
        .args(["--root", "secret\n\u{1b}[2J"])
        .output()?;
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(refused.stdout, b"");
    let error = String::from_utf8(refused.stderr)?;
    assert!(
        error.contains("invalid_root") && error.contains("--root") && !error.contains("secret")
    );
    let root = tempfile::tempdir()?;
    let eof = Command::new(bin)
        .arg("--root")
        .arg(root.path().canonicalize()?)
        .output()?;
    assert!(eof.status.success() && eof.stdout.is_empty() && eof.stderr.is_empty());
    Ok(())
}

#[tokio::test]
async fn read_only_server_lists_and_dispatches_only_review_queries() -> Test {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let config = tempfile::tempdir()?;
    fs::create_dir(root.join(".critx"))?;
    fs::write(
        root.join(".critx/repo-graph.forge.json"),
        br#"{"format":"critx.repo-graph-forge/1"}"#,
    )?;
    let (client, mut child) = mcp_client::connect(
        &["--read-only".as_ref(), "--root".as_ref(), root.as_os_str()],
        config.path(),
    )
    .await?;
    let tools = client.list_tools(None).await?.tools;
    assert!(
        tools
            .iter()
            .all(|tool| critx_review::mcp::read_tool(&tool.name))
    );
    for (name, args) in [
        ("critx_repo_graph", json!({"action":"build"})),
        (
            "critx_repo_graph",
            json!({"action":"merge_plan","base":"A","worktrees":["B","C"]}),
        ),
        (
            "critx_repo_graph",
            json!({"action":"sbom","output":"bom.json"}),
        ),
        ("critx_workflow_verify", json!({"action":"run"})),
        (
            "critx_workflow_review",
            json!({"action":"save","work":"doc.md"}),
        ),
    ] {
        let tool = tools
            .iter()
            .find(|tool| tool.name == name)
            .ok_or("missing query tool")?;
        let schema = Value::Object((*tool.input_schema).clone());
        assert!(!jsonschema::is_valid(&schema, &args), "{args}");
        let call = rmcp::model::CallToolRequestParams::new(name)
            .with_arguments(args.as_object().ok_or("arguments")?.clone());
        assert!(client.call_tool(call).await.is_err(), "{args}");
    }
    let (body, error) =
        mcp_client::called(&client, "critx_workflow_verify", json!({"action":"plan"})).await?;
    assert!(!error, "{body}");
    assert!(
        serde_json::from_str::<Value>(&body)?
            .get("overlay_sha256")
            .is_some()
    );
    client.cancel().await?;
    assert!(child.wait().await?.success());
    assert_eq!(fs::read_dir(root.join(".critx"))?.count(), 1);
    assert!(!root.join("bom.json").exists());
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn read_only_mcp_subcommand_never_initializes_an_overlay() -> Test {
    let root = tempfile::tempdir()?;
    let state = tempfile::tempdir()?;
    let overlay = state.path().join("new");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .args(["mcp", "--read-only", "--root"])
        .arg(root.path().canonicalize()?)
        .arg("--overlay")
        .arg(&overlay)
        .output()?;
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8(result.stderr)?.contains("invalid_overlay"));
    assert!(!overlay.exists());
    Ok(())
}

#[tokio::test]
async fn raw_frames_refuse_duplicate_envelope_and_nested_argument_keys() -> Test {
    use std::{process::Stdio, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let root = tempfile::tempdir()?;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .args(["--read-only", "--root"])
        .arg(root.path().canonicalize()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().ok_or("stdin")?;
    let mut replies = BufReader::new(child.stdout.take().ok_or("stdout")?).lines();
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"client","version":"1"}}});
    input.write_all(format!("{init}\n").as_bytes()).await?;
    let timeout = Duration::from_secs(10);
    let response = tokio::time::timeout(timeout, replies.next_line())
        .await??
        .ok_or("initialize")?;
    assert!(response.contains("protocolVersion"));
    input
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await?;
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"critx_workflow_assurance_case_inspect","arguments":{"input":"missing.json"}}}"#;
    for frame in [
        call.replace(r#""id":2"#, r#""id":2,"id":3"#),
        call.replace(r#""id":2"#, r#""id":3,"id":2"#),
        call.replace(
            r#""input":"missing.json""#,
            r#""input":"missing.json","input":"case.json""#,
        ),
        call.replace(
            r#""input":"missing.json""#,
            r#""input":"case.json","input":"missing.json""#,
        ),
        call.replace(
            r#""input":"missing.json""#,
            r#""tasks":[{"writes":["a"],"writes":["b"]}]"#,
        ),
        call.to_owned(),
    ] {
        input.write_all(format!("{frame}\n").as_bytes()).await?;
        let line = tokio::time::timeout(timeout, replies.next_line())
            .await??
            .ok_or("response")?;
        let reply: Value = serde_json::from_str(&line)?;
        if frame == call {
            assert_eq!(reply.get("id"), Some(&json!(2)), "{reply}");
            assert!(line.contains("missing_artifact"), "{line}");
        } else {
            assert_eq!(
                reply.pointer("/error/code"),
                Some(&json!(-32600)),
                "{reply}"
            );
            assert!(reply.get("result").is_none());
        }
    }
    drop(input);
    assert!(child.wait().await?.success());
    Ok(())
}

#[test]
fn failed_handshake_delivery_is_not_peer_eof() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        io::{Write, pipe},
        process::Command,
    };
    let dir = tempfile::tempdir()?;
    let (reader, writer) = pipe()?;
    drop(reader);
    let (input, mut peer) = pipe()?;
    writeln!(
        peer,
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"client","version":"1"}}})
    )?;
    drop(peer);
    let result = Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .arg("--root")
        .arg(dir.path().canonicalize()?)
        .stdin(input)
        .stdout(writer)
        .output()?;
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8(result.stderr)?.contains("transport_failed"));
    Ok(())
}
#[tokio::test]
async fn only_rooted_lifecycle_tools_are_registered() -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Stdio;
    let d = tempfile::tempdir()?;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .arg("--root")
        .arg(d.path().canonicalize()?)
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
    let tools = client.list_tools(None).await?.tools;
    let mut names = tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>();
    names.sort_unstable();
    let mut expected = vec![
        "critx_native_validate",
        "critx_repo_graph",
        "critx_workflow_add",
        "critx_workflow_assurance_case_fold",
        "critx_workflow_assurance_case_inspect",
        "critx_workflow_assurance_case_plan",
        "critx_workflow_assurance_set_check",
        "critx_workflow_assurance_set_plan",
        "critx_workflow_assurance_set_refresh",
        "critx_workflow_authorize",
        "critx_workflow_capabilities",
        "critx_workflow_decide",
        "critx_workflow_gsn",
        "critx_workflow_guidelines_update",
        "critx_workflow_infra",
        "critx_workflow_project",
        "critx_workflow_review",
        "critx_workflow_run",
        "critx_workflow_verify",
        "critx_workflow_work",
    ];
    if cfg!(all(
        feature = "memory",
        any(target_os = "linux", target_os = "macos")
    )) {
        expected.insert(0, "critx_memory");
    }
    if cfg!(all(
        feature = "lcm",
        any(target_os = "linux", target_os = "macos")
    )) {
        expected.splice(0..0, ["context_expand", "context_search", "critx_context"]);
    }
    assert_eq!(names, expected);
    let capabilities = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("critx_workflow_capabilities")
                .with_arguments(serde_json::Map::new()),
        )
        .await?
        .structured_content
        .ok_or("capabilities")?;
    check_action_schemas(&tools, &capabilities)?;
    for (action, format) in [
        ("measurement", "critx.target-measurement/1"),
        ("equivalence", "critx.instrumentation-equivalence/1"),
    ] {
        let operations = capabilities
            .pointer("/result/operations")
            .and_then(Value::as_array)
            .ok_or("operations")?;
        assert!(operations.contains(&format!("project {action}").into()));
        assert_eq!(
            capabilities
                .pointer(&format!("/result/project_formats/{action}"))
                .ok_or("format")?,
            format
        );
    }
    for (name, enabled) in [
        ("gsn", true),
        ("gsn_cli_output", cfg!(feature = "cli")),
        ("studio", cfg!(feature = "review")),
        ("studio_mutation", cfg!(feature = "mutate")),
    ] {
        assert_eq!(
            capabilities.pointer(&format!("/result/features/{name}")),
            Some(&enabled.into())
        );
    }
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

fn listed_actions(schema: &Value) -> Test<Vec<&str>> {
    if let Some(variants) = schema.get("oneOf").and_then(Value::as_array) {
        return variants
            .iter()
            .map(|variant| {
                variant
                    .pointer("/properties/action/const")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing action constant".into())
            })
            .collect();
    }
    let target = schema
        .pointer("/properties/action/$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix('#'))
        .ok_or("missing action reference")?;
    schema
        .pointer(target)
        .and_then(|action| action.get("enum"))
        .and_then(Value::as_array)
        .ok_or("missing action enum")?
        .iter()
        .map(|action| action.as_str().ok_or_else(|| "invalid action".into()))
        .collect()
}

fn check_action_schemas(tools: &[rmcp::model::Tool], capabilities: &Value) -> Test {
    let operations = capabilities
        .pointer("/result/operations")
        .and_then(Value::as_array)
        .ok_or("operations")?;
    let schema = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.name == name)
            .map(|tool| Value::Object((*tool.input_schema).clone()))
            .ok_or_else(|| format!("missing {name}"))
    };
    check_commands(operations, schema)?;
    let graph = schema("critx_repo_graph")?;
    let add = schema("critx_workflow_add")?;
    let verify = schema("critx_workflow_verify")?;
    let review = schema("critx_workflow_review")?;
    for (input, request) in [
        (&graph, json!({"action":"brief","format":"terminal"})),
        (&graph, json!({"action":"query","term":"pattern"})),
        (&graph, json!({"action":"impact","git_diff":true})),
        (&graph, json!({"action":"diff","base":"A","merged":"B"})),
        (
            &graph,
            json!({"action":"merge_plan","base":"A","worktrees":["B","C"]}),
        ),
        (
            &graph,
            json!({"action":"partition","base":"A","tasks":[{"id":"a","writes":["src/"]}]}),
        ),
        (
            &add,
            json!({"action":"policy","output":"out","case":"case.json"}),
        ),
        (&verify, json!({"action":"status","run_id":"latest"})),
        (&verify, json!({"action":"plan","base":"HEAD"})),
        (
            &review,
            json!({"action":"save","work":"doc.md","draft":"draft.json"}),
        ),
    ] {
        assert!(jsonschema::is_valid(input, &request), "{request}");
    }
    for (input, request) in [
        (&graph, json!({"action":"build","regen":"bin"})),
        (&graph, json!({"action":"query","term":null})),
        (&graph, json!({"action":"impact","changed":[]})),
        (&add, json!({"action":"policy","output":"out"})),
        (&verify, json!({"action":"status"})),
        (
            &verify,
            json!({"action":"status","run_id":"latest","base":"HEAD"}),
        ),
        (&verify, json!({"action":"run","run_id":"latest"})),
        (&verify, json!({"action":"run","resume_from":"../bad"})),
        (&verify, json!({"action":"plan","suites":["a","a"]})),
        (
            &review,
            json!({"action":"inspect","work":"doc.md","draft":"draft.json"}),
        ),
    ] {
        assert!(!jsonschema::is_valid(input, &request), "{request}");
    }
    let native_context = cfg!(all(
        feature = "lcm",
        any(target_os = "linux", target_os = "macos")
    ));
    for name in ["context search", "context expand", "context status"] {
        assert_eq!(operations.contains(&json!(name)), native_context);
    }
    if native_context {
        let context = schema("critx_context")?;
        let request = json!({"action":"search","query":"q"});
        let args = json!({"request":request.to_string()});
        assert!(jsonschema::is_valid(&context, &args));
        assert!(!jsonschema::is_valid(&context, &request));
    }
    Ok(())
}

fn check_commands(operations: &[Value], schema: impl Fn(&str) -> Result<Value, String>) -> Test {
    for command in ["review", "verify", "verify status"] {
        assert!(operations.contains(&json!(command)), "{command}");
    }
    for action in ["review inspect", "review save", "verify plan", "verify run"] {
        assert!(!operations.contains(&json!(action)), "{action}");
    }
    for (tool, group, actions) in [
        (
            "critx_repo_graph",
            Some("repo-graph"),
            "partition merge_plan diff brief build sbom overview query impact path overlay check",
        ),
        (
            "critx_workflow_add",
            Some("add"),
            "check bundle status policy",
        ),
        ("critx_workflow_verify", None, "plan run status"),
        ("critx_workflow_review", None, "inspect save"),
    ] {
        let input = schema(tool)?;
        let listed = listed_actions(&input)?;
        assert_eq!(listed.len(), actions.split_whitespace().count(), "{tool}");
        for action in actions.split_whitespace() {
            assert!(listed.contains(&action), "{tool} {action}");
            if let Some(group) = group {
                let command = format!("{group} {}", action.replace('_', "-"));
                assert!(operations.contains(&json!(command)), "{command}");
            }
        }
        assert_eq!(input.get("type"), Some(&json!("object")));
        assert!(!jsonschema::is_valid(&input, &json!({"action":"unknown"})));
    }
    Ok(())
}

fn write_review_draft(
    root: &Path,
    first_save: &Value,
    item: &Value,
    chapter: &[u8],
    evidence: &[u8],
) -> Test {
    use critx_wire::{Bytes, Key, Limits};
    let key = first_save
        .pointer("/result/review/key")
        .and_then(Value::as_str)
        .ok_or("review")?;
    let mut draft: Value = serde_json::from_slice(&fs::read(root.join(key))?)?;
    assert_eq!(draft.pointer("/units/0"), Some(item));
    let fields = draft.as_object_mut().ok_or("draft")?;
    let subject = Bytes::of(Key::parse("chapter.md")?, chapter);
    let inventory = critx_wire::inventory_bytes(&[subject], &Limits::default())?;
    fs::write(root.join("inputs.json"), &inventory)?;
    let mut source = json!(Bytes::of(Key::parse("inputs.json")?, &inventory));
    source
        .as_object_mut()
        .ok_or("source")?
        .insert("format".into(), json!(critx_wire::INVENTORY_FORMAT));
    let pin = Bytes::of(Key::parse("spec.md")?, evidence);
    fields.insert("evidence".into(), json!([pin]));
    fields.insert(
        "actors".into(),
        json!([{"id":"fixture","kind":"agent","user":"fixture"}]),
    );
    fields.insert(
        "origins".into(),
        json!([{"id":"notes","actor":"fixture","run_id":"notes","source":source}]),
    );
    let id = item.get("id").ok_or("missing id")?;
    let anchor = item.get("anchor").ok_or("missing anchor")?;
    let revision = anchor.get("revision").ok_or("missing revision")?;
    let digest = item.get("item_sha256").ok_or("missing item_sha256")?;
    fields.insert(
        "remarks".into(),
        json!([{
            "id":"heading", "kind":"finding", "severity":"blocking", "origin":"notes",
            "unit":id, "anchor":anchor, "evidence":["spec.md"],
            "text":"Check the heading against REQ-DOC-1."
        }]),
    );
    fields.insert(
        "judgements".into(),
        json!([{
            "origin":"notes", "unit":id, "revision":revision,
            "item_sha256":digest, "verdict":"finding", "remarks":["heading"]
        }]),
    );
    fs::write(root.join("draft.json"), serde_json::to_vec(&draft)?)?;
    Ok(())
}

async fn inspect_unsaved_review(client: &mcp_client::Client, chapter: &[u8]) -> Test<Value> {
    let tool = "critx_workflow_review";
    let (text, err) = mcp_client::called(
        client,
        tool,
        json!({"action":"inspect","work":"chapter.md"}),
    )
    .await?;
    assert!(!err, "{text}");
    let first: Value = serde_json::from_str(&text)?;
    let item = first
        .pointer("/result/units/0/unit")
        .ok_or("missing unit")?;
    assert_eq!(item.get("subject").ok_or("missing subject")?, "chapter.md");
    assert_eq!(
        item.get("item_sha256").ok_or("missing item_sha256")?,
        critx_wire::sha256_hex(chapter).as_str()
    );
    assert!(
        first
            .pointer("/result/saved")
            .ok_or("missing saved")?
            .is_null()
    );
    let (text, err) = mcp_client::called(
        client,
        tool,
        json!({"action":"inspect","work":"chapter.md","draft":"spec.md"}),
    )
    .await?;
    assert!(err);
    assert_eq!(
        serde_json::from_str::<Value>(&text)?
            .pointer("/error/where/pointer")
            .ok_or("error pointer")?,
        "/draft"
    );
    for arguments in [
        json!({"work":"chapter.md"}),
        json!({"action":"inspect","work":"chapter.md","owner":"spec.md"}),
    ] {
        let request = rmcp::model::CallToolRequestParams::new(tool)
            .with_arguments(arguments.as_object().ok_or("arguments")?.clone());
        if let Ok(result) = client.call_tool(request).await {
            assert_eq!(result.is_error, Some(true));
        }
    }
    Ok(item.clone())
}

fn check_current_claim<'a>(view: &'a Value, result: &Value) -> Test<&'a str> {
    let r = view.get("result").ok_or("missing result")?;
    assert_eq!(
        r.pointer("/saved/review").ok_or("missing review")?,
        result.get("review").ok_or("missing review")?
    );
    assert_eq!(
        r.pointer("/saved/open_remarks")
            .ok_or("missing open_remarks")?,
        &json!(["heading"])
    );
    assert_eq!(
        r.pointer("/saved/current_claims/0/verdict")
            .ok_or("missing verdict")?,
        "finding"
    );
    assert_eq!(
        r.pointer("/units/0/reason").ok_or("missing reason")?,
        "current_claim"
    );
    assert_eq!(
        r.pointer("/judgements/credited")
            .ok_or("missing credited")?,
        0
    );
    r.pointer("/saved/retained_inputs/spec.md")
        .and_then(Value::as_str)
        .ok_or_else(|| "retained".into())
}

fn check_stale_claim(root: &Path, view: &Value) -> Test {
    assert_eq!(
        view.pointer("/result/units/0/reason")
            .ok_or("missing reason")?,
        "stale"
    );
    assert_eq!(
        view.pointer("/result/saved/current_claims")
            .ok_or("missing current_claims")?,
        &json!([])
    );
    assert_eq!(
        view.pointer("/result/unjudged").ok_or("missing unjudged")?,
        1
    );
    let new_pin = view
        .pointer("/result/subjects/0/original")
        .ok_or("missing original")?;
    assert!(
        !root
            .join(
                new_pin
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or("original")?
            )
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn review_inspection_binds_claims_without_creating_work_or_credit()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let config = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let chapter = include_bytes!("fixtures/lifecycle/chapter.md");
    let evidence = include_bytes!("fixtures/lifecycle/spec.md");
    fs::write(root.join("chapter.md"), chapter)?;
    fs::write(root.join("spec.md"), evidence)?;
    let (client, mut child) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], config.path()).await?;
    let tool = "critx_workflow_review";
    let inspect = || {
        mcp_client::called(
            &client,
            tool,
            json!({"action":"inspect","work":"chapter.md"}),
        )
    };
    let item = inspect_unsaved_review(&client, chapter).await?;
    assert!(!root.join(".critx").exists());
    assert!(!config.path().join("state").exists());

    let (text, err) =
        mcp_client::called(&client, tool, json!({"action":"save","work":"chapter.md"})).await?;
    assert!(!err, "{text}");
    let first_save: Value = serde_json::from_str(&text)?;
    write_review_draft(&root, &first_save, &item, chapter, evidence)?;
    let (text, err) = mcp_client::called(
        &client,
        tool,
        json!({"action":"save","work":"chapter.md","draft":"draft.json"}),
    )
    .await?;
    assert!(!err, "{text}");
    let second_save: Value = serde_json::from_str(&text)?;
    let result = second_save.get("result").ok_or("missing result")?;
    assert_eq!(result.get("revision").ok_or("missing revision")?, 2);
    let work = root.join(".critx/work").join(
        result
            .get("work_id")
            .and_then(Value::as_str)
            .ok_or("work")?,
    );
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(work.join(".lock"))?;
    lock.try_lock()?;
    let (text, err) = inspect().await?;
    assert!(err && text.contains("Try again"), "{text}");
    lock.unlock()?;

    fs::write(root.join("spec.md"), b"replacement")?;
    let (text, err) = inspect().await?;
    assert!(!err, "{text}");
    let view: Value = serde_json::from_str(&text)?;
    let blob = check_current_claim(&view, result)?;
    assert_eq!(fs::read(root.join(blob))?, evidence.as_slice());

    let mut changed = *chapter;
    changed.make_ascii_uppercase();
    fs::write(root.join("chapter.md"), changed)?;
    let (text, err) = inspect().await?;
    assert!(!err, "{text}");
    let view: Value = serde_json::from_str(&text)?;
    check_stale_claim(&root, &view)?;
    assert!(!work.join("review/review-r3.json").exists());
    fs::remove_file(root.join(blob))?;
    let (text, err) = inspect().await?;
    assert!(err, "{text}");
    assert_eq!(
        serde_json::from_str::<Value>(&text)?
            .pointer("/error/where/key")
            .ok_or("error key")?,
        "spec.md"
    );
    fs::remove_file(
        root.join(
            result
                .pointer("/review/key")
                .and_then(Value::as_str)
                .ok_or("review")?,
        ),
    )?;
    let (text, err) = inspect().await?;
    assert!(err && text.contains("review-r2.json"), "{text}");
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

const MEASUREMENT_ARGS: &[&str] = &[
    "measurement",
    "--id",
    "rise",
    "--environment",
    "hil_bench",
    "--target-id",
    "board",
    "--clock-domain",
    "monotonic",
    "--artifact",
    "base.bin",
    "--stimulus",
    "steps.jsonl",
    "--samples",
    "samples.csv",
    "--channel",
    "rise:rise_us:us:10:1:..125:R1,R2",
];
const EQUIVALENCE_ARGS: &[&str] = &[
    "equivalence",
    "--id",
    "pair",
    "--environment",
    "embedded_target",
    "--required-environment",
    "hil_bench",
    "--instrumentation-kind",
    "tracing",
    "--probe-sink",
    "ring_buffer",
    "--uninstrumented-artifact",
    "base.bin",
    "--instrumented-artifact",
    "probe.bin",
    "--stimulus-corpus",
    "steps.jsonl",
    "--uninstrumented-trace",
    "base.jsonl",
    "--instrumented-trace",
    "probe.jsonl",
    "--requirement-id",
    "R1",
];

fn write_project_inputs(root: &Path) -> Test {
    for (name, text) in [
        ("base.bin", "controller"),
        ("probe.bin", "instrumented"),
        ("steps.jsonl", "{\"stimulus_id\":\"step\"}\n"),
        ("samples.csv", "seq,timestamp_us,rise_us\n1,200,12.5\n"),
        (
            "base.jsonl",
            r#"{"stimulus_id":"step","decision":"hold","final_state":"steady","fault_latched":false,"exit_code":0}"#,
        ),
        (
            "probe.jsonl",
            r#"{"stimulus_id":"step","decision":"hold","final_state":"steady","fault_latched":false,"exit_code":0,"probe_events":1}"#,
        ),
    ] {
        fs::write(root.join(name), text)?;
    }
    Ok(())
}

async fn check_project_schema(client: &mcp_client::Client, tool: &str) -> Test {
    let tools = client.list_tools(None).await?;
    let schema = &tools
        .tools
        .iter()
        .find(|t| t.name == tool)
        .ok_or("missing project tool")?
        .input_schema;
    let schema = serde_json::to_string(schema)?;
    for field in [
        "measurement",
        "channels",
        "min_samples",
        "equivalence",
        "probe_sink",
        "required_environment",
    ] {
        assert!(schema.contains(field), "missing {field} in {schema}");
    }
    Ok(())
}

#[cfg(feature = "cli")]
fn compare_project_record(root: &Path, output: &str, record: &str, args: &[&str]) -> Test {
    let dir = root.join(output);
    let comparison = format!("cli-{output}");
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .env_remove("CRITX_OVERLAY_DIR")
        .arg("--root")
        .arg(root)
        .arg("project")
        .args(args)
        .args(["--output", &comparison])
        .output()?;
    assert!(cli.status.success(), "{cli:?}");
    for name in [record, "inventory.json"] {
        assert_eq!(
            fs::read(dir.join(name))?,
            fs::read(root.join(&comparison).join(name))?
        );
    }
    Ok(())
}

#[tokio::test]
async fn project_records_match_cli_and_reject_invalid_bindings()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    write_project_inputs(&root)?;
    let (client, mut child) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], &root).await?;
    let tool = "critx_workflow_project";
    check_project_schema(&client, tool).await?;
    let measurement = json!({
        "action":"measurement","id":"rise","environment":"hil_bench",
        "target_id":"board","clock_domain":"monotonic","artifact":"base.bin",
        "stimulus":"steps.jsonl","samples":"samples.csv",
        "channels":[{"id":"rise","column":"rise_us","unit":"us","scale":10,
            "min_samples":1,"max_value":125,"requirement_ids":["R1","R2"]}],
        "output":"mcp-rise"
    });
    let mut pair = json!({
        "action":"equivalence","id":"pair","environment":"embedded_target",
        "required_environment":"hil_bench","instrumentation_kind":"tracing","probe_sink":"ring_buffer",
        "uninstrumented_artifact":"base.bin","instrumented_artifact":"probe.bin",
        "stimulus_corpus":"steps.jsonl","uninstrumented_trace":"base.jsonl",
        "instrumented_trace":"probe.jsonl","requirement_ids":["R1"],"output":"mcp-pair"
    });
    for (request, record, args) in [
        (
            measurement.clone(),
            "target-measurement.json",
            MEASUREMENT_ARGS,
        ),
        (
            pair.clone(),
            "instrumentation-equivalence.json",
            EQUIVALENCE_ARGS,
        ),
    ] {
        let output = request
            .get("output")
            .and_then(Value::as_str)
            .ok_or("output")?
            .to_owned();
        let (reply, failed) = mcp_client::called(&client, tool, request).await?;
        assert!(!failed, "{reply}");
        let result: Value = serde_json::from_str(&reply)?;
        assert_eq!(
            result.pointer("/result/record").ok_or("missing record")?,
            record
        );
        let dir = root.join(&output);
        assert!(dir.join(record).is_file() && dir.join("inventory.json").is_file());
        #[cfg(feature = "cli")]
        compare_project_record(&root, &output, record, args)?;
        #[cfg(not(feature = "cli"))]
        let _ = args;
    }
    fs::copy(root.join("base.bin"), root.join("probe.bin"))?;
    pair.as_object_mut()
        .ok_or("pair")?
        .insert("output".into(), json!("invalid-pair"));
    let (reply, failed) = mcp_client::called(&client, tool, pair).await?;
    assert!(
        failed && reply.contains("/instrumented_artifact/sha256"),
        "{reply}"
    );
    assert!(!root.join("invalid-pair").exists());
    for (field, invalid) in [
        ("environment", json!({"hil_bench":null})),
        ("required_environment", Value::Null),
        ("authority", json!({"authorized":true})),
    ] {
        let mut malformed = measurement.as_object().ok_or("request")?.clone();
        malformed.insert("output".into(), json!("invalid-input"));
        malformed.insert(field.into(), invalid);
        let reply = client
            .call_tool(rmcp::model::CallToolRequestParams::new(tool).with_arguments(malformed))
            .await?;
        assert_eq!(reply.is_error, Some(true), "{field}");
        assert!(!root.join("invalid-input").exists());
    }
    let mut redirected = measurement;
    redirected
        .as_object_mut()
        .ok_or("request")?
        .insert("output".into(), json!(root.join("invalid-rise")));
    let (_, failed) = mcp_client::called(&client, tool, redirected).await?;
    assert!(failed && !root.join("invalid-rise").exists());
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn verification_and_partition_refusals_keep_typed_diagnostics() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (client, mut child) =
        mcp_client::connect(&["--root".as_ref(), root.as_os_str()], &root).await?;
    for (tool, command, request) in [
        (
            "critx_workflow_verify",
            "verify",
            json!({"action":"status","run_id":"../bad"}),
        ),
        (
            "critx_repo_graph",
            "repo-graph-partition",
            json!({"action":"partition","base":"HEAD","tasks":[]}),
        ),
    ] {
        let (body, failed) = mcp_client::called(&client, tool, request).await?;
        let row: Value = serde_json::from_str(&body)?;
        assert!(failed);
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
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}
