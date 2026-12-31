use super::{
    Bodies, Bytes, Decision, Key, Limits, Path, Plan, Record, RecordRef, Result, Store, Train,
    bind, canonical_json_bytes, logical, parse, protocol, root, store,
};
#[cfg(any(feature = "cli", test))]
use super::{REPOS, RepositoryRoot, local_file};
#[cfg(any(feature = "cli", test))]
use crate::lifecycle::journal;
use critx_cert::{Examination, Outcome};
use protocol::{Role, Run};
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(any(feature = "cli", test))]
use std::path::PathBuf;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

struct Attempt {
    run: Run,
    binding: Bytes,
    admitted: bool,
    stage_pass: bool,
}
fn rows(
    w: &Store<'_>,
    journal: &critx_state::store::FileStore,
    del: &Bodies,
    decision: Option<&Decision>,
) -> Result<(Vec<Attempt>, Vec<Examination>)> {
    let mut runs = Vec::new();
    let mut exams = Vec::new();
    let prefix = w.key("run")?.to_string() + "/";
    let exam_prefix = w.key("examination")?.to_string() + "/checks-";
    let expected = decision
        .map(|d| w.stage("examination", &format!("checks-{}", d.id), 1))
        .transpose()?;
    for (key, b) in del {
        if key.as_str().starts_with(&prefix) {
            let Record::Run(r) = protocol::decode(Run::FORMAT, b, &Limits::default())? else {
                return Err("expected runner record".into());
            };
            let reference = bind(key.clone(), b, Run::FORMAT);
            let data = canonical_json_bytes(&reference)?;
            let admitted = journal
                .get_immutable(
                    &format!("runner-stages/{}.json", reference.sha256),
                    &critx_wire::Digest::from_bytes(&data),
                )
                .is_ok();
            let stage_pass = admitted
                && r.native
                    .iter()
                    .flatten()
                    .any(|r| r.format == critx_cert::FORMAT)
                && journal
                    .get_immutable(
                        &format!("examined-stages/{}.json", reference.sha256),
                        &critx_wire::Digest::from_bytes(&data),
                    )
                    .is_ok();
            runs.push(Attempt {
                run: *r,
                binding: Bytes::of(key.clone(), b),
                admitted,
                stage_pass,
            });
        } else if key.as_str().starts_with(&exam_prefix)
            && expected.as_ref().is_none_or(|k| k == key)
        {
            let exam: Examination = serde_json::from_value(parse(b)?)?;
            exam.canonical_bytes()?;
            exams.push(exam);
        }
    }
    Ok((runs, exams))
}
fn checkout_pins(t: &Train) -> BTreeMap<String, String> {
    t.repos
        .iter()
        .map(|r| (r.id.clone(), r.commit.clone()))
        .collect()
}
type BuildOutputs = BTreeSet<(Key, u64, String)>;
// The round host resolves both frozen obligations for this run and stage and calls
// train::credit::matching_inputs. A train file alone has no round or successor inventories.
pub(super) type Lookup<'a, I> =
    dyn Fn(&Bytes, &Run, &RecordRef, &protocol::Cell) -> Option<(&'a I, &'a I)> + 'a;
pub(super) struct RevisionInputs<'a, M, I> {
    pub mode: M,
    pub obligations: &'a Lookup<'a, I>,
    pub matching_inputs: fn(M, &I, &I) -> bool,
}
fn inspect(
    t: &Train,
    runs: &[Attempt],
    exams: &[Examination],
    packages: &[Value],
) -> Result<(Vec<Value>, BuildOutputs)> {
    inspect_revision::<(), ()>(t, runs, exams, packages, None)
}
fn selection_matches(
    r: &Run,
    cell: &protocol::Cell,
    suite: &critx_runners::catalog::Suite,
) -> bool {
    r.target == cell.target
        && r.stage_id
            .as_ref()
            .is_some_and(|stage| suite.stages.contains(stage))
        && r.selection.as_ref().is_some_and(|s| {
            s.features.iter().collect::<BTreeSet<_>>() == cell.features.iter().collect()
                && s.parameters.get("suite") == Some(&json!(suite.id))
                && s.parameters.get("revision") == Some(&json!(suite.revision))
                && s.parameters.get("target") == Some(&json!(cell.target))
                && s.parameters.get("packages") == Some(&json!(suite.packages))
                && s.parameters.get("default_features") == Some(&json!(suite.default_features))
        })
}
fn cell_predicate(attempt: &Attempt, cell: &protocol::Cell, exams: &[Examination]) -> (bool, bool) {
    let mut passed = false;
    let mut incomplete = false;
    let mut failed = false;
    for exam in exams.iter().filter(|e| {
        e.subjects.contains(&attempt.binding)
            && matches!(&e.basis,critx_cert::Basis::Plan(p) if Some(p) == attempt.run.plan.as_ref())
    }) {
        for row in exam
            .obligations
            .iter()
            .filter(|row| row.required && row.evidence.contains(&attempt.binding))
        {
            failed |= row.outcome == Outcome::Fail;
            incomplete |= row.outcome != Outcome::Pass;
            passed |= row.outcome == Outcome::Pass
                && row.criterion == "planned-cell"
                && row.target == cell.id;
        }
    }
    (passed && !incomplete, failed)
}
fn inspect_revision<M: Copy, I>(
    t: &Train,
    runs: &[Attempt],
    exams: &[Examination],
    packages: &[Value],
    compare: Option<&RevisionInputs<'_, M, I>>,
) -> Result<(Vec<Value>, BuildOutputs)> {
    let commits = checkout_pins(t);
    let mut outputs = BTreeSet::new();
    let mut result = Vec::new();
    for c in &t.cells {
        let suite = critx_runners::catalog::suite(c.suite.split('@').next().unwrap_or(&c.suite))?;
        let mut completed = BTreeSet::new();
        let mut attempts = Vec::new();
        let mut failed = false;
        let mut current_attempt = false;
        let mut examined = false;
        for a in runs
            .iter()
            .filter(|a| a.run.cell_id.as_deref() == Some(&c.id))
        {
            let r = &a.run;
            let stage = r.stage_id.as_deref().unwrap_or("");
            let same_plan = r.plan.as_ref() == Some(&t.plan);
            let has_stage_exam = r
                .native
                .iter()
                .flatten()
                .any(|rr| rr.format == critx_cert::FORMAT);
            let current = a.admitted
                && selection_matches(r, c, &suite)
                && if let Some(cxt) = compare {
                    has_stage_exam
                        && r.plan.is_some()
                        && r.observed_commits.as_ref().is_some_and(|v| !v.is_empty())
                        && (cxt.obligations)(&a.binding, r, &t.plan, c)
                            .is_some_and(|(old, new)| (cxt.matching_inputs)(cxt.mode, old, new))
                } else {
                    same_plan && r.observed_commits.as_ref() == Some(&commits)
                };
            let carried = current && !same_plan;
            current_attempt |= current;
            let mut passed = false;
            let attempt_state = if !current {
                "stale"
            } else if r.outcome == protocol::Outcome::Failed {
                failed = true;
                "failed"
            } else if r.outcome == protocol::Outcome::Cancelled {
                "interrupted"
            } else if r.outcome == protocol::Outcome::Blocked {
                "blocked"
            } else if r.outcome == protocol::Outcome::Uncertain {
                "uncertain"
            } else {
                // Earlier plan-bound builds supplied products, never verification predicates.
                let original_completion = same_plan
                    && !has_stage_exam
                    && r.tool_receipt.as_ref().is_some_and(|receipt| {
                        receipt.termination == protocol::Termination::Code(0)
                            && receipt.omissions.is_empty()
                    });
                if r.role == Role::Build && (a.stage_pass || original_completion) {
                    outputs.extend(
                        r.outputs
                            .iter()
                            .map(|b| (b.key.clone(), b.byte_len, b.sha256.to_string())),
                    );
                }
                let (predicate, negative) = cell_predicate(a, c, exams);
                failed |= negative;
                let verified =
                    r.role == Role::Verify && predicate && (a.stage_pass || original_completion);
                examined |= verified;
                passed = a.stage_pass || verified;
                if passed || (r.role == Role::Build && original_completion) {
                    completed.insert(stage);
                }
                "completed"
            };
            attempts.push(
                json!({"run":a.binding,"plan":r.plan,"stage":stage,"state":attempt_state,"examined_pass":passed,"carried":carried,"examinations":r.native.iter().flatten().filter(|rr|rr.format == critx_cert::FORMAT).collect::<Vec<_>>()}),
            );
        }
        let missing = suite
            .stages
            .iter()
            .filter(|s| !completed.contains(s.as_str()))
            .collect::<Vec<_>>();
        let pkg = packages
            .iter()
            .filter(|row| row.get("cell_id").and_then(Value::as_str) == Some(c.id.as_str()))
            .collect::<Vec<_>>();
        let state = if failed {
            "failed"
        } else if missing.is_empty() && examined {
            "supported"
        } else if !attempts.is_empty() && !current_attempt {
            "stale"
        } else {
            "unsupported"
        };
        result.push(json!({"id":c.id,"suite":c.suite,"target":c.target,"units":c.units,"state":state,"missing_stages":missing,"attempts":attempts,"package_checks":pkg}));
    }
    Ok((result, outputs))
}
#[cfg(any(feature = "cli", test))]
pub(super) fn assess(
    root: &RepositoryRoot,
    p: &Plan,
    t: &Train,
    package: &[PathBuf],
) -> Result<Value> {
    assess_revision::<(), ()>(root, p, t, package, None)
}
#[cfg(any(feature = "cli", test))]
pub(super) fn assess_revision<M: Copy, I>(
    root: &RepositoryRoot,
    p: &Plan,
    t: &Train,
    package: &[PathBuf],
    compare: Option<&RevisionInputs<'_, M, I>>,
) -> Result<Value> {
    let pins = checkout_pins(t);
    if pins.len() != t.repos.len()
        || (t.format == super::FORMAT
            && (pins.len() != REPOS.len() || !REPOS.iter().all(|id| pins.contains_key(*id))))
        || Some(&pins) != p.observed_commits.as_ref()
    {
        return Err("train checkouts differ from the frozen plan".into());
    }
    let mut packages = Vec::new();
    for file in package {
        let v = parse(&local_file(file)?)?;
        packages.extend(
            v.pointer("/detail/cells")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    let given = if v.get("host").is_some_and(Value::is_string)
                        && v.get("cases").is_some_and(Value::is_array)
                    {
                        "an integration compatibility receipt"
                    } else {
                        "a record without a /detail/cells array"
                    };
                    format!("--package-check expected a runner package verification report, got {given}; supply the JSON output of `critx-runners verify` to show the recipient's check beside the cells. Neither that report nor a compatibility receipt supports a cell; run the cell's native stages under the plan")
                })?
                .iter()
                .cloned(),
        );
    }
    let (runs, exams) = if root
        .resolve(Path::new(&format!(
            ".critx/work/{}/.lock",
            store::id(&p.work_id)?
        )))?
        .is_file()
    {
        let w = Store::open(root, &p.work_id, false)?;
        let mut del = Bodies::new();
        for kind in ["run", "examination"] {
            for k in w.list(kind)? {
                let b = w.read(&k)?;
                del.insert(k, b);
            }
        }
        rows(&w, &journal::local(&w)?, &del, None)?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(
        json!({"stage_journal":"local","plan":t.plan,"cells":inspect_revision(t,&runs,&exams,&packages,compare)?.0}),
    )
}
fn review(w: &Store<'_>, d: &Decision, del: &Bodies) -> Result<()> {
    let credit_key = w.stage("review-credit", &d.id, 1)?;
    let credit = parse(del.get(&credit_key).ok_or("missing judged review credit")?)?;
    let published = RecordRef::deserialize(credit.get("review").unwrap_or(&Value::Null))?;
    let examined = RecordRef::deserialize(credit.get("examined_review").unwrap_or(&Value::Null))?;
    if credit.get("plan") != Some(&json!(d.plan))
        || credit.get("independent_route_met").and_then(Value::as_bool) != Some(true)
    {
        return Err("review does not cover this plan revision".into());
    }
    let judged = |r: &RecordRef| -> Result<&Vec<u8>> {
        let b = del.get(&r.key).ok_or("missing judged review")?;
        if bind(r.key.clone(), b, protocol::review::FORMAT) != *r {
            return Err("judged review binding differs".into());
        }
        Ok(b)
    };
    judged(&published)?;
    let b = judged(&examined)?;
    let rev = protocol::review::decode(b, &Limits::default())?;
    let exam_key = w.stage(
        "examination",
        &format!("review-{}-{}", d.id, rev.revision),
        1,
    )?;
    let e: Examination = serde_json::from_value(parse(
        del.get(&exam_key).ok_or("missing review examination")?,
    )?)?;
    e.canonical_bytes()?;
    for remark in rev
        .remarks
        .iter()
        .filter(|m| m.severity == protocol::review::Severity::Blocking)
    {
        if !e.obligations.iter().any(|row| {
            row.target == remark.id
                && row.outcome == Outcome::Pass
                && row.finding.as_ref().is_some_and(|finding| {
                    finding.closed
                        && finding.entitled
                        && finding.origin == remark.origin
                        && finding.severity == remark.severity
                })
        }) {
            return Err(format!(
                "{}: release blocker has no supported disposition in the judged review",
                remark.id
            )
            .into());
        }
    }
    if rev.scope.plan.as_ref() != Some(&d.plan)
        || e.subjects != [Bytes::of(examined.key, b)]
        || e.obligations.is_empty()
        || !e.complete()
    {
        return Err(
            "resolve the release blocker in the judged review and obtain a new decision".into(),
        );
    }
    Ok(())
}
fn outgoing(out: &Path, expected: &[Bytes]) -> Result<()> {
    use sha2::{Digest, Sha256};
    let root = root(out)?;
    let mut remaining = expected
        .iter()
        .map(|b| (&b.key, b))
        .collect::<BTreeMap<_, _>>();
    let mut dirs = vec![root.canonical_path().to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let key = logical(root.canonical_path(), &path)?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                dirs.push(root.resolve(Path::new(key.as_str()))?);
                continue;
            }
            let b = remaining
                .remove(&key)
                .ok_or_else(|| format!("unexpected outgoing member {key}"))?;
            let mut f = store::open_regular(&root, &key)?;
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&f.metadata()?) > 1 {
                return Err(format!("{key}: outgoing member has more than one hard link").into());
            }
            let mut hash = Sha256::new();
            let len = std::io::copy(&mut f, &mut hash)?;
            if len != b.byte_len || format!("{:x}", hash.finalize()) != b.sha256.as_str() {
                return Err(format!("{key}: outgoing bytes differ from judged inventory").into());
            }
        }
    }
    if let Some((key, _)) = remaining.first_key_value() {
        return Err(format!("missing outgoing member {key}").into());
    }
    Ok(())
}
pub(super) fn check(
    w: &Store<'_>,
    journal: &critx_state::store::FileStore,
    d: &Decision,
    del: &Bodies,
    t: &Train,
    p: &Plan,
    out: &Path,
) -> Result<()> {
    review(w, d, del)?;
    let (runs, exams) = rows(w, journal, del, Some(d))?;
    let (cells, outputs) = inspect(t, &runs, &exams, &[])?;
    for c in cells {
        let state = c.get("state").unwrap_or(&Value::Null);
        if state != "supported" {
            return Err(format!(
                "{}: {state}; supply current passing runner and examination evidence",
                c.get("id").unwrap_or(&Value::Null)
            )
            .into());
        }
    }
    let rel = p.release.as_ref().ok_or("expected release")?;
    let arg = parse(del.get(&rel.argument).ok_or("missing judged argument")?)?;
    if arg.get("format").and_then(Value::as_str) != Some("critx.assurance-case/2") {
        return Err(format!("{}: expected judged assurance argument", rel.argument).into());
    }
    let inv = critx_wire::read_inventory(
        del.get(&rel.candidate)
            .ok_or("missing judged outgoing inventory")?,
        &Limits::default(),
    )?;
    if inv.is_empty() {
        return Err("judged outgoing inventory is empty".into());
    }
    for b in &inv {
        if !outputs.contains(&(b.key.clone(), b.byte_len, b.sha256.to_string())) {
            return Err(format!("{}: no matching current build output", b.key).into());
        }
    }
    outgoing(out, &inv)
}

#[test]
fn old_attempt_and_current_failure_remain_visible_without_covering_another_target() -> Result<()> {
    let t: Train =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/train/train.json"))?;
    let [cell, other, ..] = t.cells.as_slice() else {
        return Err("expected two fixture cells".into());
    };
    let suite = critx_runners::catalog::suite(&cell.suite)?;
    let Record::Run(run) = protocol::decode(
        Run::FORMAT,
        include_bytes!(concat!(
            env!("OUT_DIR"),
            "/crates/critx-state/tests/fixtures/lifecycle/run.json"
        )),
        &Limits::default(),
    )?
    else {
        return Err("expected fixture run".into());
    };
    let mut run = *run;
    run.plan = Some(t.plan.clone());
    run.target.clone_from(&cell.target);
    run.stage_id = Some(
        suite
            .stages
            .first()
            .ok_or("expected a fixture stage")?
            .clone(),
    );
    run.cell_id = Some(cell.id.clone());
    let selection = run
        .selection
        .as_mut()
        .ok_or("expected a fixture selection")?;
    selection.parameters = serde_json::from_value(
        json!({"suite":suite.id, "revision":suite.revision,
        "target":cell.target, "packages":suite.packages, "default_features":suite.default_features}),
    )?;
    run.outcome = protocol::Outcome::Failed;
    let binding = Bytes::of(super::input_key("run.json")?, b"stage");
    let attempt = |run| Attempt {
        run,
        admitted: true,
        stage_pass: false,
        binding: binding.clone(),
    };
    let stale = attempt(run.clone());
    run.observed_commits = Some(
        t.repos
            .iter()
            .map(|r| (r.id.clone(), r.commit.clone()))
            .collect(),
    );
    let package = json!({"cell_id":other.id,"fresh":{"exit":0}});
    let (rows, _) = inspect(&t, &[stale, attempt(run.clone())], &[], &[package])?;
    let [failed, unsupported, ..] = rows.as_slice() else {
        return Err("expected two assessment rows".into());
    };
    assert_eq!(failed.get("state"), Some(&json!("failed")));
    assert_eq!(failed.pointer("/attempts/0/state"), Some(&json!("stale")));
    assert_eq!(unsupported.get("state"), Some(&json!("unsupported")));
    assert_eq!(
        unsupported.pointer("/package_checks/0/fresh/exit"),
        Some(&json!(0))
    );
    let mut moved = run.clone();
    moved.target.clone_from(&other.target);
    let (moved, _) = inspect(&t, &[attempt(moved)], &[], &[])?;
    let [here, away, ..] = moved.as_slice() else {
        return Err("missing fixture cells".into());
    };
    assert_eq!(here.get("state"), Some(&json!("stale")));
    assert_eq!(away.get("state"), Some(&json!("unsupported")));
    correction_cases(&t, run.clone(), &binding)?;
    for (outcome, state) in [
        (protocol::Outcome::Cancelled, "interrupted"),
        (protocol::Outcome::Blocked, "blocked"),
        (protocol::Outcome::Uncertain, "uncertain"),
    ] {
        run.outcome = outcome;
        let (rows, _) = inspect(&t, &[attempt(run.clone())], &[], &[])?;
        let row = rows.first().ok_or("missing assessment row")?;
        assert_eq!(row.pointer("/attempts/0/state"), Some(&json!(state)));
        assert_eq!(row.get("state"), Some(&json!("unsupported")));
    }
    Ok(())
}

#[cfg(test)]
fn correction_cases(t: &Train, mut previous: Run, binding: &Bytes) -> Result<()> {
    use super::credit::{CorrectionEvidence, InputKind, Obligation, matching_inputs};
    previous.plan = Some(bind(
        super::input_key("earlier-plan.json")?,
        b"previous",
        Plan::FORMAT,
    ));
    previous.native = Some(vec![bind(
        super::input_key("exam.json")?,
        b"exam",
        critx_cert::FORMAT,
    )]);
    previous.role = Role::Build;
    previous.outcome = protocol::Outcome::Completed;
    let cell = t.cells.first().ok_or("expected a fixture cell")?;
    let examined = Obligation {
        round: Key::parse("round")?,
        cell: Key::parse(&cell.id)?,
        plan: previous.plan.clone().ok_or("expected the earlier plan")?,
        inputs: InputKind::ALL
            .into_iter()
            .map(|kind| {
                let key = Key::parse(&format!("inputs/{kind:?}"))?;
                Ok((kind, Bytes::of(key, format!("{kind:?}").as_bytes())))
            })
            .collect::<Result<_>>()?,
    };
    let mut same = examined.clone();
    same.plan = t.plan.clone();
    let mut changed = same.clone();
    changed.inputs.insert(
        InputKind::Flags,
        Bytes::of(Key::parse("inputs/Flags")?, b"--cfg changed"),
    );
    let mut zero_length = same.clone();
    zero_length.inputs.insert(
        InputKind::Population,
        Bytes::of(Key::parse("inputs/Population")?, b""),
    );
    let mut unknown = same.clone();
    unknown.inputs.remove(&InputKind::Target);
    for (successor, mode, carried) in [
        (Some(&same), CorrectionEvidence::MatchingInputs, true),
        (Some(&same), CorrectionEvidence::ExactPlan, false),
        (Some(&changed), CorrectionEvidence::MatchingInputs, false),
        (
            Some(&zero_length),
            CorrectionEvidence::MatchingInputs,
            false,
        ),
        (Some(&unknown), CorrectionEvidence::MatchingInputs, false),
        (None, CorrectionEvidence::MatchingInputs, false),
    ] {
        let lookup = |_: &Bytes, _: &Run, _: &RecordRef, _: &protocol::Cell| {
            successor.map(|next| (&examined, next))
        };
        let revision = RevisionInputs {
            mode,
            obligations: &lookup,
            matching_inputs,
        };
        let original = Attempt {
            run: previous.clone(),
            admitted: true,
            stage_pass: true,
            binding: binding.clone(),
        };
        let (rows, _) = inspect_revision(t, &[original], &[], &[], Some(&revision))?;
        let row = rows
            .first()
            .and_then(|v| v.pointer("/attempts/0"))
            .ok_or("missing attempt")?;
        assert_eq!(row.get("carried"), Some(&json!(carried)), "{mode:?}");
        assert_eq!(row.get("examined_pass"), Some(&json!(carried)), "{mode:?}");
        assert_eq!(row.get("plan"), Some(&json!(previous.plan)));
    }
    Ok(())
}
