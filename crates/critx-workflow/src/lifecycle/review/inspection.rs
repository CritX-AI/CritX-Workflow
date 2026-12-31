//! Compare a fresh selection with the published claims, without constructing a new revision.
use super::{
    BTreeMap, BTreeSet, Key, Limits, Path, RecordRef, RepositoryRoot, Result, Review, Selection,
    Store, Value, available, bind, bind_annotations, closing, json, latest_publication, located,
    originals, parse, protocol, resolve_input, review_target, store,
};
use protocol::review::{Coverage, Location, Unjudged};

pub(super) fn selected_inputs(work: &Store<'_>, s: &Selection) -> Result<Value> {
    let mut sets = Vec::new();
    if !s.requirements.is_empty() {
        let manifest = s
            .inputs
            .as_ref()
            .ok_or("restore the selection's input inventory")?;
        let members =
            critx_wire::read_inventory(&work.manifest_bytes(manifest)?, &Limits::default())?;
        for pin in &s.requirements {
            let bytes = work.read(&pin.key)?;
            if pin.format != critx_regen::requirements::FORMAT
                || !members.contains(&critx_cert::raw(pin))
                || bind(pin.key.clone(), &bytes, critx_regen::requirements::FORMAT) != *pin
            {
                return Err(located(
                    pin.key.as_str(),
                    "",
                    "Restore the selected requirement set and input inventory, or select the change again.",
                ));
            }
            let set: regen_core::requirement_set::RequirementSet =
                serde_json::from_value(parse(&bytes)?)?;
            sets.push(set);
        }
        regen_core::requirement_set::selected(&sets)?;
    }
    Ok(json!({
        "kind":"selection", "base_commit":s.base_commit, "observed_commit":s.observed_commit,
        "changed":s.changed, "activities":s.activities, "skipped":s.skipped, "undeclared":s.undeclared,
        "inputs":s.inputs, "requirements":s.requirements, "requirement_sets":sets, "subjects":s.subjects,
    }))
}

fn published_review(work: &Store<'_>, id: &str) -> Result<Option<(RecordRef, Review)>> {
    latest_publication(work)?
        .map(|(pin, bytes)| -> Result<_> {
            let review = protocol::review::decode(&bytes, &Limits::default())?;
            if review.work_id != id || work.stage("review", "review", review.revision)? != pin.key {
                return Err(located(
                    pin.key.as_str(),
                    "",
                    "Restore this work's published revision.",
                ));
            }
            Ok((pin, review))
        })
        .transpose()
}

pub(in crate::lifecycle) fn inspect(root: &RepositoryRoot, target: &str) -> Result<Value> {
    let (id, standalone) = review_target(root, target)?;
    if standalone
        && target
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext == "json")
        && crate::operations::classify(root, Path::new(target))?
            .is_some_and(|kind| kind.kind == "assurance_dossier")
    {
        return Err(located(
            target,
            "",
            "Use dossier-review for an assurance dossier. It has no delivery review units.",
        ));
    }
    Store::inspect(root, &id, standalone, |work| {
        let latest = published_review(work, &id)?;
        let revision = latest.as_ref().map_or(0, |(_, r)| r.revision);
        available(work, revision.checked_add(1).ok_or("no next revision")?)?;
        let mut selection = json!({"kind":"file", "path":target});
        let mut current = originals(work, target, standalone, None, Some(&mut selection))?;
        let mut saved = Value::Null;
        let mut same_plan = true;
        let mut coverage = Coverage::default();
        if let Some((pin, review)) = &latest {
            same_plan = review.scope.plan == current.scope.plan;
            let mut retained = BTreeMap::new();
            for s in review.subjects.iter().chain(&review.baselines) {
                if !current.bodies.contains_key(&s.original.key) {
                    let (bytes, blob) = resolve_input(work, &s.original)?;
                    if let Some(key) = blob {
                        retained.insert(s.original.key.clone(), key);
                    }
                    current.bodies.insert(s.original.key.clone(), bytes);
                }
            }
            bind_annotations(work, review, &mut current.bodies, |key, blob| {
                retained.insert(key.clone(), blob);
            })?;
            coverage = protocol::review::check_published(
                review,
                &store::artifacts(&current.bodies)?,
                &current.requirements,
            )?;
            saved = publication_details(pin, review, same_plan, &coverage, &retained);
        }
        let before: BTreeSet<_> = current.baselines.iter().map(|s| &s.original.key).collect();
        let mut unjudged = 0;
        let mut units = Vec::with_capacity(current.requirements.units.len());
        for required in &current.requirements.units {
            let unit = &required.unit;
            let original = &unit.anchor.revision;
            let (side, input) = if !before.contains(&original.key) {
                ("after", json!({"key":unit.subject}))
            } else if let Some(commit) = selection.get("base_commit") {
                ("before", json!({"key":unit.subject, "commit":commit}))
            } else {
                let key = work.key(&format!("blobs/{}", original.sha256))?;
                ("before", json!({"key":key}))
            };
            let reason = if latest.is_none() {
                "no_publication"
            } else if !same_plan {
                "plan_changed"
            } else {
                match coverage.unjudged.get(&unit.id) {
                    Some(Unjudged::MissingUnit) => "missing_unit",
                    Some(Unjudged::NeverJudged) => "never_judged",
                    Some(Unjudged::Stale) => "stale",
                    Some(Unjudged::Waived) => "waived",
                    None => "current_claim",
                }
            };
            if required.judge && reason != "current_claim" {
                unjudged += 1;
            }
            units.push(json!({
                "unit":unit, "side":side, "input":input, "judge":required.judge, "reason":reason,
            }));
        }
        let next = if units.is_empty() {
            "No changed units. Check the selected paths and baseline against the intended delivery."
        } else if unjudged != 0 {
            "Compare each unjudged span with its original and criterion. The assigned reviewer must judge the current bytes."
        } else {
            "Check findings and route evidence. Current claims alone do not establish independent review."
        };
        let mut result = json!({
            "action":"inspect", "work_id":id, "profile":current.profile, "scope":current.scope,
            "subjects":current.subjects, "baselines":current.baselines,
            "unjudged":unjudged, "next":next, "judgements":{"basis":"claimed", "credited":0},
        });
        let fields = result
            .as_object_mut()
            .ok_or("expected inspection report object")?;
        fields.insert("units".into(), Value::Array(units));
        fields.insert("selection".into(), selection);
        fields.insert("saved".into(), saved);
        Ok(result)
    })
}

fn publication_details(
    pin: &RecordRef,
    review: &Review,
    same_plan: bool,
    coverage: &Coverage<'_>,
    retained: &BTreeMap<Key, Key>,
) -> Value {
    let claimed_closures: BTreeSet<_> = review
        .dispositions
        .iter()
        .filter(|d| closing(d))
        .map(|d| &d.remark)
        .collect();
    let open: Vec<_> = review
        .remarks
        .iter()
        .filter(|r| !same_plan || !claimed_closures.contains(&r.id))
        .map(|r| &r.id)
        .collect();
    let unlocated: BTreeMap<_, _> = coverage
        .orphaned_remarks
        .iter()
        .filter_map(|(id, location)| {
            let reason = match location {
                Location::Exact(_) => return None,
                Location::Imported(reason) => reason.as_str(),
                Location::Stale(reason)
                | Location::Ambiguous(reason)
                | Location::Missing(reason) => *reason,
            };
            Some((*id, reason))
        })
        .collect();
    let current: Vec<_> = if same_plan {
        coverage.current.values().collect()
    } else {
        Vec::new()
    };
    json!({
        "retained_inputs":retained,
        "review":pin, "revision":review.revision, "scope":review.scope, "same_plan":same_plan,
        "subjects":review.subjects, "baselines":review.baselines,
        "evidence":review.evidence, "origins":review.origins, "current_claims":current,
        "waivers":review.waivers, "remarks":review.remarks, "dispositions":review.dispositions,
        "open_remarks":open, "claimed_closures":claimed_closures, "unlocated_remarks":unlocated,
        "unsupported_edits":coverage.unsupported_edits,
    })
}
