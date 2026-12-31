use super::*;
use std::fs;

struct CheckFixture {
    path: Key,
    cat: Key,
    policy: Key,
    output: Key,
    plan: RecordRef,
    pin: RecordRef,
    signer: ed25519_dalek::SigningKey,
}

fn frozen_check(d: &tempfile::TempDir, root: &RepositoryRoot) -> Result<CheckFixture> {
    let path = Key::parse("repo/src/lib.rs")?;
    fs::create_dir_all(d.path().join("repo/src"))?;
    fs::write(d.path().join(path.as_str()), b"A")?;
    let cat = Key::parse("tools/json-syntax.toml")?;
    let policy = Key::parse("tools/no-error-findings.policy.json")?;
    let def = critx_runners::catalog::entry(cat.as_str())?;
    fs::create_dir(d.path().join("tools"))?;
    fs::create_dir(d.path().join(".critx"))?;
    let signer = ed25519_dalek::SigningKey::from_bytes(&[17; 32]);
    let key = canonical_json_bytes(
        &json!({"format":"critx.review-key/1","actor":"reviewer","ed25519":signer.verifying_key().to_bytes()}),
    )?;
    let pin = bind(Key::parse("review-key.json")?, &key, "critx.review-key/1");
    fs::write(d.path().join(pin.key.as_str()), key)?;
    fs::write(
        d.path().join(".critx/workflow.json"),
        br#"{"catalog":["tools/json-syntax.toml"],"review_keys":["review-key.json"]}"#,
    )?;
    let pol = critx_runners::catalog::entry(policy.as_str())?;
    for (k, b) in [
        (cat.as_str(), def),
        (policy.as_str(), pol),
        (
            "critx-guidelines.lock",
            include_bytes!("../../../../../critx-guidelines.lock").as_slice(),
        ),
    ] {
        fs::write(d.path().join(k), b)?;
    }
    let mut plan = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/plan.json"
    ))?;
    *plan.pointer_mut("/scope/subjects").ok_or("missing scope")? =
        json!([Bytes::of(path.clone(), b"A")]);
    let output = Key::parse("stage-outputs/fixture/json-syntax/diagnostics")?;
    fs::create_dir_all(d.path().join("stage-outputs/fixture/json-syntax"))?;
    *plan
        .pointer_mut("/scope/outputs")
        .ok_or("missing outputs")? = json!([path, output]);
    plan.as_object_mut().ok_or("missing plan")?.insert("cells".into(), json!([{"id":"fixture","units":["document"],"suite":"json-syntax","features":[],"target":"linux"}]));
    *plan.get_mut("criteria").ok_or("missing criteria")? = json!([{"id":"AC-1","subject":path,"condition":"No error findings.","basis":"evidence","claim":{"property":"syntax","domain":"fixture","strength":"V2","targets":["linux"]},"checks":[{"id":"check","definition":Bytes::of(cat.clone(),def),"policy":bind(policy.clone(),pol,"critx-cert-policy/1"),"predicate":"no-error-findings"}]},
        {"id":"AC-2","subject":path,"condition":"The result is suitable.","basis":"owner","claim":"The result is suitable.","checks":[]}]);
    fs::write(d.path().join("plan.json"), canonical_json_bytes(&plan)?)?;
    commit_fixture(d.path())?;
    let authored = plan.clone();
    for field in ["definition", "policy"] {
        let mut bad = authored.clone();
        *bad.pointer_mut(&format!("/criteria/0/checks/0/{field}/key"))
            .ok_or("missing check binding")? = json!("not-selected.json");
        fs::write(d.path().join("plan.json"), bad.to_string())?;
        let Err(err) = prepare_checkouts(
            root,
            Work {
                profile: Some("mission".into()),
                source: Some("plan.json".into()),
                ..Default::default()
            },
            None,
            None,
        ) else {
            return Err("unselected check binding admitted".into());
        };
        assert_eq!(
            err.downcast_ref::<Located>()
                .ok_or("missing location")?
                .pointer,
            "/criteria/0/checks/0"
        );
    }
    fs::write(d.path().join("plan.json"), authored.to_string())?;
    let frozen = prepare_checkouts(
        root,
        Work {
            profile: Some("mission".into()),
            source: Some("plan.json".into()),
            ..Default::default()
        },
        None,
        None,
    )?;
    let plan: RecordRef =
        serde_json::from_value(frozen.get("plan").ok_or("missing frozen plan")?.clone())?;
    Ok(CheckFixture {
        path,
        cat,
        policy,
        output,
        plan,
        pin,
        signer,
    })
}

/// Synthetic stage receipts; decide needs the retained baseline even for the fixed delivery.
/// `consumer_cli::lifecycle_on_a_disposable_checkout` covers one inventory for 300 files.
#[test]
fn ac_01_4_fixed_input_supersedes_but_retains_divergent_attempts() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(d.path())?;
    let CheckFixture {
        path,
        cat,
        policy,
        output,
        plan,
        pin,
        signer,
    } = frozen_check(&d, &root)?;
    let def = critx_runners::catalog::entry(cat.as_str())?;
    let pol = critx_runners::catalog::entry(policy.as_str())?;
    fs::write(d.path().join(path.as_str()), b"B")?;
    let custody = journal::fixture_directory()?;
    let journal = critx_state::store::FileStore::open_objects(
        custody.path(),
        "chapter",
        critx_state::store::StoreKind::Mission,
    )?;
    let &(installed, profile) = protocol::BUILTIN_PROFILES
        .first()
        .ok_or("missing built-in profile")?;
    let installed = Key::parse(installed)?;
    let append = |w: &WorkHandle<'_>, id: &str, outcome: &str, code: u8| -> Result<RecordRef> {
        let source = fs::read(d.path().join(path.as_str()))?;
        let inputs = Bodies::from([
            (path.clone(), source.clone()),
            (cat.clone(), def.to_vec()),
            (policy.clone(), pol.to_vec()),
            (installed.clone(), profile.to_vec()),
        ]);
        let ir = w.0.view(&inputs)?;
        // Only the replay reports a pass regardless of the bytes.
        let results = if id == "second" || serde_json::from_slice::<Value>(&source).is_ok() {
            json!([])
        } else {
            json!([{"ruleId":"syntax","level":"error","message":{"text":"Invalid JSON"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":path}}}]}])
        };
        let body = canonical_json_bytes(
            &json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":"json-syntax"}},"invocations":[{"executionSuccessful":true}],"results":results}]}),
        )?;
        fs::write(d.path().join(output.as_str()), &body)?;
        let rk = Key::parse("runner.json")?;
        let run = json!({"work_id":"chapter","id":id,"revision":1,"activity":"check","role":"verify","target":"linux","cell_id":"fixture","stage_id":"json-syntax","plan":plan,"inputs":ir,"outcome":outcome,"outputs":[Bytes::of(output.clone(),&body)],"selection":{"catalog_entry":cat,"policy":policy,"parameters":{},"reader":{"id":"sarif@2.1.0","version":"0.2.0","build":"critx-cert@0.2.0"},"features":[],"subjects":{"source":[path]},"inputs":{"source":[path]},"scan_subjects":[path],"required_outputs":["diagnostics"]},"tool_receipt":{"tool":{"id":"check","version":"1","sha256":critx_wire::sha256_hex(b"fixture")},"argv":critx_runners::catalog::tool("json-syntax")?.argv,"configuration":{},"inputs":{"source":[path]},"outputs":{"diagnostics":[output]},"termination":{"code":code},"coverage":["fixture"],"omissions":[]},"native":[bind(rk.clone(),b"receipt","fixture.runner/1")]});
        let reference = w.append_run(
            serde_json::from_value(run)?,
            Bodies::from([(output.clone(), body), (rk, b"receipt".to_vec())]),
            inputs,
        )?;
        journal.put_immutable(
            &format!("runner-stages/{}.json", reference.sha256),
            &canonical_json_bytes(&reference)?,
        )?;
        Ok(reference)
    };
    {
        let mut w = open(&root, "chapter")?;
        w.attach_journal(&journal)?;
        fs::write(d.path().join("build-output.txt"), b"new native key")?;
        assert_eq!(w.0.list("run")?.len(), 0);
        assert!(
            w.dispatch_basis()
                .is_err_and(|e| !e.to_string().contains("scope grew"))
        );
        fs::create_dir(d.path().join("policies"))?;
        fs::write(d.path().join("policies/new"), b"grown scope")?;
        assert!(
            w.dispatch_basis()
                .is_err_and(|e| e.to_string().contains("scope grew"))
        );
        append(&w, "first", "failed", 1)?;
        append(&w, "second", "completed", 0)?;
    }
    check_journal_and_routes(&root, &plan, &path)?;
    check_divergent_inputs(&root, &path, &journal)?;
    let fixed = br#""B""#;
    fs::write(d.path().join(path.as_str()), fixed)?;
    let success = {
        let mut w = open(&root, "chapter")?;
        w.attach_journal(&journal)?;
        append(&w, "fixed", "completed", 0)?
    };
    check_stale_definition(&root, &cat, &installed, &journal)?;
    fs::write(d.path().join(cat.as_str()), def)?;
    let file = d.path().join(path.as_str());
    fs::write(&file, b"A")?;
    check_substituted_delivery(&root, &journal)?;
    fs::write(&file, fixed)?;
    attest_fixed_delivery(&root, &journal, &signer, &pin)?;
    let now = decide_check(&root, Some(&journal))?;
    check_fixed_results(&root, &path, &success, &now, fixed)?;
    check_omitted_baseline(&root, &journal)
}

fn check_omitted_baseline(
    root: &RepositoryRoot,
    journal: &critx_state::store::FileStore,
) -> Result<()> {
    let work = open(root, "chapter")?;
    let original = work
        .0
        .key(&format!("blobs/{}", critx_wire::sha256_hex(b"A")))?;
    let decisions = work.0.list("decision")?;
    drop(work);
    fs::remove_file(root.resolve(Path::new(original.as_str()))?)?;
    let refused = decide_response(root, Some(journal));
    assert_eq!(refused.get("ok"), Some(&json!(false)), "{refused}");
    assert_eq!(refused.pointer("/error/where/key"), Some(&json!(original)));
    assert!(
        refused
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("artifact not supplied")),
        "{refused}"
    );
    assert_eq!(open(root, "chapter")?.0.list("decision")?, decisions);
    Ok(())
}

fn check_substituted_delivery(
    root: &RepositoryRoot,
    journal: &critx_state::store::FileStore,
) -> Result<()> {
    let wrong = decide_check(root, Some(journal))?;
    assert_eq!(wrong.pointer("/results/AC-1/status"), Some(&json!("unmet")));
    let support = wrong
        .pointer("/results/AC-1/support")
        .and_then(Value::as_array)
        .ok_or("missing support")?;
    assert!(
        support
            .iter()
            .all(|r| r.get("format") == Some(&json!("critx.examination/1"))),
        "{wrong}"
    );
    Ok(())
}

fn decide_check(
    root: &RepositoryRoot,
    journal: Option<&critx_state::store::FileStore>,
) -> Result<Value> {
    let response = decide_response(root, journal);
    assert_eq!(response.get("ok"), Some(&json!(true)), "{response}");
    response
        .get("result")
        .cloned()
        .ok_or("missing decision".into())
}

fn decide_response(
    root: &RepositoryRoot,
    journal: Option<&critx_state::store::FileStore>,
) -> Value {
    execute_in_session(
        root,
        Operation::Decide {
            work: "chapter".into(),
            owner: None,
        },
        None,
        None,
        journal.map(|journal| ReviewSession { journal }).as_ref(),
    )
}

fn check_journal_and_routes(root: &RepositoryRoot, plan: &RecordRef, path: &Key) -> Result<()> {
    let work = open(root, "chapter")?;
    let (planned, p) = work.plan()?;
    assert_eq!(&planned, plan);
    assert_eq!(
        work.baseline()?.get(path).map(Vec::as_slice),
        Some(b"A".as_slice())
    );
    let dir = root.canonical_path().join(".critx/work/chapter/run");
    fs::write(dir.join(".tmp-interrupted"), b"partial")?;
    assert_eq!(work.0.list("run")?.len(), 2);
    fs::write(dir.join("unexpected"), b"invalid")?;
    assert!(
        work.0
            .list("run")
            .is_err_and(|e| e.to_string().contains("unexpected"))
    );
    fs::remove_file(dir.join("unexpected"))?;
    assert!(
        work.records()?
            .iter()
            .filter(|r| matches!(r, WorkRecord::Stage(_, Record::Run(_), _)))
            .all(WorkRecord::journaled)
    );
    let actual = work.baseline()?;
    let agent = json!({"provider":"p","model":"a","family":"f","family_map":Bytes::of(Key::parse("map")?,b"{}")});
    let mut routed = p.clone();
    routed.routes = Some(serde_json::from_value(
        json!([{ "subject":"plan","author":"author","reviewer":"critic"},{"subject":"delivery","author":agent,"reviewer":agent}]),
    )?);
    let mut mixed = routed.clone();
    let mut second = agent.clone();
    *second.get_mut("model").ok_or("missing model")? = json!("b");
    mixed.routes = Some(serde_json::from_value(json!([
        {"subject":"delivery","author":"author","reviewer":agent},
        {"subject":"delivery","author":"author","reviewer":second},
        {"subject":"delivery","author":"author","reviewer":"editor"}
    ]))?);
    let fixture = protocol::review::decode(
        include_bytes!("../../../../critx-review/tests/fixtures/review-r1.json"),
        &Limits::default(),
    )?;
    let unit = fixture.units.last().ok_or("missing unit")?;
    let mut notes = review::ReviewNotes::default();
    assert!(!notes.missed_route(
        unit,
        &mixed,
        [&json!({"basis":"admitted-dispatch","model":"fallback"})].into_iter()
    ));
    assert!(notes.missed_route(
        unit,
        &mixed,
        [&json!({"identity_source":"effective-account"})].into_iter()
    ));
    notes.account_reason("editor");
    let message = notes.reason.ok_or("missing route instructions")?;
    assert!(
        message.contains("repo/draft.md: bytes 2–10: dispatch the planned reviewer: p/a or p/b.")
    );
    assert!(message.contains("The route names editor."));
    assert!(review::planned_agent(&routed, "p", "a"));
    assert!(!review::planned_agent(&routed, "p", "fallback"));
    for (rule, admitted) in [("risk_class", false), ("delivered_review_family", true)] {
        routed.tailorings = Some(serde_json::from_value(json!([{
            "rule":rule, "scope":routed.scope.outputs, "reason":"J-TEST: Separate fixture sessions",
            "owner_ref":plan, "revisit":"When either fixture route changes"
        }]))?);
        assert_eq!(plan::conflicts(&routed, &actual)?.is_empty(), admitted);
    }
    let mut absent = actual.clone();
    absent.remove(&plan.key);
    let Err(error) = plan::conflicts(&routed, &absent) else {
        return Err("missing owner basis admitted".into());
    };
    assert_eq!(
        error
            .downcast_ref::<Located>()
            .ok_or("missing location")?
            .pointer,
        "/tailorings/0/owner_ref"
    );
    assert!(
        work.records()?
            .iter()
            .any(|r| matches!(r,WorkRecord::Stage(rr,Record::Plan(_),_) if rr==plan))
    );
    Ok(())
}

fn check_divergent_inputs(
    root: &RepositoryRoot,
    path: &Key,
    journal: &critx_state::store::FileStore,
) -> Result<()> {
    let decision = decide_check(root, None)?;
    assert_eq!(decision.get("state"), Some(&json!("blocked")));
    assert_eq!(decision.pointer("/results/AC-1/support"), Some(&json!([])));
    let again = decide_check(root, None)?;
    assert_ne!(decision.get("id"), again.get("id"));
    let w = Store::open(root, "chapter", false)?;
    let (k, p) = w.latest_plan()?;
    let mut delivery = Bodies::from([(k.clone(), w.read(&k)?), (path.clone(), b"B".to_vec())]);
    assert!(collect(&w, &k, &p, &mut delivery, "unattached", None)?.is_none());
    let other = journal::fixture_directory()?;
    let other = critx_state::store::FileStore::open_objects(
        other.path(),
        "chapter",
        critx_state::store::StoreKind::Mission,
    )?;
    assert!(collect(&w, &k, &p, &mut delivery, "no-publications", Some(&other))?.is_none());
    drop(w);
    let unchanged = decide_check(root, Some(journal))?;
    assert_eq!(
        unchanged.pointer("/results/AC-1/status"),
        Some(&json!("unmet"))
    );
    // An unmet result retains the examination that explains it, not a supporting run.
    let support: Vec<RecordRef> = serde_json::from_value(
        unchanged
            .pointer("/results/AC-1/support")
            .ok_or("missing support")?
            .clone(),
    )?;
    let [examination] = support.as_slice() else {
        return Err("expected the examination alone".into());
    };
    let bytes = Store::open(root, "chapter", false)?.read(&examination.key)?;
    assert_eq!(
        *examination,
        bind(examination.key.clone(), &bytes, "critx.examination/1")
    );
    let exam = critx_cert::Examination::decode(&bytes, &Limits::default())?;
    assert!(
        exam.obligations
            .iter()
            .any(|o| o.criterion == "recorded-stage"
                && o.outcome == critx_cert::Outcome::Fail
                && o.reason.starts_with("divergent"))
    );
    Ok(())
}

fn check_fixed_results(
    root: &RepositoryRoot,
    path: &Key,
    success: &RecordRef,
    now: &Value,
    fixed: &[u8],
) -> Result<()> {
    assert_eq!(
        now.get("state"),
        Some(&json!("awaiting_acceptance")),
        "{now}"
    );
    assert_eq!(
        now.pointer("/results/AC-1/status"),
        Some(&json!("accepted_on_evidence")),
        "{now}"
    );
    assert_eq!(now.pointer("/results/AC-2/status"), Some(&json!("pending")));
    let snapshot = serde_json::from_value(now.get("snapshot").ok_or("missing snapshot")?.clone())?;
    let work = open(root, "chapter")?;
    let view = work.view(&snapshot)?;
    if let Some(directory) = std::env::var_os("WORKFLOW_REVIEW_FIXTURES") {
        let directory = Path::new(&directory);
        let out = directory.join("stated-waiver");
        fs::create_dir_all(&out)?;
        let key = Path::new(snapshot.key.as_str());
        fs::copy(
            root.resolve(key)?,
            out.join(key.file_name().ok_or("missing inventory name")?),
        )?;
        for (key, bytes) in &view {
            let file = out.join(key.as_str());
            fs::create_dir_all(file.parent().ok_or("missing package directory")?)?;
            fs::write(file, bytes)?;
        }
        fs::write(
            directory.join("stated-waiver.decide.json"),
            canonical_json_bytes(&json!({"ok":true,"command":"decide","result":now}))?,
        )?;
    }
    assert_eq!(view.get(path).map(Vec::as_slice), Some(fixed));
    assert_eq!(
        work.baseline()?.get(path).map(Vec::as_slice),
        Some(b"A".as_slice())
    );
    for (id, outcome) in [
        ("first", "failed"),
        ("second", "completed"),
        ("fixed", "completed"),
    ] {
        let run = parse(
            view.get(&work.0.stage("run", id, 1)?)
                .ok_or("missing retained run")?,
        )?;
        assert_eq!(run.get("outcome"), Some(&json!(outcome)));
    }
    assert!(
        now.pointer("/results/AC-1/support")
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.contains(&json!(success)))
    );
    let id = now.get("id").and_then(Value::as_str).ok_or("decision id")?;
    let decision_key = work.0.stage("decision", id, 1)?;
    let Record::Decision(mut decision) = protocol::decode(
        protocol::Decision::FORMAT,
        &work.0.read(&decision_key)?,
        &Limits::default(),
    )?
    else {
        return Err("expected decision".into());
    };
    // Rebind a genuine inventory without the supporting run's output. Its attempt stays intact.
    let mut incomplete = view;
    let Record::Run(run) = protocol::decode(
        protocol::Run::FORMAT,
        &work.0.read(&success.key)?,
        &Limits::default(),
    )?
    else {
        return Err("expected supporting run".into());
    };
    let output = run.outputs.first().ok_or("missing fixture output")?;
    assert!(incomplete.remove(&output.key).is_some());
    decision.snapshot = work.0.view(&incomplete)?;
    let record = Record::Decision(decision);
    let sets = work.record_views(&record, &decision_key, &protocol::encode(&record)?)?;
    let mut views = protocol::BindingViews::default();
    for (id, bodies) in &sets {
        views.sets.insert(id.clone(), store::artifacts(bodies)?);
    }
    let refusal = protocol::validate(
        protocol::Decision::FORMAT,
        (ViewId::Delivery, &decision_key),
        &views,
        &Limits::default(),
    )
    .err()
    .ok_or("accepted a decision missing a supporting output")?;
    assert_eq!(refusal.code, critx_wire::Code::BindingMismatch);
    assert_eq!(refusal.key.as_ref(), Some(&success.key));
    assert_eq!(refusal.pointer, "/outputs/0");
    Ok(())
}

fn check_stale_definition(
    root: &RepositoryRoot,
    cat: &Key,
    installed: &Key,
    journal: &critx_state::store::FileStore,
) -> Result<()> {
    let d = root.canonical_path();
    let def = critx_runners::catalog::entry(cat.as_str())?;
    let profile = protocol::BUILTIN_PROFILES
        .first()
        .ok_or("missing profile")?
        .1;
    let saved = review::save(root, "chapter", None, false)?;
    let publication: RecordRef =
        serde_json::from_value(saved.get("review").ok_or("missing review")?.clone())?;
    let mut cited: protocol::review::Review = protocol::review::decode(
        &fs::read(d.join(publication.key.as_str()))?,
        &Limits::default(),
    )?;
    cited
        .evidence
        .push(protocol::review::Evidence::Raw(Bytes::of(cat.clone(), def)));
    let checkout_profile = b"checkout profile citation";
    let file = d.join(installed.as_str());
    fs::create_dir_all(file.parent().ok_or("missing profile directory")?)?;
    fs::write(file, checkout_profile)?;
    let citation = Bytes::of(installed.clone(), checkout_profile);
    let historical = Key::parse(&format!(
        ".critx/work/chapter/review-context/{}/{}",
        critx_wire::sha256_hex(installed.as_str().as_bytes()),
        citation.sha256
    ))?;
    cited
        .evidence
        .push(protocol::review::Evidence::Raw(citation));
    fs::write(
        d.join("citation.json"),
        protocol::review::canonical_bytes(&cited)?,
    )?;
    review::save(root, "chapter", Some("citation.json"), false)?;
    fs::write(d.join(cat.as_str()), b"changed definition")?;
    let stale = plan::decide(root, "chapter", None, Some(journal))?;
    assert_eq!(stale.pointer("/results/AC-1/support"), Some(&json!([])));
    let snapshot: RecordRef =
        serde_json::from_value(stale.get("snapshot").ok_or("missing snapshot")?.clone())?;
    let view = open(root, "chapter")?.view(&snapshot)?;
    assert_eq!(view.get(installed).map(Vec::as_slice), Some(profile));
    assert_eq!(
        view.get(&historical).map(Vec::as_slice),
        Some(checkout_profile.as_slice())
    );
    assert_eq!(
        view.get(cat).map(Vec::as_slice),
        Some(b"changed definition".as_slice())
    );
    let old = Key::parse(&format!(
        ".critx/work/chapter/review-context/{}/{}",
        critx_wire::sha256_hex(cat.as_str().as_bytes()),
        critx_wire::sha256_hex(def)
    ))?;
    assert_eq!(view.get(&old).map(Vec::as_slice), Some(def));

    Ok(())
}

fn attest_fixed_delivery(
    root: &RepositoryRoot,
    journal: &critx_state::store::FileStore,
    signer: &ed25519_dalek::SigningKey,
    pin: &RecordRef,
) -> Result<()> {
    use ed25519_dalek::Signer;
    let (work, mut r, _, _) = review::prepare_review(root, "chapter", None, false)?;
    let inventory = critx_wire::inventory_bytes(
        &r.subjects
            .iter()
            .chain(&r.baselines)
            .map(|s| s.original.clone())
            .collect::<Vec<_>>(),
        &Limits::default(),
    )?;
    let source = bind(
        Key::parse("review-source.json")?,
        &inventory,
        critx_wire::INVENTORY_FORMAT,
    );
    fs::write(root.resolve(Path::new(source.key.as_str()))?, inventory)?;
    r.actors.push(serde_json::from_value(
        json!({"id":"reviewer","kind":"person","user":"reviewer"}),
    )?);
    r.origins.push(serde_json::from_value(
        json!({"id":"stated","actor":"reviewer","run_id":"check","source":source}),
    )?);
    let u = r
        .units
        .iter()
        .find(|u| u.subject.as_str() == "repo/src/lib.rs")
        .ok_or("missing delivered unit")?;
    r.waivers.push(serde_json::from_value(
        json!({"actor":"reviewer","unit":u.id,"revision":u.anchor.revision,
        "item_sha256":u.item_sha256,"class":"mechanical","reason":"Fixture waiver"}),
    )?);
    drop(work);
    let publish = |r: &protocol::review::Review| -> Result<RecordRef> {
        fs::write(
            root.resolve(Path::new("review-draft.json"))?,
            protocol::review::canonical_bytes(r)?,
        )?;
        let saved = review::save(root, "chapter", Some("review-draft.json"), false)?;
        Ok(serde_json::from_value(
            saved.get("review").ok_or("missing review")?.clone(),
        )?)
    };
    let attest = |r: &protocol::review::Review, rr: &RecordRef, act: ReviewAct| -> Result<()> {
        let (actor, row) = act.row(r)?;
        let (_, body) = ReviewSession::statement("chapter", r, &actor, "attested", &row)?;
        let message = canonical_json_bytes(&json!([
            "critx.review-attestation/1",
            r.scope.plan,
            pin,
            critx_wire::sha256_hex(&body)
        ]))?;
        ReviewSession { journal }.attest_person(
            root,
            "chapter",
            rr,
            act,
            pin,
            signer.sign(&message).to_bytes(),
        )
    };
    let waived = publish(&r)?;
    attest(&r, &waived, ReviewAct::Waiver(0))?;
    let mut r = protocol::review::decode(
        &fs::read(root.resolve(Path::new(waived.key.as_str()))?)?,
        &Limits::default(),
    )?;
    for u in &r.units {
        r.judgements.push(serde_json::from_value(json!({"unit":u.id,"origin":"stated","verdict":"clean","revision":u.anchor.revision,"item_sha256":u.item_sha256,"remarks":[]}))?);
    }
    let rr = publish(&r)?;
    for i in 0..r.judgements.len() {
        attest(&r, &rr, ReviewAct::Judgement(i))?;
    }
    Ok(())
}

fn commit_fixture(repo: &Path) -> Result<()> {
    git::git(repo, &["init", "-q", "--template="])?;
    git::git(repo, &["add", "."])?;
    git::git(
        repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    )?;
    git::git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    Ok(())
}
fn target(config: &Path, repo: &Path, revision: &str) -> Result<()> {
    fs::write(
        config.join("targets.json"),
        serde_json::to_vec(&BTreeMap::from([(repo.canonicalize()?, revision)]))?,
    )?;
    Ok(())
}

#[test]
fn target_record_identifies_the_file_or_actual_local_anchor() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let tree = repo.path();
    fs::write(tree.join("file"), b"v1")?;
    commit_fixture(tree)?;
    let head = git::head(tree)?;
    let config = tempfile::tempdir()?;
    let basis = || git::base_revision(tree, Some("HEAD"), Some(config.path()));
    for local in [
        "refs/remotes/origin/main",
        "refs/remotes/origin/HEAD",
        "initial-commit",
    ] {
        let record = basis()?;
        assert_eq!(record.target, local);
        assert!(record.tailoring_limit().unwrap().contains(local));
        if local == "refs/remotes/origin/main" {
            git::git(tree, &["update-ref", "refs/remotes/origin/HEAD", "HEAD"])?;
        }
        if local.starts_with("refs/") {
            git::git(tree, &["update-ref", "-d", local])?;
        }
    }
    let path = config.path().join("targets.json");
    for (pin, kind) in [
        ("refs/remotes/upstream/stable", "ref"),
        (head.as_str(), "commit"),
    ] {
        git::git(
            tree,
            &["update-ref", "refs/remotes/upstream/stable", "HEAD"],
        )?;
        target(config.path(), tree, pin)?;
        let record = basis()?;
        assert_eq!(
            (&*record.target_source, &*record.target_kind),
            ("operator", kind)
        );
        assert_eq!(
            record.target_file.as_deref(),
            Some("critx-workflow/targets.json")
        );
        assert_eq!(
            record.target_file_sha256,
            Some(critx_wire::sha256_hex(&fs::read(&path)?))
        );
        assert_eq!(record.policy_commit, head);
        assert_eq!(record.tailoring_limit().is_some(), kind == "ref");
    }
    target(config.path(), tree, "HEAD")?;
    assert!(basis().unwrap_err().to_string().contains("invalid target"));
    fs::write(path, b"{}")?;
    assert!(
        basis()
            .unwrap_err()
            .to_string()
            .contains("has no entry for")
    );
    Ok(())
}

#[test]
fn policy_matches_the_foundation_key_index() -> Result<()> {
    use critx_wire::{ArtifactSet, SealedArtifact};
    let floors = floor_matchers(&BTreeMap::from([(
        "Gefährdung/**".into(),
        protocol::RiskClass::Severe,
    )]))?;
    for (left, right, equal) in [
        ("Gefährdung/x", "GEFÄHRDUNG/x", true),
        ("Gefährdung/x", "Gefa\u{308}hrdung/x", true),
        ("policies/x", "policieſ/x", true),
        ("src/x", "SRC/x", true),
        ("Gefährdung/x", "Gefahrdung/x", false),
    ] {
        let entries = [left, right].map(|key| SealedArtifact { key, bytes: b"" });
        let collision = ArtifactSet::new(&entries, Default::default()).is_err();
        assert_eq!(collision, equal);
        assert_eq!(folded(left) == folded(right), collision);
        if equal {
            assert_eq!(
                path_risk(left, &floors, &mut vec![]),
                path_risk(right, &floors, &mut vec![])
            );
        }
    }
    assert!(protected("policieſ/x"));
    Ok(())
}

#[test]
fn behind_pin_classifies_work_at_the_pin_and_refuses_rows() -> Result<()> {
    let checkout = tempfile::tempdir()?;
    let operator = tempfile::tempdir()?;
    let tree = checkout.path();
    let root = RepositoryRoot::open_absolute(tree)?;
    fs::create_dir(tree.join(".critx"))?;
    fs::write(
        tree.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    fs::write(
        tree.join("plan.json"),
        include_bytes!("../../../tests/fixtures/lifecycle/plan.json"),
    )?;
    fs::write(tree.join("changed.txt"), "old")?;
    commit_fixture(tree)?;
    let fork = git::head(tree)?;
    fs::write(
        tree.join(".critx/workflow.json"),
        br#"{"path_floors":{"changed.txt":"severe"}}"#,
    )?;
    commit_fixture(tree)?;
    let pin = git::head(tree)?;
    target(operator.path(), tree, &pin)?;
    git::git(tree, &["switch", "--detach", &fork])?;
    fs::write(tree.join("changed.txt"), "work")?;
    commit_fixture(tree)?;
    let request = |base| Work {
        profile: Some("mission".into()),
        source: Some("plan.json".into()),
        base,
        ..Default::default()
    };
    for diff in [None, Some("HEAD".into())] {
        prepare_checkouts(&root, request(diff), None, Some(operator.path()))?;
        let handle = open(&root, "chapter")?;
        let (_, plan) = handle.plan()?;
        let evidence = classification(&plan, &handle.baseline()?)?;
        assert_eq!(evidence["changed"], json!(["changed.txt"]));
        assert_eq!(evidence["base"]["fork_point"], fork);
        assert_eq!(evidence["base"]["policy_commit"], pin);
        assert_eq!(plan.context.risk_class, protocol::RiskClass::Severe);
        assert!(
            plan.context
                .triggers
                .iter()
                .any(|s| s.contains("work is behind the pinned target; rules read at the pin"))
        );
    }
    let mut authored = parse(&fs::read(tree.join("plan.json"))?)?;
    authored["tailorings"] = json!([{"rule":"risk_class","scope":["changed.txt"],"reason":"J-TEST: Fixture",
        "revisit":"When changed","owner_ref":bind(input_key("owner")?, b"owner", "fixture.owner/1")}]);
    fs::write(tree.join("plan.json"), authored.to_string())?;
    let err = prepare_checkouts(&root, request(None), None, Some(operator.path())).unwrap_err();
    assert!(
        err.to_string()
            .contains("base the work on it to use tailorings")
    );
    Ok(())
}

#[test]
fn planning_freezes_only_locked_classes_and_bound_exceptions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = dir.path().canonicalize()?;
    let tree = checkout.as_path();
    let root = RepositoryRoot::open_absolute(tree)?;
    let operator_dir = tempfile::tempdir()?;
    let operator = operator_dir.path().canonicalize()?;
    let commit_target = || {
        commit_fixture(tree)?;
        target(&operator, tree, &git::head(tree)?)
    };
    let policy = tree.join("sources/guidelines");
    fs::create_dir_all(policy.join("lints"))?;
    let lints = "[workspace.lints.rust]\nunsafe_code='deny'\n";
    fs::write(policy.join("lints/base.toml"), lints)?;
    fs::write(
        policy.join("guidelines.json"),
        json!({"format":"critx.guidelines/2",
        "version":"1.0.0","lints":"lints/base.toml","records":["justifications.json"]})
        .to_string(),
    )?;
    let classes = policy.join("justifications.json");
    fs::write(&classes, br#"{"classes":[{"id":"J-TEST"}]}"#)?;
    commit_fixture(&policy)?;
    fs::write(
        tree.join("Cargo.toml"),
        format!("[workspace]\nmembers=[]\n{lints}"),
    )?;
    crate::guidelines::update(&root, &policy, false)?;
    let owner = bind(
        input_key("owner.json")?,
        b"owner original",
        "fixture.owner/1",
    );
    fs::write(tree.join("owner.json"), b"owner original")?;
    let row = |rule, reason| {
        json!({"rule":rule,"scope":["chapter.md"],"reason":reason,
        "revisit":"When the route changes","owner_ref":owner})
    };
    let parent_row = row("risk_class", "J-TEST: Parent scope");
    let child_row = row("risk_class", "J-TEST: Child scope");
    let plan_row = row(
        "delivered_review_family",
        "J-TEST: Separate fixture processes",
    );
    let profile = |name: &str, parent: RecordRef, rows: Value, steps: Value| -> Result<_> {
        let key = input_key(&format!(".critx/profiles/{name}/1.0.0.json"))?;
        let path = tree.join(key.as_str());
        fs::create_dir_all(path.parent().unwrap())?;
        let data = canonical_json_bytes(&json!({"format":protocol::Profile::FORMAT,
            "name":name,"version":"1.0.0","extends":parent,"steps":steps,"tailorings":rows}))?;
        fs::write(path, &data)?;
        Ok(bind(key, &data, protocol::Profile::FORMAT))
    };
    let (quick_key, quick_bytes) = protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    let quick = bind(
        input_key(quick_key)?,
        quick_bytes,
        protocol::Profile::FORMAT,
    );
    let parent = profile("parent", quick.clone(), json!([parent_row]), json!({}))?;
    let plan_owner = bind(
        input_key("plan-owner.json")?,
        b"plan authority",
        "fixture.owner/1",
    );
    let mut delivery = plan_row.clone();
    delivery["scope"] = json!(["chapter.md", "appendix.md"]);
    delivery["owner_ref"] = json!(plan_owner);
    profile(
        "child",
        parent.clone(),
        json!([child_row]),
        json!({"plan":true,"critic":true}),
    )?;
    let unknown = row("risk_class", "J-PROPOSED: Only in the proposed policy");
    let bad = profile("bad", quick, json!([unknown]), json!({}))?;
    profile("inherits-bad", bad.clone(), json!([]), json!({}))?;
    let map = br#"{"p/a":"f","p/b":"f"}"#;
    fs::write(tree.join("map.json"), map)?;
    fs::write(
        tree.join(".critx/workflow.json"),
        br#"{"family_map":"map.json","rules":["plan-owner.json"]}"#,
    )?;
    fs::write(tree.join("plan-owner.json"), b"plan authority")?;
    let mut authored = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/plan.json"
    ))?;
    let agent = |model| {
        json!({"provider":"p","model":model,"family":"f",
        "family_map":Bytes::of(input_key("map.json").unwrap(),map)})
    };
    for r in authored["routes"].as_array_mut().unwrap() {
        r["author"] = agent("a");
        r["reviewer"] = agent("b");
    }
    let source = tree.join("plan.json");
    fs::write(&source, authored.to_string())?;
    fs::write(tree.join(".gitignore"), "sources/\n.critx/work/\n")?;
    commit_target()?;
    let work = |profile: &str, source: Option<&str>, id: &str| {
        prepare_checkouts(
            &root,
            Work {
                profile: Some(profile.into()),
                source: source.map(str::to_owned),
                work_id: Some(id.into()),
                ..Default::default()
            },
            None,
            Some(&operator),
        )
    };
    let unchecked = work("inherits-bad", None, "unchecked-selection")?;
    let saved = selected(&Store::open(&root, "unchecked-selection", false)?)?;
    assert_eq!(json!(saved.tailorings), json!([unknown]));
    assert_eq!(json!(saved.tailoring_lines), unchecked["tailoring_lines"]);
    let check_notes = |output: &Value| {
        let lines = output["tailoring_lines"].as_array().unwrap();
        assert_eq!(lines.len(), output["tailorings"].as_array().unwrap().len());
        assert!(lines.iter().all(|line| {
            line.as_str().is_some_and(|s| {
                s.contains("not checked against the locked guidelines")
                    && s.contains("guidelines_source")
            })
        }));
    };
    check_notes(&unchecked);
    let config = tree.join(".critx/workflow.json");
    let named = br#"{"family_map":"map.json","rules":["plan-owner.json"],"guidelines_source":"sources/guidelines"}"#;
    fs::write(&config, named)?;
    let mut unchecked_plan = authored.clone();
    unchecked_plan["work_id"] = json!("unchecked-plan");
    unchecked_plan["tailorings"] = json!([unknown]);
    unchecked_plan["routes"] = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/plan.json"
    ))?["routes"]
        .clone();
    fs::write(&source, unchecked_plan.to_string())?;
    let frozen = work("child", Some("plan.json"), "unchecked-plan")?;
    assert_eq!(
        frozen["tailorings"],
        json!([parent_row, child_row, unknown])
    );
    check_notes(&frozen);
    fs::write(&source, authored.to_string())?;
    let lock_path = tree.join("critx-guidelines.lock");
    let lock_bytes = fs::read(&lock_path)?;
    for (field, bad) in [
        ("commit", json!("0".repeat(40))),
        ("version", json!("0.0.0")),
        (
            "inventory_sha256",
            json!(critx_wire::sha256_hex(b"other inventory")),
        ),
        (
            "policy_sha256",
            json!(critx_wire::sha256_hex(b"other policy")),
        ),
    ] {
        let mut mismatch = parse(&lock_bytes)?;
        mismatch[field] = bad;
        fs::write(&lock_path, mismatch.to_string())?;
        commit_target()?;
        let err = work("parent", None, "mismatch").unwrap_err();
        assert_eq!(
            err.downcast_ref::<Located>().unwrap().pointer,
            "/guidelines_source",
            "{field}"
        );
        let message = err.to_string();
        assert!(message.contains(mismatch["commit"].as_str().unwrap()));
        if field != "commit" {
            assert!(
                message.contains(field)
                    && message.contains("regenerate critx-guidelines.lock")
                    && message.contains("land it on the target"),
                "{message}"
            );
        }
    }
    fs::write(&lock_path, &lock_bytes)?;
    commit_target()?;
    let older_target = git::head(tree)?;
    let decision = plan::decide(&root, "unchecked-plan", None, None)?;
    assert_eq!(
        decision["classification_anchors"][""]["target_kind"],
        "commit"
    );
    let anchor = &decision["classification_anchors"][""];
    assert_eq!(anchor["target_file"], "critx-workflow/targets.json");
    let selection_digest = saved.base.target_file_sha256.as_ref().unwrap().to_string();
    assert_eq!(anchor["target_file_sha256"], selection_digest);
    assert!(decision["reason"].as_str().unwrap().contains(&format!(
        "critx-workflow/targets.json SHA-256 {selection_digest}"
    )));
    assert_eq!(decision["tailoring_lines"], frozen["tailoring_lines"]);
    assert_eq!(decision["missing_outputs"], json!(["chapter.md"]));
    let resumed = prepare(
        &root,
        Work {
            profile: Some("mission".into()),
            work_id: Some("unchecked-plan".into()),
            ..Default::default()
        },
        None,
    )?;
    assert_eq!(resumed["tailoring_lines"], frozen["tailoring_lines"]);
    fs::create_dir(tree.join("sources/bundle"))?;
    fs::write(
        &config,
        String::from_utf8(named.to_vec())?.replace("sources/guidelines", "sources/bundle"),
    )?;
    commit_target()?;
    let err = work("parent", None, "bundle").unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/guidelines_source"
    );
    assert!(
        err.to_string()
            .contains("Git checkout containing locked commit")
    );
    fs::write(&config, named)?;
    commit_target()?;
    // A later policy and a proposed lock cannot add a class to this planning basis.
    fs::write(
        &classes,
        br#"{"classes":[{"id":"J-TEST"},{"id":"J-PROPOSED"}]}"#,
    )?;
    commit_fixture(&policy)?;
    crate::guidelines::update(&root, &policy, false)?;
    let err = work("inherits-bad", None, "invalid").unwrap_err();
    let location = err.downcast_ref::<Located>().unwrap();
    assert_eq!(
        (&location.key, location.pointer.as_str()),
        (&bad.key.to_string(), "/tailorings/0/reason")
    );
    assert!(
        location.message.contains("J-PROPOSED") && location.message.contains("justifications.json")
    );
    assert!(
        work("parent", None, "policy-change")
            .unwrap_err()
            .to_string()
            .contains("policy input: critx-guidelines.lock")
    );
    fs::write(&lock_path, lock_bytes)?;
    let selection = work("parent", None, "planless")?;
    assert_eq!(selection["tailorings"], json!([parent_row]));
    let saved = selected(&Store::open(&root, "planless", false)?)?;
    assert_eq!(json!(saved.tailorings), selection["tailorings"]);
    let plan = |name, row: Option<&Value>| -> Result<Value> {
        let mut value = authored.clone();
        if let Some(row) = row {
            value["tailorings"] = json!([row]);
        }
        fs::write(&source, value.to_string())?;
        work(name, Some("plan.json"), "chapter")
    };
    let err = plan("child", Some(&unknown)).unwrap_err();
    assert_eq!(err.downcast_ref::<Located>().unwrap().key, "plan.json");
    assert!(err.to_string().contains("J-PROPOSED"));
    let mut plan_row = plan_row;
    let added = bind(
        input_key("change-owner.json")?,
        b"new owner",
        "fixture.owner/1",
    );
    fs::write(tree.join(added.key.as_str()), b"new owner")?;
    let mut proposed = parse(named)?;
    proposed["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!(added.key));
    fs::write(&config, proposed.to_string())?;
    git::git(tree, &["add", "change-owner.json", ".critx/workflow.json"])?;
    git::git(
        tree,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "proposed owner",
        ],
    )?;
    plan_row["owner_ref"] = json!(added);
    let err = plan("child", Some(&plan_row)).unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    let base = git::base_revision(tree, None, Some(&operator))?.commit;
    let head = git::head(tree)?;
    assert_ne!(base, head);
    let prefix = format!("{}: ", git::PINS_FILE);
    for (revision, reason) in [
        ("invalid", "invalid target invalid"),
        (
            "refs/remotes/origin/absent",
            "target refs/remotes/origin/absent unavailable",
        ),
    ] {
        target(&operator, tree, revision)?;
        let err = plan("child", Some(&plan_row))
            .err()
            .ok_or("accepted target")?;
        let at = err.downcast_ref::<Located>().ok_or("unlocated refusal")?;
        assert_eq!(at.pointer, "/base");
        assert!(
            at.message.starts_with(&prefix)
                && at.message.contains(reason)
                && at
                    .message
                    .contains(&format!(" for {}", git::display_path(tree))),
            "{}",
            at.message
        );
        assert!(!at.message.contains(r"\\?\"), "{}", at.message);
    }
    target(&operator, tree, &base)?;
    // Even a graft recording an existing parent makes this checkout unsuitable.
    fs::create_dir_all(tree.join(".git/info"))?;
    let git_dir = tree.join(".git");
    for (path, contents) in [
        (
            git_dir.join("info").join("grafts"),
            format!("{head} {base}\n"),
        ),
        (git_dir.join("shallow"), format!("{head}\n")),
    ] {
        fs::write(&path, contents)?;
        let err = plan("child", Some(&plan_row)).unwrap_err();
        let at = err.downcast_ref::<Located>().unwrap();
        assert_eq!(at.pointer, "/base");
        assert!(
            at.message.starts_with(&prefix)
                && at.message.contains(&git::display_path(&path).to_string())
                && at.message.contains("full clone"),
            "{}",
            at.message
        );
        assert!(!at.message.contains(r"\\?\"), "{}", at.message);
        fs::remove_file(path)?;
        assert_eq!(
            git::base_revision(tree, None, Some(&operator))?.commit,
            base
        );
    }
    for base in [git::head(tree)?, older_target] {
        let err = prepare_checkouts(
            &root,
            Work {
                profile: Some("child".into()),
                source: Some("plan.json".into()),
                base: Some(base.clone()),
                ..Default::default()
            },
            None,
            Some(&operator),
        )
        .err()
        .ok_or("accepted an untrusted explicit base")?;
        let at = err.downcast_ref::<Located>().unwrap();
        assert_eq!(at.pointer, "/tailorings/0");
        assert!(at.message.contains(&base) && at.message.contains("merge-base"));
    }
    // Neither an edit to the selected profile nor a base configuration rule grants an exception.
    let child_path = tree.join(".critx/profiles/child/1.0.0.json");
    let mut proposed_child = parse(&fs::read(&child_path)?)?;
    proposed_child["tailorings"] = json!([delivery]);
    proposed_child["tailorings"][0]["owner_ref"] = json!(owner);
    fs::write(&child_path, proposed_child.to_string())?;
    let mut invalid = plan_row.clone();
    invalid["owner_ref"] = json!(owner);
    let err = plan("child", Some(&invalid)).unwrap_err();
    let at = err.downcast_ref::<Located>().unwrap();
    assert_eq!(
        (at.key.as_str(), at.pointer.as_str()),
        ("plan.json", "/tailorings/0")
    );
    assert!(at.message.contains("inherited row") && at.message.contains("risk_class"));
    invalid["rule"] = json!("risk_class");
    invalid["scope"] = json!(["chapter.md", "other.md"]);
    let err = plan("child", Some(&invalid)).unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    invalid["scope"] = json!(["chapter.md"]);
    invalid["owner_ref"] = json!(bind(owner.key.clone(), b"proposal", "fixture.owner/1"));
    fs::write(tree.join(owner.key.as_str()), b"proposal")?;
    let err = plan("child", Some(&invalid)).unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    invalid["owner_ref"] = json!(plan_owner);
    let err = plan("child", Some(&invalid)).unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    let err = plan("mission", Some(&invalid)).unwrap_err();
    assert_eq!(
        err.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    assert!(err.to_string().contains("no row declared"));
    let first = plan("child", None)?;
    assert_eq!(
        first.get("route_conflicts"),
        Some(&json!([
            "plan: a and b share family f",
            "delivery: a and b share family f"
        ]))
    );
    assert_eq!(first.get("dispatched"), Some(&json!(false)));
    let attempt = execute(
        &root,
        Operation::Work(Work {
            profile: Some("mission".into()),
            work_id: Some("chapter".into()),
            ..Work::default()
        }),
    );
    assert_eq!(
        attempt.pointer("/error/message"),
        Some(&json!(
            "plan: a and b share family f; delivery: a and b share family f"
        )),
        "{attempt}"
    );
    let duplicate = plan("child", Some(&child_row)).unwrap_err();
    assert_eq!(
        duplicate.downcast_ref::<Located>().unwrap().pointer,
        "/tailorings/0"
    );
    assert!(duplicate.to_string().contains("already inherited"));
    proposed_child["tailorings"] = json!([delivery]);
    fs::write(&child_path, proposed_child.to_string())?;
    git::git(tree, &["add", ".critx/profiles/child/1.0.0.json"])?;
    git::git(
        tree,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "revise profile on target",
        ],
    )?;
    git::git(tree, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    target(&operator, tree, &git::head(tree)?)?;
    plan_row["owner_ref"] = json!(plan_owner);
    let frozen = plan("child", Some(&plan_row))?;
    let rows = json!([parent_row, delivery, plan_row]);
    assert_eq!(frozen["tailorings"], rows);
    let conflicts = frozen["route_conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].as_str().unwrap().starts_with("plan:"));
    for (i, line) in frozen["tailoring_lines"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let line = line.as_str().unwrap();
        assert_eq!(line.lines().count(), 1);
        assert!(
            line.contains(rows[i]["reason"].as_str().unwrap())
                && line.contains("When the route changes")
        );
        assert!(!line.contains("not checked"));
    }
    let handle = open(&root, "chapter")?;
    let (reference, frozen_plan) = handle.plan()?;
    assert_eq!(frozen_plan.revision.get(), 2);
    assert_eq!(json!(frozen_plan.predecessor), first["plan"]);
    assert_eq!(json!(frozen_plan.tailorings), rows);
    let sealed = tempfile::tempdir()?;
    for (key, bytes) in handle.baseline()? {
        let path = sealed.path().join(key.as_str());
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    let entry = sealed.path().join(reference.key.as_str());
    let check = || critx_runners::check_at(&entry, Some(sealed.path()), &Limits::default());
    let checked = check()?;
    let examination = &checked.detail["examination"];
    let exam =
        critx_cert::Examination::decode(&canonical_json_bytes(examination)?, &Limits::default())?;
    assert!(
        exam.obligations
            .iter()
            .any(|r| r.criterion == "lifecycle" && r.outcome == critx_cert::Outcome::Pass),
        "{examination}"
    );
    // A bound authority original is not a content judgement.
    assert!(
        exam.obligations.iter().any(|r| r.criterion == "external"
            && r.outcome == critx_cert::Outcome::NotChecked
            && r.target.ends_with("#/tailorings/2/owner_ref")),
        "{examination}"
    );
    fs::remove_file(sealed.path().join(plan_owner.key.as_str()))?;
    let refusal = check()?;
    assert_eq!(refusal.exit, 2);
    assert!(
        refusal
            .detail
            .to_string()
            .contains("/tailorings/2/owner_ref"),
        "{}",
        refusal.detail
    );
    Ok(())
}

#[test]
fn authored_risk_uses_the_protocol_vocabulary_and_cannot_lower_release_risk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tree = dir.path();
    let root = RepositoryRoot::open_absolute(tree)?;
    fs::write(
        tree.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    commit_fixture(tree)?;
    let freeze = |profile: &str, bytes: &[u8], risk: &str| -> Result<_> {
        let mut plan = parse(bytes)?;
        plan.as_object_mut()
            .ok_or("expected plan object")?
            .insert("context".into(), json!({"risk_class":risk}));
        fs::write(tree.join("plan.json"), plan.to_string())?;
        let request = Work {
            profile: Some(profile.into()),
            source: Some("plan.json".into()),
            ..Default::default()
        };
        prepare_checkouts(&root, request, None, None)
    };
    let mission = include_bytes!("../../../tests/fixtures/lifecycle/plan.json");
    let Err(err) = freeze("mission", mission, "high_consequence") else {
        return Err("accepted obsolete risk class".into());
    };
    let at = err.downcast_ref::<Located>().ok_or("unlocated refusal")?;
    assert_eq!(at.pointer, "/context/risk_class");
    freeze("mission", mission, "severe")?;
    let (_, plan) = open(&root, "chapter")?.plan()?;
    assert_eq!(plan.context.risk_class, protocol::RiskClass::Severe);
    let release = include_bytes!("../../../tests/fixtures/lifecycle/release.json");
    freeze("release", release, "consequential")?;
    let (_, candidate) = open(&root, "product")?.plan()?;
    assert_eq!(candidate.context.risk_class, protocol::RiskClass::Severe);
    Ok(())
}

#[test]
fn lowered_class_covers_the_frozen_scope_and_later_changes() -> Result<()> {
    use protocol::RiskClass::{Consequential, Routine, Severe};
    let dir = tempfile::tempdir()?;
    let tree = dir.path();
    let root = RepositoryRoot::open_absolute(tree)?;
    let profile = tree.join(".critx/profiles/scoped");
    fs::create_dir_all(&profile)?;
    let (key, bytes) = protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    let owner = bind(input_key("owner.json")?, b"original", "fixture.owner/1");
    let row = |scope| {
        json!({"rule":"risk_class","scope":scope,"reason":"J-TEST: Local fixture",
        "owner_ref":owner,"revisit":"When the chapter changes"})
    };
    fs::write(profile.join("1.0.0.json"), json!({"format":protocol::Profile::FORMAT,
        "name":"scoped","version":"1.0.0","extends":bind(input_key(key)?, bytes, protocol::Profile::FORMAT),
        "defaults":{"risk_class":"severe"},"steps":{"plan":true},
        "path_floors":{"floor.txt":"consequential","Gefährdung/**":"consequential"},
        "tailorings":[row(json!(["plan.json","chapter.md","floor.txt","policies/example","FLOOR.txt","Policies/example",
            "GEFÄHRDUNG/x","Gefa\u{308}hrdung/x","policieſ/example"])), row(json!(["extra.md"]))]}).to_string())?;
    fs::write(tree.join("owner.json"), b"original")?;
    fs::write(tree.join("extra.md"), b"extra")?;
    fs::write(tree.join(".gitignore"), ".critx/work/\n")?;
    fs::write(
        tree.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    commit_fixture(tree)?;
    let operator = tempfile::tempdir()?;
    let selection = |base| Work {
        base,
        profile: Some("scoped".into()),
        source: Some("plan.json".into()),
        ..Default::default()
    };
    let authored = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/plan.json"
    ))?;
    fs::write(tree.join("plan.json"), authored.to_string())?;
    let refuse = |req| {
        prepare_checkouts(&root, req, None, Some(operator.path()))
            .unwrap_err()
            .to_string()
    };
    for base in [None, Some("HEAD".into())] {
        let message = refuse(selection(base));
        assert!(
            message.contains("no configured target; local policy commit")
                && message.contains("pin a full commit")
        );
    }
    target(operator.path(), tree, "refs/remotes/origin/main")?;
    assert!(refuse(selection(None)).contains("is movable"));
    target(operator.path(), tree, &git::head(tree)?)?;
    let freeze = |value: &Value| -> Result<_> {
        fs::write(tree.join("plan.json"), value.to_string())?;
        prepare_checkouts(&root, selection(None), None, Some(operator.path()))?;
        Ok(open(&root, "chapter")?.plan()?.1.context.risk_class)
    };
    assert_eq!(freeze(&authored)?, Routine);
    {
        let custody = journal::fixture_directory()?;
        let journal = critx_state::store::FileStore::open_objects(
            custody.path(),
            "chapter",
            critx_state::store::StoreKind::Mission,
        )?;
        let mut handle = open(&root, "chapter")?;
        handle.attach_journal(&journal)?;
        assert!(!plan::needs_critic(&handle.plan()?.1, &handle.baseline()?)?);
        assert_eq!(handle.dispatch_basis()?, None);
        fs::write(tree.join("extra.md"), b"later edit")?;
        let err = handle.dispatch_basis().unwrap_err();
        let at = err.downcast_ref::<Located>().unwrap();
        assert_eq!(
            (at.key.as_str(), at.pointer.as_str()),
            ("extra.md", "/scope")
        );
        assert!(at.message.contains("revise the plan"));
    }
    assert_eq!(freeze(&authored)?, Severe);
    fs::write(tree.join("extra.md"), b"extra")?;
    let mut outputs = authored.clone();
    outputs["scope"]["outputs"] = json!(["chapter.md", "extra.md"]);
    assert_eq!(freeze(&outputs)?, Severe);
    let mut subjects = authored.clone();
    subjects["scope"]["subjects"] = json!([Bytes::of(input_key("extra.md")?, b"extra")]);
    assert_eq!(freeze(&subjects)?, Severe);
    for key in [
        "floor.txt",
        "policies/example",
        "FLOOR.txt",
        "Policies/example",
        "GEFÄHRDUNG/x",
        "Gefa\u{308}hrdung/x",
        "policieſ/example",
    ] {
        let mut planned = authored.clone();
        planned["scope"]["outputs"] = json!(["chapter.md", key]);
        assert_eq!(freeze(&planned)?, Consequential);
        let handle = open(&root, "chapter")?;
        let (_, plan) = handle.plan()?;
        assert!(plan.context.triggers.iter().any(|t| t.contains(key)));
        assert!(plan::needs_critic(&plan, &handle.baseline()?)?);
    }
    assert!(
        open(&root, "chapter")?
            .dispatch_basis()
            .is_err_and(|e| e.to_string().contains("no approving verdict"))
    );
    fs::write(tree.join("floor.txt"), b"floor")?;
    assert_eq!(freeze(&authored)?, Consequential);
    fs::remove_file(tree.join("floor.txt"))?;
    fs::create_dir(tree.join("policies"))?;
    fs::write(tree.join("policies/example"), b"protected")?;
    assert_eq!(freeze(&authored)?, Consequential);
    fs::remove_file(tree.join("policies/example"))?;
    let mut effects = authored;
    for (effect, floor) in [
        ("deployment", Consequential),
        ("release", Severe),
        ("irreversible_shared_effect", Severe),
        ("safety_critical", Severe),
    ] {
        *effects.pointer_mut("/scope/effects").ok_or("effects")? = json!([effect]);
        assert_eq!(freeze(&effects)?, floor, "{effect}");
    }
    let path = profile.join("1.0.0.json");
    let mut planless = parse(&fs::read(&path)?)?;
    planless["steps"]["plan"] = json!(false);
    fs::write(path, planless.to_string())?;
    commit_fixture(tree)?;
    target(operator.path(), tree, &git::head(tree)?)?;
    let err = prepare_checkouts(
        &root,
        Work {
            profile: Some("scoped".into()),
            ..Default::default()
        },
        None,
        Some(operator.path()),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("Severe") && err.to_string().contains("lower only planned work")
    );
    Ok(())
}

#[test]
fn trace_activity_is_not_applicable_without_requirements() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tree = dir.path();
    let root = RepositoryRoot::open_absolute(tree)?;
    let profile = tree.join(".critx/profiles/checked/1.0.0.json");
    fs::create_dir_all(profile.parent().unwrap())?;
    let (key, bytes) = protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    fs::write(profile, json!({"format":protocol::Profile::FORMAT,"name":"checked","version":"1.0.0",
        "extends":bind(input_key(key)?, bytes, protocol::Profile::FORMAT),"checks":["trace","lint"]}).to_string())?;
    fs::write(
        tree.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    commit_fixture(tree)?;
    let work = prepare_checkouts(
        &root,
        Work {
            profile: Some("checked".into()),
            ..Default::default()
        },
        None,
        None,
    )?;
    assert_eq!(work["selection"]["activities"], json!(["lint"]));
    assert!(
        work["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.as_str().unwrap().contains("trace: not applicable"))
    );
    assert_eq!(work["examination"], Value::Null);
    Ok(())
}

#[test]
fn explicit_diff_base_does_not_replace_classification_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tree = dir.path();
    let root = RepositoryRoot::open_absolute(tree)?;
    let profile = tree.join(".critx/profiles/local/1.0.0.json");
    fs::create_dir_all(profile.parent().unwrap())?;
    let (key, bytes) = protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    let mut rules = json!({"format":protocol::Profile::FORMAT,"name":"local","version":"1.0.0",
        "extends":bind(input_key(key)?, bytes, protocol::Profile::FORMAT),"steps":{"plan":true,"critic":true}});
    fs::write(&profile, rules.to_string())?;
    fs::write(
        tree.join(".critx/workflow.json"),
        br#"{"policies":["pass.json"],"path_floors":{"src/**":"severe"}}"#,
    )?;
    fs::write(tree.join("pass.json"), b"original")?;
    fs::create_dir(tree.join("src"))?;
    fs::write(tree.join("src/code"), b"before")?;
    fs::write(
        tree.join("plan.json"),
        include_bytes!("../../../tests/fixtures/lifecycle/plan.json"),
    )?;
    fs::write(
        tree.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    commit_fixture(tree)?;
    let expected = critx_wire::sha256_hex(&fs::read(&profile)?);
    fs::write(tree.join("pass.json"), b"edited")?;
    let request = || Work {
        profile: Some("local".into()),
        source: Some("plan.json".into()),
        base: Some("HEAD".into()),
        ..Default::default()
    };
    prepare_checkouts(&root, request(), None, None)?;
    let (_, plan) = open(&root, "chapter")?.plan()?;
    assert_eq!(plan.context.risk_class, protocol::RiskClass::Consequential);
    assert!(
        plan.context
            .triggers
            .iter()
            .any(|t| t == "policy input: pass.json")
    );
    fs::write(tree.join("src/code"), b"after")?;
    rules["steps"]["critic"] = json!(false);
    fs::write(&profile, rules.to_string())?;
    fs::write(tree.join(".critx/workflow.json"), b"{}")?;
    git::git(
        tree,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qam",
            "change local policy",
        ],
    )?;
    prepare_checkouts(&root, request(), None, None)?;
    let (_, plan) = open(&root, "chapter")?.plan()?;
    assert_eq!(plan.context.profile.sha256, expected);
    assert_eq!(plan.context.risk_class, protocol::RiskClass::Severe);
    assert!(
        plan.context
            .triggers
            .iter()
            .any(|t| t == "src/**: src/code")
    );
    assert!(
        plan.context
            .triggers
            .iter()
            .any(|t| t == "policy input: pass.json")
    );
    for path in [".critx/workflow.json", ".critx/profiles/local/1.0.0.json"] {
        assert!(plan.context.triggers.iter().any(|t| t == path));
    }
    Ok(())
}

#[test]
fn tailoring_line_quotes_its_owner_and_escapes_controls() -> Result<()> {
    let text = "\n\x1b\u{009b}\u{202e}";
    let owner = bind(
        input_key("owner; separate.json")?,
        b"owner",
        "fixture.owner/1",
    );
    let row = serde_json::from_value(json!({"rule":"risk_class", "scope":["chapter.md"],
        "reason":format!("J-TEST: {text}"), "revisit":text, "owner_ref":owner}))?;
    assert_eq!(
        tailoring_lines(&[row], true),
        [
            r#"risk_class ["chapter.md"]: "J-TEST: \u000a\u001b\u009b\u202e"; owner "owner; separate.json"; revisit "\u000a\u001b\u009b\u202e""#
        ]
    );
    Ok(())
}

#[test]
fn justification_classes_follow_the_locked_reader() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(&dir.path().canonicalize()?)?;
    let source = root.canonical_path().join("policy");
    fs::create_dir(&source)?;
    fs::write(source.join("guidelines.json"), br#"{"format":"critx.guidelines/2","version":"1.3.0","lints":"base.toml","records":{"justifications":"classes.json"}}"#)?;
    fs::write(
        source.join("base.toml"),
        "[workspace.lints.rust]\nunsafe_code='deny'\n",
    )?;
    let classes = source.join("classes.json");
    fs::write(&classes, br#"{"classes":[{"id":"J-COMMITTED"}]}"#)?;
    commit_fixture(&source)?;
    let lock = root.canonical_path().join("critx-guidelines.lock");
    crate::guidelines::update(&root, &source, false)?;
    let committed = fs::read(&lock)?;
    fs::write(&classes, br#"{"classes":[{"id":"J-LOCAL"}]}"#)?;
    crate::guidelines::update_from(&root, &source, false, true)?;
    let working = fs::read(&lock)?;
    assert!(crate::guidelines::locked_classes(&source, &committed)?.contains("J-COMMITTED"));
    assert!(crate::guidelines::locked_classes(&source, &working)?.contains("J-LOCAL"));
    fs::write(&classes, br#"{"classes":[{"id":"J-NEW"}]}"#)?;
    assert!(crate::guidelines::locked_classes(&source, &working).is_err());
    Ok(())
}
