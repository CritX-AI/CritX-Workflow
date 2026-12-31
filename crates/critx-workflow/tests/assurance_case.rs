//! GSN assurance cases through the one operation surface: inspect, plan, fold
//! and projection on the shipped example, and the refusals of a cycle, an
//! unsolved leaf Goal and a Solution whose bytes changed.
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use critx_workflow::{
    RepositoryRoot,
    operations::{Check, Outcome, check, classify},
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const EXAMPLE: &str = "crates/critx-workflow/tests/fixtures/assurance-case";
const EXAMPLE_CASE: &str = "crates/critx-workflow/tests/fixtures/assurance-case/case.json";
const EXAMPLE_FOLD: &str = "crates/critx-workflow/tests/fixtures/assurance-case/fold.json";

fn checkout() -> Result<PathBuf, std::io::Error> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
}

/// The example copied beneath `assurance/` of a fresh root, so Solutions may
/// also cite files above the case directory.
fn copy_example() -> Result<(tempfile::TempDir, RepositoryRoot), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let source = checkout()?.join(EXAMPLE);
    let target = directory.path().join("assurance");
    fs::create_dir_all(target.join("evidence"))?;
    for name in ["case.json"] {
        fs::copy(source.join(name), target.join(name))?;
    }
    let mut fold: Value = serde_json::from_slice(&fs::read(source.join("fold.json"))?)?;
    fold.as_object_mut()
        .ok_or("fold object")?
        .remove("outcomes");
    fold["evidence"].as_array_mut().ok_or("fold evidence")?.push(json!({"goal":"G-restart","path":"evidence/restart-drill.txt","kind":"observed","dimension":"observed_execution","statement":"Recorded restart drill."}));
    fs::write(target.join("fold.json"), serde_json::to_vec(&fold)?)?;
    for entry in fs::read_dir(source.join("evidence"))? {
        let entry = entry?;
        fs::copy(
            entry.path(),
            target.join("evidence").join(entry.file_name()),
        )?;
    }
    let root = RepositoryRoot::open_absolute(directory.path())?;
    Ok((directory, root))
}

fn edit_case(directory: &Path, change: impl FnOnce(&mut Value)) -> TestResult {
    let path = directory.join("assurance/case.json");
    let mut case: Value = serde_json::from_slice(&fs::read(&path)?)?;
    change(&mut case);
    fs::write(&path, serde_json::to_vec_pretty(&case)?)?;
    Ok(())
}

fn refused_with(outcome: &Outcome, needle: &str) {
    assert_eq!(outcome.exit_code, 2, "{}", outcome.text());
    assert_eq!(outcome.record["ok"], false);
    let message = outcome.record["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(message.contains(needle), "expected {needle:?} in {message}");
    assert_eq!(outcome.record["error"]["next"]["action"], "fix_input");
}

#[test]
fn the_example_case_checks_with_its_gap_counted() -> TestResult {
    let root = RepositoryRoot::open_absolute(&checkout()?)?;
    let entry = Path::new(EXAMPLE_CASE);
    let outcome = check(&root, Check::AssuranceCaseInspect, entry);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let record = &outcome.record;
    assert_eq!(
        (&record["ok"], &record["command"]),
        (&json!(true), &json!("assurance-case-inspect"))
    );
    assert_eq!(record["format"], "critx.assurance-case-inspect/1");
    assert_eq!(record["status"], "inspected");
    assert_eq!(record["complete"], false);
    assert_eq!(record["counts"]["goals"], 4);
    assert_eq!(record["counts"]["goals_undeveloped"], 1);
    assert_eq!(record["counts"]["solutions_bound"], 2);
    for kind in [
        "goal",
        "strategy",
        "solution",
        "context",
        "assumption",
        "justification",
        "away_goal",
        "module",
    ] {
        assert!(
            record["counts"]["kinds"][kind].as_u64() >= Some(1),
            "{kind}"
        );
    }
    assert_eq!(record["undeveloped_goals"][0]["id"], "G-restart");
    assert_eq!(
        record["evidence"][0]["key"],
        format!("{EXAMPLE}/evidence/schema-check.txt")
    );
    assert_eq!(
        (&record["domain_acceptance"], &record["external_authority"]),
        (&json!(false), &json!(false))
    );
    let classified = classify(&root, entry)?.ok_or("unclassified")?;
    assert_eq!(
        (classified.kind, classified.check),
        ("assurance_case", Some(Check::AssuranceCaseInspect))
    );
    let fold = classify(&root, Path::new(EXAMPLE_FOLD))?.ok_or("unclassified")?;
    assert_eq!(fold.check, Some(Check::AssuranceCaseFold));
    Ok(())
}

#[test]
fn solutions_resolve_relative_to_the_case_directory() -> TestResult {
    let (directory, root) = copy_example()?;
    // Move one evidence file above the case directory and cite it with `..`.
    fs::create_dir_all(directory.path().join("tests"))?;
    fs::rename(
        directory.path().join("assurance/evidence/index-run.txt"),
        directory.path().join("tests/index-run.txt"),
    )?;
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "Sn-run" {
                node["evidence"]["path"] = json!("../tests/index-run.txt");
            }
        }
    })?;
    let outcome = check(
        &root,
        Check::AssuranceCaseInspect,
        Path::new("assurance/case.json"),
    );
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert!(
        outcome.record["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|binding| binding["key"] == "tests/index-run.txt")
    );
    // A path that leaves the root is refused.
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "Sn-run" {
                node["evidence"]["path"] = json!("../../outside.txt");
            }
        }
    })?;
    refused_with(
        &check(
            &root,
            Check::AssuranceCaseInspect,
            Path::new("assurance/case.json"),
        ),
        "leaves the root",
    );
    Ok(())
}

#[test]
fn a_cycle_an_unsolved_leaf_and_a_digest_mismatch_are_refused() -> TestResult {
    let entry = Path::new("assurance/case.json");
    // A cycle: a Goal beneath the Strategy supports the Strategy again.
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        if let Some(links) = case["links"].as_array_mut() {
            links.push(json!({"id": "L-cycle", "kind": "supported_by", "from": "G-structure", "to": "S-aspects"}));
        }
    })?;
    refused_with(&check(&root, Check::AssuranceCaseInspect, entry), "cycle");

    // An unsolved leaf: a Goal loses its only Solution without being marked undeveloped.
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        if let Some(links) = case["links"].as_array_mut() {
            links.retain(|link| link["id"] != "L-8");
        }
    })?;
    refused_with(
        &check(&root, Check::AssuranceCaseInspect, entry),
        "must be solved or marked undeveloped",
    );

    // A Solution whose file changed after it was bound.
    let (directory, root) = copy_example()?;
    fs::write(
        directory.path().join("assurance/evidence/index-run.txt"),
        b"a different run\n",
    )?;
    refused_with(
        &check(&root, Check::AssuranceCaseInspect, entry),
        "does not have the stated SHA-256",
    );

    // A Strategy may not cite evidence directly, and a case grants no authority.
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        if let Some(links) = case["links"].as_array_mut() {
            links.push(json!({"id": "L-direct", "kind": "supported_by", "from": "S-aspects", "to": "Sn-run"}));
        }
    })?;
    refused_with(
        &check(&root, Check::AssuranceCaseInspect, entry),
        "supported-by runs from",
    );
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        case["authority_boundary"]["domain_acceptance"] = json!(true)
    })?;
    refused_with(
        &check(&root, Check::AssuranceCaseInspect, entry),
        "never establishes",
    );
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        case["nodes"][0]["unexpected"] = json!(1)
    })?;
    refused_with(
        &check(&root, Check::AssuranceCaseInspect, entry),
        "closed format",
    );
    Ok(())
}

#[test]
fn plan_lists_undeveloped_goals_without_authoring_a_second_contract() -> TestResult {
    let (dir, root) = copy_example()?;
    let result = check(
        &root,
        Check::AssuranceCasePlan,
        Path::new("assurance/case.json"),
    );
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.record["goals"][0]["goal"], "G-restart");
    drop(dir);
    Ok(())
}

#[test]
fn fold_turns_recorded_evidence_into_a_new_revision_that_checks() -> TestResult {
    let (directory, root) = copy_example()?;
    let outcome = check(
        &root,
        Check::AssuranceCaseFold,
        Path::new("assurance/fold.json"),
    );
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let record = &outcome.record;
    assert_eq!(record["closed_goals"], json!(["G-restart"]));
    assert_eq!(record["goals_undeveloped"], 0);
    assert_eq!(record["revision"], 2);
    let folded = record["folded"].as_array().ok_or("folded")?;
    assert_eq!(folded.len(), 2, "{record}");
    assert!(
        folded
            .iter()
            .any(|row| row["goal"] == "G-restart" && row["path"] == "evidence/restart-drill.txt")
    );
    let text = record["case_json"].as_str().ok_or("case_json")?;
    assert_eq!(
        record["case_sha256"],
        critx_wire::sha256_digest(text.as_bytes()).to_string()
    );
    fs::write(directory.path().join("assurance/case.json"), text)?;
    let revised = check(
        &root,
        Check::AssuranceCaseInspect,
        Path::new("assurance/case.json"),
    );
    assert_eq!(revised.exit_code, 0, "{}", revised.text());
    assert_eq!(revised.record["complete"], true);
    assert_eq!(revised.record["revision"], 2);
    assert_eq!(revised.record["case_sha256"], record["case_sha256"]);
    // Folding the same request again adds nothing and keeps the revision.
    let again = check(
        &root,
        Check::AssuranceCaseFold,
        Path::new("assurance/fold.json"),
    );
    assert_eq!(again.exit_code, 0, "{}", again.text());
    assert_eq!(
        (&again.record["revision"], &again.record["folded"]),
        (&json!(2), &json!([]))
    );
    assert_eq!(again.record["case_json"].as_str(), Some(text));

    // Evidence of a kind the Goal's claim cannot take is skipped, never folded.
    let (directory, root) = copy_example()?;
    let request = json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
        {"goal": "G-structure", "path": "evidence/review-note.txt", "kind": "review", "dimension": "independently_reviewed", "statement": "A reading."}
    ]});
    fs::write(
        directory.path().join("assurance/fold.json"),
        serde_json::to_vec(&request)?,
    )?;
    let skipped = check(
        &root,
        Check::AssuranceCaseFold,
        Path::new("assurance/fold.json"),
    );
    assert_eq!(skipped.exit_code, 0, "{}", skipped.text());
    assert_eq!(skipped.record["folded"], json!([]));
    assert_eq!(skipped.record["skipped"].as_array().map(Vec::len), Some(1));
    Ok(())
}

#[test]
fn projection_draws_one_shared_solution_with_two_supported_by_edges() -> TestResult {
    let root = RepositoryRoot::open_absolute(&checkout()?)?;
    let outcome = check(&root, Check::AssuranceCaseProject, Path::new(EXAMPLE_CASE));
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let book = &outcome.record["book"];
    assert_eq!(book["format"], "regen.diagram/1");
    let views = book["views"].as_array().ok_or("views")?;
    assert_eq!(book["root"], views[0]["id"]);
    let view = &views[0];
    assert_eq!(view["layout"]["kind"], "assurance_case");
    let nodes = view["nodes"].as_array().ok_or("nodes")?;
    assert_eq!(
        nodes
            .iter()
            .filter(|node| node["id"] == "Sn-schema")
            .count(),
        1
    );
    let edges = view["edges"].as_array().ok_or("edges")?;
    let into_schema: Vec<_> = edges
        .iter()
        .filter(|edge| edge["to"] == "Sn-schema")
        .collect();
    assert_eq!(into_schema.len(), 2);
    assert!(
        into_schema
            .iter()
            .all(|edge| edge["relation"] == "supported_by")
    );
    let restart = nodes
        .iter()
        .find(|node| node["id"] == "G-restart")
        .ok_or("G-restart")?;
    assert_eq!(restart["data"]["undeveloped"], true);
    let schema = nodes
        .iter()
        .find(|node| node["id"] == "Sn-schema")
        .ok_or("Sn-schema")?;
    assert!(
        schema["data"]["evidence"]["sha256"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64 && !digest.contains(':')),
        "the renderer takes the bare hexadecimal digest"
    );
    assert_eq!(
        schema["data"]["evidence"]["path"],
        format!("{EXAMPLE}/evidence/schema-check.txt")
    );
    assert_eq!(view["size"], "fit");
    assert!(nodes.len() <= 12 && edges.len() <= 16);
    assert!(views.iter().all(|view| {
        view["title"]
            .as_str()
            .is_some_and(|title| title.chars().count() <= 60)
    }));
    let mut kinds: Vec<&str> = nodes
        .iter()
        .filter_map(|node| node["data"]["kind"].as_str())
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(
        kinds,
        [
            "assumption",
            "away_goal",
            "context",
            "goal",
            "justification",
            "module",
            "solution",
            "strategy"
        ]
    );
    assert!(edges.iter().any(|edge| edge["relation"] == "in_context_of"));
    Ok(())
}

fn write_fold(directory: &Path, request: &Value) -> TestResult {
    fs::write(
        directory.join("assurance/fold.json"),
        serde_json::to_vec(request)?,
    )?;
    Ok(())
}

fn fold(root: &RepositoryRoot) -> Outcome {
    check(
        root,
        Check::AssuranceCaseFold,
        Path::new("assurance/fold.json"),
    )
}

fn node<'a>(case: &'a Value, id: &str) -> Option<&'a Value> {
    case["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == id)
}

fn evidence(goal: &str, path: &str, kind: &str, dimension: &str) -> Value {
    json!({"goal": goal, "path": path, "kind": kind, "dimension": dimension, "statement": "Recorded."})
}

#[test]
fn fold_changes_only_undeveloped_and_never_an_authors_status() -> TestResult {
    // An author's in-progress Goal gains a Solution: it is no longer
    // undeveloped, and its status stays the author's.
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "G-restart" {
                node["status"] = json!("in_progress");
            }
            // A Goal with an undeveloped Goal beneath it is not made supported.
            if node["id"] == "G-fit" {
                node["status"] = json!("planned");
            }
        }
    })?;
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence("G-fit", "evidence/review-note.txt", "review", "independently_reviewed"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(outcome.record["supported_goals"], json!([]));
    let case: Value =
        serde_json::from_str(outcome.record["case_json"].as_str().ok_or("case_json")?)?;
    assert_eq!(node(&case, "G-fit").ok_or("G-fit")?["status"], "planned");
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence("G-restart", "evidence/restart-drill.txt", "observed", "observed_execution"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(outcome.record["closed_goals"], json!(["G-restart"]));
    let case: Value =
        serde_json::from_str(outcome.record["case_json"].as_str().ok_or("case_json")?)?;
    let restart = node(&case, "G-restart").ok_or("G-restart")?;
    assert_eq!(
        (&restart["status"], &restart["undeveloped"]),
        (&json!("in_progress"), &json!(false))
    );
    assert_eq!(outcome.record["supported_goals"], json!([]));

    // A challenged Goal without a counterevidence link keeps its status too;
    // a planned Goal whose support is now whole becomes supported.
    let (directory, root) = copy_example()?;
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "G-structure" {
                node["status"] = json!("challenged");
            }
        }
    })?;
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence("G-structure", "evidence/index-run.txt", "observed", "observed_execution"),
            evidence("G-restart", "evidence/restart-drill.txt", "observed", "observed_execution"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(outcome.record["supported_goals"], json!(["G-restart"]));
    let case: Value =
        serde_json::from_str(outcome.record["case_json"].as_str().ok_or("case_json")?)?;
    assert_eq!(
        node(&case, "G-structure").ok_or("G-structure")?["status"],
        "challenged"
    );
    assert_eq!(
        node(&case, "G-restart").ok_or("G-restart")?["status"],
        "supported"
    );
    Ok(())
}

#[test]
fn an_openly_challenged_goal_is_skipped_and_the_case_is_not_complete() -> TestResult {
    let (directory, root) = copy_example()?;
    let digest = critx_wire::sha256_digest(&fs::read(
        directory.path().join("assurance/evidence/review-note.txt"),
    )?)
    .to_string();
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "G-structure" {
                node["status"] = json!("challenged");
            }
        }
        if let Some(nodes) = case["nodes"].as_array_mut() {
            nodes.push(json!({"id": "CSn-against", "kind": "solution", "statement": "Review note against the structure.",
                "status": "supported", "undeveloped": false, "uninstantiated": false,
                "evidence": {"path": "evidence/review-note.txt", "sha256": digest, "kind": "review", "dimension": "independently_reviewed", "class": "human_review"}}));
        }
        if let Some(links) = case["links"].as_array_mut() {
            links.push(json!({"id": "L-against", "kind": "challenges", "from": "CSn-against", "to": "G-structure"}));
        }
    })?;
    let checked = check(
        &root,
        Check::AssuranceCaseInspect,
        Path::new("assurance/case.json"),
    );
    assert_eq!(checked.exit_code, 0, "{}", checked.text());
    assert_eq!(checked.record["open_challenges"], json!(["L-against"]));
    assert_eq!(checked.record["challenges"][0]["status"], "open");
    assert_eq!(checked.record["challenges"][0]["target"], "element");
    assert_eq!(checked.record["counts"]["challenges_open"], 1);
    assert_eq!(checked.record["counts"]["links"]["challenges"], 1);

    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence("G-structure", "evidence/index-run.txt", "observed", "observed_execution"),
            evidence("G-restart", "evidence/restart-drill.txt", "observed", "observed_execution"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let skipped = outcome.record["skipped"].as_array().ok_or("skipped")?;
    assert_eq!(skipped.len(), 1, "{}", outcome.text());
    assert!(
        skipped[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("open challenge"))
    );
    assert_eq!(outcome.record["folded"].as_array().map(Vec::len), Some(1));
    // Every gap is closed, but the open challenge keeps the case incomplete.
    fs::write(
        directory.path().join("assurance/case.json"),
        outcome.record["case_json"].as_str().ok_or("case_json")?,
    )?;
    let revised = check(
        &root,
        Check::AssuranceCaseInspect,
        Path::new("assurance/case.json"),
    );
    assert_eq!(revised.exit_code, 0, "{}", revised.text());
    assert_eq!(revised.record["counts"]["goals_undeveloped"], 0);
    assert_eq!(revised.record["complete"], false);
    Ok(())
}

/// GSN element kinds as the format spells them.
const KINDS: [&str; 8] = [
    "goal",
    "strategy",
    "solution",
    "context",
    "assumption",
    "justification",
    "away_goal",
    "module",
];

/// GSN Community Standard v3, Table 1:2-2 with the Away Goal and Module
/// connections of 1:4.2: exactly the admitted pairs.
fn permitted(relation: &str, from: &str, to: &str) -> bool {
    match relation {
        "supported_by" => match from {
            "goal" => matches!(
                to,
                "goal" | "strategy" | "solution" | "away_goal" | "module"
            ),
            "strategy" => matches!(to, "goal" | "away_goal"),
            _ => false,
        },
        "in_context_of" => {
            matches!(from, "goal" | "strategy")
                && matches!(
                    to,
                    "context" | "assumption" | "justification" | "away_goal" | "module"
                )
        }
        _ => false,
    }
}

/// A node of `kind` with every member its kind requires; Solutions cite `e.txt`.
fn element(id: &str, kind: &str, digest: &str) -> Value {
    let mut node = json!({"id": id, "kind": kind, "statement": format!("Statement of {id}."),
        "status": "planned", "undeveloped": false, "uninstantiated": false});
    match kind {
        "goal" => node["claim_kind"] = json!("design_goal"),
        "solution" => {
            node["evidence"] = json!({"path": "e.txt", "sha256": digest, "kind": "design", "dimension": "evidence_linked"});
        }
        "away_goal" => node["away"] = json!({"module": "elsewhere", "goal": "G9"}),
        "module" => node["away"] = json!({"module": "elsewhere"}),
        _ => {}
    }
    node
}

/// A fresh root holding `assurance/case.json` with these nodes and links (the
/// first node is the root goal) and `assurance/e.txt`; the check's outcome.
fn mini(nodes: Vec<Value>, links: Vec<Value>) -> Result<Outcome, Box<dyn Error>> {
    mini_run(nodes, links, Check::AssuranceCaseInspect)
}

/// As `mini`, with another operation over the same case.
fn mini_run(
    nodes: Vec<Value>,
    links: Vec<Value>,
    operation: Check,
) -> Result<Outcome, Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    fs::create_dir_all(directory.path().join("assurance"))?;
    let case = json!({"format": "critx.assurance-case/1",
        "case": {"id": "mini", "title": "Mini case", "subject": "A test subject", "root_goal": nodes[0]["id"],
            "revision": {"number": 1, "predecessor_sha256": null}, "modules": []},
        "nodes": nodes, "links": links,
        "authority_boundary": {"domain_acceptance": false, "external_authority": false}});
    fs::write(directory.path().join("assurance/e.txt"), b"evidence\n")?;
    fs::write(
        directory.path().join("assurance/case.json"),
        serde_json::to_vec_pretty(&case)?,
    )?;
    let root = RepositoryRoot::open_absolute(directory.path())?;
    Ok(check(&root, operation, Path::new("assurance/case.json")))
}

fn digest() -> String {
    critx_wire::sha256_digest(b"evidence\n").to_string()
}

fn link(id: &str, kind: &str, from: &str, to: &str) -> Value {
    json!({"id": id, "kind": kind, "from": from, "to": to})
}

#[test]
fn the_check_admits_exactly_the_permitted_supported_by_and_in_context_of_pairs() -> TestResult {
    let digest = digest();
    let mut admitted = 0;
    for relation in ["supported_by", "in_context_of"] {
        for from in KINDS {
            for to in KINDS {
                let mut source = element("X", from, &digest);
                let mut target = element("Y", to, &digest);
                // X hangs off the root in a way its kind admits; X and Y are otherwise complete.
                let anchor = if matches!(from, "context" | "assumption" | "justification") {
                    "in_context_of"
                } else {
                    "supported_by"
                };
                if matches!(from, "goal" | "strategy") && relation != "supported_by" {
                    source["undeveloped"] = json!(true);
                }
                if matches!(to, "goal" | "strategy") {
                    target["undeveloped"] = json!(true);
                }
                let outcome = mini(
                    vec![element("R", "goal", &digest), source, target],
                    vec![
                        link("L-r", anchor, "R", "X"),
                        link("L-xy", relation, "X", "Y"),
                    ],
                )?;
                let expected = permitted(relation, from, to);
                assert_eq!(
                    outcome.exit_code == 0,
                    expected,
                    "{relation} {from} -> {to}: {}",
                    outcome.text()
                );
                if !expected {
                    let message = outcome.record["error"]["message"]
                        .as_str()
                        .unwrap_or_default();
                    assert!(
                        message.contains("runs from a"),
                        "{relation} {from} -> {to} refused for another reason: {message}"
                    );
                }
                admitted += usize::from(expected);
            }
        }
    }
    assert_eq!(admitted, 17);
    Ok(())
}

#[test]
fn challenges_come_from_goals_away_goals_and_solutions_only() -> TestResult {
    let digest = digest();
    for kind in KINDS {
        let mut source = element("X", kind, &digest);
        if kind == "strategy" {
            source["undeveloped"] = json!(true);
        }
        let outcome = mini(
            vec![
                element("R", "goal", &digest),
                element("Sn", "solution", &digest),
                source,
            ],
            vec![
                link("L-1", "supported_by", "R", "Sn"),
                link("L-c", "challenges", "X", "R"),
            ],
        )?;
        let allowed = matches!(kind, "goal" | "away_goal" | "solution");
        assert_eq!(
            outcome.exit_code == 0,
            allowed,
            "challenge from {kind}: {}",
            outcome.text()
        );
        if !allowed {
            refused_with(
                &outcome,
                "a challenge runs from a Goal, Away Goal or Solution",
            );
        }
    }
    Ok(())
}

#[test]
fn only_goals_and_strategies_are_undeveloped() -> TestResult {
    let digest = digest();
    for kind in KINDS {
        let mut target = element("Y", kind, &digest);
        target["undeveloped"] = json!(true);
        let anchor = if matches!(kind, "context" | "assumption" | "justification") {
            "in_context_of"
        } else {
            "supported_by"
        };
        let outcome = mini(
            vec![element("R", "goal", &digest), target],
            vec![link("L-1", anchor, "R", "Y")],
        )?;
        let allowed = matches!(kind, "goal" | "strategy");
        assert_eq!(
            outcome.exit_code == 0,
            allowed,
            "undeveloped {kind}: {}",
            outcome.text()
        );
        if !allowed {
            refused_with(&outcome, "only a Goal or a Strategy is undeveloped");
        }
    }
    Ok(())
}

#[test]
fn a_multi_goal_inference_is_challenged_only_through_its_strategy() -> TestResult {
    let digest = digest();
    let goals = |prefix: &str| {
        let mut nodes = vec![element("R", "goal", &digest)];
        for id in ["G1", "G2"] {
            let mut goal = element(id, "goal", &digest);
            goal["undeveloped"] = json!(true);
            nodes.push(goal);
        }
        nodes.push(element("CSn", "solution", &digest));
        if prefix == "S" {
            nodes.push(element("S1", "strategy", &digest));
        }
        nodes
    };
    // GSN 1:6.3.12: one leg of R's inference to G1 and G2 is not challenged alone.
    let outcome = mini(
        goals(""),
        vec![
            link("L-1", "supported_by", "R", "G1"),
            link("L-2", "supported_by", "R", "G2"),
            link("L-c", "challenges", "CSn", "L-1"),
        ],
    )?;
    refused_with(&outcome, "1:6.3.12");
    let through = |target: &str| {
        mini(
            goals("S"),
            vec![
                link("L-0", "supported_by", "R", "S1"),
                link("L-1", "supported_by", "S1", "G1"),
                link("L-2", "supported_by", "S1", "G2"),
                link("L-c", "challenges", "CSn", target),
            ],
        )
    };
    let strategy = through("S1")?;
    assert_eq!(strategy.exit_code, 0, "{}", strategy.text());
    refused_with(&through("L-1")?, "1:6.3.12");
    // A unitary supported-by relationship is challenged directly.
    let single = mini(
        vec![
            element("R", "goal", &digest),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
        ],
        vec![
            link("L-1", "supported_by", "R", "Sn"),
            link("L-c", "challenges", "CSn", "L-1"),
        ],
    )?;
    assert_eq!(single.exit_code, 0, "{}", single.text());
    assert_eq!(single.record["challenges"][0]["target"], "relationship");
    Ok(())
}

/// R supported by Sn; `extra` nodes and links add the dialectic.
fn dialectic(extra: Vec<Value>, links: Vec<Value>) -> Result<Outcome, Box<dyn Error>> {
    let digest = digest();
    let mut nodes = vec![
        element("R", "goal", &digest),
        element("Sn", "solution", &digest),
    ];
    nodes.extend(extra);
    let mut all = vec![link("L-1", "supported_by", "R", "Sn")];
    all.extend(links);
    mini(nodes, all)
}

fn defeated(mut value: Value) -> Value {
    value["defeated"] = json!(true);
    value
}

#[test]
fn open_challenges_and_unsupported_counter_goals_are_accepted_and_reported_open() -> TestResult {
    let digest = digest();
    // (i) An open challenge: evidence against the root goal, its target not defeated.
    let open = dialectic(
        vec![element("CSn", "solution", &digest)],
        vec![link("L-c", "challenges", "CSn", "R")],
    )?;
    // (ii) A counter-goal with no support and no undeveloped mark, its target
    // left as it is or marked defeated: the challenge is open either way.
    let bare = dialectic(
        vec![element("CG", "goal", &digest)],
        vec![link("L-c", "challenges", "CG", "R")],
    )?;
    let claimed = mini(
        vec![
            defeated(element("R", "goal", &digest)),
            element("Sn", "solution", &digest),
            element("CG", "goal", &digest),
        ],
        vec![
            link("L-1", "supported_by", "R", "Sn"),
            link("L-c", "challenges", "CG", "R"),
        ],
    )?;
    for (name, outcome) in [
        ("open", &open),
        ("bare counter-goal", &bare),
        ("unsupported defeat", &claimed),
    ] {
        assert_eq!(outcome.exit_code, 0, "{name}: {}", outcome.text());
        assert_eq!(outcome.record["open_challenges"], json!(["L-c"]), "{name}");
        assert_eq!(outcome.record["counts"]["challenges_open"], 1, "{name}");
        assert_eq!(outcome.record["complete"], false, "{name}");
    }
    Ok(())
}

#[test]
fn defeated_relationships_goals_and_solutions_give_no_support() -> TestResult {
    let digest = digest();
    // A counter-solution defeats the root's supported-by relationship.
    let link_defeated = mini(
        vec![
            element("R", "goal", &digest),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
        ],
        vec![
            defeated(link("L-1", "supported_by", "R", "Sn")),
            link("L-c", "challenges", "CSn", "L-1"),
        ],
    )?;
    assert_eq!(link_defeated.exit_code, 0, "{}", link_defeated.text());
    assert_eq!(link_defeated.record["challenges"][0]["status"], "defeating");
    assert_eq!(link_defeated.record["defeated"]["links"], json!(["L-1"]));
    assert_eq!(link_defeated.record["unsupported_by_defeat"], json!(["R"]));
    assert_eq!(link_defeated.record["complete"], false);
    // A defeated Solution, and a defeated Goal beneath the root.
    let solution = dialectic(
        vec![element("CSn", "solution", &digest)],
        vec![link("L-c", "challenges", "CSn", "Sn")],
    )?;
    assert_eq!(solution.record["challenges"][0]["status"], "open");
    let mut nodes = vec![
        element("R", "goal", &digest),
        defeated(element("Sn", "solution", &digest)),
        element("CSn", "solution", &digest),
    ];
    let solution = mini(
        nodes.clone(),
        vec![
            link("L-1", "supported_by", "R", "Sn"),
            link("L-c", "challenges", "CSn", "Sn"),
        ],
    )?;
    assert_eq!(solution.exit_code, 0, "{}", solution.text());
    assert_eq!(solution.record["unsupported_by_defeat"], json!(["R", "Sn"]));
    assert_eq!(solution.record["counts"]["solutions_not_defeated"], 1);
    assert_eq!(solution.record["complete"], false);
    nodes[1] = element("Sn", "solution", &digest);
    nodes.push(defeated(element("G1", "goal", &digest)));
    let goal = mini(
        nodes,
        vec![
            link("L-0", "supported_by", "R", "G1"),
            link("L-1", "supported_by", "G1", "Sn"),
            link("L-c", "challenges", "CSn", "G1"),
        ],
    )?;
    assert_eq!(goal.exit_code, 0, "{}", goal.text());
    assert_eq!(goal.record["unsupported_by_defeat"], json!(["R", "G1"]));
    assert_eq!(goal.record["complete"], false);
    // A defeated element is supported by nothing it claims.
    let mut supported = defeated(element("G1", "goal", &digest));
    supported["status"] = json!("supported");
    let refused = mini(
        vec![
            element("R", "goal", &digest),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
            supported,
        ],
        vec![
            link("L-0", "supported_by", "R", "G1"),
            link("L-1", "supported_by", "G1", "Sn"),
            link("L-c", "challenges", "CSn", "G1"),
        ],
    )?;
    refused_with(&refused, "is not supported");
    Ok(())
}

#[test]
fn a_defeat_needs_a_challenge_in_force_and_a_defeated_challenge_restores_its_target() -> TestResult
{
    let digest = digest();
    // Defeated without any challenge.
    let unchallenged = mini(
        vec![
            element("R", "goal", &digest),
            element("Sn", "solution", &digest),
        ],
        vec![defeated(link("L-1", "supported_by", "R", "Sn"))],
    )?;
    refused_with(&unchallenged, "challenge in force");
    // Defeated only by a challenge that is itself defeated.
    let spent = mini(
        vec![
            defeated(element("R", "goal", &digest)),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
            element("CCSn", "solution", &digest),
        ],
        vec![
            link("L-1", "supported_by", "R", "Sn"),
            defeated(link("L-c", "challenges", "CSn", "R")),
            link("L-cc", "challenges", "CCSn", "L-c"),
        ],
    )?;
    refused_with(&spent, "challenge in force");
    // The challenge is countered (1:6.3.13): the root stands, nothing is open, the case is complete.
    let countered = dialectic(
        vec![
            element("CSn", "solution", &digest),
            element("CCSn", "solution", &digest),
        ],
        vec![
            defeated(link("L-c", "challenges", "CSn", "R")),
            link("L-cc", "challenges", "CCSn", "L-c"),
        ],
    )?;
    assert_eq!(countered.exit_code, 0, "{}", countered.text());
    let statuses: Vec<&str> = countered.record["challenges"]
        .as_array()
        .ok_or("challenges")?
        .iter()
        .filter_map(|challenge| challenge["status"].as_str())
        .collect();
    assert_eq!(statuses, ["defeated", "defeating"]);
    assert_eq!(countered.record["complete"], true);
    // A node and a link never share an identifier.
    let clash = dialectic(
        vec![element("CSn", "solution", &digest)],
        vec![link("CSn", "challenges", "CSn", "R")],
    )?;
    refused_with(&clash, "also a node identifier");
    Ok(())
}

#[test]
fn projection_draws_challenges_and_defeat() -> TestResult {
    let directory = tempfile::tempdir()?;
    fs::create_dir_all(directory.path().join("assurance"))?;
    let digest = digest();
    let case = json!({"format": "critx.assurance-case/1",
        "case": {"id": "mini", "title": "Mini case", "subject": "A test subject", "root_goal": "R",
            "revision": {"number": 1, "predecessor_sha256": null}, "modules": []},
        "nodes": [element("R", "goal", &digest), element("Sn", "solution", &digest), element("CSn", "solution", &digest),
            element("CG", "goal", &digest), {"id": "AG", "kind": "away_goal", "statement": "Statement of AG.", "status": "planned",
            "undeveloped": false, "uninstantiated": false, "away": {"module": "elsewhere", "goal": "G9"}}],
        "links": [defeated(link("L-1", "supported_by", "R", "Sn")), link("L-c", "challenges", "CSn", "L-1"),
            link("L-g", "challenges", "CG", "R"), link("L-a", "in_context_of", "R", "AG")],
        "authority_boundary": {"domain_acceptance": false, "external_authority": false}});
    fs::write(directory.path().join("assurance/e.txt"), b"evidence\n")?;
    fs::write(
        directory.path().join("assurance/case.json"),
        serde_json::to_vec_pretty(&case)?,
    )?;
    let root = RepositoryRoot::open_absolute(directory.path())?;
    let outcome = check(
        &root,
        Check::AssuranceCaseProject,
        Path::new("assurance/case.json"),
    );
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let view = &outcome.record["book"]["views"][0];
    let edge = |id: &str| {
        view["edges"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|edge| edge["id"] == id)
            .cloned()
    };
    assert_eq!(edge("L-1").ok_or("L-1")?["defeated"], true);
    let challenge = edge("L-c").ok_or("L-c")?;
    assert_eq!(
        (&challenge["relation"], &challenge["to"]),
        (&json!("challenges"), &json!("L-1"))
    );
    assert_eq!(edge("L-g").ok_or("L-g")?["relation"], "challenges");
    assert_eq!(edge("L-a").ok_or("L-a")?["relation"], "in_context_of");
    let away = view["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|node| node["id"] == "AG")
        .ok_or("AG")?;
    assert_eq!(away["data"]["goal"], "G9");
    Ok(())
}

#[test]
fn repository_case_is_complete_and_projects_within_the_view_limit() -> TestResult {
    let root = RepositoryRoot::open_absolute(&checkout()?)?;
    let case = Path::new("assurance-case.json");
    let inspected = check(&root, Check::AssuranceCaseInspect, case);
    assert_eq!(inspected.exit_code, 0, "{}", inspected.text());
    assert_eq!(inspected.record.get("complete"), Some(&json!(true)));
    assert_eq!(
        inspected.record.pointer("/projection/feasible"),
        Some(&json!(true))
    );
    let projection = check(&root, Check::AssuranceCaseProject, case);
    assert_eq!(projection.exit_code, 0, "{}", projection.text());
    let views = projection
        .record
        .pointer("/book/views")
        .and_then(Value::as_array)
        .ok_or("views")?;
    assert!((1..=32).contains(&views.len()));
    Ok(())
}

#[test]
fn inspection_reports_projection_limits_without_rejecting_the_argument() -> TestResult {
    let digest = digest();
    let mut nodes = vec![element("G", "goal", &digest)];
    let mut links = Vec::new();
    for i in 1..=7 {
        let id = format!("Sn{i}");
        nodes.push(element(&id, "solution", &digest));
        links.push(link(&format!("L{i}"), "supported_by", "G", &id));
    }
    let wide = mini(nodes.clone(), links.clone())?;
    assert_eq!(wide.exit_code, 0, "{}", wide.text());
    assert_eq!(
        wide.record.pointer("/projection/feasible"),
        Some(&json!(false))
    );
    refused_with(
        &mini_run(nodes.clone(), links.clone(), Check::AssuranceCaseProject)?,
        "does not fit one diagram view",
    );
    nodes.pop();
    links.pop();
    let fits = mini(nodes, links)?;
    assert_eq!(fits.exit_code, 0, "{}", fits.text());
    assert_eq!(
        fits.record.pointer("/projection/feasible"),
        Some(&json!(true))
    );
    Ok(())
}

#[test]
fn fold_refuses_a_revision_the_projection_cannot_draw() -> TestResult {
    // Five Solutions directly beneath the root Goal overfill its row of the root view.
    let (directory, root) = copy_example()?;
    let files = [
        "evidence/index-run.txt",
        "evidence/restart-drill.txt",
        "evidence/review-note.txt",
        "evidence/schema-check.txt",
        "case.json",
    ];
    let entries: Vec<Value> = files
        .iter()
        .map(|path| evidence("G-fit", path, "review", "independently_reviewed"))
        .collect();
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": entries[..4]}),
    )?;
    assert_eq!(fold(&root).exit_code, 0);
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": entries}),
    )?;
    refused_with(&fold(&root), "does not fit one diagram view");
    Ok(())
}

#[test]
fn fold_refuses_outcome_files() -> TestResult {
    let (d, r) = copy_example()?;
    write_fold(
        d.path(),
        &json!({"format":"critx.assurance-case-fold/1","case":"case.json","outcomes":["unreadable"]}),
    )?;
    assert_eq!(fold(&r).exit_code, 2);
    Ok(())
}

#[test]
fn identifiers_at_the_limit_fold_and_project_within_64_characters() -> TestResult {
    let (directory, root) = copy_example()?;
    let long_goal = format!("G-{}", "r".repeat(62));
    let long_root = format!("G-{}", "f".repeat(62));
    edit_case(directory.path(), |case| {
        case["case"]["root_goal"] = json!(long_root);
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "G-restart" {
                node["id"] = json!(long_goal);
            }
            if node["id"] == "G-fit" {
                node["id"] = json!(long_root);
            }
        }
        for link in case["links"].as_array_mut().into_iter().flatten() {
            for end in ["from", "to"] {
                if link[end] == "G-restart" {
                    link[end] = json!(long_goal);
                }
                if link[end] == "G-fit" {
                    link[end] = json!(long_root);
                }
            }
        }
    })?;
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence(&long_goal, "evidence/restart-drill.txt", "observed", "observed_execution"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let solution = outcome.record["folded"][0]["solution"]
        .as_str()
        .ok_or("solution")?;
    assert!(
        solution.len() <= 64 && solution.starts_with("Sn-G-rrr"),
        "{solution}"
    );
    fs::write(
        directory.path().join("assurance/case.json"),
        outcome.record["case_json"].as_str().ok_or("case_json")?,
    )?;
    let projected = check(
        &root,
        Check::AssuranceCaseProject,
        Path::new("assurance/case.json"),
    );
    assert_eq!(projected.exit_code, 0, "{}", projected.text());
    let book = &projected.record["book"];
    let root_view = book["root"].as_str().ok_or("root")?;
    assert!(
        root_view.len() <= 64 && root_view.starts_with("argument-G-fff"),
        "{root_view}"
    );
    assert_eq!(book["views"][0]["id"], book["root"]);
    Ok(())
}

/// The status the check derives for challenge `id`.
fn status_of(outcome: &Outcome, id: &str) -> String {
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    outcome.record["challenges"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|challenge| challenge["id"] == id)
        .and_then(|challenge| challenge["status"].as_str())
        .unwrap_or("absent")
        .to_owned()
}

/// R supported through G1 by Sn; CG challenges G1 (link L-cg). `defeat_g1`
/// marks G1 defeated; `nodes` and `links` add the counter-argument.
fn counter(
    defeat_g1: bool,
    cg: Value,
    nodes: Vec<Value>,
    links: Vec<Value>,
) -> Result<Outcome, Box<dyn Error>> {
    let digest = digest();
    let g1 = element("G1", "goal", &digest);
    let mut all = vec![
        element("R", "goal", &digest),
        if defeat_g1 { defeated(g1) } else { g1 },
        element("Sn", "solution", &digest),
        cg,
    ];
    all.extend(nodes);
    let mut edges = vec![
        link("L-r", "supported_by", "R", "G1"),
        link("L-1", "supported_by", "G1", "Sn"),
        link("L-cg", "challenges", "CG", "G1"),
    ];
    edges.extend(links);
    mini(all, edges)
}

#[test]
fn a_counter_goal_defeats_or_is_defeated_only_when_supported_or_undeveloped() -> TestResult {
    let digest = digest();
    let cg = || element("CG", "goal", &digest);
    let undeveloped = || {
        let mut goal = element("CG", "goal", &digest);
        goal["undeveloped"] = json!(true);
        goal
    };
    // Argued by a matched Solution: the counter-goal defeats G1.
    let argued = counter(
        true,
        cg(),
        vec![element("Sn9", "solution", &digest)],
        vec![link("L-9", "supported_by", "CG", "Sn9")],
    )?;
    assert_eq!(argued.exit_code, 0, "{}", argued.text());
    assert_eq!(status_of(&argued, "L-cg"), "defeating");
    assert_eq!(argued.record["complete"], false);
    // Marked undeveloped: it may defeat, and be defeated, which restores G1.
    let asserted = counter(true, undeveloped(), vec![], vec![])?;
    assert_eq!(status_of(&asserted, "L-cg"), "defeating");
    let answered = counter(
        false,
        defeated(undeveloped()),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    assert_eq!(answered.exit_code, 0, "{}", answered.text());
    assert_eq!(
        (status_of(&answered, "L-cg"), status_of(&answered, "L-c2")),
        ("defeated".to_owned(), "defeating".to_owned())
    );
    // The undeveloped counter-goal is still a gap.
    assert_eq!(answered.record["complete"], false);
    // Neither supported nor undeveloped: open, even when marked defeated, and
    // even when G1 is marked defeated.
    let bare_defeated = counter(
        false,
        defeated(cg()),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    let bare_defeating = counter(true, cg(), vec![], vec![])?;
    for outcome in [&bare_defeated, &bare_defeating] {
        assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
        assert_eq!(status_of(outcome, "L-cg"), "open");
        assert!(
            outcome.record["open_challenges"]
                .as_array()
                .is_some_and(|open| open.contains(&json!("L-cg")))
        );
        assert_eq!(outcome.record["complete"], false);
    }
    Ok(())
}

#[test]
fn a_counter_argument_is_judged_by_the_main_arguments_support_rule() -> TestResult {
    let digest = digest();
    let cg = || element("CG", "goal", &digest);
    let mut gap = element("G9", "goal", &digest);
    gap["undeveloped"] = json!(true);
    // Its supporting Goal is undeveloped.
    let undeveloped = counter(
        true,
        cg(),
        vec![gap],
        vec![link("L-9", "supported_by", "CG", "G9")],
    )?;
    // Its supporting Solution is defeated.
    let solution = counter(
        true,
        cg(),
        vec![
            defeated(element("Sn9", "solution", &digest)),
            element("CSn3", "solution", &digest),
        ],
        vec![
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-c3", "challenges", "CSn3", "Sn9"),
        ],
    )?;
    // Its supporting relationship is defeated.
    let relationship = counter(
        true,
        cg(),
        vec![
            element("Sn9", "solution", &digest),
            element("CSn3", "solution", &digest),
        ],
        vec![
            defeated(link("L-9", "supported_by", "CG", "Sn9")),
            link("L-c3", "challenges", "CSn3", "L-9"),
        ],
    )?;
    // Its supporting Solution is openly challenged.
    let doubted = counter(
        true,
        cg(),
        vec![
            element("Sn9", "solution", &digest),
            element("CSn3", "solution", &digest),
        ],
        vec![
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-c3", "challenges", "CSn3", "Sn9"),
        ],
    )?;
    for (name, outcome) in [
        ("undeveloped", &undeveloped),
        ("defeated solution", &solution),
        ("defeated relationship", &relationship),
        ("challenged solution", &doubted),
    ] {
        assert_eq!(outcome.exit_code, 0, "{name}: {}", outcome.text());
        assert_eq!(status_of(outcome, "L-cg"), "open", "{name}");
        assert_eq!(outcome.record["complete"], false, "{name}");
    }
    // A counter-solution under an open challenge does not defeat either.
    let challenged = mini(
        vec![
            element("R", "goal", &digest),
            defeated(element("G1", "goal", &digest)),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
            element("CG2", "goal", &digest),
        ],
        vec![
            link("L-r", "supported_by", "R", "G1"),
            link("L-1", "supported_by", "G1", "Sn"),
            link("L-c", "challenges", "CSn", "G1"),
            link("L-c2", "challenges", "CG2", "CSn"),
        ],
    )?;
    assert_eq!(challenged.exit_code, 0, "{}", challenged.text());
    assert_eq!(
        (
            status_of(&challenged, "L-c"),
            status_of(&challenged, "L-c2")
        ),
        ("open".to_owned(), "open".to_owned())
    );
    Ok(())
}

// Contract revision 17: the named rules of C-gsn-conformance, one test each.

/// The exact Workflow outcome of a case whose challenge L-cg is open.
fn assert_open(outcome: &Outcome) {
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(status_of(outcome, "L-cg"), "open");
    assert!(
        outcome.record["open_challenges"]
            .as_array()
            .is_some_and(|open| open.contains(&json!("L-cg")))
    );
    assert_eq!(outcome.record["complete"], false);
}

#[test]
fn counter_goal_marked_defeated_without_support_keeps_its_challenge_open() -> TestResult {
    let digest = digest();
    let outcome = counter(
        false,
        defeated(element("CG", "goal", &digest)),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    assert_open(&outcome);
    // A counter-goal neither supported nor undeveloped is never effectively defeated.
    assert_eq!(
        outcome.record["defeated"],
        json!({"elements": [], "links": []})
    );
    Ok(())
}

#[test]
fn counter_argument_supported_only_by_a_defeated_element_is_unsupported() -> TestResult {
    let digest = digest();
    let outcome = counter(
        true,
        element("CG", "goal", &digest),
        vec![
            defeated(element("Sn9", "solution", &digest)),
            element("CSn3", "solution", &digest),
        ],
        vec![
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-c3", "challenges", "CSn3", "Sn9"),
        ],
    )?;
    assert_open(&outcome);
    Ok(())
}

#[test]
fn counter_argument_supported_only_by_an_undeveloped_element_is_unsupported() -> TestResult {
    let digest = digest();
    let mut gap = element("G9", "goal", &digest);
    gap["undeveloped"] = json!(true);
    let outcome = counter(
        true,
        element("CG", "goal", &digest),
        vec![gap],
        vec![link("L-9", "supported_by", "CG", "G9")],
    )?;
    assert_open(&outcome);
    Ok(())
}

#[test]
fn counter_argument_supported_only_by_an_openly_challenged_element_is_unsupported() -> TestResult {
    let digest = digest();
    let outcome = counter(
        true,
        element("CG", "goal", &digest),
        vec![
            element("Sn9", "solution", &digest),
            element("CSn3", "solution", &digest),
        ],
        vec![
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-c3", "challenges", "CSn3", "Sn9"),
        ],
    )?;
    assert_eq!(status_of(&outcome, "L-c3"), "open");
    assert_open(&outcome);
    Ok(())
}

#[test]
fn undeveloped_counter_goal_leaves_completeness_not_satisfied() -> TestResult {
    let digest = digest();
    // Defeated by a counter-solution, the undeveloped counter-goal's challenge
    // is defeated and nothing is open; the undeveloped Goal is still a gap.
    let mut cg = element("CG", "goal", &digest);
    cg["undeveloped"] = json!(true);
    let outcome = counter(
        false,
        defeated(cg),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(
        (status_of(&outcome, "L-cg"), status_of(&outcome, "L-c2")),
        ("defeated".to_owned(), "defeating".to_owned())
    );
    assert_eq!(outcome.record["open_challenges"], json!([]));
    assert!(
        outcome.record["undeveloped_goals"]
            .as_array()
            .is_some_and(|goals| goals.iter().any(|goal| goal["id"] == "CG"))
    );
    assert_eq!(outcome.record["complete"], false);
    Ok(())
}

// Contract revision 18: a Defeated decorator takes effect only through a defeating challenge.
#[test]
fn supported_counter_goal_defeated_only_by_an_open_challenge_keeps_its_challenge_open() -> TestResult
{
    let digest = digest();
    // CG is argued by a matched Solution and decorated Defeated; the only
    // challenge against it comes from CG2, neither supported nor undeveloped.
    let outcome = counter(
        false,
        defeated(element("CG", "goal", &digest)),
        vec![
            element("Sn9", "solution", &digest),
            element("CG2", "goal", &digest),
        ],
        vec![
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-cg2", "challenges", "CG2", "CG"),
        ],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(
        (status_of(&outcome, "L-cg2"), status_of(&outcome, "L-cg")),
        ("open".to_owned(), "open".to_owned())
    );
    // G1 stays openly challenged, and the decorator on CG does not count.
    let open = outcome.record["open_challenges"]
        .as_array()
        .ok_or("open_challenges")?;
    assert!(open.contains(&json!("L-cg")) && open.contains(&json!("L-cg2")));
    assert_eq!(outcome.record["defeated"]["elements"], json!([]));
    assert_eq!(outcome.record["complete"], false);
    Ok(())
}

// Contract revision 19: the re-review's minors.

/// G0 (with context C1) through S1 to G1 (solved by Sn1) and G2 (solved by
/// Sn2). CSn defeats Sn1; C1 is decorated Defeated but opposed only by CG3,
/// neither supported nor undeveloped, so that decorator takes no effect and C1
/// stays openly challenged. The same fixture is counted in CERT's tests.
#[test]
fn elements_left_without_support_follow_the_definition() -> TestResult {
    let digest = digest();
    let outcome = mini(
        vec![
            element("G0", "goal", &digest),
            defeated(element("C1", "context", &digest)),
            element("S1", "strategy", &digest),
            element("G1", "goal", &digest),
            element("G2", "goal", &digest),
            defeated(element("Sn1", "solution", &digest)),
            element("Sn2", "solution", &digest),
            element("CSn", "solution", &digest),
            element("CG3", "goal", &digest),
        ],
        vec![
            link("L-c1", "in_context_of", "G0", "C1"),
            link("L-0", "supported_by", "G0", "S1"),
            link("L-1", "supported_by", "S1", "G1"),
            link("L-2", "supported_by", "S1", "G2"),
            link("L-3", "supported_by", "G1", "Sn1"),
            link("L-4", "supported_by", "G2", "Sn2"),
            link("L-c", "challenges", "CSn", "Sn1"),
            link("L-g", "challenges", "CG3", "C1"),
        ],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    // Supported if no defeat took effect, unsupported with them: S1, G1, Sn1.
    // G0 is unsupported either way (C1 is openly challenged); C1's decorator
    // takes no effect, so neither counts.
    let mut ids: Vec<&str> = outcome.record["unsupported_by_defeat"]
        .as_array()
        .ok_or("ids")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["G1", "S1", "Sn1"]);
    assert_eq!(
        outcome.record["counts"]["elements_unsupported_by_defeat"],
        3
    );
    assert_eq!(
        outcome.record["defeated"],
        json!({"elements": ["Sn1"], "links": []})
    );
    assert!(
        outcome.record["unsupported_by_defeat_definition"]
            .as_str()
            .is_some_and(|text| text.contains("if no defeat took effect"))
    );
    Ok(())
}

#[test]
fn challenge_through_an_openly_challenged_relationship_does_not_defeat() -> TestResult {
    let digest = digest();
    let outcome = mini(
        vec![
            element("R", "goal", &digest),
            defeated(element("G1", "goal", &digest)),
            element("Sn", "solution", &digest),
            element("CSn", "solution", &digest),
            element("CG2", "goal", &digest),
        ],
        vec![
            link("L-r", "supported_by", "R", "G1"),
            link("L-1", "supported_by", "G1", "Sn"),
            link("L-c", "challenges", "CSn", "G1"),
            link("L-c2", "challenges", "CG2", "L-c"),
        ],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(
        (status_of(&outcome, "L-c"), status_of(&outcome, "L-c2")),
        ("open".to_owned(), "open".to_owned())
    );
    assert_eq!(
        outcome.record["defeated"],
        json!({"elements": [], "links": []})
    );
    assert_eq!(outcome.record["complete"], false);
    Ok(())
}

#[test]
fn challenge_whose_source_is_defeated_is_defeated() -> TestResult {
    let digest = digest();
    // An undeveloped counter-goal (qualified) defeated by a counter-solution.
    let mut cg = element("CG", "goal", &digest);
    cg["undeveloped"] = json!(true);
    let outcome = counter(
        false,
        defeated(cg),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(
        (status_of(&outcome, "L-c2"), status_of(&outcome, "L-cg")),
        ("defeating".to_owned(), "defeated".to_owned())
    );
    assert_eq!(outcome.record["defeated"]["elements"], json!(["CG"]));
    Ok(())
}

#[test]
fn unqualified_counter_goal_is_never_defeated() -> TestResult {
    let digest = digest();
    // CG has no support and no undeveloped mark; CSn2's challenge to it is
    // defeating in every other respect, yet CG is not listed as defeated.
    let outcome = counter(
        false,
        defeated(element("CG", "goal", &digest)),
        vec![element("CSn2", "solution", &digest)],
        vec![link("L-c2", "challenges", "CSn2", "CG")],
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(status_of(&outcome, "L-cg"), "open");
    assert_eq!(
        outcome.record["defeated"],
        json!({"elements": [], "links": []})
    );
    Ok(())
}

#[test]
fn plan_skips_an_effectively_defeated_goal() -> TestResult {
    let digest = digest();
    let mut gap = element("G9", "goal", &digest);
    gap["undeveloped"] = json!(true);
    let mut open = element("G8", "goal", &digest);
    open["undeveloped"] = json!(true);
    let nodes = vec![
        element("R", "goal", &digest),
        element("S1", "strategy", &digest),
        defeated(gap),
        open,
        element("CSn", "solution", &digest),
    ];
    let links = vec![
        link("L-0", "supported_by", "R", "S1"),
        link("L-1", "supported_by", "S1", "G9"),
        link("L-2", "supported_by", "S1", "G8"),
        link("L-c", "challenges", "CSn", "G9"),
    ];
    let plan = mini_run(nodes, links, Check::AssuranceCasePlan)?;
    assert_eq!(plan.exit_code, 0, "{}", plan.text());
    let goals: Vec<&str> = plan.record["goals"]
        .as_array()
        .ok_or("contracts")?
        .iter()
        .filter_map(|contract| contract["goal"].as_str())
        .collect();
    assert_eq!(goals, ["G8"]);
    assert_eq!(plan.record["skipped_defeated_goals"], json!(["G9"]));
    Ok(())
}

#[test]
fn fold_settles_a_goal_only_under_the_full_support_rule() -> TestResult {
    let (directory, root) = copy_example()?;
    let digest = critx_wire::sha256_digest(&fs::read(
        directory.path().join("assurance/evidence/review-note.txt"),
    )?)
    .to_string();
    // G-behaviour's supported-by relationship to Sn-run is openly challenged;
    // its status is left for the fold to decide.
    edit_case(directory.path(), |case| {
        for node in case["nodes"].as_array_mut().into_iter().flatten() {
            if node["id"] == "G-behaviour" {
                node["status"] = json!("planned");
            }
        }
        if let Some(nodes) = case["nodes"].as_array_mut() {
            nodes.push(json!({"id": "CSn-run", "kind": "solution", "statement": "Review note against the run.", "status": "supported",
                "undeveloped": false, "uninstantiated": false,
                "evidence": {"path": "evidence/review-note.txt", "sha256": digest, "kind": "review", "dimension": "independently_reviewed", "class": "human_review"}}));
        }
        if let Some(links) = case["links"].as_array_mut() {
            links.push(
                json!({"id": "L-against", "kind": "challenges", "from": "CSn-run", "to": "L-10"}),
            );
        }
    })?;
    write_fold(
        directory.path(),
        &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [
            evidence("G-behaviour", "evidence/restart-drill.txt", "observed", "observed_execution"),
        ]}),
    )?;
    let outcome = fold(&root);
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(outcome.record["folded"].as_array().map(Vec::len), Some(1));
    assert_eq!(outcome.record["supported_goals"], json!([]));
    let revised: Value =
        serde_json::from_str(outcome.record["case_json"].as_str().ok_or("case_json")?)?;
    assert_eq!(
        node(&revised, "G-behaviour").ok_or("G-behaviour")?["status"],
        "planned"
    );
    Ok(())
}

#[test]
fn projection_draws_only_defeat_that_takes_effect() -> TestResult {
    let digest = digest();
    // CG is argued and decorated Defeated, opposed only by an unqualified counter-goal.
    let outcome = mini_run(
        vec![
            element("R", "goal", &digest),
            element("G1", "goal", &digest),
            element("Sn", "solution", &digest),
            defeated(element("CG", "goal", &digest)),
            element("Sn9", "solution", &digest),
            element("CG2", "goal", &digest),
        ],
        vec![
            link("L-r", "supported_by", "R", "G1"),
            link("L-1", "supported_by", "G1", "Sn"),
            link("L-cg", "challenges", "CG", "G1"),
            link("L-9", "supported_by", "CG", "Sn9"),
            link("L-cg2", "challenges", "CG2", "CG"),
        ],
        Check::AssuranceCaseProject,
    )?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    for view in outcome.record["book"]["views"].as_array().ok_or("views")? {
        for item in view["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(view["edges"].as_array().into_iter().flatten())
        {
            assert!(
                item.get("defeated").is_none() && item["data"].get("defeated").is_none(),
                "{item}"
            );
        }
    }
    Ok(())
}
