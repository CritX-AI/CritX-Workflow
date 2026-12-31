//! Validate frozen baselines and delivered bytes in their separate binding views.
use super::*;
use protocol::{Actor, Basis, Decision, Plan, Record, ViewId};
use std::num::NonZeroU64;

pub(super) fn index(work: &Store, key: &Key) -> Result<Key> {
    work.key(&format!(
        "baselines/{}.json",
        key.as_str().rsplit('/').next().ok_or("missing plan name")?
    ))
}
#[derive(Debug, thiserror::Error)]
#[error(
    "This checkout's journal does not confirm the frozen plan and baseline at {0}. If the checkout moved, run the command at its original path; otherwise restore the frozen inputs."
)]
pub(super) struct UnconfirmedPlan(pub Key);

pub(super) fn baseline(work: &Store, key: &Key) -> Result<Bodies> {
    let r: RecordRef = serde_json::from_value(parse(&work.read(&index(work, key)?)?)?)?;
    if !journal::contains(
        work,
        &work.saved(key, Plan::FORMAT)?,
        std::slice::from_ref(&r),
        None,
    )? {
        return Err(UnconfirmedPlan(key.clone()).into());
    }
    work.load_view(&r)
}
pub(super) fn show_plan_tailorings(output: Value, p: &Plan, base: &Bodies) -> Result<Value> {
    let rows = p.tailorings.as_deref().unwrap_or_default();
    let checked = !rows.is_empty() && classification(p, base)?["tailoring_classes_checked"] == true;
    Ok(show_tailorings(
        output,
        rows,
        &tailoring_lines(rows, checked),
    ))
}
fn header(plan: &Plan, work: &Store) -> Result<()> {
    if plan.work_id != work.work {
        return Err("plan work ID mismatch".into());
    }
    store::id(&plan.id)?;
    Ok(())
}
pub(super) fn needs_critic(p: &Plan, base: &Bodies) -> Result<bool> {
    if p.context.risk_class != protocol::RiskClass::Routine {
        return Ok(true);
    }
    let mut views = protocol::BindingViews::default();
    views.sets.insert(ViewId::Delivery, store::artifacts(base)?);
    let profile = protocol::validate(
        protocol::Profile::FORMAT,
        (ViewId::Delivery, &p.context.profile.key),
        &views,
        &Limits::default(),
    )?
    .resolved_profile
    .ok_or("missing resolved profile")?;
    Ok(profile.steps.get(&protocol::Step::Critic) == Some(&true))
}
pub(super) fn conflicts(p: &Plan, base: &Bodies) -> Result<Vec<String>> {
    let tailored = p.tailorings.as_deref().unwrap_or_default();
    for (i, row) in tailored.iter().enumerate() {
        require_owner(base, row, &p.id, i)?;
    }
    let keys: BTreeSet<_> = p
        .scope
        .outputs
        .iter()
        .chain(p.scope.subjects.iter().map(|s| &s.key))
        .collect();
    let same_family_delivery = !keys.is_empty()
        && keys.iter().all(|key| {
            tailored
                .iter()
                .any(|t| t.rule == protocol::Rule::DeliveredReviewFamily && t.scope.contains(key))
        });
    let mut issues = vec![];
    for subject in [
        protocol::RouteSubject::Plan,
        protocol::RouteSubject::Delivery,
    ] {
        let routes: Vec<_> = p
            .routes
            .iter()
            .flatten()
            .filter(|r| r.subject == subject)
            .collect();
        if routes.is_empty() {
            issues.push(format!("{}: no reviewer", subject.as_str()));
        }
        for r in routes {
            match (&r.author, &r.reviewer) {
                (Actor::Agent(a), Actor::Agent(b))
                    if a.family == b.family
                        && !(subject == protocol::RouteSubject::Delivery
                            && same_family_delivery) =>
                {
                    issues.push(format!(
                        "{}: {} and {} share family {}",
                        subject.as_str(),
                        a.model,
                        b.model,
                        a.family
                    ))
                }
                (Actor::Person(a), Actor::Person(b)) if a == b => issues.push(format!(
                    "{}: same author and reviewer {a}",
                    subject.as_str()
                )),
                _ => (),
            }
        }
    }
    Ok(issues)
}

fn require_owner(base: &Bodies, row: &protocol::Tailoring, record: &str, i: usize) -> Result<()> {
    let owner = &row.owner_ref;
    if !base
        .get(&owner.key)
        .is_some_and(|bytes| bind(owner.key.clone(), bytes, &owner.format) == *owner)
    {
        return Err(located(
            record,
            &format!("/tailorings/{i}/owner_ref"),
            format!(
                "authority original {} not bound at the trusted base",
                owner.key
            ),
        ));
    }
    Ok(())
}
pub(super) fn freeze_bytes(
    work: &Store,
    p: Plan,
    mut baseline: Bodies,
    critic: Option<&NativeCritic<'_>>,
) -> Result<Value> {
    header(&p, work)?;
    for k in &p.scope.outputs {
        input_key(k.as_str())?;
    }
    for r in p.routes.iter().flatten() {
        for actor in [&r.author, &r.reviewer] {
            if let Actor::Agent(agent) = actor {
                if !configured(&p.context, &baseline, &agent.family_map.key, |cfg, k| {
                    cfg.family_map.as_deref() == Some(k)
                })? || !p.context.rules.contains(&agent.family_map)
                {
                    return Err(located(
                        work.stage("plan", &p.id, p.revision.get())?.as_str(),
                        "/routes",
                        "family map not selected by base configuration",
                    ));
                }
                let bytes = baseline
                    .get(&agent.family_map.key)
                    .ok_or("missing family map")?;
                let map = parse(&bytes)?;
                let full = format!("{}/{}", agent.provider, agent.model);
                let family = map
                    .get(&full)
                    .or_else(|| map.get(&agent.model))
                    .and_then(Value::as_str);
                if Bytes::of(agent.family_map.key.clone(), &bytes) != agent.family_map
                    || family != Some(agent.family.as_str())
                {
                    return Err(format!("unbound family for {full}").into());
                }
            }
        }
    }
    let key = work.stage("plan", &p.id, p.revision.get())?;
    for (i, c) in p.criteria.iter().enumerate() {
        for (j, check) in c.checks.iter().enumerate() {
            let policy = &check.policy;
            let selected = p.context.catalog.contains(&check.definition)
                && baseline.get(&check.definition.key).is_some_and(|b| {
                    Bytes::of(check.definition.key.clone(), b) == check.definition
                });
            let entry = baseline
                .get(&check.definition.key)
                .map(|b| catalog_metadata(&check.definition.key, b))
                .transpose()?;
            let policy_key = entry
                .as_ref()
                .and_then(|e| e.get("policy"))
                .and_then(|v| v.as_str().or_else(|| v["key"].as_str()));
            let entry_selected = configured(
                &p.context,
                &baseline,
                &check.definition.key,
                |cfg, local| {
                    cfg.catalog.iter().any(|s| s == local)
                        && check
                            .definition
                            .key
                            .as_str()
                            .strip_suffix(local)
                            .and_then(|pre| policy.key.as_str().strip_prefix(pre))
                            .is_some_and(|k| Some(k) == policy_key)
                },
            )?;
            let configured_policy = configured(&p.context, &baseline, &policy.key, |cfg, k| {
                cfg.policies.iter().any(|s| s == k)
            })?;
            if !selected
                || !(configured_policy || entry_selected)
                || !baseline
                    .get(&policy.key)
                    .is_some_and(|b| bind(policy.key.clone(), b, &policy.format) == *policy)
            {
                return Err(located(
                    key.as_str(),
                    &format!("/criteria/{i}/checks/{j}"),
                    "check or policy not selected at the trusted base",
                ));
            }
        }
    }
    let record = Record::Plan(Box::new(p));
    let bytes = protocol::encode(&record)?;
    for (role, edge) in protocol::references(&record) {
        let k = match edge {
            protocol::EdgeRef::Raw(b) => &b.key,
            protocol::EdgeRef::Typed(r) => &r.key,
        };
        if !baseline.contains_key(k) {
            if role.pointer.ends_with("/owner_ref") {
                return Err(located(
                    key.as_str(),
                    &role.pointer,
                    "authority original missing from frozen baseline",
                ));
            }
            input_key(k.as_str())?;
            baseline.insert(
                k.clone(),
                work.read(k)
                    .map_err(|e| format!("{} {k}: {e}", role.pointer))?,
            );
        }
    }
    baseline.insert(key.clone(), bytes.clone());
    let mut delivery = Bodies::from([(key.clone(), bytes.clone())]);
    let mut views = protocol::BindingViews::default();
    for k in work.list("plan")? {
        let b = work.read(&k)?;
        views.other_plans.push(bind(k.clone(), &b, Plan::FORMAT));
        delivery.insert(k, b);
    }
    let view = ViewId::Baseline(key.clone());
    views
        .sets
        .insert(view.clone(), store::artifacts(&baseline)?);
    views
        .sets
        .insert(ViewId::Delivery, store::artifacts(&delivery)?);
    protocol::validate(Plan::FORMAT, (view, &key), &views, &Limits::default())?;
    let Record::Plan(p) = record else {
        return Err("expected plan".into());
    };
    if p.release.is_some()
        && let Some((_, description)) = train::bound_description(&p, &baseline)?
    {
        train::plan_inputs(&p, &description)?;
    }
    let gate = needs_critic(&p, &baseline)?;
    let issues = if gate {
        conflicts(&p, &baseline)?
    } else {
        vec![]
    };
    let r = work.view(&baseline)?;
    work.write(&index(work, &key)?, &canonical_json_bytes(&r)?, true)?;
    journal::record(
        work,
        &bind(key.clone(), &bytes, Plan::FORMAT),
        std::slice::from_ref(&r),
        None,
    )?;
    work.write(&key, &bytes, false)?;
    let critic = if !gate {
        json!({"state":"not_required"})
    } else if issues.is_empty() {
        critic::route(work, &p, &key, &baseline, critic)
            .unwrap_or_else(|e| json!({"state":"refused","reason":e.to_string()}))
    } else {
        json!({"state":"conflict"})
    };
    show_plan_tailorings(
        json!({"work_id":p.work_id,"plan":bind(key,&bytes,Plan::FORMAT),"cells":p.cells.as_ref().map_or(0,Vec::len),"route_conflicts":issues,"critic":critic,"dispatched":false}),
        &p,
        &baseline,
    )
}
fn observed(
    root: &RepositoryRoot,
    repos: Option<&Value>,
    fallback: &str,
) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    if let Some(repos) = repos {
        for (name, pin) in repos
            .as_object()
            .ok_or("expected repository-to-commit map")?
        {
            if name.contains('/') {
                return Err("expected repository identifier".into());
            }
            input_key(name)?;
            let path = root.resolve(Path::new(name))?;
            let actual = git::head(&path)?;
            if pin != &actual {
                return Err(format!("{name}: checkout differs from planned commit").into());
            }
            result.insert(name.clone(), actual);
        }
    }
    if result.is_empty() {
        result.insert("repo".into(), fallback.into());
    }
    Ok(result)
}
pub(super) fn observe_frozen(
    root: &RepositoryRoot,
    p: &Plan,
    base: &Bodies,
) -> Result<BTreeMap<String, String>> {
    let evidence = classification(p, base)?;
    let repos = evidence["repositories"]
        .as_object()
        .ok_or("missing repository classification")?;
    let mut commits = BTreeMap::new();
    for name in repos.keys().filter(|k| !k.is_empty() || repos.len() == 1) {
        let path = if name.is_empty() {
            root.canonical_path().to_owned()
        } else {
            root.resolve(Path::new(name))?
        };
        commits.insert(
            if name.is_empty() {
                "repo".into()
            } else {
                name.clone()
            },
            git::head(&path)?,
        );
    }
    Ok(commits)
}
fn shared_cells(rows: &Value) -> Result<Value> {
    let mut cells = BTreeMap::<String, protocol::Cell>::new();
    for mut cell in serde_json::from_value::<Vec<protocol::Cell>>(rows.clone())? {
        cell.features.sort();
        cell.units.sort();
        if cell.units.is_empty() || cell.units.windows(2).any(|w| w[0] == w[1]) {
            return Err("invalid cell unit population".into());
        }
        if let Some(prior) = cells.get_mut(&cell.id) {
            if prior.suite != cell.suite
                || prior.target != cell.target
                || prior.features != cell.features
            {
                return Err(format!("conflicting shared cell {}", cell.id).into());
            }
            prior.units.extend(cell.units);
            prior.units.sort();
            prior.units.dedup();
        } else {
            cells.insert(cell.id.clone(), cell);
        }
    }
    Ok(json!(cells.into_values().collect::<Vec<_>>()))
}
/// Classify every declared delivery key by the checkout that actually owns it, including nested trees.
pub(super) fn scope_triggers(
    root: &RepositoryRoot,
    p: &Plan,
    repos: &serde_json::Map<String, Value>,
) -> Result<(protocol::RiskClass, BTreeSet<String>)> {
    let mut risk = protocol::RiskClass::Routine;
    let mut matchers = BTreeMap::new();
    for (name, repo) in repos {
        matchers.insert(
            name.as_str(),
            floor_matchers(&serde_json::from_value(repo["floors"].clone())?)?,
        );
    }
    let mut triggers = BTreeSet::new();
    for (pointer, key) in p
        .scope
        .subjects
        .iter()
        .map(|s| ("/scope/subjects", &s.key))
        .chain(p.scope.outputs.iter().map(|k| ("/scope/outputs", k)))
        .chain(p.criteria.iter().map(|c| ("/criteria/subject", &c.subject)))
    {
        let path = root.resolve(Path::new(input_key(key.as_str())?.as_str()))?;
        let checkout = path
            .ancestors()
            .take_while(|d| d.starts_with(root.canonical_path()))
            .find(|d| d.join(".git").exists());
        match checkout.and_then(|d| d.strip_prefix(root.canonical_path()).ok()) {
            Some(dir) => {
                let name = dir.to_str().ok_or("invalid checkout path")?;
                let floors = matchers.get(name).ok_or_else(|| {
                    located(key.as_str(), pointer, "checkout not named by the plan")
                })?;
                let local = if name.is_empty() {
                    key.as_str()
                } else {
                    key.as_str()
                        .strip_prefix(name)
                        .and_then(|s| s.strip_prefix('/'))
                        .ok_or("key outside checkout")?
                };
                let mut matched = Vec::new();
                risk = risk.max(path_risk(local, floors, &mut matched));
                triggers.extend(matched.into_iter().map(|t| {
                    if name.is_empty() {
                        t
                    } else {
                        format!("{name}: {t}")
                    }
                }));
            }
            None => {
                if protected(key.as_str()) {
                    risk = risk.max(protocol::RiskClass::Consequential);
                    triggers.insert(key.to_string());
                }
                triggers.insert(format!("unclassified: {key}"));
            }
        }
    }
    Ok((risk, triggers))
}

pub(super) fn freeze(
    root: &RepositoryRoot,
    req: Work,
    input: PlanningInput,
    context: protocol::Context,
    minimum_risk: protocol::RiskClass,
    mut bodies: Bodies,
    basis: &git::Base,
    head: &str,
    changed: &[Key],
    classifications: &BTreeMap<String, Value>,
    critic: Option<&NativeCritic<'_>>,
) -> Result<Value> {
    let source = req.source.as_deref().ok_or("supply the plan")?;
    let mut v = input.document.ok_or("missing submitted plan")?;
    let obj = v
        .as_object_mut()
        .ok_or_else(|| located(source, "", "expected plan object"))?;
    let work_id = match (
        req.work_id.as_deref(),
        obj.get("work_id").and_then(Value::as_str),
    ) {
        (Some(a), Some(b)) if a != b => {
            return Err(located(source, "/work_id", "work ID mismatch"));
        }
        (Some(a), _) | (_, Some(a)) => a.to_owned(),
        _ => fresh()?,
    };
    let store = Store::open(root, &work_id, true)?;
    if root
        .resolve(Path::new(store.key("selection/work-r1.json")?.as_str()))?
        .exists()
    {
        return Err("work ID already belongs to planless work".into());
    }
    let mut context = context;
    let untailored = context.risk_class;
    context.risk_class = minimum_risk;
    if let Some(r) = obj.get("context").and_then(|c| c.get("risk_class")) {
        context.risk_class = context.risk_class.max(
            serde_json::from_value(r.clone())
                .map_err(|e| located(source, "/context/risk_class", e))?,
        )
    }
    if obj
        .get("scope")
        .and_then(|s| s.get("effects"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        context.risk_class = context.risk_class.max(protocol::RiskClass::Consequential);
        context.triggers.push("declared effects".into());
        if obj["scope"]["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|s| {
                matches!(
                    s,
                    "irreversible_shared_effect" | "safety_critical" | "release"
                )
            })
        {
            context.risk_class = protocol::RiskClass::Severe;
        }
    }
    if let Some(old) = obj.get("context") {
        for field in ["rules", "catalog"] {
            if let Some(bindings) = old.get(field) {
                for b in serde_json::from_value::<Vec<Bytes>>(bindings.clone())
                    .map_err(|e| located(source, &format!("/context/{field}"), e))?
                {
                    let rows = if field == "rules" {
                        &context.rules
                    } else {
                        &context.catalog
                    };
                    if !rows.contains(&b) {
                        return Err(located(
                            source,
                            &format!("/context/{field}"),
                            format!("not selected at trusted base: {}", b.key),
                        ));
                    }
                }
            }
        }
    }
    // This authoring shorthand becomes an ordinary byte-bound plan subject.
    // Its checked cells join, rather than replace, any policy-selected cells.
    if let Some((key, data, declared)) = input.description {
        let binding = Bytes::of(key.clone(), &data);
        let scope = obj
            .get_mut("scope")
            .and_then(Value::as_object_mut)
            .ok_or("missing plan scope")?;
        let subjects = scope
            .entry("subjects")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("expected plan subjects")?;
        if !subjects.iter().any(|s| s == &json!(binding)) {
            subjects.push(json!(binding));
        }
        bodies.insert(key, data);
        let cells = obj
            .entry("cells")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("expected release cells")?;
        cells.extend(train::described_cells(&declared)?.iter().map(|c| json!(c)));
    }
    if let Some(rows) = obj.get("cells") {
        obj.insert(
            "cells".into(),
            shared_cells(rows).map_err(|e| located(source, "/cells", e))?,
        );
    }
    let commits = observed(root, obj.get("observed_commits"), head)
        .map_err(|e| located(source, "/observed_commits", e))?;
    let classified: BTreeMap<String, String> = classifications
        .iter()
        .filter(|(k, _)| !k.is_empty() || classifications.len() == 1)
        .map(|(name, v)| {
            Ok((
                if name.is_empty() {
                    "repo".into()
                } else {
                    name.clone()
                },
                v["head"]
                    .as_str()
                    .ok_or("missing classified commit")?
                    .to_owned(),
            ))
        })
        .collect::<Result<_>>()?;
    if commits != classified {
        return Err(located(
            source,
            "/observed_commits",
            "planned repositories changed during classification",
        ));
    }
    obj.insert("context".into(), json!(context));
    obj.insert("observed_commits".into(), json!(commits));
    obj.entry("format").or_insert(json!(Plan::FORMAT));
    obj.entry("work_id").or_insert(json!(work_id));
    obj.entry("id").or_insert(json!("plan"));
    if store.list("plan")?.is_empty() {
        obj.entry("revision").or_insert(json!(1));
    } else {
        let (k, prev) = store.latest_plan()?;
        if obj["id"] != prev.id {
            return Err("plan ID changed".into());
        }
        let expected = prev
            .revision
            .get()
            .checked_add(1)
            .ok_or("revision overflow")?;
        if let Some(n) = obj.get("revision")
            && n != expected
        {
            return Err("expected immediate plan successor".into());
        }
        obj.insert("revision".into(), json!(expected));
        let prev = json!(store.saved(&k, Plan::FORMAT)?);
        if let Some(r) = obj.get("predecessor")
            && r != &prev
        {
            return Err("predecessor is not the latest plan".into());
        }
        obj.insert("predecessor".into(), prev);
    }
    let Record::Plan(p) =
        protocol::decode(Plan::FORMAT, &canonical_json_bytes(&v)?, &Limits::default()).map_err(
            |mut r| {
                if r.key.is_none() {
                    r.key = Key::parse(source).ok();
                }
                r
            },
        )?
    else {
        return Err("expected plan".into());
    };
    let mut p = *p;
    // A revision resolves its profile chain at its own trusted base; submitted rows are only its own.
    let declarations = input
        .declarations
        .iter()
        .flat_map(|(key, rows)| rows.iter().enumerate().map(move |(n, t)| (key, n, t)));
    for (i, row) in p.tailorings.iter().flatten().enumerate() {
        let pointer = format!("/tailorings/{i}");
        if let Some((key, n, _)) = declarations.clone().find(|(_, _, t)| *t == row) {
            return Err(located(
                source,
                &pointer,
                format!(
                    "already inherited from {key}#/tailorings/{n}; omit it from the submitted plan"
                ),
            ));
        }
        if !declarations.clone().any(|(_, _, t)| {
            t.rule == row.rule
                && t.owner_ref == row.owner_ref
                && row.scope.iter().all(|key| t.scope.contains(key))
        }) {
            let nearest = declarations
                .clone()
                .max_by_key(|(_, _, t)| (t.owner_ref == row.owner_ref, t.rule == row.rule));
            let expected = nearest.map_or_else(
                || format!("no row declared by {}", p.context.profile.key),
                |(key, n, t)| {
                    format!(
                        "inherited row {key}#/tailorings/{n}: {} {} owner {}",
                        t.rule.as_str(),
                        json!(t.scope),
                        quoted(t.owner_ref.key.as_str())
                    )
                },
            );
            return Err(located(
                source,
                &pointer,
                format!(
                    "row must narrow a profile declaration at the trusted base (same rule and authority original, contained scope); {expected}"
                ),
            ));
        }
        require_owner(&bodies, row, source, i)?;
    }
    let mut inherited: Vec<_> = input
        .declarations
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .collect();
    inherited.extend(p.tailorings.take().into_iter().flatten());
    let mut evidence = json!({"base_commit":basis.commit,"base":basis,"base_commits":classifications.iter().map(|(k,v)|(if k.is_empty(){"repo"}else{k.as_str()},&v["base"]["commit"])).collect::<BTreeMap<_,_>>(),"repositories":classifications,"observed_commit":head,"changed":changed});
    if !inherited.is_empty() {
        evidence["tailoring_classes_checked"] = json!(input.classes_checked);
    }
    let repos = classifications
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let (declared_risk, triggers) = scope_triggers(root, &p, &repos)?;
    p.context.risk_class = p.context.risk_class.max(declared_risk);
    p.context.triggers.extend(triggers);
    p.context.triggers.sort();
    p.context.triggers.dedup();
    if p.context.risk_class < untailored {
        let keys = changed
            .iter()
            .chain(&p.scope.outputs)
            .chain(p.scope.subjects.iter().map(|s| &s.key))
            .chain(p.criteria.iter().map(|c| &c.subject));
        if let Some(n) = inherited.iter().position(|row| {
            row.rule == protocol::Rule::RiskClass && keys.clone().all(|key| row.scope.contains(key))
        }) {
            evidence["risk_lowered_by"] = json!(n);
        } else {
            p.context.risk_class = untailored;
        }
    }
    p.tailorings = (!inherited.is_empty()).then_some(inherited);
    let data = canonical_json_bytes(&evidence)?;
    let key = store.key(&format!(
        "classification/{}.json",
        critx_wire::sha256_hex(&data)
    ))?;
    p.context.rules.push(Bytes::of(key.clone(), &data));
    bodies.insert(key, data);
    freeze_bytes(&store, p, bodies, critic)
}
pub(super) fn promote(
    root: &RepositoryRoot,
    req: &Work,
    critic: Option<&NativeCritic<'_>>,
) -> Result<Value> {
    if req.profile.as_deref() != Some("release") {
        return Err("promotion requires release profile".into());
    }
    let work = Store::open(
        root,
        req.source.as_deref().ok_or("supply work ID to promote")?,
        false,
    )?;
    let (k, mut p) = work.latest_plan()?;
    if p.release.is_none() || p.context.release_type != protocol::ReleaseType::Candidate {
        return Err("only candidate release plans can be promoted".into());
    }
    let mut bodies = baseline(&work, &k)?;
    p.predecessor = Some(bind(k.clone(), &bodies[&k], Plan::FORMAT));
    p.revision = NonZeroU64::new(p.revision.get().checked_add(1).ok_or("revision overflow")?)
        .ok_or("revision zero")?;
    p.context.release_type = protocol::ReleaseType::Release;
    p.context.risk_class = protocol::RiskClass::Severe;
    for b in &mut p.scope.subjects {
        let current = work.read(&b.key)?;
        *b = Bytes::of(b.key.clone(), &current);
        bodies.insert(b.key.clone(), current);
    }
    p.observed_commits = Some(observe_frozen(root, &p, &bodies)?);
    freeze_bytes(&work, p, bodies, critic)
}
pub(super) fn decide(
    root: &RepositoryRoot,
    id: &str,
    session: Option<&ReviewSession<'_>>,
    journal: Option<&critx_state::store::FileStore>,
) -> Result<Value> {
    let work = Store::open(root, id, false)?;
    let (key, p) = work.latest_plan()?;
    let base = baseline(&work, &key)?;
    let mut delivery = Bodies::new();
    let mut checked = protocol::BindingViews::default();
    checked
        .sets
        .insert(ViewId::Baseline(key.clone()), store::artifacts(&base)?);
    let pr = work.saved(&key, Plan::FORMAT)?;
    let mut n = 1;
    for k in work.list("decision")? {
        if let Record::Decision(previous) =
            protocol::decode(Decision::FORMAT, &work.read(&k)?, &Limits::default())?
            && previous.plan == pr
        {
            if journal::contains(&work, &work.saved(&k, Decision::FORMAT)?, &[], None)?
                && matches!(
                    previous.state,
                    protocol::State::AwaitingAcceptance
                        | protocol::State::Fulfilled
                        | protocol::State::Rejected
                )
            {
                return Err("decision already final or awaiting acceptance; reopen with a new plan revision".into());
            }
            n += 1;
        }
    }
    let decision_id = format!("decision-{}-{n}", p.revision);
    let decision_key = work.stage("decision", &decision_id, 1)?;
    for k in p
        .scope
        .outputs
        .iter()
        .chain(p.scope.subjects.iter().map(|b| &b.key))
        .chain(p.criteria.iter().map(|c| &c.subject))
    {
        if root.resolve(Path::new(k.as_str()))?.exists() {
            delivery.insert(k.clone(), work.read(k)?);
        }
    }
    let subjects = delivery
        .iter()
        .map(|(k, b)| (k.clone(), Bytes::of(k.clone(), b)))
        .collect::<BTreeMap<_, _>>();
    let missing = p
        .scope
        .outputs
        .iter()
        .chain(p.criteria.iter().map(|c| &c.subject))
        .filter(|k| !subjects.contains_key(*k))
        .collect::<BTreeSet<_>>();
    for kind in ["verdict", "examination"] {
        for k in work.list(kind)? {
            delivery.insert(k.clone(), work.read(&k)?);
        }
    }
    delivery.insert(key.clone(), work.read(&key)?);
    let mut notes = review::ReviewNotes::default();
    let review_met = review::assess(
        &work,
        &p,
        &pr,
        &base,
        &mut delivery,
        &decision_id,
        session,
        &mut notes,
    )?;
    let exam = assessment::collect(&work, &key, &p, &mut delivery, &decision_id, journal)?;
    let snapshot = work.view(&delivery)?;
    delivery.insert(snapshot.key.clone(), work.read(&snapshot.key)?);
    let (state, reason) = if exam.is_some() {
        (
            protocol::State::Unfulfilled,
            "member-level pass predicates and independent delivery credit have not been established",
        )
    } else if needs_critic(&p, &base)?
        && (journal.is_none() || critic::approval(&work, &key, journal)?.is_none())
    {
        (
            protocol::State::Blocked,
            if journal.is_none() {
                "no journal attached to confirm a critic approval"
            } else {
                "no admitted approving critic for this plan"
            },
        )
    } else {
        (
            protocol::State::Unfulfilled,
            if journal.is_none() {
                "no journal attached to read runner publications"
            } else {
                "no applicable verification run published by the runner"
            },
        )
    };
    let mut results = BTreeMap::new();
    for criterion in &p.criteria {
        let result = match (criterion.basis, &exam) {
            (Basis::Evidence, Some(assessment)) => {
                assessment.result(criterion, subjects.get(&criterion.subject))?
            }
            _ => protocol::CriterionResult {
                status: if criterion.basis == Basis::Owner {
                    protocol::Status::Pending
                } else {
                    protocol::Status::Unmet
                },
                support: vec![],
                reason: Some(reason.into()),
            },
        };
        results.insert(criterion.id.clone(), result);
    }
    if let Some(assessment) = &exam {
        for (id, b) in &assessment.views {
            checked.sets.insert(id.clone(), store::artifacts(b)?);
        }
    }
    let run_met = exam.as_ref().is_some_and(|a| a.runs_met(&p));
    let (state, reason) = if run_met
        && review_met
        && missing.is_empty()
        && results.values().all(|r| {
            matches!(
                r.status,
                protocol::Status::AcceptedOnEvidence | protocol::Status::Pending
            )
        }) {
        if results
            .values()
            .any(|r| r.status == protocol::Status::Pending)
        {
            (
                protocol::State::AwaitingAcceptance,
                "only the listed owner judgements remain",
            )
        } else {
            (
                protocol::State::Fulfilled,
                "all declared criteria accepted on current evidence",
            )
        }
    } else {
        (state, reason)
    };
    let mut sentences = vec![reason.trim_end_matches('.').to_owned()];
    let classified = classification(&p, &base)?;
    let mut anchors = BTreeMap::new();
    let mut qualifications = BTreeSet::new();
    for (name, repo) in classified["repositories"]
        .as_object()
        .ok_or("missing repository classifications")?
    {
        let basis = &repo["base"];
        let source = &basis["target_source"];
        let kind = &basis["target_kind"];
        let mut anchor = json!({"target_source":source,"target_kind":kind,"policy_commit":basis["policy_commit"]});
        if source != "operator" {
            qualifications.insert("by local policy");
        } else if kind != "commit" {
            qualifications.insert("by a movable ref");
        } else if let Some(digest) = basis["target_file_sha256"].as_str() {
            anchor["target_file"] = json!(git::PINS_FILE);
            anchor["target_file_sha256"] = json!(digest);
            sentences.push(format!(
                "{}: {} SHA-256 {digest}",
                if name.is_empty() { "." } else { name },
                git::PINS_FILE
            ));
        }
        anchors.insert(name, anchor);
    }
    if !qualifications.is_empty() {
        sentences.push(format!(
            "Work was classified {}",
            qualifications.into_iter().collect::<Vec<_>>().join(" and ")
        ));
    }
    if let Some(detail) = &notes.reason {
        sentences.push(detail.trim_end_matches('.').to_owned());
    }
    if session.is_none() {
        let unread = if journal.is_none() {
            "runner, critic, dispatch, studio or attestation"
        } else {
            "dispatch, studio or attestation"
        };
        sentences.push(format!(
            "This decide does not read the journal’s {unread} statements"
        ));
    }
    for issue in &notes.route_issues {
        if issue.get("superseded_by").is_some() {
            continue;
        }
        sentences.push(format!(
            "{}: {}",
            issue["item"].as_str().unwrap_or("Item"),
            issue["message"]
                .as_str()
                .unwrap_or_default()
                .trim_end_matches('.')
        ));
    }
    if session.is_some() {
        for claim in &notes.closures {
            sentences.push(format!(
                "Decision on {} claimed by {} through {} counts as open. Decide it in the studio",
                claim["remark"].as_str().unwrap(),
                claim["claimed_by"].as_str().unwrap(),
                claim["via"].as_str().unwrap()
            ));
        }
    } else if !notes.closures.is_empty() {
        sentences.push("Closing decisions are not counted without a review session; run critx-workflow decide WORK in the checkout that saved the review".into());
    } else if journal.is_none() {
        sentences.push("For the checkout’s decision, run critx-workflow decide WORK in the checkout that saved the review".into());
    }
    let reason = sentences.join(". ") + ".";
    let decision = Record::Decision(Box::new(Decision {
        work_id: id.into(),
        id: decision_id,
        revision: NonZeroU64::MIN,
        plan: work.saved(&key, Plan::FORMAT)?,
        snapshot,
        results,
        state,
        reason,
        predecessor: None,
        owner_input: None,
        observed_commits: Some(observe_frozen(root, &p, &base)?),
    }));
    let bytes = protocol::encode(&decision)?;
    delivery.insert(decision_key.clone(), bytes.clone());
    checked
        .sets
        .insert(ViewId::Delivery, store::artifacts(&delivery)?);
    protocol::validate(
        Decision::FORMAT,
        (ViewId::Delivery, &decision_key),
        &checked,
        &Limits::default(),
    )?;
    let mut result = json!(decision);
    result["classification_anchors"] = json!(anchors);
    if p.tailorings.as_ref().is_some_and(|rows| !rows.is_empty()) {
        result = show_plan_tailorings(result, &p, &base)?;
    }
    journal::record(
        &work,
        &bind(decision_key.clone(), &bytes, Decision::FORMAT),
        &[],
        journal,
    )?;
    work.write(&decision_key, &bytes, false)?;
    if !notes.closures.is_empty() {
        result["unreceipted_closures"] = json!(notes.closures);
    }
    let fields = result.as_object_mut().ok_or("missing decision result")?;
    if let Some((review, requirements)) = notes.examination {
        fields.insert("examined_review".into(), json!(review));
        fields.insert("requirements".into(), json!(requirements));
    }
    if !notes.route_issues.is_empty() {
        fields.insert("no_witness".into(), json!(notes.route_issues));
    }
    if !notes.selected_routes.is_empty() {
        fields.insert("selected_routes".into(), json!(notes.selected_routes));
    }
    if !notes.ignored.is_empty() {
        result["ignored_review_files"] = json!(notes.ignored);
    }
    if let Some((key, problem)) = notes.unavailable {
        result[format!("published_review_{problem}")] = json!(key);
    }
    if !missing.is_empty() {
        result["missing_outputs"] = json!(missing);
    }
    Ok(result)
}
/// Route a release round's answer to the recorder. What cannot admit a send is refused there with
/// the command to run instead; a request from a transport never records.
pub(super) fn authorize(root: &RepositoryRoot, request: &owner::AnswerRequest) -> Result<Value> {
    owner::answer(root, request)
}
