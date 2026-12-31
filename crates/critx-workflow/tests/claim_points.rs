//! Claim points (GSN 1:5), evidence classes, the review completion rule, the
//! verification fold and the difference between case revisions.
use std::{collections::BTreeSet, error::Error, fs, path::Path};

use critx_workflow::{
    RepositoryRoot,
    assurance_case::{RecordedJudgement, claim_point_items, review_completion, revision_diff},
    operations::{Check, Outcome, check},
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const CHECK_RS: &[u8] = b"#[test] fn holds() {}\n";
const REVIEW: &[u8] = b"Reviewed the inference; accepted.\n";
const DESIGN: &[u8] = b"Design record.\n";

fn digest(bytes: &[u8]) -> String {
    critx_wire::sha256_digest(bytes).to_string()
}

fn goal(id: &str, claim: &str) -> Value {
    json!({"id": id, "kind": "goal", "statement": format!("Statement of {id}."), "status": "planned",
        "undeveloped": false, "uninstantiated": false, "claim_kind": claim})
}

fn undeveloped(id: &str) -> Value {
    let mut node = goal(id, "design_goal");
    node["undeveloped"] = json!(true);
    node
}

fn plain(id: &str, kind: &str) -> Value {
    json!({"id": id, "kind": kind, "statement": format!("Statement of {id}."), "status": "planned",
        "undeveloped": false, "uninstantiated": false})
}

fn solution(id: &str, path: &str, bytes: &[u8], kind: &str, dimension: &str, class: &str) -> Value {
    let mut node = plain(id, "solution");
    node["evidence"] = json!({"path": path, "sha256": digest(bytes), "kind": kind, "dimension": dimension, "class": class});
    if class == "technical_check" {
        node["evidence"]["property"] = json!(format!("The property {id} checks."));
    }
    node
}

fn link(id: &str, kind: &str, from: &str, to: &str) -> Value {
    json!({"id": id, "kind": kind, "from": from, "to": to})
}

fn point(id: &str, confidence: &str) -> Value {
    json!({"id": id, "confidence": confidence})
}

/// A case with every place a claim point may stand: on the SupportedBy from
/// G1 to its Strategy (CP1), on an InContextOf (CP2), on a Solution (CP3)
/// and on a Context (CP4); each names a confidence Goal outside the main
/// argument, CQ1 developed by a human review record.
fn case_value() -> Value {
    let mut c1 = plain("C1", "context");
    c1["claim_point"] = point("CP4", "CQ4");
    let mut sn1 = solution(
        "Sn1",
        "check.rs",
        CHECK_RS,
        "observed",
        "observed_execution",
        "technical_check",
    );
    sn1["claim_point"] = point("CP3", "CQ3");
    let mut g1_s1 = link("L-G1-S1", "supported_by", "G1", "S1");
    g1_s1["claim_point"] = point("CP1", "CQ1");
    let mut g1_c1 = link("L-G1-C1", "in_context_of", "G1", "C1");
    g1_c1["claim_point"] = point("CP2", "CQ2");
    json!({"format": "critx.assurance-case/2",
        "case": {"id": "claims", "title": "Claim points", "subject": "A test subject", "root_goal": "G1",
            "revision": {"number": 1, "predecessor_sha256": null}, "modules": [{"id": "Confidence", "title": "Confidence arguments"}]},
        "nodes": [goal("G1", "design_goal"), c1, plain("S1", "strategy"), goal("G2", "observed"), undeveloped("G3"), sn1,
            goal("CQ1", "design_goal"), solution("SnQ1", "review.txt", REVIEW, "review", "independently_reviewed", "human_review"),
            undeveloped("CQ2"), undeveloped("CQ3"), undeveloped("CQ4")],
        "links": [g1_s1, g1_c1, link("L-S1-G2", "supported_by", "S1", "G2"), link("L-S1-G3", "supported_by", "S1", "G3"),
            link("L-G2-Sn1", "supported_by", "G2", "Sn1"), link("L-CQ1-SnQ1", "supported_by", "CQ1", "SnQ1")],
        "authority_boundary": {"domain_acceptance": false, "external_authority": false}})
}

/// A fresh root holding `assurance/case.json` and its evidence files.
fn root_with(case: &Value) -> Result<(tempfile::TempDir, RepositoryRoot), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let assurance = directory.path().join("assurance");
    fs::create_dir_all(&assurance)?;
    fs::write(assurance.join("check.rs"), CHECK_RS)?;
    fs::write(assurance.join("review.txt"), REVIEW)?;
    fs::write(assurance.join("design.txt"), DESIGN)?;
    fs::write(assurance.join("run.log"), b"test result: ok. 3 passed\n")?;
    fs::write(
        assurance.join("case.json"),
        serde_json::to_vec_pretty(case)?,
    )?;
    let root = RepositoryRoot::open_absolute(directory.path())?;
    Ok((directory, root))
}

#[test]
fn challenge_keeps_original_grounds_and_traces_confidence_and_relationship_consumers() -> TestResult
{
    use critx_workflow::assurance_case::gsn::Request;
    let mut case = case_value();
    case.pointer_mut("/nodes/1")
        .and_then(Value::as_object_mut)
        .ok_or("context")?
        .insert(
            "cites".into(),
            json!([{"path":"design.txt","sha256":digest(DESIGN)}]),
        );
    case.pointer_mut("/links/0")
        .and_then(Value::as_object_mut)
        .ok_or("leg")?
        .insert("defeated".into(), false.into());
    let (dir, root) = root_with(&case)?;
    let input = "assurance/case.json";
    let original = fs::read(dir.path().join(input))?;
    let challenge = |target: &str| {
        Request::Challenge {
            input: input.into(),
            target: target.into(),
            id: "CG1".into(),
            statement: "The probe is upstream of the adapter.".into(),
            expected_sha256: Some(digest(&original)),
        }
        .run(&root)
    };
    let refused = challenge("L-S1-G2");
    assert_eq!(refused.exit_code, 2);
    assert!(refused.text().contains("Strategy"));
    let view = challenge("L-G2-Sn1");
    assert_eq!(view.exit_code, 0, "{}", view.text());
    let text = view
        .record
        .get("case_json")
        .and_then(Value::as_str)
        .ok_or("proposal")?;
    let successor: Value = serde_json::from_str(text)?;
    for part in ["nodes", "links"] {
        let items = case.get(part).and_then(Value::as_array).ok_or("original")?;
        let revised = successor
            .get(part)
            .and_then(Value::as_array)
            .ok_or("revised")?;
        assert_eq!(revised.get(..items.len()), Some(items.as_slice()));
    }
    assert_eq!(
        successor.pointer("/case/modules"),
        case.pointer("/case/modules")
    );
    assert_eq!(
        successor.pointer("/authority_boundary"),
        case.pointer("/authority_boundary")
    );
    assert_eq!(
        view.record.pointer("/challenges/0/target"),
        Some(&json!("relationship"))
    );
    fs::write(dir.path().join("assurance/next.json"), text)?;
    let impact = |target: &str| {
        Request::Impact {
            input: "assurance/next.json".into(),
            case: None,
            target: target.into(),
        }
        .run(&root)
        .record
    };
    let from_point = impact("CQ3");
    assert_eq!(
        from_point.pointer("/impact/0/affected/claim_points"),
        Some(&json!(["CP1", "CP3"]))
    );
    let attack = impact("challenges-CG1");
    assert_eq!(
        attack.pointer("/impact/0/affected/elements"),
        Some(&json!(["G1", "G2", "S1"]))
    );
    assert_eq!(
        attack.pointer("/impact/0/affected/relations"),
        Some(&json!(["L-G1-S1", "L-G2-Sn1", "L-S1-G2", "challenges-CG1"]))
    );
    let nested = Request::Challenge {
        input: "assurance/next.json".into(),
        target: "challenges-CG1".into(),
        id: "Reply".into(),
        statement: "The probe may instead be at the monitor call.".into(),
        expected_sha256: None,
    }
    .run(&root);
    assert_eq!(nested.exit_code, 0, "{}", nested.text());
    assert_eq!(
        nested.record.pointer("/challenges/1/status"),
        Some(&json!("open"))
    );
    assert_eq!(
        nested.record.pointer("/impact/0/affected/elements"),
        Some(&json!(["G1", "G2", "Reply", "S1"]))
    );
    assert_eq!(fs::read(dir.path().join(input))?, original);
    Ok(())
}

#[test]
fn inventory_reopens_exact_members_in_cert_and_refuses_changed_or_escaping_citations() -> TestResult
{
    use critx_wire::{Bytes, Limits, read_inventory};
    use critx_workflow::assurance_case::gsn::Request;
    let mut case = case_value();
    let cite = |key: &str, data: &[u8]| json!({"path":key,"sha256":digest(data)});
    case.pointer_mut("/nodes/1")
        .and_then(Value::as_object_mut)
        .ok_or("context")?
        .insert(
            "cites".into(),
            json!([
                cite("check.rs", CHECK_RS),
                cite("../design.txt", DESIGN),
                cite("../design.txt", DESIGN)
            ]),
        );
    let (dir, root) = root_with(&case)?;
    let input = "assurance/case.json";
    fs::write(dir.path().join("design.txt"), DESIGN)?;
    let inventory = || {
        Request::Inventory {
            input: input.into(),
        }
        .run(&root)
    };
    let result = inventory();
    assert_eq!(result.exit_code, 0, "{}", result.text());
    let members = read_inventory(result.text().as_bytes(), &Limits::default())?;
    let keys: Vec<_> = members.iter().map(|b| b.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            input,
            "assurance/check.rs",
            "assurance/review.txt",
            "design.txt"
        ]
    );
    let mut files = std::collections::BTreeMap::new();
    for member in &members {
        let body = fs::read(dir.path().join(member.key.as_str()))?;
        assert_eq!(&Bytes::of(member.key.clone(), &body), member);
        files.insert(member.key.as_str(), body);
    }
    let report =
        critx_cert::assurance_case::examine(input, files.get(input).ok_or("case")?, &|key| {
            files.get(key).map(Vec::as_slice)
        });
    assert!(report.binding_ok(), "{:?}", report.defects);
    assert_eq!(report.outcome(), "incomplete");
    for key in ["design.txt", "assurance/check.rs"] {
        let file = dir.path().join(key);
        fs::write(&file, b"changed")?;
        let out = inventory();
        assert_eq!(
            out.record.pointer("/error/code"),
            Some(&json!("stale_outputs"))
        );
        assert_eq!(out.record.pointer("/error/where"), Some(&json!(key)));
        fs::write(&file, files.get(key).ok_or("original")?)?;
    }
    for path in ["../../design.txt", "../CON", "./check.rs", "/absolute"] {
        *case
            .pointer_mut("/nodes/1/cites/1/path")
            .ok_or("citation")? = json!(path);
        fs::write(dir.path().join(input), serde_json::to_vec(&case)?)?;
        assert_eq!(inventory().exit_code, 2);
    }
    Ok(())
}

fn run(case: &Value, operation: Check) -> Result<Outcome, Box<dyn Error>> {
    let (_directory, root) = root_with(case)?;
    Ok(check(&root, operation, Path::new("assurance/case.json")))
}

fn refused(case: &Value, needle: &str) -> TestResult {
    let outcome = run(case, Check::AssuranceCaseInspect)?;
    assert_eq!(
        outcome.exit_code,
        2,
        "expected a refusal naming {needle:?}: {}",
        outcome.text()
    );
    let message = outcome.record["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(message.contains(needle), "expected {needle:?} in {message}");
    Ok(())
}

fn links_mut(case: &mut Value) -> &mut Vec<Value> {
    case["links"]
        .as_array_mut()
        .unwrap_or_else(|| unreachable!("links"))
}

fn node_mut<'a>(case: &'a mut Value, id: &str) -> &'a mut Value {
    case["nodes"]
        .as_array_mut()
        .and_then(|nodes| nodes.iter_mut().find(|node| node["id"] == id))
        .unwrap_or_else(|| unreachable!("node {id}"))
}

#[test]
fn claim_points_stand_on_relationships_solutions_and_contexts_with_their_confidence_arguments()
-> TestResult {
    let outcome = run(&case_value(), Check::AssuranceCaseInspect)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let record = &outcome.record;
    let points = record["claim_points"].as_array().ok_or("claim_points")?;
    let placed: Vec<(&str, &str, &str, &str)> = points
        .iter()
        .map(|point| {
            (
                point["id"].as_str().unwrap_or_default(),
                point["on"].as_str().unwrap_or_default(),
                point["targets"][0].as_str().unwrap_or_default(),
                point["confidence"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        placed,
        [
            ("CP4", "element", "C1", "CQ4"),
            ("CP3", "element", "Sn1", "CQ3"),
            ("CP1", "relationship", "L-G1-S1", "CQ1"),
            ("CP2", "relationship", "L-G1-C1", "CQ2"),
        ]
    );
    assert_eq!(record["counts"]["claim_points"], 4);
    assert_eq!(
        record["counts"]["evidence_classes"],
        json!({"technical_check": 1, "human_review": 1, "design_record": 0})
    );
    assert_eq!(record["evidence"][0]["class"], "technical_check");
    // The confidence arguments hang off their claim points and are not the main argument: their gaps count.
    assert_eq!(record["complete"], false);
    let gaps: BTreeSet<&str> = record["undeveloped_goals"]
        .as_array()
        .ok_or("gaps")?
        .iter()
        .filter_map(|gap| gap["id"].as_str())
        .collect();
    assert_eq!(gaps, BTreeSet::from(["G3", "CQ2", "CQ3", "CQ4"]));
    Ok(())
}

#[test]
fn a_claim_point_naming_no_confidence_argument_is_refused() -> TestResult {
    for confidence in ["CQ9", "Sn1", "S1", "G1", "C1"] {
        let mut case = case_value();
        links_mut(&mut case)[0]["claim_point"]["confidence"] = json!(confidence);
        refused(&case, "names its confidence argument")?;
    }
    let mut case = case_value();
    node_mut(&mut case, "Sn1")["claim_point"] = json!({"id": "CP3"});
    refused(&case, "closed format")?;
    let mut case = case_value();
    node_mut(&mut case, "Sn1")["claim_point"]["id"] = json!("CP 3");
    refused(&case, "element or link id")?;
    // An Away Goal names a confidence argument in another module: CP5[Confidence] (GSN 1:5.2.3).
    let mut case = case_value();
    let mut away = plain("AQ5", "away_goal");
    away["away"] = json!({"module": "Confidence", "goal": "G-trust"});
    let mut c2 = plain("C2", "context");
    c2["claim_point"] = point("CP5", "AQ5");
    case["nodes"]
        .as_array_mut()
        .ok_or("nodes")?
        .extend([away, c2]);
    links_mut(&mut case).push(link("L-G2-C2", "in_context_of", "G2", "C2"));
    let outcome = run(&case, Check::AssuranceCaseInspect)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let cp5 = outcome.record["claim_points"]
        .as_array()
        .ok_or("points")?
        .iter()
        .find(|point| point["id"] == "CP5")
        .ok_or("CP5")?
        .clone();
    assert_eq!(
        (&cp5["label"], &cp5["module"]),
        (&json!("CP5[Confidence]"), &json!("Confidence"))
    );
    // The Away Goal standing for the confidence argument is drawn.
    let projected = run(&case, Check::AssuranceCaseProject)?;
    assert!(
        projected.record["book"]["views"]
            .as_array()
            .ok_or("views")?
            .iter()
            .any(|view| view["id"] == "argument-AQ5"),
        "{}",
        projected.text()
    );
    Ok(())
}

#[test]
fn a_claim_point_on_one_leg_below_a_strategy_or_off_its_places_is_refused() -> TestResult {
    // GSN 1:5.3.3: below the Strategy, one leg of an indivisible inference.
    let mut case = case_value();
    links_mut(&mut case)[2]["claim_point"] = point("CP9", "CQ2");
    refused(&case, "one leg below a Strategy")?;
    // A Goal is not an element that references an artefact.
    let mut case = case_value();
    node_mut(&mut case, "G2")["claim_point"] = point("CP9", "CQ2");
    refused(&case, "decorates a Solution or Context")?;
    // A challenge is not decorated.
    let mut case = case_value();
    let mut challenge = link("L-X", "challenges", "CQ2", "G3");
    challenge["claim_point"] = point("CP9", "CQ3");
    links_mut(&mut case).push(challenge);
    refused(&case, "not a challenge")?;
    // Identifiers are unique.
    let mut case = case_value();
    node_mut(&mut case, "C1")["claim_point"]["id"] = json!("CP3");
    refused(&case, "unique")?;
    // 1:5.3.5: over the support of a Goal with several legs, one claim point spans them all.
    let mut case = case_value();
    let mut g2_sn2 = link("L-G2-Sn2", "supported_by", "G2", "Sn2");
    case["nodes"].as_array_mut().ok_or("nodes")?.push(solution(
        "Sn2",
        "check.rs",
        CHECK_RS,
        "observed",
        "observed_execution",
        "technical_check",
    ));
    links_mut(&mut case)[4]["claim_point"] = point("CP6", "CQ2");
    links_mut(&mut case).push(g2_sn2.clone());
    refused(&case, "spans every SupportedBy relationship")?;
    g2_sn2["claim_point"] = point("CP6", "CQ2");
    let last = links_mut(&mut case).len() - 1;
    links_mut(&mut case)[last] = g2_sn2;
    let outcome = run(&case, Check::AssuranceCaseInspect)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let spanning = outcome.record["claim_points"]
        .as_array()
        .ok_or("points")?
        .iter()
        .find(|point| point["id"] == "CP6")
        .ok_or("CP6")?
        .clone();
    assert_eq!(spanning["targets"], json!(["L-G2-Sn1", "L-G2-Sn2"]));
    Ok(())
}

#[test]
fn each_solution_carries_exactly_one_evidence_class_consistent_with_its_kind() -> TestResult {
    let mut case = case_value();
    node_mut(&mut case, "SnQ1")["evidence"]
        .as_object_mut()
        .ok_or("evidence")?
        .remove("class");
    refused(&case, "names exactly one evidence class")?;
    let mut case = case_value();
    node_mut(&mut case, "SnQ1")["evidence"]["class"] = json!(["human_review", "design_record"]);
    refused(&case, "closed format")?;
    let mut case = case_value();
    node_mut(&mut case, "Sn1")["evidence"]
        .as_object_mut()
        .ok_or("evidence")?
        .remove("property");
    refused(&case, "states the property it checks")?;
    let mut case = case_value();
    node_mut(&mut case, "SnQ1")["evidence"]["property"] = json!("A property.");
    refused(&case, "only a technical check states a property")?;
    let mut case = case_value();
    node_mut(&mut case, "SnQ1")["evidence"]["class"] = json!("design_record");
    refused(&case, "a human review record review evidence")?;
    // C-verification: an observed Goal refuses evidence of another kind, a design-class record above all.
    let mut case = case_value();
    *node_mut(&mut case, "Sn1") = solution(
        "Sn1",
        "design.txt",
        DESIGN,
        "design",
        "evidence_linked",
        "design_record",
    );
    refused(&case, "an observed Goal needs observed evidence")?;
    let mut case = case_value();
    *node_mut(&mut case, "Sn1") = solution(
        "Sn1",
        "check.rs",
        CHECK_RS,
        "design",
        "evidence_linked",
        "technical_check",
    );
    refused(&case, "an observed Goal needs observed evidence")?;
    Ok(())
}

#[test]
fn the_projection_draws_claim_points_and_each_confidence_argument() -> TestResult {
    let outcome = run(&case_value(), Check::AssuranceCaseProject)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let views = outcome.record["book"]["views"].as_array().ok_or("views")?;
    let mut nodes: BTreeSet<String> = BTreeSet::new();
    let mut squares: Vec<(String, String)> = Vec::new();
    for view in views {
        for node in view["nodes"].as_array().ok_or("nodes")? {
            nodes.insert(node["id"].as_str().unwrap_or_default().to_owned());
            if let Some(label) = node["data"]["claim_point"].as_str() {
                squares.push((
                    node["id"].as_str().unwrap_or_default().to_owned(),
                    label.to_owned(),
                ));
            }
        }
        for edge in view["edges"].as_array().ok_or("edges")? {
            if let Some(label) = edge["claim_point"].as_str() {
                squares.push((
                    edge["id"].as_str().unwrap_or_default().to_owned(),
                    label.to_owned(),
                ));
            }
        }
    }
    squares.sort();
    squares.dedup();
    assert_eq!(
        squares,
        [
            ("C1".into(), "CP4".into()),
            ("L-G1-C1".into(), "CP2".into()),
            ("L-G1-S1".into(), "CP1".into()),
            ("Sn1".into(), "CP3".into())
        ]
    );
    // Every element is drawn, the confidence arguments in views of their own.
    let all: BTreeSet<String> = case_value()["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .filter_map(|node| node["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(nodes, all);
    let focal: Vec<&str> = views
        .iter()
        .filter_map(|view| view["id"].as_str())
        .collect();
    for goal in ["CQ1", "CQ2", "CQ3", "CQ4"] {
        assert!(
            focal.contains(&format!("argument-{goal}").as_str()),
            "{goal} opens its own view: {focal:?}"
        );
    }
    let class = views[0]["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .find(|node| node["id"] == "Sn1")
        .ok_or("Sn1")?["data"]["evidence"]["class"]
        .clone();
    assert_eq!(class, "technical_check");
    Ok(())
}

#[test]
fn a_review_is_complete_when_every_claim_point_item_has_a_current_judgement_and_visits_are_separate()
-> TestResult {
    let (_directory, root) = root_with(&case_value())?;
    let (case_sha256, items) = claim_point_items(&root, Path::new("assurance/case.json"))?;
    assert_eq!(
        items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["CP4", "CP3", "CP1", "CP2"]
    );
    let cp3 = items.iter().find(|item| item.id == "CP3").ok_or("CP3")?;
    assert_eq!(
        cp3.artifacts
            .iter()
            .map(|artifact| artifact.key.as_str())
            .collect::<Vec<_>>(),
        ["assurance/check.rs"]
    );
    let cp1 = items.iter().find(|item| item.id == "CP1").ok_or("CP1")?;
    assert!(cp1.artifacts.is_empty(), "an inference names no artifact");
    assert_eq!(
        cp1.confidence_evidence
            .iter()
            .map(|evidence| (evidence.solution.as_str(), evidence.class))
            .collect::<Vec<_>>(),
        [("SnQ1", "human_review")]
    );
    assert!(items.iter().all(|item| item.sha256.starts_with("sha256:")));

    let artifacts: BTreeSet<String> = [
        "assurance/check.rs",
        "assurance/review.txt",
        "assurance/design.txt",
    ]
    .map(str::to_owned)
    .into();
    let judge = |item: &str, sha256: &str| RecordedJudgement {
        item: item.into(),
        item_sha256: sha256.into(),
        judgement: "accepted".into(),
    };
    // Every artifact visited, no judgement: incomplete, each item pending.
    let record = review_completion(&case_sha256, &items, &[], &artifacts, &artifacts);
    assert_eq!(record["complete"], false);
    assert_eq!(
        record["claim_point_items"]["pending"],
        json!(["CP4", "CP3", "CP1", "CP2"])
    );
    assert_eq!(record["visits"]["visited"], 3);
    // Every item judged against its current digest, nothing visited: complete, the artifacts outside claim points optional depth.
    let all: Vec<RecordedJudgement> = items
        .iter()
        .map(|item| judge(&item.id, &item.sha256))
        .collect();
    let record = review_completion(&case_sha256, &items, &all, &artifacts, &BTreeSet::new());
    assert_eq!(record["complete"], true, "{record}");
    assert_eq!(
        record["visits"]["at_claim_points"],
        json!({"total": 1, "visited": 0, "unvisited": ["assurance/check.rs"]})
    );
    assert_eq!(
        record["visits"]["optional_depth"],
        json!(["assurance/design.txt", "assurance/review.txt"])
    );
    assert_eq!(
        record["rule"],
        critx_workflow::assurance_case::COMPLETION_RULE
    );
    // A judgement of another digest is void; one naming no item is unmatched.
    let mut stale = all.clone();
    stale[1].item_sha256 = digest(b"an earlier item");
    stale.push(judge("CP9", "sha256:00"));
    let record = review_completion(&case_sha256, &items, &stale, &artifacts, &artifacts);
    assert_eq!(record["complete"], false);
    assert_eq!(record["claim_point_items"]["void"], json!(["CP3"]));
    assert_eq!(
        record["claim_point_items"]["unmatched_judgements"],
        json!(["CP9"])
    );
    // A change at a claim point voids its judgement: the item's digest follows the confidence statement.
    let mut changed = case_value();
    node_mut(&mut changed, "CQ1")["statement"] = json!("A restated confidence argument.");
    let (_other, root) = root_with(&changed)?;
    let (_, after) = claim_point_items(&root, Path::new("assurance/case.json"))?;
    let record = review_completion(&case_sha256, &after, &all, &artifacts, &artifacts);
    assert_eq!(record["claim_point_items"]["void"], json!(["CP1"]));
    Ok(())
}

#[test]
fn the_fold_adds_a_check_as_a_technical_check_solution_in_a_new_revision_and_the_diff_shows_it()
-> TestResult {
    let mut case = case_value();
    // G3 states an observed property a recorded check run supports.
    node_mut(&mut case, "G3")["claim_kind"] = json!("observed");
    let (directory, root) = root_with(&case)?;
    let first = fs::read(directory.path().join("assurance/case.json"))?;
    let records = directory.path().join("records");
    fs::create_dir(&records)?;
    fs::rename(
        directory.path().join("assurance/run.log"),
        records.join("run.log"),
    )?;
    let request = json!({"format": "critx.assurance-case-fold/1", "case": "../assurance/case.json", "evidence": [
        {"goal": "G3", "path": "run.log", "kind": "observed", "dimension": "observed_execution", "statement": "The guarded test run."},
        {"goal": "G3", "path": "../assurance/design.txt", "kind": "design", "dimension": "evidence_linked", "statement": "A design record."},
    ]});
    fs::write(records.join("fold.json"), serde_json::to_vec(&request)?)?;
    let outcome = check(
        &root,
        Check::AssuranceCaseFold,
        Path::new("records/fold.json"),
    );
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let record = &outcome.record;
    assert_eq!(
        (&record["revision"], &record["predecessor_sha256"]),
        (&json!(2), &json!(digest(&first)))
    );
    assert_eq!(
        record["folded"].as_array().map(Vec::len),
        Some(1),
        "{record}"
    );
    assert_eq!(record["folded"][0]["class"], "technical_check");
    // The design record cannot support the observed Goal: skipped, never folded.
    assert_eq!(record["skipped"][0]["origin"], "assurance_fold.evidence[1]");
    let second = record["case_json"]
        .as_str()
        .ok_or("case_json")?
        .as_bytes()
        .to_vec();
    let revised: Value = serde_json::from_slice(&second)?;
    let folded = revised["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .find(|node| node["id"] == "Sn-G3-1")
        .ok_or("Sn-G3-1")?;
    assert_eq!(folded["evidence"]["path"], "../records/run.log");
    assert_eq!(folded["evidence"]["class"], "technical_check");
    assert_eq!(folded["evidence"]["property"], "Statement of G3.");
    fs::write(directory.path().join("assurance/case.json"), &second)?;
    let checked = check(
        &root,
        Check::AssuranceCaseInspect,
        Path::new("assurance/case.json"),
    );
    assert_eq!(checked.exit_code, 0, "{}", checked.text());

    // The review shows the difference from a named earlier revision.
    let diff = revision_diff(&first, &second)?;
    assert_eq!(diff["lineage"], "direct_predecessor");
    assert_eq!(
        diff["counts"],
        json!({"nodes_added": 1, "nodes_removed": 0, "nodes_changed": 1, "links_added": 1, "links_removed": 0, "links_changed": 0})
    );
    assert_eq!(diff["nodes"]["added"][0]["id"], "Sn-G3-1");
    let changed = &diff["nodes"]["changed"][0];
    assert_eq!(changed["id"], "G3");
    assert!(
        changed["fields"]
            .as_array()
            .ok_or("fields")?
            .iter()
            .any(|field| field["field"] == "undeveloped"
                && field["before"] == true
                && field["after"] == false)
    );
    // A third revision compared with the first: an earlier revision, not the direct predecessor.
    let mut third: Value = serde_json::from_slice(&second)?;
    third["case"]["revision"] = json!({"number": 3, "predecessor_sha256": digest(&second)});
    node_mut(&mut third, "CQ2")["statement"] = json!("Restated.");
    let third = serde_json::to_vec_pretty(&third)?;
    let diff = revision_diff(&first, &third)?;
    assert_eq!(diff["lineage"], "earlier_revision");
    assert_eq!(
        (&diff["earlier"]["revision"], &diff["later"]["revision"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(diff["counts"]["nodes_changed"], 2);
    assert_eq!(revision_diff(&second, &second)?["lineage"], "same_revision");
    assert!(
        revision_diff(b"{}", &second).is_err(),
        "both sides are cases"
    );
    Ok(())
}

/// The /1 form of the case: no claim points, no classes, no citations.
fn version_one() -> Value {
    let mut case = case_value();
    case["format"] = json!("critx.assurance-case/1");
    for node in case["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(object) = node.as_object_mut() {
            object.remove("claim_point");
        }
        if let Some(evidence) = node.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.remove("class");
            evidence.remove("property");
        }
    }
    for link in links_mut(&mut case) {
        if let Some(object) = link.as_object_mut() {
            object.remove("claim_point");
        }
    }
    // Without claim points the confidence Goals hang off nothing: drop them.
    case["nodes"] = json!(
        case["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(
                |node| !node["id"].as_str().unwrap_or_default().starts_with("CQ")
                    && node["id"] != "SnQ1"
            )
            .cloned()
            .collect::<Vec<_>>()
    );
    case["links"] = json!(
        case["links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| link["from"] != "CQ1")
            .cloned()
            .collect::<Vec<_>>()
    );
    case
}

#[test]
fn a_version_one_case_reads_checks_folds_and_compares_as_before() -> TestResult {
    let first = version_one();
    let outcome = run(&first, Check::AssuranceCaseInspect)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    assert_eq!(outcome.record["case_format"], "critx.assurance-case/1");
    assert!(
        outcome.record["evidence"][0].get("class").is_none(),
        "a /1 Solution has no class"
    );
    assert_eq!(run(&first, Check::AssuranceCaseProject)?.exit_code, 0);
    // Members of /2 are refused in /1.
    let mut classed = version_one();
    node_mut(&mut classed, "Sn1")["evidence"]["class"] = json!("technical_check");
    node_mut(&mut classed, "Sn1")["evidence"]["property"] = json!("A property.");
    refused(&classed, "belong to critx.assurance-case/2")?;
    let mut pointed = version_one();
    node_mut(&mut pointed, "C1")["cites"] =
        json!([{"path": "design.txt", "sha256": digest(DESIGN)}]);
    refused(&pointed, "belong to critx.assurance-case/2")?;
    let mut linked = version_one();
    links_mut(&mut linked)[0]["claim_point"] = point("CP1", "G3");
    refused(&linked, "belong to critx.assurance-case/2")?;
    // In /2 a Solution without a class is refused.
    let mut unclassed = case_value();
    node_mut(&mut unclassed, "SnQ1")["evidence"]
        .as_object_mut()
        .ok_or("evidence")?
        .remove("class");
    refused(&unclassed, "names exactly one evidence class")?;
    // A /1 fold folds as before: no class on the folded Solution, and a class in the request is refused.
    let mut observed = version_one();
    node_mut(&mut observed, "G3")["claim_kind"] = json!("observed");
    let (directory, root) = root_with(&observed)?;
    let before = fs::read(directory.path().join("assurance/case.json"))?;
    let entry = json!({"goal": "G3", "path": "run.log", "kind": "observed", "dimension": "observed_execution", "statement": "The run."});
    fs::write(
        directory.path().join("assurance/fold.json"),
        serde_json::to_vec(
            &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [entry.clone()]}),
        )?,
    )?;
    let folded = check(
        &root,
        Check::AssuranceCaseFold,
        Path::new("assurance/fold.json"),
    );
    assert_eq!(folded.exit_code, 0, "{}", folded.text());
    let after = folded.record["case_json"]
        .as_str()
        .ok_or("case_json")?
        .as_bytes()
        .to_vec();
    let revised: Value = serde_json::from_slice(&after)?;
    assert_eq!(revised["format"], "critx.assurance-case/1");
    let solution = revised["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .find(|node| node["id"] == "Sn-G3-1")
        .ok_or("Sn-G3-1")?;
    assert!(
        solution["evidence"].get("class").is_none()
            && solution["evidence"].get("property").is_none()
    );
    let mut classed_entry = entry;
    classed_entry["class"] = json!("technical_check");
    fs::write(
        directory.path().join("assurance/fold.json"),
        serde_json::to_vec(
            &json!({"format": "critx.assurance-case-fold/1", "case": "case.json", "evidence": [classed_entry]}),
        )?,
    )?;
    assert_eq!(
        check(
            &root,
            Check::AssuranceCaseFold,
            Path::new("assurance/fold.json")
        )
        .exit_code,
        2
    );
    // Revisions of either version compare, also across the move from /1 to /2.
    assert_eq!(
        revision_diff(&before, &after)?["lineage"],
        "direct_predecessor"
    );
    let mut moved = case_value();
    moved["case"]["revision"] = json!({"number": 2, "predecessor_sha256": digest(&before)});
    let moved = serde_json::to_vec_pretty(&moved)?;
    let diff = revision_diff(&before, &moved)?;
    assert_eq!(diff["lineage"], "direct_predecessor");
    assert!(
        diff["header"]
            .as_array()
            .ok_or("header")?
            .iter()
            .any(|field| field["field"] == "format" && field["after"] == "critx.assurance-case/2")
    );
    assert!(
        diff["nodes"]["changed"]
            .as_array()
            .ok_or("changed")?
            .iter()
            .any(|node| node["id"] == "Sn1")
    );
    Ok(())
}

#[test]
fn a_context_cites_artifacts_bound_by_digest_and_its_claim_point_lists_them() -> TestResult {
    let mut case = case_value();
    node_mut(&mut case, "C1")["cites"] = json!([{"path": "design.txt", "sha256": digest(DESIGN)}, {"path": "review.txt", "sha256": digest(REVIEW)}]);
    let outcome = run(&case, Check::AssuranceCaseInspect)?;
    assert_eq!(outcome.exit_code, 0, "{}", outcome.text());
    let keys: Vec<&str> = outcome.record["citations"]
        .as_array()
        .ok_or("citations")?
        .iter()
        .filter_map(|cite| cite["key"].as_str())
        .collect();
    assert_eq!(keys, ["assurance/design.txt", "assurance/review.txt"]);
    // The claim point on the Context (CP4) and on the InContextOf reaching it (CP2) list its artifacts.
    let (_directory, root) = root_with(&case)?;
    let (_, items) = claim_point_items(&root, Path::new("assurance/case.json"))?;
    for id in ["CP4", "CP2"] {
        let item = items.iter().find(|item| item.id == id).ok_or("item")?;
        let listed: Vec<(&str, &str, &str)> = item
            .artifacts
            .iter()
            .map(|artifact| (artifact.key.as_str(), artifact.cited_by, artifact.class))
            .collect();
        assert_eq!(
            listed,
            [
                ("assurance/design.txt", "context", "context_citation"),
                ("assurance/review.txt", "context", "context_citation")
            ],
            "{id}"
        );
    }
    // A citation is bound: other bytes, a non-Context, an empty list are refused.
    let mut stale = case.clone();
    node_mut(&mut stale, "C1")["cites"][0]["sha256"] = json!(digest(b"other"));
    refused(&stale, "the cited file does not have the stated SHA-256")?;
    let mut goal = case.clone();
    node_mut(&mut goal, "G2")["cites"] = json!([{"path": "design.txt", "sha256": digest(DESIGN)}]);
    refused(&goal, "only a Context, cites")?;
    let mut empty = case;
    node_mut(&mut empty, "C1")["cites"] = json!([]);
    refused(&empty, "1 to 64")?;
    Ok(())
}

#[test]
fn of_repeated_judgements_the_latest_one_bound_to_the_current_digest_counts() -> TestResult {
    let (_directory, root) = root_with(&case_value())?;
    let (case_sha256, items) = claim_point_items(&root, Path::new("assurance/case.json"))?;
    let judge = |item: &str, sha256: &str, judgement: &str| RecordedJudgement {
        item: item.into(),
        item_sha256: sha256.into(),
        judgement: judgement.into(),
    };
    let current = |id: &str| {
        items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.sha256.clone())
            .unwrap_or_default()
    };
    let mut judgements: Vec<RecordedJudgement> = items
        .iter()
        .map(|item| judge(&item.id, &item.sha256, "accepted"))
        .collect();
    // CP1 judged again: concern, then a stale re-judgement that does not displace it.
    judgements.push(judge("CP1", &current("CP1"), "concern"));
    judgements.push(judge("CP1", &digest(b"stale"), "rejected"));
    judgements.push(judge("CP1", &current("CP1"), " "));
    let record = review_completion(
        &case_sha256,
        &items,
        &judgements,
        &BTreeSet::new(),
        &BTreeSet::new(),
    );
    assert_eq!(record["complete"], true);
    let row = record["claim_point_items"]["items"]
        .as_array()
        .ok_or("items")?
        .iter()
        .find(|row| row["id"] == "CP1")
        .ok_or("CP1")?
        .clone();
    assert_eq!(
        (&row["state"], &row["judgement"]),
        (&json!("judged"), &json!("concern"))
    );
    Ok(())
}
