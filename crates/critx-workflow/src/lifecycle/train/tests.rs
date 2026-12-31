#[cfg(feature = "cli")]
use super::Operation;
use super::{
    Bodies, Bytes, Decision, Limits, Path, Plan, Record, RecordRef, RepositoryRoot, Result, Store,
    Train, bind, canonical_json_bytes, checked, evidence, fs, git, input_key, logical, parse, plan,
    plan_record, prepare, protocol, read_train, root, store,
};
use crate::lifecycle::{Work, journal, owner, prepare_checkouts};
use protocol::{State, Status};
use serde_json::{Value, json};
use std::{collections::BTreeMap, process::Command};

use owner::tests::git_env;

#[path = "../../../../critx-review/tests/support/python.rs"]
mod python;

#[cfg(feature = "cli")]
#[test]
fn ac_09_1_compatibility_receipt_cannot_support_a_release_cell() -> Result<()> {
    let (_tmp, w) = fixture()?;
    let dir = w.canonical_path();
    let plan = dir.join("plan.json");
    let prepare = || {
        Operation::Prepare {
            workspace: dir.into(),
            checkouts: dir.into(),
            plan: plan.clone(),
            runs: dir.join("runs"),
            config: None,
        }
        .execute()
    };
    let train = prepare()?;
    let assess = |package_check| {
        Operation::Assess {
            train: Path::new(&train).into(),
            workspace: dir.into(),
            package_check,
        }
        .execute()
    };
    let receipt = dir.join("compat.json");
    let case = "herdr-status";
    fs::write(
        &receipt,
        canonical_json_bytes(&json!({
            "unit":"plugins/herdr", "version":"0.2.0", "declaration_sha256":"a".repeat(64),
            "host":"herdr", "host_version":null, "needed":{"lower":"0.9.0", "lower_inclusive":true,
            "upper":"0.10.0", "upper_inclusive":false}, "platform":"linux-x86_64-native",
            "products":{}, "disabled":[], "os_release":"fixture", "unit_sha256":"b".repeat(64),
            "result":"not_run", "detail":"herdr not installed", "cases":[case], "operation":"status-pane",
            "observed_at":"2001-01-01T00:00:00+00:00", "catalog_checked":true
        }))?,
    )?;
    let err = refusal(assess(vec![receipt]))?;
    assert!(
        err.contains("expected a runner package verification report")
            && err.contains("integration compatibility receipt")
            && err.contains("run the cell's native stages under the plan"),
        "{err}"
    );
    assert_cell_states(&parse(assess(vec![])?.as_bytes())?, "unsupported")?;

    let mut host_plan = parse(&fs::read(&plan)?)?;
    *host_plan
        .pointer_mut("/cells/0/suite")
        .ok_or("missing fixture cell")? = json!(case);
    fs::write(&plan, canonical_json_bytes(&host_plan)?)?;
    let err = refusal(prepare())?;
    assert!(
        err.contains("suites/herdr-status.toml")
            && err.contains("select an installed runner suite"),
        "{err}"
    );
    Ok(())
}

fn refusal<T>(result: Result<T>) -> Result<String> {
    result
        .err()
        .map(|e| e.to_string())
        .ok_or_else(|| "expected a refusal".into())
}

fn object(value: &mut Value) -> Result<&mut serde_json::Map<String, Value>> {
    value
        .as_object_mut()
        .ok_or_else(|| "expected fixture object".into())
}

fn fixture() -> Result<(tempfile::TempDir, RepositoryRoot)> {
    generated_fixture(&[])
}

fn generated_fixture(args: &[&str]) -> Result<(tempfile::TempDir, RepositoryRoot)> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("six siblings");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/train/create.py");
    let (python, prefix) = python::interpreter()?;
    if !Command::new(&python)
        .args(prefix)
        .arg(script)
        .arg(&dir)
        .args(args)
        .status()
        .map_err(|e| format!("start {}: {e}", python.display()))?
        .success()
    {
        return Err("fixture creation needs Python 3.11 and Git on PATH".into());
    }
    Ok((tmp, root(&dir)?))
}
#[test]
fn prepare_reuses_exact_bytes_and_rejects_changed_lock_or_checkout() -> Result<()> {
    let (_tmp, w) = fixture()?;
    let dir = w.canonical_path();
    let file = dir.join("plan.json");
    let config = dir.join("overlays/local.toml");
    fs::create_dir(dir.join("overlays"))?;
    fs::write(
        &config,
        "[patch.crates-io]\nregen-core = { path = 'regen/regen-build' }\n",
    )?;
    let run = || prepare(&w, &w, &file, &dir.join("runs"), Some(&config));
    assert!(refusal(run())?.contains("expected provider regen-core"));
    fs::write(
        &config,
        "[patch.crates-io]\nregen-core = { path = 'regen/regen-core' }\n",
    )?;
    let path = run()?;
    let b = fs::read(&path)?;
    assert_eq!(
        b,
        include_bytes!("../../../tests/fixtures/train/train.json").as_slice()
    );
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/release-train.schema.json"))?;
    assert!(jsonschema::is_valid(&schema, &parse(&b)?));
    assert_eq!(run()?, path);
    fs::write(&path, b"damaged")?;
    let error = refusal(run())?;
    assert!(
        error.starts_with(&git::display_path(&path).to_string())
            && error.contains("select another --runs directory"),
        "{error}"
    );
    assert_eq!(fs::read(&path)?, b"damaged");
    fs::write(&path, &b)?;
    assert_eq!(
        path.parent()
            .and_then(Path::file_name)
            .and_then(std::ffi::OsStr::to_str),
        Some(critx_wire::sha256_hex(&b).as_str())
    );
    let mut p = parse(&fs::read(&file)?)?;
    object(&mut p)?.insert("objective".into(), json!("A revised selection"));
    fs::write(&file, canonical_json_bytes(&p)?)?;
    assert_ne!(run()?, path);
    let local = dir.join("regen/.critx/work/example");
    fs::create_dir_all(&local)?;
    fs::write(local.join("record"), b"local")?;
    run()?;
    let repo = dir.join("regen");
    let lock = repo.join("Cargo.lock");
    fs::write(
        &lock,
        fs::read_to_string(&lock)?.replace(
            "name = \"regen-core\"\nversion = \"1.0.0\"",
            "name = \"regen-core\"\nversion = \"1.0.1\"",
        ),
    )?;
    assert!(refusal(run())?.contains("clean this checkout"));
    assert!(
        git_env::run(|git| git
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Change lock",
                "--",
                "Cargo.lock"
            ])
            .status())
        .success()
    );
    assert!(refusal(run())?.contains("expected provider regen at"));
    *p.pointer_mut("/observed_commits/regen")
        .ok_or("missing fixture pin")? = json!(git::head(&repo)?);
    fs::write(&file, canonical_json_bytes(&p)?)?;
    let error = refusal(run())?;
    assert!(
        error.contains("regen-build: expected provider regen-core"),
        "{error}"
    );
    assert_eq!(fs::read(path)?, b);
    Ok(())
}
#[test]
fn missing_suite_feature_names_the_pinned_provider() -> Result<()> {
    let (_tmp, w) = fixture()?;
    let dir = w.canonical_path();
    let file = dir.join("plan.json");
    let mut p = parse(&fs::read(&file)?)?;
    let suite = critx_runners::catalog::suite("regen-requirements-cli")?;
    let feature = suite.features.first().ok_or("suite selects no features")?;
    let workflow = dir.join("critx-workflow");
    let entry = format!("suites/{}.toml", suite.id);
    let path = format!("crates/critx-runners/catalog/{entry}");
    fs::write(workflow.join(&path), critx_runners::catalog::entry(&entry)?)?;
    assert!(
        git_env::run(|git| git
            .current_dir(&workflow)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "Pin suite",
                "--",
                &path,
            ])
            .status())
        .success()
    );
    *p.pointer_mut("/observed_commits/critx-workflow")
        .ok_or("missing fixture pin")? = json!(git::head(&workflow)?);
    let target = suite.targets.first().ok_or("missing fixture target")?;
    let id = critx_runners::catalog::cell_id(&suite, target);
    object(&mut p)?.insert("cells".into(), json!([{"id":id,"suite":suite.id,"target":target,"units":suite.packages,"features":suite.features}]));
    fs::write(&file, canonical_json_bytes(&p)?)?;
    let err = refusal(prepare(&w, &w, &file, &dir.join("runs"), None))?;
    let commit = git::head(&dir.join("regen"))?;
    assert!(
        err.contains(&format!(
            "{id}: suite feature {feature} is not declared by regen-cli 1.0.0 at {commit}"
        )),
        "{err}"
    );
    Ok(())
}
#[test]
fn logical_keys_contain_no_native_path_syntax() -> Result<()> {
    assert_eq!(
        logical(
            Path::new("work"),
            Path::new("work").join("bin").join("tool.exe").as_path()
        )?
        .as_str(),
        "bin/tool.exe"
    );
    for key in [
        r"C:\\temp\\tool.exe",
        r"a\b",
        "../other",
        "bin/NUL",
        "bin/file:stream",
    ] {
        assert!(input_key(key).is_err(), "{key}");
    }
    Ok(())
}
fn source(plan: &RecordRef, runs: &[Bytes], obligations: &[Value]) -> Value {
    json!({"format":critx_cert::FORMAT,"purpose":"test","basis":{"plan":plan},"profile":null,"policy":null,"checks":[],"subjects":runs,"inventory":null,"expected":[],"options":{},"readers":[],"checker":"fixture","obligations":obligations})
}
fn obligation(id: &str, target: &str, evidence: &[Bytes]) -> Value {
    json!({"criterion":id,"check":null,"target":target,"required":true,"outcome":"pass","reason":"fixture predicate","evidence":evidence})
}
/// Supply synthetic, separate stage publications at the native journal seam; never dispatch.
fn stage_results(
    w: &Store<'_>,
    p: &Plan,
    t: &Train,
    built: &[u8],
    del: &mut Bodies,
) -> Result<(Vec<Bytes>, Vec<Value>)> {
    let mut subjects = Vec::new();
    let mut obligations = Vec::new();
    for (index, c) in t.cells.iter().enumerate() {
        let suite = critx_runners::catalog::suite(&c.suite)?;
        let mut verified = Vec::new();
        for stage in &suite.stages {
            let Record::Run(mut run) = protocol::decode(
                protocol::Run::FORMAT,
                include_bytes!("../../../../critx-state/tests/fixtures/lifecycle/run.json"),
                &Limits::default(),
            )?
            else {
                return Err("expected fixture run".into());
            };
            run.work_id.clone_from(&w.work);
            run.plan = Some(t.plan.clone());
            run.observed_commits.clone_from(&p.observed_commits);
            run.cell_id = Some(c.id.clone());
            run.stage_id = Some(stage.clone());
            run.target.clone_from(&c.target);
            run.id = format!("s-{index}-{stage}");
            run.selection
                .as_mut()
                .ok_or("expected fixture selection")?
                .parameters = serde_json::from_value(
                json!({"suite":suite.id,"revision":suite.revision,"target":c.target,"packages":suite.packages,"default_features":suite.default_features}),
            )?;
            if stage == "build" {
                run.role = protocol::Role::Build;
                run.outputs = vec![Bytes::of(input_key("bin/tool")?, built)];
            }
            let key = w.stage("run", &run.id, 1)?;
            let bytes = protocol::encode(&Record::Run(run))?;
            let reference = bind(key.clone(), &bytes, protocol::Run::FORMAT);
            journal::local(w)?.put_immutable(
                &format!("runner-stages/{}.json", reference.sha256),
                &canonical_json_bytes(&reference)?,
            )?;
            let binding = Bytes::of(key.clone(), &bytes);
            w.write(&key, &bytes, false)?;
            del.insert(key, bytes);
            if stage != "build" {
                subjects.push(binding.clone());
                verified.push(binding);
            }
        }
        obligations.push(obligation("planned-cell", &c.id, &verified));
    }
    Ok((subjects, obligations))
}
// Freeze the open review first. Only the second revision has the originator's disposition.
fn review_revision(
    w: &Store<'_>,
    plan: &RecordRef,
    id: &str,
    del: &mut Bodies,
    closed: bool,
) -> Result<()> {
    let mut review = parse(include_bytes!(
        "../../../../critx-review/tests/fixtures/review-r1.json"
    ))?;
    let revision = if closed { 2 } else { 1 };
    let scope = review.get_mut("scope").ok_or("missing fixture scope")?;
    object(scope)?.insert("plan".into(), json!(plan));
    let fields = object(&mut review)?;
    fields.insert("purpose".into(), json!("delivered_change"));
    fields.insert("work_id".into(), json!(w.work));
    fields.insert("revision".into(), json!(revision));
    fields.insert("dispositions".into(), if closed {
        json!([{"id":"answered","remark":"still-blocked","actor":"reviewer","action":{"reject":{"reason":"Fixture blocker does not apply to this delivery"}}}])
    } else {
        json!([])
    });
    let key = w.stage("review", "delivered", revision)?;
    let bytes = canonical_json_bytes(&review)?;
    let judged = protocol::review::decode(&bytes, &Limits::default())?;
    w.write(&key, &bytes, false)?;
    let rr = bind(key.clone(), &bytes, protocol::review::FORMAT);
    let subject = Bytes::of(key.clone(), &bytes);
    del.insert(key, bytes);
    del.insert(
        w.stage("review-credit", id, 1)?,
        canonical_json_bytes(
            &json!({"review":rr,"examined_review":rr,"plan":plan,"independent_route_met":true}),
        )?,
    );
    let remark = judged.remarks.first().ok_or("missing fixture remark")?;
    let mut row = obligation("finding", "still-blocked", std::slice::from_ref(&subject));
    let fields = object(&mut row)?;
    fields.insert("finding".into(), json!({"unit":remark.unit,"cites":[],"origin":remark.origin,"severity":remark.severity,"text":remark.text,"disposition":if closed {"reject"} else {"none"},"closed":closed,"orphaned":false,"rejecting_actor":closed.then_some("reviewer"),"entitled":true}));
    fields.insert(
        "outcome".into(),
        json!(if closed { "pass" } else { "fail" }),
    );
    del.insert(
        w.stage("examination", &format!("review-{id}-{revision}"), 1)?,
        canonical_json_bytes(&source(plan, &[subject], &[row]))?,
    );
    Ok(())
}
fn reject_unpromoted(root: &RepositoryRoot, first: &Path) -> Result<()> {
    let w = Store::open(root, "product", false)?;
    let (train, _) = read_train(first)?;
    let (key, p) = w.latest_plan()?;
    let decision = Decision {
        work_id: w.work.clone(),
        id: "candidate".into(),
        revision: std::num::NonZeroU64::MIN,
        plan: train.plan,
        observed_commits: p.observed_commits,
        snapshot: w.view(&Bodies::from([(key.clone(), w.read(&key)?)]))?,
        predecessor: None,
        owner_input: None,
        state: State::Fulfilled,
        reason: "fixture decision".into(),
        results: BTreeMap::from([(
            "AC-1".into(),
            protocol::CriterionResult {
                status: Status::AcceptedByOwner,
                support: vec![],
                reason: None,
            },
        )]),
    };
    let key = w.stage("decision", "candidate", 1)?;
    let body = protocol::encode(&Record::Decision(Box::new(decision)))?;
    w.write(&key, &body, false)?;
    let r = bind(key, &body, Decision::FORMAT);
    journal::record(&w, &r, &[], None)?;
    drop(w);
    assert!(
        refusal(owner::judged(
            root,
            "product",
            root,
            &root.canonical_path().join("out")
        ))?
        .contains("needs a promoted release plan")
    );
    Ok(())
}

fn assert_cell_states(assessment: &Value, state: &str) -> Result<()> {
    let cells = assessment
        .get("cells")
        .and_then(Value::as_array)
        .ok_or("missing assessment cells")?;
    assert_eq!(cells.len(), 2);
    assert!(
        cells
            .iter()
            .all(|cell| cell.get("state").and_then(Value::as_str) == Some(state))
    );
    Ok(())
}

#[test]
fn plan_bound_lock_still_requires_a_policy_digest() -> Result<()> {
    let (_tmp, workspace) = fixture()?;
    let dir = workspace.canonical_path();
    let file = dir.join("plan.json");
    let (key, bytes) = super::record(&workspace, &file)?;
    let (_, mut plan) = plan_record(key, &bytes)?;
    let lock = b"{}";
    plan.context.guidelines = Bytes::of(plan.context.guidelines.key.clone(), lock);
    fs::write(dir.join(plan.context.guidelines.key.as_str()), lock)?;
    fs::write(&file, protocol::encode(&Record::Plan(Box::new(plan)))?)?;
    let runs = dir.join("runs");
    let error = refusal(prepare(&workspace, &workspace, &file, &runs, None))?;
    assert!(error.contains("invalid type: null"), "{error}");
    assert!(!runs.exists());
    Ok(())
}

struct JudgedDelivery {
    decision: RecordRef,
    accepted_train: RecordRef,
    bodies: Bodies,
}

#[test]
fn assessed_cells_checked_delivery_and_scoped_owner_answer() -> Result<()> {
    let (_tmp, root) = fixture()?;
    let (current, judged) = assessed_delivery(&root)?;
    check_owner_answer(&root, &current, &judged, None)
}

#[test]
fn ac_01_5_ac_07_4_intact_candidate_requires_its_own_decision() -> Result<()> {
    let (_a, a) = fixture()?;
    let (_b, b) = generated_fixture(&["--second"])?;
    let (train_b, judged_b) = assessed_delivery(&b)?;
    check_owner_answer(&b, &train_b, &judged_b, None)?;
    let (train_a, judged_a) = assessed_delivery(&a)?;
    check_owner_answer(&a, &train_a, &judged_a, Some(&b))
}

fn assessed_delivery(root: &RepositoryRoot) -> Result<(std::path::PathBuf, JudgedDelivery)> {
    let dir = root.canonical_path();
    let request = |s: &str| Work {
        profile: Some("release".into()),
        source: Some(s.into()),
        ..Default::default()
    };
    prepare_checkouts(root, request("source.json"), None, None)?;
    let first = prepare(
        root,
        root,
        &dir.join(".critx/work/product/plan/plan-r1.json"),
        &dir.join("runs"),
        None,
    )?;
    reject_unpromoted(root, &first)?;
    plan::promote(root, &request("product"), None)?;
    let current = prepare(
        root,
        root,
        &dir.join(".critx/work/product/plan/plan-r2.json"),
        &dir.join("runs"),
        None,
    )?;
    let (t, bytes) = read_train(&current)?;
    assert_ne!(first, current);
    let (_, p) = plan_record(t.plan.key.clone(), &store::regular(root, &t.plan.key)?)?;
    let missing = evidence::assess(root, &p, &t, &[])?;
    assert_eq!(missing.get("stage_journal"), Some(&json!("local")));
    assert_cell_states(&missing, "unsupported")?;
    let judged = check_delivery(root, &first, &t, &bytes)?;
    let assessed = evidence::assess(root, &p, &t, &[])?;
    assert_cell_states(&assessed, "supported")?;
    Ok((current, judged))
}

fn stage_delivery(
    w: &Store<'_>,
    p: &Plan,
    pk: super::Key,
    t: &Train,
    bytes: &[u8],
    id: &str,
) -> Result<Bodies> {
    let plan_bytes = w.read(&pk)?;
    let mut del = Bodies::from([(pk, plan_bytes)]);
    let built = w.read(&input_key("out/bin/tool")?)?;
    let (subjects, obs) = stage_results(w, p, t, &built, &mut del)?;
    let ek = w.stage("examination", &format!("checks-{id}"), 1)?;
    let ex = canonical_json_bytes(&source(&t.plan, &subjects, &obs))?;
    w.write(&ek, &ex, false)?;
    del.insert(ek, ex);
    let inventory = critx_wire::inventory_bytes(
        &[Bytes::of(input_key("bin/tool")?, &built)],
        &Limits::default(),
    )?;
    let other = critx_wire::inventory_bytes(
        &[Bytes::of(input_key("chapter.md")?, b"chapter")],
        &Limits::default(),
    )?;
    let argument = canonical_json_bytes(&json!({
        "format":"critx.assurance-case/2",
        "case":{"id":"candidate","title":"Outgoing inventory","subject":"bin/tool","root_goal":"G1",
            "revision":{"number":1,"predecessor_sha256":null},"modules":[]},
        "nodes":[
            {"id":"G1","kind":"goal","statement":"The inventory identifies the outgoing tool.",
                "claim_kind":"observed","status":"supported","undeveloped":false,"uninstantiated":false},
            {"id":"Sn1","kind":"solution","statement":"Inventory of the fixture build.",
                "status":"supported","undeveloped":false,"uninstantiated":false,
                "evidence":{"path":"candidate.json","sha256":format!("sha256:{}",critx_wire::sha256_hex(&inventory)),
                    "kind":"observed","dimension":"evidence_linked","class":"technical_check",
                    "property":"The inventory identifies the outgoing tool."}}],
        "links":[{"id":"L1","kind":"supported_by","from":"G1","to":"Sn1"}],
        "authority_boundary":{"domain_acceptance":false,"external_authority":false}
    }))?;
    for (k, b) in [
        ("bin/tool", built),
        ("package.json", other),
        ("candidate.json", inventory),
        ("argument.json", argument),
        ("chapter.md", b"chapter".to_vec()),
        ("selected/train.json", bytes.to_vec()),
    ] {
        let k = input_key(k)?;
        w.write(&k, &b, false)?;
        del.insert(k, b);
    }
    Ok(del)
}

fn check_delivery(
    root: &RepositoryRoot,
    first: &Path,
    t: &Train,
    bytes: &[u8],
) -> Result<JudgedDelivery> {
    let dir = root.canonical_path();
    let w = Store::open(root, "product", false)?;
    let (pk, p) = w.latest_plan()?;
    let id = "decision-2-1";
    let mut del = stage_delivery(&w, &p, pk, t, bytes, id)?;
    let out = dir.join("out");
    review_revision(&w, &t.plan, id, &mut del, false)?;
    let mut d = Decision {
        work_id: w.work.clone(),
        id: id.into(),
        revision: std::num::NonZeroU64::MIN,
        plan: t.plan.clone(),
        observed_commits: p.observed_commits.clone(),
        snapshot: w.view(&del)?,
        predecessor: None,
        owner_input: None,
        state: State::Fulfilled,
        reason: "fixture decision".into(),
        results: BTreeMap::from([(
            "AC-1".into(),
            protocol::CriterionResult {
                status: Status::AcceptedByOwner,
                support: vec![],
                reason: None,
            },
        )]),
    };
    let journal = journal::local(&w)?;
    let open = d.clone();
    review_revision(&w, &t.plan, id, &mut del, true)?;
    d.snapshot = w.view(&del)?;
    let blocked = refusal(checked(
        &w,
        &journal,
        &open,
        &w.load_view(&open.snapshot)?,
        bytes,
        root,
        &out,
    ))?;
    assert!(
        blocked.contains(
            "still-blocked: release blocker has no supported disposition in the judged review"
        ),
        "{blocked}"
    );
    let check = |train: &[u8]| checked(&w, &journal, &d, &del, train, root, &out);
    let accepted = check(bytes)?;
    assert_eq!(
        Some(&accepted.key),
        p.release
            .as_ref()
            .and_then(|release| release.train.as_ref())
    );
    assert!(check(&fs::read(first)?).is_err());
    changed_files(&out, || check(bytes))?;
    d.state = State::AwaitingAcceptance;
    d.results
        .get_mut("AC-1")
        .ok_or("missing fixture criterion")?
        .status = Status::Pending;
    assert!(
        refusal(checked(&w, &journal, &d, &del, bytes, root, &out))?
            .contains("use a fulfilled decision")
    );
    let dk = w.stage("decision", id, 1)?;
    let db = protocol::encode(&Record::Decision(Box::new(d)))?;
    let dr = bind(dk.clone(), &db, Decision::FORMAT);
    journal::record(&w, &dr, &[], None)?;
    w.write(&dk, &db, false)?;
    Ok(JudgedDelivery {
        decision: dr,
        accepted_train: accepted,
        bodies: del,
    })
}

fn changed_files(out: &Path, check: impl Fn() -> Result<RecordRef>) -> Result<()> {
    let built = fs::read(out.join("bin/tool"))?;
    fs::write(out.join("bin/tool"), b"other")?;
    assert!(refusal(check())?.contains("outgoing bytes differ"));
    fs::write(out.join("bin/tool"), &built)?;
    fs::write(out.join("extra"), b"extra")?;
    assert!(refusal(check())?.contains("unexpected outgoing"));
    fs::remove_file(out.join("extra"))?;
    fs::remove_file(out.join("bin/tool"))?;
    assert!(refusal(check())?.contains("missing outgoing member bin/tool"));
    for name in ["bin/Tool", "bin/renamed"] {
        fs::write(out.join(name), b"built")?;
        assert!(refusal(check())?.contains(&format!("unexpected outgoing member {name}")));
        fs::remove_file(out.join(name))?;
    }
    fs::write(out.join("another"), b"different")?;
    assert!(refusal(check())?.contains("unexpected outgoing member another"));
    fs::remove_file(out.join("another"))?;
    fs::write(out.join("bin/tool"), &built)?;
    #[cfg(unix)]
    {
        let alias = out.with_file_name("alias");
        fs::hard_link(out.join("bin/tool"), &alias)?;
        assert!(refusal(check())?.contains("more than one hard link"));
        fs::remove_file(alias)?;
    }
    Ok(())
}

fn check_owner_answer(
    root: &RepositoryRoot,
    current: &Path,
    judged: &JudgedDelivery,
    other: Option<&RepositoryRoot>,
) -> Result<()> {
    let dir = root.canonical_path();
    let custody = journal::fixture_directory()?;
    let mut store = critx_state::store::FileStore::open(
        custody.path(),
        "product",
        critx_state::store::StoreKind::Mission,
    )?;
    let trust = critx_state::governance::HostTrust::default();
    trust.enroll("editor", Some("human-editor"), 100, 1)?;
    let dr = accept_pending(root, &judged.decision, &mut store, &trust)?;
    #[cfg(feature = "cli")]
    {
        let check = Operation::Check {
            train: current.to_owned(),
            workspace: dir.to_owned(),
            checkouts: dir.to_owned(),
            config: None,
            decision: dir.join(dr.key.as_str()),
            out: dir.join("out"),
        }
        .execute()?;
        let result = parse(check.as_bytes())?;
        assert_eq!(result.get("train"), Some(&json!(judged.accepted_train)));
        assert_eq!(result.get("stage_journal"), Some(&json!("local")));
    }
    // Exercise the same judged-delivery check the recorder calls, with explicit stage custody.
    let submit = |candidate: &RepositoryRoot| -> Result<Value> {
        let w = Store::open(root, "product", false)?;
        let (_, plan) = w.latest_plan()?;
        let Record::Decision(decision) =
            protocol::decode(Decision::FORMAT, &w.read(&dr.key)?, &Limits::default())?
        else {
            return Err("expected the fulfilled decision".into());
        };
        let (_, _, _, train) = owner::judged_release(
            &w,
            &dr,
            &decision,
            plan.release.as_ref().ok_or("expected release")?,
            &store,
            (candidate, &candidate.canonical_path().join("out")),
        )?;
        Ok(json!(train))
    };
    let inventory = |key: &str| -> Result<&Vec<u8>> {
        judged
            .bodies
            .get(&input_key(key)?)
            .ok_or_else(|| format!("missing fixture inventory {key}").into())
    };
    assert_ne!(inventory("candidate.json")?, inventory("package.json")?);
    fs::write(dir.join("candidate.json"), inventory("package.json")?)?;
    assert_eq!(
        refusal(submit(root))?,
        "candidate.json: current output differs from the judged release"
    );
    fs::write(dir.join("candidate.json"), inventory("candidate.json")?)?;
    let publish_stages = |build: bool| -> Result<()> {
        for (key, data) in &judged.bodies {
            if key.as_str().contains("/run/")
                && (parse(data)?.get("role") == Some(&json!("build"))) == build
            {
                let rr = bind(key.clone(), data, protocol::Run::FORMAT);
                store.put_immutable(
                    &format!("runner-stages/{}.json", rr.sha256),
                    &canonical_json_bytes(&rr)?,
                )?;
            }
        }
        Ok(())
    };
    publish_stages(false)?;
    assert!(refusal(submit(root))?.contains("supply current passing runner"));
    publish_stages(true)?;
    if let Some(other) = other {
        offer_other_candidate(root, other, &dr, || submit(other))?;
    }
    assert_eq!(submit(root)?, json!(judged.accepted_train));
    assert_eq!(fs::read(current)?, *inventory("selected/train.json")?);
    Ok(())
}

fn offer_other_candidate(
    root: &RepositoryRoot,
    other: &RepositoryRoot,
    decision: &RecordRef,
    authorize: impl Fn() -> Result<Value>,
) -> Result<()> {
    let dir = root.canonical_path();
    let other = other.canonical_path();
    let keys = ["argument.json", "candidate.json", "selected/train.json"];
    let mut originals = Vec::new();
    for key in keys {
        let path = dir.join(key);
        let original = fs::read(&path)?;
        let offered = fs::read(other.join(key))?;
        assert_ne!(original, offered, "{key}");
        fs::write(&path, offered)?;
        originals.push((key, original));
    }
    // The decision and its immutable snapshot stay in the first workspace.
    #[cfg(feature = "cli")]
    assert_eq!(
        refusal(
            Operation::Check {
                train: dir.join("selected/train.json"),
                workspace: dir.to_owned(),
                checkouts: other.to_owned(),
                config: None,
                decision: dir.join(decision.key.as_str()),
                out: other.join("out"),
            }
            .execute()
        )?,
        "expected the judged train at selected/train.json"
    );
    #[cfg(not(feature = "cli"))]
    let _ = decision;
    // Restore one output at a time: each remaining foreign binding has its own refusal.
    for (key, original) in originals.into_iter().rev() {
        assert_eq!(
            refusal(authorize())?,
            format!("{key}: current output differs from the judged release")
        );
        fs::write(dir.join(key), original)?;
    }
    Ok(())
}

fn accept_pending(
    root: &RepositoryRoot,
    decision: &RecordRef,
    store: &mut critx_state::store::FileStore,
    trust: &critx_state::governance::HostTrust,
) -> Result<RecordRef> {
    let accept = canonical_json_bytes(
        &json!({"owner":"editor","decision":decision,"answers":{"AC-1":true}}),
    )?;
    let cap = owner::tests::capability(
        store,
        trust,
        "product",
        &accept,
        decision,
        critx_state::records::Action::DomainAccept,
    )?;
    owner::accept(
        root,
        "product",
        &accept,
        Some(&owner::NativeOwner {
            mission: store,
            trust,
            capability: &cap,
            now: 10,
        }),
    )?;
    let w = Store::open(root, "product", false)?;
    w.saved(&w.stage("decision", "decision-2-1", 2)?, Decision::FORMAT)
}

const ATLAS: &[u8] = include_bytes!("../../../tests/fixtures/release-description/atlas.json");

fn fixture_commit(dir: &Path) -> Result<()> {
    for args in [
        vec!["init", "-q", "--template="],
        vec!["add", "."],
        vec!["commit", "-qm", "Pin inputs"],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        let output = git_env::run(|git| {
            git.current_dir(dir)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
        });
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
        }
    }
    Ok(())
}

fn fixture_package(dir: &Path, name: &str, version: &str, extra: &str) -> Result<()> {
    fs::create_dir_all(dir.join("src"))?;
    fs::write(dir.join("src/lib.rs"), "")?;
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname='{name}'\nversion='{version}'\nedition='2024'\n{extra}\n"),
    )?;
    Ok(())
}

fn fixture_pin(dir: &Path, id: &str) -> Result<super::Repo> {
    let checkout = dir.join(id);
    Ok(super::Repo {
        id: id.into(),
        commit: git::head(&checkout)?,
        tree: String::from_utf8(git::git(&checkout, &["rev-parse", "HEAD^{tree}"])?)?
            .trim()
            .into(),
    })
}

fn set_fixture(v: &mut Value, pointer: &str, value: Value) -> Result<()> {
    let (parent, name) = pointer.rsplit_once('/').ok_or("fixture pointer")?;
    object(v.pointer_mut(parent).ok_or("fixture parent")?)?.insert(name.into(), value);
    Ok(())
}

fn fixture_rows<'a>(v: &'a mut Value, pointer: &str) -> Result<&'a mut Vec<Value>> {
    v.pointer_mut(pointer)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{pointer}: expected fixture rows").into())
}

fn portable_plan(
    dir: &Path,
    description: &super::ReleaseDescription,
    pins: &[super::Repo],
) -> Result<std::path::PathBuf> {
    let mut p: Value = parse(include_bytes!(
        "../../../../critx-state/tests/fixtures/lifecycle/plan-r1.json"
    ))?;
    let key = input_key("release.json")?;
    fs::write(dir.join(key.as_str()), description.canonical())?;
    let policy = canonical_json_bytes(&json!({"policy_sha256":"a".repeat(64)}))?;
    fs::write(dir.join("guidelines.lock"), &policy)?;
    set_fixture(
        &mut p,
        "/context/guidelines",
        json!(Bytes::of(input_key("guidelines.lock")?, &policy)),
    )?;
    set_fixture(
        &mut p,
        "/scope/subjects",
        json!([Bytes::of(key, description.canonical())]),
    )?;
    set_fixture(
        &mut p,
        "/cells",
        json!(super::described_cells(description)?),
    )?;
    set_fixture(
        &mut p,
        "/observed_commits",
        json!(
            pins.iter()
                .map(|r| (&r.id, &r.commit))
                .collect::<BTreeMap<_, _>>()
        ),
    )?;
    if let Some(t) = description.intent().get("train") {
        let train = t.get("key").ok_or("train key")?;
        set_fixture(&mut p, "/release/scope", json!("combined"))?;
        set_fixture(&mut p, "/release/train", train.clone())?;
        fixture_rows(&mut p, "/scope/outputs")?.push(train.clone());
    }
    let path = dir.join("plan.json");
    fs::write(&path, canonical_json_bytes(&p)?)?;
    Ok(path)
}

#[test]
fn product_and_tag_dispatch_resolve_without_writing_a_combined_train() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = root(tmp.path())?;
    let dir = w.canonical_path();
    let atlas = dir.join("atlas");
    fixture_package(&atlas, "atlas-cli", "1.4.0", "")?;
    fs::create_dir(atlas.join("docs"))?;
    fs::write(atlas.join("docs/index"), "guide")?;
    fs::write(
        atlas.join("Cargo.lock"),
        "version=4\n[[package]]\nname='atlas-cli'\nversion='1.4.0'\n",
    )?;
    fixture_commit(&atlas)?;
    let mut intent = parse(ATLAS)?;
    for dispatch in [false, true] {
        if dispatch {
            set_fixture(
                &mut intent,
                "/destinations/publish-run",
                json!({"target":"jobs","coordinate":"atlas/tagged","audience":"public"}),
            )?;
            fixture_rows(&mut intent,"/steps")?.extend([
                json!({"id":"publish","kind":"ci.dispatch","needs":["tag"],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"publish-run","authority":"publisher"}),
                json!({"id":"published-jobs","kind":"ci.observe","needs":["publish"],"inputs":[],"outputs":[],"params":{"source":"atlas"}})]);
            fixture_rows(&mut intent, "/batches/packages/steps")?.push(json!("publish"));
        }
        let d = super::ReleaseDescription::read(&canonical_json_bytes(&intent)?)?;
        let path = portable_plan(dir, &d, &[fixture_pin(dir, "atlas")?])?;
        let output = prepare(&w, &w, &path, &dir.join("runs"), None)?;
        assert_eq!(
            output.file_name().and_then(|s| s.to_str()),
            Some("resolution.json")
        );
        let report = parse(&fs::read(output)?)?;
        let r = report.get("resolution").ok_or("product resolution")?;
        assert_eq!(
            r.pointer("/resolver/package_order"),
            Some(&json!(["atlas-cli"]))
        );
        assert_eq!(
            r.pointer("/resolver/cell_locks/cli-linux"),
            Some(&json!(["atlas/Cargo.lock"]))
        );
        assert_eq!(
            r.get("units")
                .and_then(Value::as_array)
                .ok_or("units")?
                .iter()
                .filter_map(|u| u.get("id").and_then(Value::as_str))
                .collect::<Vec<_>>(),
            ["atlas-cli", "guide"]
        );
        assert_eq!(
            r.pointer("/resolver/step_needs/publish").is_some(),
            dispatch
        );
    }
    Ok(())
}

#[test]
fn path_only_dev_cycle_prepares_but_versioned_dev_orders_packages() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = root(tmp.path())?;
    let dir = w.canonical_path();
    let atlas = dir.join("atlas");
    let app = "[workspace]\nmembers=['helper']\n[dev-dependencies]";
    fixture_package(
        &atlas,
        "atlas-cli",
        "1.4.0",
        &format!("{app}\nhelper={{path='helper'}}"),
    )?;
    fixture_package(
        &atlas.join("helper"),
        "helper",
        "1.0.0",
        "[dependencies]\natlas-cli={path='..'}",
    )?;
    fs::create_dir(atlas.join("docs"))?;
    fs::write(atlas.join("docs/page"), "page")?;
    fs::write(
        atlas.join("Cargo.lock"),
        "version=4\n[[package]]\nname='atlas-cli'\nversion='1.4.0'\ndependencies=['helper']\n[[package]]\nname='helper'\nversion='1.0.0'\ndependencies=['atlas-cli']\n",
    )?;
    fixture_commit(&atlas)?;
    let mut intent = parse(ATLAS)?;
    set_fixture(
        &mut intent,
        "/units/helper",
        json!({"repo":"atlas","kind":"manifest","path":"helper/Cargo.toml","uses":["tested","uploaded"]}),
    )?;
    set_fixture(
        &mut intent,
        "/checks/helper",
        json!({"suite":"helper","units":["helper"],"features":[],"target":"x86_64-unknown-linux-gnu","predicate":"tests-pass","freshness":"inputs"}),
    )?;
    set_fixture(
        &mut intent,
        "/destinations/helper",
        json!({"target":"registry","coordinate":"helper/1.0.0","audience":"public"}),
    )?;
    fixture_rows(&mut intent, "/steps")?.extend([
        json!({"id":"lock-helper","kind":"lock.resolve","needs":[],"inputs":[],"outputs":[],"params":{"unit":"helper"}}),
        json!({"id":"send-helper","kind":"crate.upload","needs":["tag","lock-helper"],"inputs":["helper"],"outputs":[],"params":{"unit":"helper"},"destination":"helper","authority":"publisher"}),
    ]);
    fixture_rows(&mut intent, "/batches/packages/steps")?.push(json!("send-helper"));
    let desc = super::ReleaseDescription::read(&canonical_json_bytes(&intent)?)?;
    let resolve = || super::resolve_description(&w, &desc, &[fixture_pin(dir, "atlas")?], b"{}");
    let result = resolve()?;
    assert_eq!(result.resolver.package_order, ["atlas-cli", "helper"]);
    assert!(
        result
            .resolver
            .step_needs
            .get("send-helper")
            .is_some_and(|s| s.contains("send-cli"))
    );
    assert!(
        result
            .resolver
            .step_needs
            .get("send-cli")
            .is_some_and(|s| !s.contains("send-helper"))
    );
    assert!(result.edges.iter().any(|e| e.consumer == "atlas-cli"
        && e.provider == "helper"
        && e.purpose == "test"
        && e.cells.contains("cli-linux")));
    assert!(result.edges.iter().any(|e| e.consumer == "helper"
        && e.provider == "atlas-cli"
        && e.cells.contains("helper")));
    fixture_package(
        &atlas,
        "atlas-cli",
        "1.4.0",
        &format!("{app}\nhelper={{path='helper', version='*'}}"),
    )?;
    fixture_commit(&atlas)?;
    let err = refusal(resolve())?;
    assert!(
        err.contains("atlas-cli requires helper (versioned dev)")
            && err.contains("helper requires atlas-cli (normal)"),
        "{err}"
    );
    fixture_package(
        &atlas,
        "atlas-cli",
        "1.4.0",
        "[workspace]\nmembers=['helper']\n[build-dependencies]\nhelper={path='helper'}",
    )?;
    fixture_commit(&atlas)?;
    let err = refusal(resolve())?;
    assert!(
        err.contains("atlas-cli requires helper (build)")
            && err.contains("helper requires atlas-cli (normal)"),
        "{err}"
    );
    Ok(())
}

#[test]
fn unit_selectors_bind_file_identity_and_cargo_package_name() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = root(tmp.path())?;
    let dir = w.canonical_path();
    let atlas = dir.join("atlas");
    fixture_package(&atlas, "atlas-cli", "1.4.0", "")?;
    fs::create_dir(atlas.join("docs"))?;
    fs::write(
        atlas.join("Cargo.lock"),
        "version=4\n[[package]]\nname='atlas-cli'\nversion='1.4.0'\n",
    )?;
    fixture_commit(&atlas)?;
    let resolve = |intent: &Value| {
        let desc = super::ReleaseDescription::read(&canonical_json_bytes(intent)?)?;
        super::resolve_description(&w, &desc, &[fixture_pin(dir, "atlas")?], b"{}")
    };
    let mut intent = parse(ATLAS)?;
    let manifest = fs::read(atlas.join("Cargo.toml"))?;
    let binding = Bytes::of(input_key("atlas/other")?, &manifest);
    set_fixture(&mut intent, "/units/atlas-cli/bytes", json!(binding))?;
    assert!(refusal(resolve(&intent))?.contains("atlas/Cargo.toml: bind this file's logical key"));
    set_fixture(
        &mut intent,
        "/units/atlas-cli/bytes",
        json!(Bytes::of(input_key("atlas/Cargo.toml")?, &manifest)),
    )?;
    fs::write(atlas.join("docs/page"), "page")?;
    fixture_commit(&atlas)?;
    set_fixture(&mut intent, "/units/guide/bytes", json!(binding))?;
    assert!(refusal(resolve(&intent))?.contains("omit bytes for a directory"));
    let mut intent = parse(ATLAS)?;
    set_fixture(
        &mut intent,
        "/units/alias",
        json!({"repo":"atlas","kind":"manifest","path":"Cargo.toml","uses":["tested"]}),
    )?;
    assert!(
        refusal(resolve(&intent))?
            .contains("name manifest unit alias after its Cargo package atlas-cli")
    );
    fs::write(
        atlas.join("rust-toolchain.toml"),
        "[toolchain]\nchannel='0.0.0'\n",
    )?;
    fixture_commit(&atlas)?;
    let err = refusal(resolve(&parse(ATLAS)?))?;
    assert!(err.contains("0.0.0") && err.contains("next:"), "{err}");
    Ok(())
}

fn mixed_checkouts(dir: &Path) -> Result<()> {
    let app = dir.join("atlas");
    let lib = dir.join("support");
    fixture_package(
        &app,
        "atlas-cli",
        "1.4.0",
        "[workspace]\n[workspace.dependencies]\nalias={package='support', version='=1.4.0'}\n[target.'cfg(windows)'.build-dependencies]\nalias.workspace=true\n[dev-dependencies]\ncfg-if='=1.0.5'",
    )?;
    fixture_package(
        &lib,
        "support",
        "1.4.0",
        "[workspace]\nexclude=['vendor/fork']\n[dependencies]\nv={package='fork',path='vendor/fork',optional=true}",
    )?;
    fs::write(dir.join("Cargo.toml"), "[workspace]\nmembers=[]\n")?;
    fixture_package(&lib.join("vendor/fork"), "fork", "1.4.0", "")?;
    fs::write(
        lib.join("vendor/fork/Cargo.toml"),
        "[package]\nname='fork'\nedition='2024'\n",
    )?;
    let seed = dir.join("seed");
    fixture_package(&seed, "cfg-if", "1.0.5", "[workspace]")?;
    fs::write(
        seed.join("Cargo.lock"),
        "version=4\n[[package]]\nname='cfg-if'\nversion='1.0.5'\n",
    )?;
    fixture_commit(&seed)?;
    fs::create_dir(app.join("docs"))?;
    fs::write(app.join("docs/index"), "guide")?;
    let shared = "[[package]]\nname='support'\nversion='1.4.0'\n";
    let fork = "[[package]]\nname='fork'\nversion='0.0.0'\n";
    fs::write(
        lib.join("Cargo.lock"),
        format!("version=4\n{shared}dependencies=['fork']\n{fork}"),
    )?;
    fs::write(
        app.join("Cargo.lock"),
        format!(
            "version=4\n[[package]]\nname='atlas-cli'\nversion='1.4.0'\ndependencies=['support','cfg-if']\n{shared}[[package]]\nname='cfg-if'\nversion='1.0.5'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600'\n"
        ),
    )?;
    fixture_commit(&app)?;
    fixture_commit(&lib)?;
    Ok(())
}

fn mixed_intent() -> Result<Value> {
    let mut intent = parse(ATLAS)?;
    set_fixture(&mut intent, "/sources", json!(["atlas", "support", "seed"]))?;
    set_fixture(
        &mut intent,
        "/units/cfg-if",
        json!({"repo":"seed","path":"Cargo.toml","kind":"manifest","uses":["delivered"]}),
    )?;
    set_fixture(
        &mut intent,
        "/units/support",
        json!({"repo":"support","path":"Cargo.toml","kind":"manifest","uses":["tested"]}),
    )?;
    set_fixture(
        &mut intent,
        "/checks/support-linux",
        json!({"suite":"support-check","units":["support"],"features":["v"],"target":"x86_64-unknown-linux-gnu","predicate":"tests-pass","freshness":"inputs"}),
    )?;
    set_fixture(
        &mut intent,
        "/train",
        json!({"key":"selected/train.json","format":super::FORMAT_V2}),
    )?;
    Ok(intent)
}

#[test]
fn locked_consumers_select_their_own_overrides_and_recheck_transitive_vendor_bytes() -> Result<()> {
    const CHILD: &str = "CRITX_MIXED_RESOLUTION_FIXTURE";
    if std::env::var_os(CHILD).is_some() {
        return mixed_resolution_in_private_cargo_home();
    }
    let home = tempfile::tempdir()?;
    // Any Cargo resolution from below scratch would read this ancestor configuration.
    let scratch = home.path().join("scratch");
    fs::create_dir(&scratch)?;
    fs::create_dir(home.path().join(".cargo"))?;
    fs::write(home.path().join(".cargo/config.toml"), "not valid TOML!")?;
    let vendor = home.path().join("vendor");
    let package = vendor.join("cfg-if");
    fixture_package(&package, "cfg-if", "1.0.5", "")?;
    fs::write(
        package.join(".cargo-checksum.json"),
        json!({"files": {}, "package": "4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600"}).to_string(),
    )?;
    fs::write(
        home.path().join("config.toml"),
        format!(
            "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory={}\n",
            toml_edit::Value::from(vendor.to_str().ok_or("non-UTF-8 fixture path")?)
        ),
    )?;
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "lifecycle::train::tests::locked_consumers_select_their_own_overrides_and_recheck_transitive_vendor_bytes", "--nocapture"])
        .env(CHILD, "1")
        .env("CARGO_HOME", home.path())
        .env("CARGO_NET_OFFLINE", "true")
        .env("TMPDIR", &scratch)
        .env("TMP", &scratch)
        .env("TEMP", &scratch)
        .output()?;
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
        "child test not selected"
    );
    Ok(())
}

fn mixed_resolution_in_private_cargo_home() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = root(tmp.path())?;
    let dir = w.canonical_path();
    mixed_checkouts(dir)?;
    let lib = dir.join("support");
    let mut intent = mixed_intent()?;
    let d = super::ReleaseDescription::read(&canonical_json_bytes(&intent)?)?;
    let mut pins = [
        fixture_pin(dir, "atlas")?,
        fixture_pin(dir, "support")?,
        fixture_pin(dir, "seed")?,
    ];
    let [app_pin, ..] = &pins;
    let path = portable_plan(dir, &d, &pins)?;
    let train = prepare(&w, &w, &path, &dir.join("runs"), None)?;
    #[cfg(feature = "cli")]
    assert!(
        refusal(
            Operation::Assess {
                train: train.clone(),
                workspace: dir.into(),
                package_check: vec![]
            }
            .execute()
        )?
        .contains("needs their registered suites")
    );
    let (t, _) = read_train(&train)?;
    assert_eq!(t.format, super::FORMAT_V2);
    let inputs = t.resolver.ok_or("no frozen resolver inputs")?;
    let app_inputs = inputs
        .consumers
        .get(&input_key("atlas/Cargo.lock")?)
        .ok_or("missing app")?;
    let lib_inputs = inputs
        .consumers
        .get(&input_key("support/Cargo.lock")?)
        .ok_or("missing support")?;
    assert_eq!(
        app_inputs.overrides,
        BTreeMap::from([("support".into(), input_key("support/Cargo.toml")?)])
    );
    assert!(lib_inputs.overrides.is_empty());
    assert!(!app_inputs.toolchain_pinned);
    let version = Command::new("cargo")
        .arg("--version")
        .current_dir(dir)
        .output()?;
    assert_eq!(
        std::str::from_utf8(&version.stdout)?
            .split_whitespace()
            .nth(1),
        Some(app_inputs.toolchain.as_str())
    );
    assert!(
        lib_inputs
            .files
            .contains_key(&input_key("support/vendor/fork/Cargo.toml")?)
    );
    assert!(t.edges.iter().any(|e| e.consumer == "atlas-cli"
        && e.provider == "cfg-if"
        && e.purpose == "test"
        && matches!(
            &e.resolution,
            super::Resolution::Provider(super::Provider::Registry { lock_commit, matched_source, lock, checksum, .. })
            if lock_commit == &app_pin.commit && matched_source.as_ref().map(super::Key::as_str) == Some("seed/Cargo.toml") && lock.as_str() == "atlas/Cargo.lock"
                && checksum.as_str() == "4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600"
        )));
    assert!(t.edges.iter().any(|e| e.consumer == "support"
        && e.provider == "fork"
        && e.cells.contains("support-linux")));
    assert_eq!(
        inputs.package_order,
        ["cfg-if", "fork", "support", "atlas-cli"]
    );
    assert!(
        refusal(inputs.check_order(&["atlas-cli".into(), "support".into(), "fork".into()]))?
            .contains("place provider support before atlas-cli")
    );
    // The dependency named in the consumer's manifest contradicts the authored lock step order.
    fixture_rows(&mut intent,"/steps")?.push(json!({"id":"support-lock","kind":"lock.resolve","params":{"unit":"support"},"needs":["locks"],"inputs":[],"outputs":[]}));
    let reversed = super::ReleaseDescription::read(&canonical_json_bytes(&intent)?)?;
    assert!(
        refusal(super::resolve_description(&w, &reversed, &pins, b"{}"))?
            .contains("order conflicts")
    );
    let [first, ..] = &mut pins;
    first.tree = "0".repeat(40);
    assert!(
        refusal(super::resolve_description(&w, &d, &pins, b"{}"))?
            .contains("checkout tree differs")
    );
    fs::write(lib.join("vendor/fork/Cargo.toml"), "# changed")?;
    assert!(
        refusal(inputs.recheck(&w))?
            .contains("support/vendor/fork/Cargo.toml: expected resolver digest")
    );
    Ok(())
}

#[test]
fn committed_policy_drift_names_the_checkout_and_command_and_needs_successor_pins() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let w = root(tmp.path())?;
    let dir = w.canonical_path();
    let policy = dir.join("guidelines");
    let manual = dir.join("manual");
    fs::create_dir(&policy)?;
    fs::create_dir(&manual)?;
    fs::write(policy.join("guidelines.json"),br#"{"format":"critx.guidelines/2","version":"1","records":{"justifications":"justifications.json"},"lints":"lints.toml"}"#)?;
    fs::write(policy.join("justifications.json"), br#"{"classes":[]}"#)?;
    fs::write(
        policy.join("lints.toml"),
        "[lints.rust]\nunsafe_code='deny'\n",
    )?;
    fixture_commit(&policy)?;
    fs::write(manual.join("guide"), "guide")?;
    crate::guidelines::update(&root(&manual)?, &policy, false)?;
    let lock = manual.join("critx-guidelines.lock");
    let correct = fs::read(&lock)?;
    let mut stale = parse(&correct)?;
    set_fixture(&mut stale, "/commit", json!("0".repeat(40)))?;
    fs::write(&lock, canonical_json_bytes(&stale)?)?;
    fixture_commit(&manual)?;
    let desc = super::ReleaseDescription::read(&canonical_json_bytes(&json!({
        "format":super::ReleaseDescription::FORMAT, "id":"manual","version":"1","sources":["manual","guidelines"],
        "units":{"guide":{"kind":"artifact","repo":"manual","path":"guide","uses":["delivered"]}},
        "policy":{"source":"guidelines","path":"guidelines.json","locks":{"manual":"critx-guidelines.lock"}},
        "checks":{"guide-text":{"suite":"manual","units":["guide"],"target":"linux","features":[],"predicate":"readable","freshness":"inputs"}},"correction_evidence":"exact_plan","steps":[],"batches":{},"destinations":{},"authorities":{},"validation":{}
    }))?)?;
    let pins = [fixture_pin(dir, "manual")?, fixture_pin(dir, "guidelines")?];
    let held = refusal(super::resolve_description(&w, &desc, &pins, &correct))?;
    assert!(
        held.contains("manual/critx-guidelines.lock")
            && held.contains("in manual run `critx-workflow guidelines update --from")
            && held.contains("freeze successor pins"),
        "{held}"
    );
    fs::write(&lock, &correct)?;
    fixture_commit(&manual)?;
    assert!(
        refusal(super::resolve_description(&w, &desc, &pins, &correct))?
            .contains("expected provider manual at")
    );
    let successor = [fixture_pin(dir, "manual")?, fixture_pin(dir, "guidelines")?];
    let corrected = super::resolve_description(&w, &desc, &successor, &correct)?;
    assert_eq!(
        corrected
            .units
            .iter()
            .map(|u| u.id.as_str())
            .collect::<Vec<_>>(),
        ["guide"]
    );
    let mut source = parse(include_bytes!(
        "../../../tests/fixtures/lifecycle/release.json"
    ))?;
    set_fixture(&mut source, "/description", json!("release.json"))?;
    set_fixture(
        &mut source,
        "/observed_commits",
        json!(
            successor
                .iter()
                .map(|r| (&r.id, &r.commit))
                .collect::<BTreeMap<_, _>>()
        ),
    )?;
    set_fixture(&mut source, "/cells", json!([]))?;
    fs::write(dir.join("source.json"), canonical_json_bytes(&source)?)?;
    fs::write(dir.join("release.json"), desc.canonical())?;
    prepare_checkouts(
        &w,
        Work {
            profile: Some("release".into()),
            source: Some("source.json".into()),
            ..Default::default()
        },
        None,
        None,
    )?;
    let (_, plan) = Store::open(&w, "product", false)?.latest_plan()?;
    assert_eq!(
        plan.context.guidelines,
        Bytes::of(input_key("critx-guidelines.lock")?, &correct)
    );
    Ok(())
}

#[test]
fn freeze_binds_the_description_and_keeps_policy_cells_on_the_prepared_train() -> Result<()> {
    let (_tmp, w) = fixture()?;
    let dir = w.canonical_path();
    let mut source = parse(&fs::read(dir.join("source.json"))?)?;
    let mut legacy: Train =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/train/train.json"))?;
    let units: BTreeMap<_, _> = legacy
        .units
        .iter()
        .map(|u| {
            let kind = if u.path.as_str().ends_with("Cargo.toml") {
                "manifest"
            } else if u.path.as_str().ends_with("compat.json") {
                "compatibility"
            } else {
                "policy"
            };
            (
                &u.id,
                json!({"kind":kind,"repo":u.repo,"path":u.path,"uses":["tested"]}),
            )
        })
        .collect();
    let [first, second] = legacy.cells.as_slice() else {
        return Err("expected two frozen fixtures".into());
    };
    let desc = canonical_json_bytes(&json!({
        "format":super::ReleaseDescription::FORMAT, "id":"libraries","version":"1",
        "sources":legacy.repos.iter().map(|r|&r.id).collect::<Vec<_>>(), "units":units,
        "checks":{&first.id:{"suite":first.suite,"target":first.target,"units":first.units,"features":first.features,"predicate":"tests-pass","freshness":"inputs"}},
        "train":{"key":"selected/train.json","format":super::FORMAT_V2},
        "correction_evidence":"matching_inputs","steps":[],"batches":{},"destinations":{},"authorities":{},"validation":{}
    }))?;
    set_fixture(&mut source, "/description", json!("release.json"))?;
    set_fixture(&mut source, "/cells", json!([second]))?;
    fs::write(dir.join("release.json"), &desc)?;
    fs::write(dir.join("source.json"), canonical_json_bytes(&source)?)?;
    prepare_checkouts(
        &w,
        Work {
            profile: Some("release".into()),
            source: Some("source.json".into()),
            ..Default::default()
        },
        None,
        None,
    )?;
    let store = Store::open(&w, "product", false)?;
    let (key, p) = store.latest_plan()?;
    drop(store);
    assert_eq!(
        p.scope.subjects,
        [Bytes::of(input_key("release.json")?, &desc)]
    );
    fs::write(dir.join("release.json"), "not the frozen subject")?;
    let file = prepare(&w, &w, &dir.join(key.as_str()), &dir.join("runs"), None)?;
    let (train, _) = read_train(&file)?;
    legacy.cells.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(train.cells, legacy.cells);
    assert_eq!(
        train.description,
        Some(Bytes::of(input_key("release.json")?, &desc))
    );
    assert_eq!(
        train.units.iter().map(|u| &u.id).collect::<Vec<_>>(),
        legacy.units.iter().map(|u| &u.id).collect::<Vec<_>>()
    );
    Ok(())
}
