//! Authoring across exact /2 originals, through the public operation surface.
#![expect(
    clippy::indexing_slicing,
    reason = "J-TEST: construct and assert fixed JSON fixture fields and ordered plan positions"
)]
use std::{error::Error, fs, path::Path};

use critx_wire::{sha256_digest, sha256_hex};
use critx_workflow::{
    RepositoryRoot,
    operations::{Check, Outcome, check, classify},
};
use serde_json::{Value, json};

#[cfg(all(feature = "mcp", feature = "cli"))]
mod git_env;
#[cfg(all(feature = "mcp", feature = "cli"))]
mod mcp_client;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const RUN: &[u8] = b"sample 17: restart completed in 18 ms\n";

fn goal(id: &str, status: &str) -> Value {
    json!({"id":id,"kind":"goal","statement":"Restart within 20 ms.","claim_kind":"observed",
        "status":status,"undeveloped":status!="supported","uninstantiated":false})
}

fn case(id: &str, targets: &[&str]) -> Value {
    let mut nodes = vec![goal(
        "G1",
        if targets.is_empty() {
            "not_run"
        } else {
            "supported"
        },
    )];
    let mut modules = vec![];
    let mut links = vec![];
    for &target in targets {
        modules.push(json!({"id":target,"title":target}));
        let name = format!("A-{target}");
        nodes.push(
            json!({"id":name,"kind":"away_goal","away":{"module":target,"goal":"G1"},
            "status":"supported","statement":"Restart bound in the selected component.",
            "undeveloped":false,"uninstantiated":false}),
        );
        links.push(json!({"id":format!("L-{target}"),"kind":"supported_by","from":"G1","to":name}));
    }
    json!({"format":"critx.assurance-case/2","case":{"id":id,"title":id,"subject":"Restart",
        "revision":{"number":1,"predecessor_sha256":null},"root_goal":"G1","modules":modules},
        "nodes":nodes,"links":links,"authority_boundary":{"domain_acceptance":false,"external_authority":false}})
}

fn supported(id: &str) -> Value {
    let mut doc = case(id, &[]);
    doc["nodes"] = json!([goal("G1", "supported"), {"id":"Sn","kind":"solution","statement":"Measured restart.",
        "status":"supported","undeveloped":false,"uninstantiated":false,
        "evidence":{"class":"technical_check","property":"Restart time","kind":"observed",
        "dimension":"observed_execution","path":"run.txt","sha256":sha256_digest(RUN).to_string()}}]);
    doc["links"] = json!([{"id":"L","kind":"supported_by","from":"G1","to":"Sn"}]);
    doc
}

fn binding(id: &str, key: &str, bytes: &[u8]) -> Value {
    json!({"id":id,"key":key,"byte_len":bytes.len(),"sha256":sha256_hex(bytes)})
}

struct Fixture {
    dir: tempfile::TempDir,
    root: RepositoryRoot,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(dir.path())?;
        Ok(Self { dir, root })
    }
    fn write(&self, key: &str, bytes: impl AsRef<[u8]>) -> Result {
        let path = self.dir.path().join(key);
        fs::create_dir_all(path.parent().ok_or("parent")?)?;
        fs::write(path, bytes)?;
        Ok(())
    }
    fn select(&self, docs: &[Value]) -> Result<Value> {
        let mut members = vec![];
        for doc in docs {
            let id = doc["case"]["id"].as_str().ok_or("case id")?;
            let bytes = serde_json::to_vec(doc)?;
            let key = format!("{id}/case.json");
            self.write(&key, &bytes)?;
            self.write(&format!("{id}/run.txt"), RUN)?;
            members.push(binding(id, &key, &bytes));
        }
        let set = json!({"format":"critx.assurance-set/1","root":"Root","cases":members});
        self.write("set.json", set.to_string())?;
        Ok(set)
    }
    fn revise(&self, set: &Value, doc: &Value) -> Result<Outcome> {
        let id = doc["case"]["id"].as_str().ok_or("case id")?;
        let key = format!("{id}/next.json");
        let bytes = serde_json::to_vec(doc)?;
        self.write(&key, &bytes)?;
        let request = refresh_request(set, &[binding(id, &key, &bytes)]);
        self.write("refresh.json", request.to_string())?;
        Ok(self.run(Check::AssuranceSetRefresh, "refresh.json"))
    }
    fn run(&self, op: Check, path: &str) -> Outcome {
        check(&self.root, op, Path::new(path))
    }
    fn read(&self, op: Check) -> Value {
        let result = self.run(op, "set.json");
        assert_eq!(result.exit_code, 0, "{}", result.text());
        result.record
    }
    fn refused(&self, code: &str) {
        for op in [Check::AssuranceSetCheck, Check::AssuranceSetPlan] {
            let out = self.run(op, "set.json");
            assert_eq!(out.exit_code, 2, "{}", out.text());
            assert_eq!(out.record["error"]["code"], code, "{}", out.text());
        }
    }
}

fn origin(case: &str, node: &str) -> Value {
    json!({"case":case,"node":node})
}

#[test]
fn focused_impact_qualifies_equal_local_links_and_goals_before_following_away_goals() -> Result {
    use critx_workflow::assurance_case::gsn::Request;
    let f = Fixture::new()?;
    let set = f.select(&[
        case("Root", &["Left", "Right"]),
        supported("Left"),
        supported("Right"),
    ])?;
    let query = |case: &str, target: &str| {
        Request::Impact {
            case: Some(case.into()),
            target: target.into(),
            input: "set.json".into(),
        }
        .run(&f.root)
    };
    for (owner, sibling) in [("Left", "Right"), ("Right", "Left")] {
        let view = query(owner, "L");
        assert_eq!(view.exit_code, 0, "{}", view.text());
        let rows = view.record["affected"].as_array().ok_or("missing impact")?;
        assert_eq!(rows.len(), 2);
        let row = rows.iter().find(|r| r["case_id"] == owner).ok_or("owner")?;
        assert_eq!(row["goals"][0]["id"], "G1");
        assert_eq!(row["goals"][0]["direct"], true);
        let root = rows.iter().find(|r| r["case_id"] == "Root").ok_or("root")?;
        assert_eq!(root["relations"], json!([format!("L-{owner}")]));
        assert_eq!(root["goals"][0]["direct"], false);
        assert!(rows.iter().all(|r| r["case_id"] != sibling));
        assert_eq!(
            root["case_sha256"],
            format!(
                "sha256:{}",
                set["cases"][0]["sha256"].as_str().ok_or("binding")?
            )
        );
    }
    assert_eq!(query("Root", "L").exit_code, 2);
    assert_eq!(query("Left", "Right:G1").exit_code, 2);
    assert_eq!(query("Absent", "G1").exit_code, 2);
    f.write("Right/run.txt", b"changed")?;
    assert_eq!(query("Left", "L").record["error"]["code"], "stale_outputs");
    let single = Request::Impact {
        case: None,
        target: "L".into(),
        input: "Left/case.json".into(),
    }
    .run(&f.root);
    assert_eq!(single.record["case_id"], "Left");
    Ok(())
}

#[test]
fn singleton_and_stale_solution_or_context() -> Result {
    let f = Fixture::new()?;
    let mut doc = supported("Root");
    doc["nodes"].as_array_mut().ok_or("nodes")?.push(
        json!({"id":"C","kind":"context","statement":"Measurement conditions.",
        "status":"supported","undeveloped":false,"uninstantiated":false,
        "cites":[{"path":"../conditions","sha256":sha256_digest(b"nominal").to_string()}]}),
    );
    doc["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"in_context_of","from":"G1","to":"C"}));
    f.select(&[doc])?;
    f.write("conditions", "nominal")?;
    assert_eq!(
        classify(&f.root, Path::new("set.json"))?.and_then(|c| c.check),
        Some(Check::AssuranceSetCheck)
    );
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], true);
    assert_eq!(f.read(Check::AssuranceSetPlan)["steps"], json!([]));
    f.write("Root/run.txt", "modified")?;
    assert_eq!(
        f.run(Check::AssuranceSetCheck, "set.json").record["error"]["code"],
        "stale_outputs"
    );
    fs::remove_file(f.dir.path().join("conditions"))?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["complete"], false);
    assert_eq!(plan["steps"][0]["stale_evidence"][0]["reason"], "missing");
    assert_eq!(plan["steps"][1]["stale_evidence"][0]["reason"], "changed");
    assert_eq!(plan["steps"][2]["prerequisites"][1]["via"], "LC");
    Ok(())
}

#[test]
fn diamond_orders_shared_work_once_and_propagates_only_the_target_goal() -> Result {
    let f = Fixture::new()?;
    let mut root = case("Root", &["Left", "Right", "Done"]);
    root["nodes"][1]["kind"] = json!("module");
    root["nodes"][1]["away"] = json!({"module":"Left"});
    let mut other = supported("Done");
    other["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .extend([goal("G2", "unknown"), goal("G3", "supported")]);
    other["links"].as_array_mut().ok_or("links")?.extend([
        json!({"id":"L2","kind":"supported_by","from":"G1","to":"G2"}),
        json!({"id":"L3","kind":"supported_by","from":"G1","to":"G3"}),
        json!({"id":"L4","kind":"supported_by","from":"G3","to":"Sn"}),
    ]);
    root["nodes"][3]["away"]["goal"] = json!("G3");
    let mut set = f.select(&[
        case("Right", &["Shared"]),
        root,
        case("Shared", &[]),
        other,
        case("Left", &["Shared"]),
    ])?;
    let first = f.read(Check::AssuranceSetPlan);
    assert_eq!(first["complete"], false);
    let steps = first["steps"].as_array().ok_or("steps")?;
    let mut seen = Vec::new();
    for step in steps {
        for edge in step["prerequisites"].as_array().ok_or("edges")? {
            assert!(seen.contains(&&edge["target"]));
        }
        assert!(!seen.contains(&&step["origin"]));
        seen.push(&step["origin"]);
    }
    assert!(seen.contains(&&origin("Shared", "G1")));
    assert!(!seen.contains(&&origin("Root", "A-Done")));
    let top = steps.last().ok_or("root step")?;
    assert_eq!(top["origin"], origin("Root", "G1"));
    assert_eq!(top["prerequisites"].as_array().map(Vec::len), Some(2));
    assert_eq!(top["ready"], false);
    set["cases"].as_array_mut().ok_or("cases")?.reverse();
    f.write("set.json", set.to_string())?;
    assert_eq!(f.read(Check::AssuranceSetPlan)["steps"], first["steps"]);
    Ok(())
}

#[test]
fn design_and_challenged_support_do_not_close_observed_goals() -> Result {
    let f = Fixture::new()?;
    let mut child = supported("Child");
    child["nodes"][0]["claim_kind"] = json!("design_goal");
    child["nodes"][1]["evidence"]["kind"] = json!("design");
    child["nodes"][1]["evidence"]["dimension"] = json!("evidence_linked");
    f.select(&[case("Root", &["Child"]), child])?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["steps"][0]["origin"], origin("Root", "G1"));
    assert_eq!(plan["steps"][0]["required_evidence"], "observed");
    let mut doc = supported("Root");
    doc["nodes"][0]["status"] = json!("challenged");
    doc["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .push(goal("Counter", "unknown"));
    doc["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"Challenge","kind":"challenges","from":"Counter","to":"G1"}));
    f.select(&[doc])?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["steps"][1]["challenges"][0]["id"], "Challenge");
    assert_eq!(plan["steps"][1]["action"], "resolve_challenge");
    Ok(())
}

fn challenge(id: &str, from: &str, to: &str) -> Value {
    json!({"id":id,"kind":"challenges","from":from,"to":to})
}

#[test]
fn defeated_attacks_do_not_reopen_the_target_or_hide_real_obligations() -> Result {
    let f = Fixture::new()?;
    let mut child = supported("Child");
    let mut counter = child["nodes"][1].clone();
    counter["id"] = json!("Counter");
    counter["status"] = json!("challenged");
    counter["defeated"] = json!(true);
    child["nodes"].as_array_mut().ok_or("nodes")?.push(counter);
    child["links"].as_array_mut().ok_or("links")?.extend([
        challenge("Attack", "Counter", "G1"),
        challenge("Answer", "Sn", "Counter"),
    ]);
    let root = case("Root", &["Child"]);
    for is_goal in [false, true] {
        if is_goal {
            child["nodes"][2] = goal("Counter", "challenged");
            child["nodes"][2]["undeveloped"] = json!(false);
            child["nodes"][2]["defeated"] = json!(true);
            child["links"]
                .as_array_mut()
                .ok_or("links")?
                .push(json!({"id":"Argument","kind":"supported_by","from":"Counter","to":"Sn"}));
        }
        f.select(&[root.clone(), child.clone()])?;
        assert_eq!(
            f.run(Check::AssuranceCaseInspect, "Child/case.json").record["complete"],
            true
        );
        let checked = f.read(Check::AssuranceSetCheck);
        assert_eq!(checked["complete"], true);
        assert_eq!(checked["references"][0]["target_supported"], true);
        assert_eq!(f.read(Check::AssuranceSetPlan)["steps"], json!([]));
    }
    // A defeated counter-goal still cannot serve as external support.
    let mut consumer = root.clone();
    consumer["nodes"][1]["away"]["goal"] = json!("Counter");
    f.select(&[consumer, child.clone()])?;
    assert_eq!(
        f.read(Check::AssuranceSetCheck)["references"][0]["target_supported"],
        false
    );
    // A counter-goal without support cannot be defeated unless undeveloped.
    child["links"].as_array_mut().ok_or("links")?.pop();
    child["nodes"][0]["status"] = json!("challenged");
    f.select(&[root.clone(), child.clone()])?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["steps"][0]["origin"], origin("Child", "Counter"));
    assert_eq!(
        plan["steps"][0]["gaps"],
        json!(["resolve_challenge", "supply_required_evidence"])
    );
    assert_eq!(plan["steps"][1]["challenges"][0]["id"], "Attack");
    child["nodes"][2]["undeveloped"] = json!(true);
    child["nodes"][0]["status"] = json!("supported");
    f.select(&[root, child])?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["open"], json!([origin("Child", "Counter")]));
    assert!(
        plan["steps"][0]["gaps"]
            .as_array()
            .ok_or("gaps")?
            .contains(&json!("develop"))
    );
    Ok(())
}

#[test]
fn mutual_challenges_are_ready_to_resolve_and_propagate_revision_impact() -> Result {
    let f = Fixture::new()?;
    let mut child = supported("Child");
    child["nodes"][0]["status"] = json!("challenged");
    child["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .extend([goal("A", "challenged"), goal("B", "challenged")]);
    child["links"].as_array_mut().ok_or("links")?.extend([
        challenge("Attack", "A", "G1"),
        challenge("First", "A", "B"),
        challenge("Second", "B", "A"),
    ]);
    let set = f.select(&[case("Root", &["Child"]), child.clone()])?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
    let plan = f.read(Check::AssuranceSetPlan);
    for (index, name, link) in [(0, "A", "Second"), (1, "B", "First")] {
        let step = &plan["steps"][index];
        assert_eq!(step["origin"], origin("Child", name));
        assert_eq!(step["ready"], true);
        assert_eq!(step["challenges"][0]["id"], link);
        assert_eq!(step["cyclic_dependencies"][0]["via"], link);
    }
    assert_eq!(plan["steps"][2]["prerequisites"][0]["via"], "Attack");
    assert_eq!(plan["steps"][4]["origin"], origin("Root", "G1"));
    let mut next = successor(child.clone(), &child);
    next["nodes"][3]["statement"] = json!("Restart may take longer.");
    let refreshed = f.revise(&set, &next)?;
    assert_eq!(
        refreshed.record["reassess"],
        json!([
            origin("Child", "A"),
            origin("Child", "B"),
            origin("Child", "G1"),
            origin("Root", "A-Child"),
            origin("Root", "G1")
        ])
    );
    Ok(())
}

#[test]
fn circular_confidence_does_not_count_as_support() -> Result {
    let f = Fixture::new()?;
    let mut doc = supported("Root");
    doc["nodes"][1]["claim_point"] = json!({"id":"CP","confidence":"Confidence"});
    doc["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .push(goal("Confidence", "supported"));
    doc["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"supported_by","from":"Confidence","to":"Sn"}));
    f.select(&[doc])?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["steps"][0]["origin"], origin("Root", "Sn"));
    assert_eq!(plan["steps"][0]["status"], "supported");
    assert_eq!(plan["steps"][0]["action"], "resolve_confidence_cycle");
    assert_eq!(plan["steps"][0]["cyclic_dependencies"][0]["via"], "CP");
    assert_eq!(plan["steps"][1]["prerequisites"][0]["via"], "LC");
    assert_eq!(plan["steps"][2]["prerequisites"][0]["via"], "L");
    Ok(())
}

fn positional(value: &Value, names: &[&str]) -> Value {
    Value::Array(names.iter().map(|name| value[name].clone()).collect())
}

#[test]
fn require_objects_at_descriptor_member_and_refresh_boundaries() -> Result {
    let f = Fixture::new()?;
    let old = case("Root", &[]);
    let set = f.select(std::slice::from_ref(&old))?;
    let fields = ["id", "key", "byte_len", "sha256"];
    let mut bad = set.clone();
    bad["cases"][0] = positional(&set["cases"][0], &fields);
    for value in [bad, positional(&set, &["format", "root", "cases"])] {
        f.write("set.json", value.to_string())?;
        f.refused("invalid_document");
    }
    f.write("set.json", set.to_string())?;
    let next = successor(supported("Root"), &old);
    assert_eq!(f.revise(&set, &next)?.record["complete"], true);
    let request = refresh_request(
        &set,
        &[binding(
            "Root",
            "Root/next.json",
            next.to_string().as_bytes(),
        )],
    );
    let mut bad = request.clone();
    bad["revisions"][0] = positional(&request["revisions"][0], &fields);
    for value in [
        bad,
        positional(&request, &["format", "set", "sha256", "revisions"]),
    ] {
        f.write("refresh.json", value.to_string())?;
        let out = f.run(Check::AssuranceSetRefresh, "refresh.json");
        assert_eq!(out.record["error"]["code"], "invalid_document");
    }
    let mut bad = next;
    bad["case"]["revision"] =
        positional(&bad["case"]["revision"], &["number", "predecessor_sha256"]);
    assert_eq!(
        f.revise(&set, &bad)?.record["error"]["code"],
        "invalid_document"
    );
    Ok(())
}

#[test]
fn refuse_positional_records_throughout_member_graphs() -> Result {
    let f = Fixture::new()?;
    let mut root = case("Root", &["Child"]);
    let mut child = supported("Child");
    root["nodes"][1]["module"] = json!("Child");
    root["links"][0]["claim_point"] = json!({"id":"CP","confidence":"A-Child"});
    child["nodes"].as_array_mut().ok_or("nodes")?.push(json!({
        "id":"C","kind":"context","statement":"Conditions.","status":"supported",
        "undeveloped":false,"uninstantiated":false,
        "cites":[{"path":"run.txt","sha256":sha256_digest(RUN).to_string()}]
    }));
    child["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"in_context_of","from":"G1","to":"C"}));
    let docs = [root, child];
    let set = f.select(&docs)?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], true);
    for (index, ptr, fields) in [
        (
            0,
            "",
            &["format", "case", "nodes", "links", "authority_boundary"][..],
        ),
        (
            0,
            "/case",
            &["id", "title", "subject", "root_goal", "revision", "modules"],
        ),
        (0, "/case/revision", &["number", "predecessor_sha256"]),
        (0, "/case/modules/0", &["id", "title"]),
        (
            0,
            "/authority_boundary",
            &["domain_acceptance", "external_authority"],
        ),
        (
            0,
            "/nodes/1",
            &[
                "id",
                "kind",
                "statement",
                "module",
                "status",
                "undeveloped",
                "uninstantiated",
                "claim_kind",
                "pcx_claim",
                "evidence",
                "away",
            ],
        ),
        (0, "/nodes/1/away", &["module", "goal"]),
        (0, "/links/0/claim_point", &["id", "confidence"]),
        (1, "/links/0", &["id", "kind", "from", "to"]),
        (
            1,
            "/nodes/1/evidence",
            &["path", "sha256", "kind", "dimension", "class", "property"],
        ),
        (1, "/nodes/2/cites/0", &["path", "sha256"]),
    ] {
        let mut bad = docs[index].clone();
        let target = bad.pointer_mut(ptr).ok_or("fixture")?;
        *target = positional(target, fields);
        let mut descriptor = set.clone();
        let member = &mut descriptor["cases"][index];
        let key = member["key"].as_str().ok_or("key")?;
        let bytes = serde_json::to_vec(&bad)?;
        f.write(key, &bytes)?;
        member["byte_len"] = json!(bytes.len());
        member["sha256"] = json!(sha256_hex(&bytes));
        f.write("set.json", descriptor.to_string())?;
        f.refused("invalid_document");
        f.select(&docs)?;
    }
    Ok(())
}

#[test]
fn optional_fields_must_be_absent_not_null() -> Result {
    let f = Fixture::new()?;
    let docs = [case("Root", &["Child"]), supported("Child")];
    for field in [
        "module",
        "pcx_claim",
        "evidence",
        "away",
        "claim_point",
        "cites",
    ] {
        let mut bad = docs.clone();
        bad[0]["nodes"][0][field] = Value::Null;
        f.select(&bad)?;
        f.refused("invalid_document");
    }
    let mut bad = docs.clone();
    bad[1]["nodes"][1]["claim_kind"] = Value::Null;
    f.select(&bad)?;
    f.refused("invalid_document");
    let mut bad = docs.clone();
    bad[1]["links"][0]["claim_point"] = Value::Null;
    f.select(&bad)?;
    f.refused("invalid_document");
    let mut design = supported("Root");
    design["nodes"][0]["claim_kind"] = json!("design_goal");
    let evidence = &mut design["nodes"][1]["evidence"];
    evidence["kind"] = json!("design");
    evidence["dimension"] = json!("evidence_linked");
    evidence["class"] = json!("design_record");
    evidence["property"] = Value::Null;
    f.select(&[design])?;
    f.refused("invalid_document");
    let mut bad = docs;
    bad[0]["nodes"][1]["kind"] = json!("module");
    bad[0]["nodes"][1]["away"]["goal"] = Value::Null;
    f.select(&bad)?;
    f.refused("invalid_document");
    Ok(())
}

#[test]
fn refuse_missing_changed_or_ambiguous_originals() -> Result {
    let f = Fixture::new()?;
    let set = f.select(&[case("Root", &["Child"]), supported("Child")])?;
    fs::remove_file(f.dir.path().join("Child/case.json"))?;
    f.refused("missing_artifact");
    f.write("Child/case.json", "{}")?;
    f.refused("stale_outputs");
    for (field, value) in [
        ("key", json!("Root/case.json")),
        ("key", json!("root/CASE.json")),
        ("id", json!("Root")),
        ("id", json!("9Bad")),
        ("id", json!("X".repeat(65))),
        ("byte_len", json!(1.5)),
        ("sha256", json!("A".repeat(64))),
        ("extra", json!(false)),
    ] {
        let mut bad = set.clone();
        bad["cases"][1][field] = value;
        f.write("set.json", bad.to_string())?;
        f.refused("invalid_document");
    }
    f.write(
        "set.json",
        set.to_string().replacen('{', "{\"root\":\"Root\",", 1),
    )?;
    f.refused("invalid_document");
    let bad = br#"{"format":"critx.assurance-case/2","case":{},"case":{}}"#;
    f.write("Root/case.json", bad)?;
    f.write("set.json", json!({"format":"critx.assurance-set/1","root":"Root","cases":[binding("Root","Root/case.json",bad)]}).to_string())?;
    f.refused("invalid_document");
    Ok(())
}

#[test]
fn refuse_wrong_goal_undeclared_module_cycle_and_orphan() -> Result {
    let f = Fixture::new()?;
    for (pointer, value) in [
        ("/nodes/1/away/goal", json!("Sn")),
        ("/nodes/1/away/goal", json!("Missing")),
        ("/nodes/1/away/module", json!("Missing")),
        ("/case/modules", json!([])),
        ("/case/id", json!("Other")),
        ("/authority_boundary/domain_acceptance", json!(true)),
        ("/format", json!("critx.assurance-case/1")),
    ] {
        let mut root = case("Root", &["Child"]);
        *root.pointer_mut(pointer).ok_or("field")? = value;
        f.select(&[root, supported("Child")])?;
        f.refused("invalid_document");
    }
    let mut root = case("Root", &["Child"]);
    root["case"]["modules"]
        .as_array_mut()
        .ok_or("modules")?
        .push(json!({"id":"Other","title":"Other"}));
    root["nodes"][1]["module"] = json!("Other");
    f.select(&[root, supported("Child")])?;
    f.refused("invalid_document");
    f.select(&[case("Root", &["Child"]), case("Child", &["Root"])])?;
    f.refused("invalid_document");
    f.select(&[case("Root", &[]), supported("Child")])?;
    f.refused("invalid_document");
    Ok(())
}

#[test]
fn stay_under_descriptor_directory_and_refuse_aliases() -> Result {
    let f = Fixture::new()?;
    let doc = supported("Root");
    let bytes = doc.to_string();
    for key in [
        "../escape",
        "a/../Root",
        "./Root",
        "a//b",
        "a/./b",
        "/Root",
        "C:/Root",
        "a\\b",
        "CON.json",
        "NUL",
        "com1/Root",
        "x.",
        "x ",
    ] {
        let set = json!({"format":"critx.assurance-set/1","root":"Root","cases":[binding("Root",key,bytes.as_bytes())]});
        f.write("set.json", set.to_string())?;
        f.refused("invalid_document");
    }
    let mut escaped = doc;
    escaped["nodes"][1]["evidence"]["path"] = json!("../run.txt");
    f.write("run.txt", RUN)?;
    let body = escaped.to_string();
    f.write("nested/case.json", &body)?;
    let set = json!({"format":"critx.assurance-set/1","root":"Root","cases":[binding("Root","case.json",body.as_bytes())]});
    f.write("nested/set.json", set.to_string())?;
    assert_eq!(
        f.run(Check::AssuranceSetPlan, "nested/set.json").exit_code,
        2
    );
    #[cfg(unix)]
    {
        f.write("set.json", set.to_string())?;
        std::os::unix::fs::symlink("nested/case.json", f.dir.path().join("case.json"))?;
        f.refused("symlink_rejected");
    }
    Ok(())
}

fn refresh_request(set: &Value, revisions: &[Value]) -> Value {
    json!({"format":"critx.assurance-set-refresh/1","set":"set.json",
        "sha256":sha256_hex(set.to_string().as_bytes()),"revisions":revisions})
}

fn successor(mut doc: Value, old: &Value) -> Value {
    doc["case"]["revision"] = json!({"number":2,"predecessor_sha256":sha256_digest(old.to_string().as_bytes()).to_string()});
    doc
}

#[test]
fn removing_a_relationship_challenge_reassesses_its_owner_and_consumers() -> Result {
    let f = Fixture::new()?;
    let mut child = supported("Child");
    child["nodes"].as_array_mut().ok_or("nodes")?.push(json!({
        "id":"C","kind":"context","statement":"Site conditions.","status":"supported",
        "undeveloped":false,"uninstantiated":false
    }));
    child["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"in_context_of","from":"G1","to":"C"}));
    for target in ["L", "LC"] {
        let mut old = child.clone();
        old["nodes"]
            .as_array_mut()
            .ok_or("nodes")?
            .push(goal("Counter", "unknown"));
        old["links"]
            .as_array_mut()
            .ok_or("links")?
            .push(challenge("Attack", "Counter", target));
        let set = f.select(&[case("Root", &["Child"]), old.clone()])?;
        assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
        let out = f.revise(&set, &successor(child.clone(), &old))?;
        assert_eq!(out.record["complete"], true);
        assert_eq!(
            out.record["reassess"],
            json!([
                origin("Child", "G1"),
                origin("Root", "A-Child"),
                origin("Root", "G1")
            ])
        );
    }
    Ok(())
}

#[test]
fn a_successor_cannot_use_the_superseded_descriptor_as_evidence() -> Result {
    let f = Fixture::new()?;
    let old = case("Root", &[]);
    let set = f.select(std::slice::from_ref(&old))?;
    let sha = sha256_digest(set.to_string().as_bytes()).to_string();
    f.write("copy.json", set.to_string())?;
    let mut solution = successor(supported("Root"), &old);
    solution["nodes"][1]["evidence"]["path"] = json!("../set.json");
    solution["nodes"][1]["evidence"]["sha256"] = json!(sha);
    let mut context = successor(supported("Root"), &old);
    context["nodes"].as_array_mut().ok_or("nodes")?.push(json!({
        "id":"C","kind":"context","statement":"Prior selection.","status":"supported",
        "undeveloped":false,"uninstantiated":false,"cites":[{"path":"../copy.json","sha256":sha}]
    }));
    context["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"in_context_of","from":"G1","to":"C"}));
    for (next, key) in [(solution, "Root:set.json"), (context, "Root:copy.json")] {
        let out = f.revise(&set, &next)?;
        assert_eq!(out.record["error"]["code"], "stale_outputs");
        assert!(out.text().contains(key));
        assert!(out.record.get("set_json").is_none());
    }
    Ok(())
}

#[test]
fn refresh_refuses_stale_lineage_and_requires_dependent_citations_to_advance_together() -> Result {
    let f = Fixture::new()?;
    let old = case("Child", &[]);
    let mut root = case("Root", &["Child"]);
    root["nodes"].as_array_mut().ok_or("nodes")?.push(json!({"id":"C","kind":"context",
        "statement":"Selected component revision.","status":"supported","undeveloped":false,"uninstantiated":false,
        "cites":[{"path":"../Child/case.json","sha256":sha256_digest(old.to_string().as_bytes()).to_string()}]}));
    root["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"LC","kind":"in_context_of","from":"G1","to":"C"}));
    let set = f.select(&[root.clone(), old.clone()])?;
    let next = successor(supported("Child"), &old);
    let revised = next.to_string();
    let child = binding("Child", "Child/next.json", revised.as_bytes());
    let refresh = |request: &Value| -> Result<Outcome> {
        f.write("refresh.json", request.to_string())?;
        Ok(f.run(Check::AssuranceSetRefresh, "refresh.json"))
    };
    for revision in [
        json!({"number":3,"predecessor_sha256":next["case"]["revision"]["predecessor_sha256"]}),
        json!({"number":2,"predecessor_sha256":sha256_digest(b"wrong").to_string()}),
    ] {
        let mut bad = next.clone();
        bad["case"]["revision"] = revision;
        f.write("Child/next.json", bad.to_string())?;
        let entry = binding("Child", "Child/next.json", bad.to_string().as_bytes());
        let out = refresh(&refresh_request(&set, &[entry]))?;
        assert!(out.text().contains("Child:case.revision"));
    }
    f.write("Child/next.json", &revised)?;
    let request = refresh_request(&set, std::slice::from_ref(&child));
    let mut wrong = request.clone();
    wrong["sha256"] = json!(sha256_hex(b"earlier set"));
    let stale_set = refresh(&wrong)?;
    assert_eq!(stale_set.record["error"]["code"], "stale_outputs");
    assert!(stale_set.text().contains("set.json"));
    let out = refresh(&request)?;
    assert_eq!(out.exit_code, 2);
    assert!(out.text().contains("Root:Child/case.json"));
    let mut updated = successor(root.clone(), &root);
    updated["nodes"][2]["cites"][0] =
        json!({"path":"../Child/next.json","sha256":sha256_digest(revised.as_bytes()).to_string()});
    f.write("Root/next.json", updated.to_string())?;
    let parent = binding("Root", "Root/next.json", updated.to_string().as_bytes());
    let both = refresh_request(&set, &[child, parent]);
    assert_eq!(refresh(&both)?.record["complete"], true);
    f.write("Child/run.txt", "a different run")?;
    let stale = refresh(&both)?;
    assert_eq!(stale.record["error"]["code"], "stale_outputs");
    assert!(stale.record.get("set_json").is_none());
    Ok(())
}

#[cfg(all(feature = "mcp", feature = "cli"))]
#[tokio::test]
async fn fold_dependent_evidence_refresh_and_recheck_via_cli_and_mcp() -> Result {
    let f = Fixture::new()?;
    let set = f.select(&[
        case("Root", &["Child", "Sibling"]),
        case("Child", &[]),
        supported("Sibling"),
    ])?;
    let config = tempfile::tempdir()?;
    let (client, mut child) = mcp_client::connect(
        &["--root".as_ref(), f.dir.path().as_os_str()],
        config.path(),
    )
    .await?;
    let call = async |command: &'static str, tool: &'static str, key: &str| -> Result<Value> {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .current_dir(f.dir.path())
            .args([command, key])
            .output()?;
        let (record, error) = mcp_client::called(&client, tool, json!({"input":key})).await?;
        assert_eq!(output.status.success(), !error);
        assert_eq!(record, String::from_utf8(output.stdout)?.trim_end());
        Ok(serde_json::from_str(&record)?)
    };
    let plan = call(
        "assurance-set-plan",
        "critx_workflow_assurance_set_plan",
        "set.json",
    )
    .await?;
    assert_eq!(plan["steps"][0]["origin"], origin("Child", "G1"));
    assert_eq!(plan["steps"][0]["ready"], true);
    assert_eq!(plan["steps"][0]["required_evidence"], "observed");
    let fold = json!({"format":"critx.assurance-case-fold/1","case":"Child/case.json","evidence":[{
        "goal":"G1","path":"Child/run.txt","kind":"observed","dimension":"observed_execution",
        "statement":"Restart measured at 18 ms.","property":"Restart time does not exceed 20 ms."}]});
    f.write("fold.json", fold.to_string())?;
    let folded = call(
        "assurance-case-fold",
        "critx_workflow_assurance_case_fold",
        "fold.json",
    )
    .await?;
    let body = folded["case_json"].as_str().ok_or("fold failed")?;
    f.write("Child/rev2.json", body)?;
    let request = refresh_request(
        &set,
        &[binding("Child", "Child/rev2.json", body.as_bytes())],
    );
    f.write("refresh.json", request.to_string())?;
    let refresh = call(
        "assurance-set-refresh",
        "critx_workflow_assurance_set_refresh",
        "refresh.json",
    )
    .await?;
    let affected = refresh["reassess"].as_array().ok_or("impact")?;
    assert!(affected.contains(&origin("Root", "G1")));
    assert!(!affected.contains(&origin("Sibling", "G1")));
    f.write(
        "next.json",
        refresh["set_json"].as_str().ok_or("descriptor")?,
    )?;
    let checked = call(
        "assurance-set-check",
        "critx_workflow_assurance_set_check",
        "next.json",
    )
    .await?;
    assert_eq!(checked["complete"], true);
    assert_eq!(checked["set_sha256"], refresh["set_sha256"]);
    assert_eq!(checked["external_authority"], false);
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
    f.write("Child/run.txt", "changed")?;
    let refused = call(
        "assurance-set-check",
        "critx_workflow_assurance_set_check",
        "next.json",
    )
    .await?;
    assert_eq!(refused["error"]["code"], "stale_outputs");
    assert_eq!(refused["error"]["where"], "next.json");
    assert!(refused["error"]["next"]["action"].is_string());
    let plan = call(
        "assurance-set-plan",
        "critx_workflow_assurance_set_plan",
        "next.json",
    )
    .await?;
    assert_eq!(plan["steps"][0]["action"], "restore_or_replace_evidence");
    assert_eq!(
        plan["steps"]
            .as_array()
            .and_then(|v| v.last())
            .ok_or("parent")?["origin"],
        origin("Root", "G1")
    );
    client.cancel().await?;
    assert!(child.wait().await?.success());
    Ok(())
}

#[test]
fn case_counts_and_original_byte_limits_are_inclusive() -> Result {
    const MIB: usize = 1 << 20;
    let f = Fixture::new()?;
    let ids: Vec<_> = (1..=32).map(|i| format!("C{i}")).collect();
    let build = |count| {
        let names = ids
            .iter()
            .take(count)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut docs = vec![case("Root", &names)];
        docs.extend(names.into_iter().map(supported));
        docs
    };
    let docs = build(31);
    let mut set = f.select(&docs)?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], true);
    for (member, doc) in set["cases"]
        .as_array_mut()
        .ok_or("cases")?
        .iter_mut()
        .zip(&docs)
    {
        let mut bytes = doc.to_string().into_bytes();
        bytes.resize(MIB / 2, b' ');
        let key = member["key"].as_str().ok_or("key")?;
        f.write(key, &bytes)?;
        *member = binding(member["id"].as_str().ok_or("id")?, key, &bytes);
    }
    let mut bytes = set.to_string().into_bytes();
    bytes.resize(MIB, b' ');
    f.write("set.json", &bytes)?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], true);
    bytes.push(b' ');
    f.write("set.json", bytes)?;
    f.refused("invalid_document");
    set["cases"][0]["byte_len"] = json!(MIB / 2 + 1);
    f.write("set.json", set.to_string())?;
    f.refused("invalid_document");
    f.select(&build(32))?;
    f.refused("invalid_document");
    let mut bytes = case("Root", &[]).to_string().into_bytes();
    bytes.resize(MIB, b' ');
    for size in [MIB, MIB + 1] {
        bytes.resize(size, b' ');
        f.write("case.json", &bytes)?;
        f.write("set.json",json!({"format":"critx.assurance-set/1","root":"Root","cases":[binding("Root","case.json",&bytes)]}).to_string())?;
        if size == MIB {
            assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
        } else {
            f.refused("invalid_document");
        }
    }
    Ok(())
}

#[test]
fn maximum_revision_never_wraps_during_planning_or_fold() -> Result {
    let f = Fixture::new()?;
    let mut doc = case("Root", &[]);
    doc["case"]["revision"] =
        json!({"number":u32::MAX,"predecessor_sha256":sha256_digest(b"previous").to_string()});
    f.select(&[doc])?;
    f.write("fold.json", json!({"format":"critx.assurance-case-fold/1","case":"Root/case.json","evidence":[{
        "goal":"G1","path":"Root/run.txt","kind":"observed","dimension":"observed_execution","statement":"Measured restart."}]}).to_string())?;
    for (op, key) in [
        (Check::AssuranceCasePlan, "Root/case.json"),
        (Check::AssuranceCaseFold, "fold.json"),
    ] {
        let out = f.run(op, key);
        assert_eq!(out.exit_code, 2);
        assert!(out.text().contains("revision number exhausted"));
    }
    Ok(())
}

#[test]
fn deep_argument_reaches_the_leaf_without_recursive_set_traversal() -> Result {
    let f = Fixture::new()?;
    let mut doc = case("Root", &[]);
    doc["nodes"] = json!(
        (1..=1024)
            .map(|i| goal(
                &format!("G{i}"),
                if i == 1024 { "not_run" } else { "supported" }
            ))
            .collect::<Vec<_>>()
    );
    doc["links"] = json!((1..1024).map(|i| json!({"id":format!("L{i}"),"kind":"supported_by","from":format!("G{i}"),"to":format!("G{}",i+1)})).collect::<Vec<_>>());
    f.select(&[doc])?;
    let plan = f.read(Check::AssuranceSetPlan);
    assert_eq!(plan["steps"][0]["origin"], origin("Root", "G1024"));
    assert_eq!(plan["steps"][1023]["origin"], origin("Root", "G1"));
    Ok(())
}

fn wide(mut doc: Value) -> Result<Value> {
    let mut i = 0;
    while doc["nodes"].as_array().ok_or("nodes")?.len() < 1024 {
        let mut node = goal(&format!("N{i}"), "planned");
        if i == 0 {
            node = goal("N0", "supported");
        }
        doc["nodes"].as_array_mut().ok_or("nodes")?.push(node);
        doc["links"].as_array_mut().ok_or("links")?.push(
            json!({"id":format!("W{i}"),"kind":"supported_by","from":"G1","to":format!("N{i}")}),
        );
        i += 1;
    }
    doc["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"extra","kind":"supported_by","from":"N0","to":"N1"}));
    Ok(doc)
}

#[test]
fn local_and_aggregate_graph_limits() -> Result {
    let f = Fixture::new()?;
    let root = wide(case("Root", &["A", "B", "C"]))?;
    let mut docs = vec![
        root.clone(),
        wide(supported("A"))?,
        wide(supported("B"))?,
        wide(supported("C"))?,
    ];
    f.select(&docs)?;
    assert_eq!(f.read(Check::AssuranceSetCheck)["complete"], false);
    docs.push(supported("D"));
    f.select(&docs)?;
    let refused = f.run(Check::AssuranceSetCheck, "set.json");
    assert!(refused.text().contains("4096"));
    let mut bad = root;
    bad["links"]
        .as_array_mut()
        .ok_or("links")?
        .push(json!({"id":"more","kind":"supported_by","from":"N0","to":"N2"}));
    f.select(&[bad.clone()])?;
    assert!(
        f.run(Check::AssuranceSetCheck, "set.json")
            .text()
            .contains("1024")
    );
    bad["links"].as_array_mut().ok_or("links")?.pop();
    bad["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .push(goal("extraNode", "unknown"));
    f.select(&[bad])?;
    assert!(
        f.run(Check::AssuranceSetCheck, "set.json")
            .text()
            .contains("1024")
    );
    Ok(())
}
