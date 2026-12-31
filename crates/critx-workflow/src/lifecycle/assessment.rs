//! Submit all retained verification attempts together. A stage exit is not a pass predicate.
use super::*;
use protocol::{Record, ViewId};

pub(super) struct Assessment {
    pub reference: RecordRef,
    pub examination: critx_cert::Examination,
    pub runs: Vec<(RecordRef, protocol::Run)>,
    // Only attempts whose complete selected input set still applies to this delivery.
    current: BTreeSet<Key>,
    pub views: BTreeMap<ViewId, Bodies>,
}
impl Assessment {
    pub fn runs_met(&self, p: &protocol::Plan) -> bool {
        if self.current.is_empty()
            || p.cells.iter().flatten().any(|cell| {
                !self.runs.iter().any(|(r, run)| {
                    self.current.contains(&r.key)
                        && run.cell_id.as_deref() == Some(&cell.id)
                        && run.target == cell.target
                })
            })
        {
            return false;
        }
        self.examination
            .obligations
            .iter()
            .filter(|row| row.required)
            .all(|row| {
                if row.outcome == critx_cert::Outcome::Pass {
                    return true;
                }
                if row.reason == "no frozen criterion check"
                    && p.criteria
                        .iter()
                        .any(|c| c.id == row.criterion && c.basis == protocol::Basis::Owner)
                {
                    return true;
                }
                false
            })
    }
    /// Never substitute a success on other subjects, targets, inputs, or plan predicates.
    pub fn result(
        &self,
        c: &protocol::Criterion,
        subject: Option<&Bytes>,
    ) -> Result<protocol::CriterionResult> {
        let mut support = vec![self.reference.clone()];
        let targets = match &c.claim {
            protocol::Claim::Technical(claim) => {
                claim.targets.iter().map(String::as_str).collect::<Vec<_>>()
            }
            _ => vec![c.subject.as_str()],
        };
        let mut passed = !c.checks.is_empty();
        for check in &c.checks {
            for target in &targets {
                let mut covered = false;
                for (reference, run) in &self.runs {
                    if !self.current.contains(&reference.key) {
                        continue;
                    }
                    let Some(sel) = &run.selection else { continue };
                    if sel.catalog_entry != check.definition.key
                        || sel.policy != check.policy.key
                        || !sel.subjects.values().flatten().any(|k| k == &c.subject)
                        || (matches!(&c.claim, protocol::Claim::Technical(_))
                            && run.target != *target)
                    {
                        continue;
                    }
                    let Some(subject) = subject else { continue };
                    let inputs = critx_wire::read_inventory(
                        self.views[&ViewId::AttemptInputs(reference.key.clone())]
                            .get(&run.inputs.key)
                            .ok_or("missing attempt inputs")?,
                        &Limits::default(),
                    )?;
                    if !inputs.contains(subject) {
                        continue;
                    }
                    let frozen = critx_cert::FrozenCheck {
                        subject: subject.clone(),
                        check: check.clone(),
                        inputs: run.inputs.clone(),
                    };
                    if !self.examination.supports(&c.id, &frozen, &[target]) {
                        continue;
                    }
                    if run.outcome != protocol::Outcome::Completed {
                        passed = false;
                    }
                    covered = true;
                    if !support.contains(reference) {
                        support.push(reference.clone());
                    }
                }
                passed &= covered;
            }
        }
        if !passed {
            support.truncate(1)
        }
        Ok(protocol::CriterionResult {
            status: if passed {
                protocol::Status::AcceptedOnEvidence
            } else {
                protocol::Status::Unmet
            },
            support,
            reason: (!passed).then(|| "missing, stale or nonpassing technical support; an examination listed in support records the attempts and supports nothing".into()),
        })
    }
}
pub(super) fn collect(
    work: &Store,
    plan_key: &Key,
    p: &protocol::Plan,
    delivery: &mut Bodies,
    decision_id: &str,
    journal: Option<&critx_state::store::FileStore>,
) -> Result<Option<Assessment>> {
    let snapshot = delivery;
    // A decision packages both examinations. Start the verifier's view with
    // only the plan and its declared delivery, never the review's originals.
    let declared: BTreeSet<_> = p
        .scope
        .outputs
        .iter()
        .chain(p.scope.subjects.iter().map(|s| &s.key))
        .chain(p.criteria.iter().map(|c| &c.subject))
        .chain(std::iter::once(plan_key))
        .collect();
    let mut delivery: Bodies = snapshot
        .extract_if(.., |key, _| declared.contains(key))
        .collect();
    let plan_ref = work.saved(plan_key, protocol::Plan::FORMAT)?;
    let frozen = plan::baseline(work, plan_key)?;
    let mut runs = vec![];
    let mut current = BTreeSet::new();
    let mut superseded = BTreeSet::new();
    let mut sets = BTreeMap::new();
    let mut selection = critx_cert::Selection {
        plan: Some(plan_ref.clone()),
        ..Default::default()
    };
    for key in work.list("run")? {
        let data = work.read(&key)?;
        let Record::Run(r) = protocol::decode(protocol::Run::FORMAT, &data, &Limits::default())?
        else {
            return Err("expected run".into());
        };
        if r.work_id != p.work_id || r.plan.as_ref() != Some(&plan_ref) {
            continue;
        }
        let reference = bind(key.clone(), &data, protocol::Run::FORMAT);
        delivery.insert(key.clone(), data);
        // Only the attached runner supplies the native receipts credited at decision time.
        if r.role != protocol::Role::Verify
            || journal.is_none()
            || !journal::contains(
                work,
                &reference,
                r.native.as_deref().unwrap_or_default(),
                journal,
            )?
        {
            continue;
        }
        let publication = canonical_json_bytes(&reference)?;
        if journal.is_none_or(|s| {
            s.get_immutable(
                &format!("runner-stages/{}.json", reference.sha256),
                &critx_wire::Digest::from_bytes(&publication),
            )
            .is_err()
        }) {
            continue;
        }
        let attempt_r: RecordRef = serde_json::from_value(parse(
            &work.read(&work.key(&format!("attempts/{}.json", store::id(&r.id)?))?)?,
        )?)?;
        let mut attempt = work.load_view(&attempt_r)?;
        attempt.insert(attempt_r.key.clone(), work.read(&attempt_r.key)?);
        let from_runner = r.native.iter().flatten().any(|b| {
            b.format == protocol::Run::FORMAT
                && b.key
                    .as_str()
                    .starts_with(&format!(".critx/work/{}/runner/", work.work))
        });
        let mut inputs = work.load_view(&r.inputs)?;
        inputs.insert(r.inputs.key.clone(), work.read(&r.inputs.key)?);
        let a = ViewId::Attempt(key.clone());
        let i = ViewId::AttemptInputs(key.clone());
        sets.insert(a.clone(), attempt);
        sets.insert(i.clone(), inputs);
        // Compare by logical key in the current delivery, not by a later run at that
        // key. Capture additional verifier inputs so the comparison remains replayable.
        let original = sets.get(&i).ok_or("missing input view")?;
        let members = critx_wire::read_inventory(
            original
                .get(&r.inputs.key)
                .ok_or("missing input inventory")?,
            &Limits::default(),
        )?;
        let mut same_inputs = true;
        for member in members {
            // Run-specific metadata is bound in the attempt view. It isn't a mutable delivery key.
            if from_runner && member.key.as_str() == "matrix.json" {
                continue;
            }
            let deliverable = p.scope.outputs.contains(&member.key)
                || p.scope.subjects.iter().any(|b| b.key == member.key)
                || p.criteria.iter().any(|c| c.subject == member.key);
            if !deliverable && !delivery.contains_key(&member.key) {
                if let Some((_, body)) = protocol::BUILTIN_PROFILES
                    .iter()
                    .find(|(key, _)| *key == member.key.as_str())
                {
                    delivery.insert(member.key.clone(), body.to_vec());
                } else if from_runner
                    && let Ok(bytes) = critx_runners::catalog::entry(member.key.as_str())
                {
                    delivery.insert(member.key.clone(), bytes.to_vec());
                } else if from_runner && member.key.as_str() == "environment-request.json" {
                    delivery.insert(
                        member.key.clone(),
                        canonical_json_bytes(&json!({"requested":{"target":r.target}}))?,
                    );
                } else if from_runner && member.key.as_str() == "nextest.toml" {
                    delivery.insert(member.key.clone(), critx_runners::catalog::NEXT.to_vec());
                } else if from_runner
                    && (member.key.as_str() == "matrix.json"
                        || member.key.as_str().starts_with(".critx/work/"))
                {
                    // The attached stage bound its own selection, not a file from the deliverable.
                    delivery.insert(
                        member.key.clone(),
                        original
                            .get(&member.key)
                            .ok_or("missing attempt input")?
                            .clone(),
                    );
                } else if work.root.resolve(Path::new(member.key.as_str()))?.is_file() {
                    delivery.insert(member.key.clone(), work.read(&member.key)?);
                } else if from_runner && let Some(body) = frozen.get(&member.key) {
                    delivery.insert(member.key.clone(), body.clone());
                }
            }
            let Some(body) = delivery.get(&member.key) else {
                if deliverable {
                    superseded.insert(key.clone());
                }
                same_inputs = false;
                continue;
            };
            if Bytes::of(member.key.clone(), body) == member {
                continue;
            }
            let policy_matches = member.key == p.context.guidelines.key
                && original
                    .get(&member.key)
                    .and_then(|b| parse(b).ok())
                    .zip(parse(body).ok())
                    .is_some_and(|(old, new)| {
                        old["policy_sha256"].as_str().is_some()
                            && old["policy_sha256"] == new["policy_sha256"]
                    });
            if !policy_matches {
                superseded.insert(key.clone());
            }
            same_inputs &= policy_matches;
        }
        if same_inputs
            && (p.context.release_type != protocol::ReleaseType::Release
                || r.observed_commits
                    .as_ref()
                    .is_some_and(|commits| Some(commits) == p.observed_commits.as_ref()))
        {
            if from_runner {
                for b in &r.outputs {
                    // Keep the run's bound outputs; declared delivery keys come from the checkout.
                    if !declared.contains(&b.key) {
                        delivery.insert(
                            b.key.clone(),
                            sets.get(&a)
                                .and_then(|view| view.get(&b.key))
                                .ok_or("missing attempt output")?
                                .clone(),
                        );
                    }
                }
            }
            current.insert(key.clone());
        }
        if superseded.contains(&key) {
            // Old attempts remain in the snapshot and their own manifests. Only comparable
            // attempts go to the delivery examination (including failures on unchanged inputs).
            sets.remove(&a);
            sets.remove(&i);
            continue;
        }
        selection.views.insert(a, attempt_r);
        selection.views.insert(i, r.inputs.clone());
        runs.push((reference.clone(), *r));
        selection.subjects.push(reference);
    }
    if selection.subjects.is_empty() {
        for (key, bytes) in delivery {
            debug_assert!(
                !key.as_str()
                    .starts_with(&format!(".critx/work/{}/review-context/", work.work))
            );
            review::insert_bound(snapshot, key, bytes)?;
        }
        return Ok(None);
    }
    let br: RecordRef = serde_json::from_value(parse(&work.read(&plan::index(work, plan_key)?)?)?)?;
    let mut baseline = work.load_view(&br)?;
    baseline.insert(br.key.clone(), work.read(&br.key)?);
    let b = ViewId::Baseline(plan_key.clone());
    sets.insert(b.clone(), baseline);
    selection.views.insert(b, br);
    let checks = p
        .criteria
        .iter()
        .flat_map(|c| &c.checks)
        .map(|c| c.predicate.as_str())
        .collect::<BTreeSet<_>>();
    if checks.len() == 1
        && let Some(&preset) = checks.first()
        && matches!(
            preset,
            "no-error-findings" | "required-tests-passed" | "lint-ratchet"
        )
    {
        selection.preset = Some(preset.into());
        for (_, run) in &runs {
            let Some(stage) = &run.stage_id else { continue };
            let tool = critx_runners::catalog::tool(stage)?;
            let cell = run.cell_id.as_ref().ok_or("missing cell")?;
            for role in &tool.required_outputs {
                let output = tool.outputs.get(role).ok_or("missing installed output")?;
                selection.outputs.entry(role.clone()).or_default().insert(
                    input_key(&format!("stage-outputs/{cell}/{stage}/{role}"))?,
                    output.dialect.clone(),
                );
            }
        }
    }
    let inv = work.view(&delivery)?;
    delivery.insert(inv.key.clone(), work.read(&inv.key)?);
    selection.inventory = Some(inv);
    let mut views = protocol::BindingViews::default();
    for (id, b) in &sets {
        views.sets.insert(id.clone(), store::artifacts(b)?);
    }
    views
        .sets
        .insert(ViewId::Delivery, store::artifacts(&delivery)?);
    let purpose = if selection
        .preset
        .as_deref()
        .is_some_and(|p| p != "required-tests-passed")
    {
        selection.plan = None;
        critx_cert::Purpose::Assess
    } else {
        critx_cert::Purpose::Test
    };
    let examination = critx_cert::examine(purpose, &selection, views, &Limits::default())?;
    let bytes = examination.canonical_bytes()?;
    let key = work.stage("examination", &format!("checks-{decision_id}"), 1)?;
    let r = bind(key.clone(), &bytes, critx_cert::FORMAT);
    work.write(&key, &bytes, true)?;
    delivery.insert(key, bytes);
    for (key, bytes) in delivery {
        debug_assert!(
            !key.as_str()
                .starts_with(&format!(".critx/work/{}/review-context/", work.work))
        );
        review::insert_bound(snapshot, key, bytes)?;
    }
    Ok(Some(Assessment {
        reference: r,
        examination,
        runs,
        current,
        views: sets,
    }))
}

#[cfg(test)]
mod tests;
