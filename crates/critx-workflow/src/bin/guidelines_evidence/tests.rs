use super::*;
use critx_wire::{Digest, sha256_hex};
use serde_json::{Value, json};

fn argument(revision: u32) -> Value {
    let mut nodes = vec![];
    let mut links = vec![];
    for id in ["G1", "G3", "G4", "G5"] {
        nodes.push(json!({"id":id,"kind":"goal","status":"supported","undeveloped":false,
            "uninstantiated":false,"statement":format!("Check {id} holds."),"claim_kind":"design_goal"}));
    }
    for (goal, id, path) in [
        ("G3", "Sn3", ASSESSMENT),
        ("G4", "Sn4", ASSESSMENT),
        ("G5", "Sn5", DOUBLE),
    ] {
        nodes.push(json!({"id":id,"kind":"solution","statement":"The local check passed.","status":"supported",
            "undeveloped":false,"uninstantiated":false,"evidence":{"path":path,
            "sha256":Digest::from_bytes(path.as_bytes()),"kind":"observed","dimension":"evidence_linked",
            "class":"technical_check","property":format!("Check {goal} holds.")}}));
        links.push(json!({"id":format!("L-{id}"),"kind":"supported_by","from":goal,"to":id}));
    }
    for goal in ["G3", "G4", "G5"] {
        links.push(json!({"id":format!("L-{goal}"),"kind":"supported_by","from":"G1","to":goal}));
    }
    let previous = (revision > 1).then(|| Digest::from_bytes(b"preceding case"));
    json!({"format":"critx.assurance-case/2", "case":{"id":"critx-guidelines","root_goal":"G1",
        "title":"Guidelines", "subject":"old version","modules":[],
        "revision":{"number":revision,"predecessor_sha256":previous}}, "nodes":nodes, "links":links,
        "authority_boundary":{"domain_acceptance":false,"external_authority":false}})
}

#[test]
fn version_change_hashes_the_exact_prior_before_updating_the_subject() -> Result<()> {
    let mut prior = pretty(&argument(9))?;
    prior.extend_from_slice(b" \r\n");
    let renewal = case::Renewal::new(&prior, "2.0.0")?;
    let detached: Value = serde_json::from_slice(&renewal.detached)?;
    assert_eq!(
        detached.pointer("/case/revision"),
        Some(&json!({"number":10,"predecessor_sha256":Digest::from_bytes(&prior)}))
    );
    assert_eq!(
        detached.pointer("/case/subject").and_then(Value::as_str),
        Some("The CritX development guidelines, version 2.0.0, as bound by cert-input.json")
    );
    let remaining = detached
        .get("links")
        .and_then(Value::as_array)
        .ok_or("links")?;
    assert_eq!(remaining.len(), 3);
    assert!(
        remaining
            .iter()
            .all(|l| l.get("from") == Some(&json!("G1")))
    );
    assert_eq!(
        detached.pointer("/nodes/0/status"),
        Some(&json!("in_progress"))
    );
    assert_eq!(detached.pointer("/nodes/1/undeveloped"), Some(&json!(true)));
    let predecessor = Digest::from_bytes(&renewal.detached);
    let restored: Value = serde_json::from_slice(&renewal.finish(b"assessment", b"trees")?)?;
    assert_eq!(
        restored.pointer("/case/revision"),
        Some(&json!({"number":11, "predecessor_sha256":predecessor}))
    );
    assert_eq!(
        restored.pointer("/case/subject"),
        detached.pointer("/case/subject")
    );
    assert_eq!(restored.get("links"), argument(9).get("links"));
    assert_eq!(
        restored
            .pointer("/nodes/4/evidence/sha256")
            .and_then(Value::as_str),
        Some(Digest::from_bytes(b"assessment").as_str())
    );
    assert_eq!(
        restored
            .pointer("/nodes/6/evidence/sha256")
            .and_then(Value::as_str),
        Some(Digest::from_bytes(b"trees").as_str())
    );
    Ok(())
}

#[test]
fn fresh_measurements_do_not_answer_an_objection() -> Result<()> {
    let mut prior = argument(9);
    *prior.pointer_mut("/nodes/0/status").ok_or("root")? = json!("in_progress");
    *prior.pointer_mut("/nodes/3/status").ok_or("goal")? = json!("challenged");
    let doubt = json!({"id":"CG1","kind":"goal","status":"planned","claim_kind":"hypothesis",
        "undeveloped":true,"uninstantiated":false,"statement":"The two builds read the same undeclared source."});
    let attack = json!({"id":"L-CG1","kind":"challenges","from":"CG1","to":"G5"});
    prior
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("nodes")?
        .push(doubt.clone());
    prior
        .get_mut("links")
        .and_then(Value::as_array_mut)
        .ok_or("links")?
        .push(attack.clone());
    let renewal = case::Renewal::new(&pretty(&prior)?, "1.2.0")?;
    let detached = serde_json::from_slice::<Value>(&renewal.detached)?;
    let revised = serde_json::from_slice::<Value>(&renewal.finish(b"new check", b"new trees")?)?;
    for doc in [detached, revised] {
        assert_eq!(doc.pointer("/nodes/3/status"), Some(&json!("challenged")));
        assert_eq!(
            doc.get("nodes")
                .and_then(Value::as_array)
                .and_then(|v| v.last()),
            Some(&doubt)
        );
        assert_eq!(
            doc.get("links")
                .and_then(Value::as_array)
                .and_then(|v| v.last()),
            Some(&attack)
        );
    }
    for target in ["Sn5", "L-Sn5"] {
        *prior.pointer_mut("/links/6/to").ok_or("challenge target")? = json!(target);
        if target == "Sn5" {
            *prior.pointer_mut("/nodes/6/status").ok_or("solution")? = json!("challenged");
        } else {
            *prior.pointer_mut("/nodes/6/status").ok_or("solution")? = json!("supported");
        }
        let bytes = pretty(&prior)?;
        assert!(critx_cert::assurance_case::examine(CASE, &bytes, &|_| None).structure_ok());
        assert!(case::Renewal::new(&bytes, "1.2.0").is_err());
    }
    Ok(())
}

#[test]
fn reviewed_draft_must_continue_the_exact_original() -> Result<()> {
    let mut prior = pretty(&argument(1))?;
    prior.push(b'\n');
    let mut draft = argument(2);
    *draft
        .pointer_mut("/case/revision/predecessor_sha256")
        .ok_or("pin")? = json!(Digest::from_bytes(&prior));
    case::check_successor(&prior, &pretty(&draft)?)?;
    for (pointer, value) in [
        ("/case/revision/number", json!(3)),
        ("/case/id", json!("different")),
        (
            "/case/revision/predecessor_sha256",
            json!(Digest::from_bytes(&pretty(&argument(1))?)),
        ),
        ("/authority_boundary/domain_acceptance", json!(true)),
    ] {
        let mut bad = draft.clone();
        *bad.pointer_mut(pointer).ok_or("field")? = value;
        assert!(case::check_successor(&prior, &pretty(&bad)?).is_err());
    }
    Ok(())
}

#[test]
fn incomplete_is_distinct_from_failed_or_unexamined() -> Result<()> {
    use critx_cert::{Obligation, Outcome, Purpose};
    let row = |criterion: &str, outcome| Obligation {
        criterion: criterion.into(),
        outcome,
        target: CASE.into(),
        required: true,
        check: None,
        reason: criterion.into(),
        evidence: Vec::new(),
        judged: None,
        finding: None,
    };
    let gap = row("completeness", Outcome::Unknown);
    let goal = row("unsupported-goal", Outcome::Unknown);
    let rows = [gap.clone(), goal];
    tools::check_rows(Purpose::Analyze, &rows, true)?;
    let error = tools::check_rows(Purpose::Assess, &rows, true)
        .err()
        .ok_or("assessment accepted an open case")?;
    assert!(error.to_string().starts_with("CERT assess: completeness"));
    let error = tools::check_rows(Purpose::Analyze, &rows, false)
        .err()
        .ok_or("analysis passed an unknown result")?;
    assert!(error.to_string().contains(": unknown (completeness)"));
    let failed = row("structure", Outcome::Fail);
    let error = tools::check_rows(Purpose::Analyze, &[failed], false)
        .err()
        .ok_or("analysis passed a failed obligation")?;
    assert_eq!(
        error.to_string(),
        format!("CERT analyze: structure at {CASE}: fail (structure)")
    );
    for bad in [
        row("completeness", Outcome::Pass),
        row("structure", Outcome::Fail),
        row("evidence-binding", Outcome::Unknown),
        row("unsupported-goal", Outcome::NotChecked),
    ] {
        assert!(tools::check_rows(Purpose::Analyze, &[gap.clone(), bad], true).is_err());
    }
    Ok(())
}

#[test]
fn refuses_exhausted_revision_and_misrouted_solution() -> Result<()> {
    assert!(case::Renewal::new(&pretty(&argument(u32::MAX - 1))?, "1").is_err());
    let mut case = argument(1);
    *case.pointer_mut("/links/2/to").ok_or("missing link")? = json!("Sn4");
    assert!(case::Renewal::new(&pretty(&case)?, "1").is_err());
    Ok(())
}

#[test]
fn fresh_destination_and_independent_tool_pin_are_required() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let source = root.join("export");
    fs::create_dir(&source)?;
    assert!(fresh(&source, &source.join("out")).is_err());
    assert!(!source.join("out").exists());
    assert!(fresh(&source, &root).is_err());
    let tool = root.join("tool");
    fs::write(&tool, "wrong")?;
    assert!(tools::verify(&tool, &sha256_hex(b"right"), &source).is_err());
    Ok(())
}

#[test]
fn rejects_same_size_byte_differences_and_extra_empty_directories() -> Result<()> {
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    for root in [&a, &b] {
        fs::create_dir(root.path().join("agents"))?;
        fs::write(root.path().join("agents/all.txt"), b"rules")?;
        fs::write(root.path().join("index.html"), b"guide")?;
    }
    let mut multi = vec![b'a'; 8193];
    for root in [&a, &b] {
        fs::write(root.path().join("page"), &multi)?;
    }
    let entries = tools::compare(a.path(), b.path())?;
    assert!(entries.contains(&Bytes::of(Key::parse("page")?, &multi)));
    *multi.last_mut().ok_or("missing byte")? = b'b';
    fs::write(b.path().join("page"), &multi)?;
    assert!(tools::compare(a.path(), b.path()).is_err());
    fs::write(a.path().join("page"), &multi)?;
    fs::write(b.path().join("index.html"), b"other")?;
    assert!(tools::compare(a.path(), b.path()).is_err());
    fs::write(b.path().join("index.html"), b"guide")?;
    fs::create_dir(b.path().join("extra"))?;
    assert!(tools::compare(a.path(), b.path()).is_err());
    Ok(())
}

#[test]
fn inclusive_file_limit_and_link_refusal() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("image.svg");
    let bytes = Limits::default().artifacts.max_file_bytes;
    let image = fs::File::create(&file)?;
    image.set_len(bytes)?;
    assert_eq!(
        source::tree(root.path())?.get("image.svg"),
        Some(&Some(bytes))
    );
    image.set_len(bytes + 1)?;
    assert!(source::tree(root.path()).is_err());
    #[cfg(unix)]
    {
        image.set_len(0)?;
        std::os::unix::fs::symlink(&file, root.path().join("alias"))?;
        assert!(source::tree(root.path()).is_err());
    }
    Ok(())
}
