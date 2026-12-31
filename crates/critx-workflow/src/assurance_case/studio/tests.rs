use super::*;
use critx_review::studio::ArgumentEditor as _;

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Value {
    let goal = |id: &str, gap: bool| json!({"id":id,"kind":"goal","statement":id,"claim_kind":"design_goal","status":"planned","undeveloped":gap,"uninstantiated":false});
    json!({"format":FORMAT,"case":{"id":"alarm","title":"Alarm limits","subject":"Alarm",
        "revision":{"number":2,"predecessor_sha256":sha256_digest(b"earlier")},"root_goal":"G1",
        "modules":[{"id":"M","title":"Limits"}]},
        "nodes":[goal("G1",false),goal("G2",true),goal("Q",true),goal("K",false),
            {"id":"Sn","kind":"solution","statement":"Report","status":"supported","undeveloped":false,"uninstantiated":false,
            "module":"M","evidence":{"kind":"observed","dimension":"observed_execution","class":"technical_check","property":"Limits","path":"report","sha256":sha256_digest(b"ok")}},
            {"id":"C","kind":"context","statement":"Environment","status":"unknown","undeveloped":false,"uninstantiated":false,
            "cites":[{"path":"report","sha256":sha256_digest(b"ok")}]}],
        "links":[{"id":"L","kind":"supported_by","from":"G1","to":"Sn","claim_point":{"id":"CP","confidence":"Q"}},
            {"id":"LC","kind":"in_context_of","from":"G1","to":"C","defeated":true},
            {"id":"D","kind":"challenges","from":"G2","to":"LC"},
            {"id":"X","kind":"challenges","from":"K","to":"C"}],
        "authority_boundary":{"domain_acceptance":false,"external_authority":false}})
}

fn editor(dir: &tempfile::TempDir) -> std::result::Result<Editor, Box<dyn std::error::Error>> {
    std::fs::write(dir.path().join("report"), b"ok")?;
    Ok(Editor {
        root: RepositoryRoot::open_absolute(dir.path())?,
        key: "case.json".into(),
    })
}

#[test]
fn package_support_requires_each_dependent_solution_binding() -> Test {
    use critx_review::studio::CaseReader as _;
    use critx_wire::{Bytes, Key};

    let mut case = fixture();
    let goal = case.pointer("/nodes/0").ok_or("goal")?;
    let solution = case.pointer("/nodes/4").ok_or("solution")?;
    let mut nodes = json!([goal, goal, goal, solution, solution]);
    *nodes.pointer_mut("/1/id").ok_or("child")? = json!("G2");
    *nodes.pointer_mut("/2/id").ok_or("sibling")? = json!("G3");
    *nodes.pointer_mut("/4/id").ok_or("sibling solution")? = json!("Sn2");
    *nodes.pointer_mut("/4/evidence/path").ok_or("path")? = json!("other");
    *case.get_mut("nodes").ok_or("nodes")? = nodes;
    *case.get_mut("links").ok_or("links")? = json!([
        {"id":"L1","kind":"supported_by","from":"G1","to":"G2"},
        {"id":"L2","kind":"supported_by","from":"G1","to":"G3"},
        {"id":"L3","kind":"supported_by","from":"G2","to":"Sn"},
        {"id":"L4","kind":"supported_by","from":"G3","to":"Sn2"}
    ]);
    let bytes = serde_json::to_vec(&case)?;
    let path = Key::parse("pkg/case.json")?;
    for (report, bound) in [(None, false), (Some("stale"), false), (Some("ok"), true)] {
        let view = Reader.inspect(&path, &bytes, &|key| match key.as_str() {
            "pkg/report" => report.map(|text| Bytes::of(key.clone(), text.as_bytes())),
            "pkg/other" => Some(Bytes::of(key.clone(), b"ok")),
            _ => None,
        })?;
        assert_eq!(
            view.model.get("binding_gaps"),
            Some(&json!(u8::from(!bound)))
        );
        let affected = if bound {
            json!([])
        } else {
            json!(["G1", "G2"])
        };
        assert_eq!(view.model.get("unbound_goals"), Some(&affected));
        assert_eq!(view.model.pointer("/impact/complete"), Some(&json!(bound)));
        assert_eq!(
            view.model.pointer("/impact/support"),
            Some(&json!({"G1":bound,"G2":bound,"G3":true}))
        );
    }
    Ok(())
}

#[test]
fn successor_keeps_all_bindings_defeats_and_undecided_counter_goals() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let case = fixture();
    let bytes = serde_json::to_vec(&case)?;
    let add = json!([{"op":"add","id":"G3","kind":"goal","claim_kind":"observed","statement":"Both limits","link":"L3","parent":"G1"}]);
    let edit = host.preview(&bytes, &add.to_string(), false)?;
    let next: Value = serde_json::from_str(&edit.text)?;
    assert_eq!(
        next.pointer("/case/revision"),
        Some(&json!({"number":3,"predecessor_sha256":sha256_digest(&bytes)}))
    );
    for path in ["/nodes/4", "/nodes/5", "/nodes/3", "/authority_boundary"] {
        assert_eq!(
            next.pointer(path),
            Some(case.pointer(path).ok_or("fixture")?)
        );
    }
    assert_eq!(
        next.pointer("/links/4/claim_point"),
        Some(case.pointer("/links/0/claim_point").ok_or("point")?)
    );
    assert_eq!(edit.impact.get("defeated_links"), Some(&json!(["LC"])));
    assert_eq!(
        edit.impact.pointer("/challenges/1/status"),
        Some(&json!("open"))
    );
    assert_eq!(edit.impact.pointer("/support/G1"), Some(&json!(false)));
    assert_eq!(next.pointer("/nodes/6/undeveloped"), Some(&json!(true)));
    std::fs::write(dir.path().join("report"), b"different")?;
    assert!(host.check(edit.text.as_bytes()).is_err());
    Ok(())
}

#[test]
fn deletion_requires_resolving_dependents_and_never_orphans_children() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    for (id, dependency) in [
        ("C", "D"),
        ("LC", "D"),
        ("Q", "CP"),
        ("L", "Q"),
        ("G1", "root"),
    ] {
        let answer = host.preview(&bytes, &json!([{"op":"remove","id":id}]).to_string(), false);
        assert!(
            answer.is_err_and(|e| e.message.contains(dependency)),
            "{id}"
        );
    }
    let answer = host.preview(
        &bytes,
        r#"[{"op":"remove","id":"Q","clear_confidence":true}]"#,
        false,
    )?;
    assert!(
        answer
            .changes
            .iter()
            .any(|s| s.contains("claim_point") && s.contains("CP"))
    );
    assert!(
        host.preview(&bytes, r#"[{"op":"remove_module","id":"M"}]"#, false)
            .is_err()
    );
    Ok(())
}

#[test]
fn move_between_inferences_preserves_the_shared_point_and_named_module() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    let add = r#"[
      {"op":"add","kind":"goal","claim_kind":"design_goal","parent":"G1","link":"L3","id":"G3","statement":"Subclaim"},
      {"op":"add","kind":"away_goal","parent":"G1","link":"L4","id":"AG","statement":"Imported","away":{"module":"M","goal":"Top"}}
    ]"#;
    let edit = host.preview(&bytes, add, false)?;
    let moved = host.preview(
        edit.text.as_bytes(),
        r#"[{"op":"move","id":"L4","from":"G3","to":"AG"}]"#,
        false,
    )?;
    let result = host.checked(moved.text.as_bytes())?;
    let point = result.claim_points.first().ok_or("lost claim point")?;
    assert_eq!(point.targets, ["L", "L3"]);
    assert_eq!(point.confidence, "Q");
    assert_eq!(
        result
            .document
            .nodes
            .last()
            .and_then(|n| n.away.as_ref())
            .and_then(|a| a.goal.as_deref()),
        Some("Top")
    );
    assert!(
        host.preview(
            moved.text.as_bytes(),
            r#"[{"op":"connect","id":"Loop","kind":"supported_by","from":"G3","to":"G1"}]"#,
            false
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn untrusted_changes_cannot_invent_evidence_or_claim_support() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    for change in [
        json!({"op":"write_file","path":"report"}),
        json!({"op":"update","id":"G1","statement":"Done","status":"supported"}),
        json!({"op":"remove","id":"C","unexpected":true}),
        json!({"op":"add","id":"Forged","kind":"solution","statement":"Fake","parent":"G1","link":"L2","evidence":fixture().pointer("/nodes/4/evidence")}),
        json!({"op":"move","id":"X","from":"K","to":"Sn"}),
    ] {
        let proposal = json!({"base":sha256_digest(&bytes),"changes":[change]});
        assert!(host.preview(&bytes, &proposal.to_string(), true).is_err());
    }
    for malformed in [r#"[{"op":"remove","id":"Sn","id":"K"}]"#, "[]", "{}"] {
        assert!(host.preview(&bytes, malformed, false).is_err());
    }
    let oversized = vec![json!({"op":"remove","id":"K"}); 17];
    assert!(
        host.preview(&bytes, &serde_json::to_string(&oversized)?, false)
            .is_err()
    );
    Ok(())
}

fn agent_preview(
    host: &Editor,
    bytes: &[u8],
    changes: &Value,
) -> Result<critx_review::studio::ArgumentEdit> {
    let proposal = json!({"base":sha256_digest(bytes),"changes":changes});
    host.preview(bytes, &proposal.to_string(), true)
}

#[test]
fn joint_removal_checks_only_surviving_references() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let mut case = fixture();
    case.pointer_mut("/nodes/5")
        .and_then(Value::as_object_mut)
        .ok_or("context")?
        .insert(
            "claim_point".into(),
            json!({"id":"ContextPoint","confidence":"Q"}),
        );
    let bytes = serde_json::to_vec(&case)?;
    for selection in [["C", "Q", "Sn", "G2", "K"], ["K", "G2", "Sn", "Q", "C"]] {
        let changes = selection.map(|id| json!({"op":"remove","id":id}));
        let edit = host.preview(&bytes, &serde_json::to_string(&changes)?, false)?;
        let result = host.checked(edit.text.as_bytes())?;
        assert_eq!(result.document.links, []);
        assert_eq!(result.undeveloped_goals, ["G1"]);
        assert!(result.claim_points.is_empty());
        assert!(agent_preview(&host, &bytes, &json!(changes)).is_err());
    }
    for (selection, owner) in [(["Sn", "Q"], "ContextPoint"), (["G2", "C"], "X")] {
        let changes = selection.map(|id| json!({"op":"remove","id":id}));
        assert!(
            host.preview(&bytes, &serde_json::to_string(&changes)?, false)
                .is_err_and(|e| e.message.contains(owner))
        );
    }
    Ok(())
}

#[test]
fn proposals_cannot_reuse_node_or_relation_ids_even_after_incident_removal() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    let add = |id, link| json!({"op":"add","kind":"context","id":id,"link":link,"statement":"Conditions","parent":"G1"});
    let remove = |id| json!({"op":"remove","id":id});
    for changes in [
        json!([add("G2", "New"), remove("G2")]),
        json!([remove("G2"), add("G2", "New")]),
        json!([remove("G2"), add("New", "D")]),
        json!([add("New", "New")]),
        json!([add("L", "New")]),
        json!([add("New", "C")]),
        json!([add("A", "B"), remove("A"), add("B", "A")]),
        json!([add("A","B"),{"op":"connect","id":"B","kind":"in_context_of","from":"G2","to":"A"},remove("B")]),
    ] {
        for answer in [
            host.preview(&bytes, &changes.to_string(), false),
            agent_preview(&host, &bytes, &changes),
        ] {
            assert!(
                answer.is_err_and(|e| e.message.contains("fresh")),
                "{changes}"
            );
        }
    }
    Ok(())
}

#[test]
fn agent_cannot_borrow_a_bound_branch_or_extend_a_shared_point() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    let add = json!({"op":"add","kind":"goal","id":"New","claim_kind":"design_goal","parent":"G1","statement":"Check high limit","link":"NewLeg"});
    let manual = host.preview(&bytes, &json!([add]).to_string(), false)?;
    assert!(agent_preview(&host, &bytes, &json!([add])).is_err());
    let bytes = manual.text.as_bytes();
    for changes in [
        json!([{"op":"move","id":"L","from":"New","to":"Sn"}]),
        json!([{"op":"move","id":"LC","from":"New","to":"C"}]),
        json!([{"op":"move","id":"NewLeg","from":"G2","to":"New"},{"op":"remove","id":"New"}]),
        json!([{"op":"update","id":"Q","statement":"Reassigned"}]),
        json!([{"op":"remove","id":"New"}]),
    ] {
        assert!(
            agent_preview(&host, bytes, &changes).is_err_and(|e| e.message.contains("restricted")),
            "{changes}"
        );
    }
    let legal = json!([
        {"op":"add","kind":"context","id":"Draft","link":"A","parent":"G1","statement":"Limits"},
        {"op":"connect","kind":"in_context_of","id":"B","from":"K","to":"Draft"},
        {"op":"move","id":"A","from":"G2","to":"Draft"},
        {"op":"remove","id":"B"}
    ]);
    let result = agent_preview(&host, bytes, &legal)?;
    assert!(
        result
            .changes
            .iter()
            .any(|row| row.contains("G2") && row.contains("Draft"))
    );
    Ok(())
}

#[test]
fn agent_can_draft_but_not_rewrite_a_bound_qualifier() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    let bytes = serde_json::to_vec(&fixture())?;
    let draft = agent_preview(
        &host,
        &bytes,
        &json!([
            {"op":"add","kind":"assumption","id":"A","link":"LA","parent":"G1","statement":"Ordered limits."},
            {"op":"update","id":"A","statement":"Ordered limits in whole degrees."}
        ]),
    )?;
    let original = draft.text.as_bytes();
    let update = json!([{"op":"update","id":"A","statement":"Any limits."}]);
    let manual = host.preview(original, &update.to_string(), false)?;
    let revised = host.checked(manual.text.as_bytes())?;
    assert!(
        revised
            .document
            .nodes
            .iter()
            .any(|n| n.id == "A" && n.statement == "Any limits.")
    );
    for changes in [
        update,
        json!([{"op":"remove","id":"A"}]),
        json!([{"op":"move","id":"LA","from":"G2","to":"A"}]),
    ] {
        assert!(
            agent_preview(&host, original, &changes)
                .is_err_and(|e| e.message.contains("restricted")),
            "{changes}"
        );
    }
    Ok(())
}

#[test]
fn reopened_challenge_revokes_target_support_not_counter_evidence() -> Test {
    let dir = tempfile::tempdir()?;
    let host = editor(&dir)?;
    for target in ["G1", "L"] {
        let mut case = fixture();
        let mut root = case.pointer("/nodes/0").ok_or("root")?.clone();
        *root.get_mut("status").ok_or("status")? = json!("supported");
        let mut counter = case
            .pointer("/nodes/1")
            .and_then(Value::as_object)
            .ok_or("counter")?
            .clone();
        counter.insert("defeated".into(), json!(true));
        let solution = case.pointer("/nodes/4").ok_or("solution")?;
        let mut rebuttal = solution.clone();
        *rebuttal.get_mut("id").ok_or("id")? = json!("Rebuttal");
        *case.get_mut("nodes").ok_or("nodes")? = json!([root, counter, solution, rebuttal]);
        *case.get_mut("links").ok_or("links")? = json!([
            {"id":"L","kind":"supported_by","from":"G1","to":"Sn"},
            {"id":"Against","kind":"challenges","from":"G2","to":target},
            {"id":"Reply","kind":"challenges","from":"Rebuttal","to":"G2"}
        ]);
        let bytes = serde_json::to_vec(&case)?;
        let before = host.checked(&bytes)?;
        assert_eq!(before.goal_support.get("G1"), Some(&true));
        assert_eq!(
            before.challenges.first().ok_or("challenge")?.status,
            "defeated"
        );
        let add = json!([{"op":"add","kind":"goal","id":"Gap","parent":"G2","link":"New","statement":"Counterclaim","claim_kind":"observed"}]);
        let edit = host.preview(&bytes, &add.to_string(), false)?;
        let next: Value = serde_json::from_str(&edit.text)?;
        assert_eq!(
            edit.impact.pointer("/challenges/0/status"),
            Some(&json!("open"))
        );
        assert_eq!(edit.impact.pointer("/support/G1"), Some(&json!(false)));
        assert_eq!(next.pointer("/nodes/0/status"), Some(&json!("in_progress")));
        assert_eq!(next.pointer("/nodes/3/status"), Some(&json!("supported")));
        assert!(agent_preview(&host, &bytes, &add).is_err());
    }
    Ok(())
}
