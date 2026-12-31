//! Resolve a plan or workspace context and retain the original bound bytes.
use crate::{Result, RunOptions, catalog, files::*, invalid, needed};
use critx_protocol as p;
use critx_wire::{Limits, RecordRef};
use std::path::Path;

#[derive(Debug, Default, Clone, Copy)]
pub enum Basis<'a> {
    #[default]
    Workspace,
    Plan(&'a RecordRef),
    Context(&'a p::Context),
}

pub(crate) struct Bound {
    pub work_id: Option<String>,
    pub plan: Option<RecordRef>,
    pub context: Option<p::Context>,
}
pub(crate) struct PlanBasis {
    pub plan: Box<p::Plan>,
    pub(crate) files: Files,
    pub(crate) ids: Vec<p::ViewId>,
}
impl PlanBasis {
    pub fn frozen(&self, key: &str) -> bool {
        self.files.contains_key(key)
    }
    pub fn load(o: &RunOptions<'_>) -> Result<Option<Self>> {
        let Basis::Plan(r) = o.basis else {
            return Ok(None);
        };
        if r.format != p::Plan::FORMAT {
            return Err(invalid("plan reference required"));
        }
        let (mut files, mut ids, errors) =
            crate::check::closure(o.plan_root.unwrap_or(o.workspace), r, &o.limits)?;
        if let Some((_, e)) = errors.into_iter().next() {
            return Err(e);
        }
        let mut views = p::BindingViews::default();
        for id in ids.iter().cloned().chain([p::ViewId::Delivery]) {
            views.sets.insert(id, set(&files, &o.limits)?);
        }
        let p::Record::Plan(plan) = p::validate(
            p::Plan::FORMAT,
            (p::ViewId::Delivery, &r.key),
            &views,
            &o.limits,
        )?
        .record
        else {
            return Err(invalid("plan"));
        };
        if let Some(v) = o.dispatch_basis {
            let (extra, more, errors) =
                crate::check::closure(o.plan_root.unwrap_or(o.workspace), v, &o.limits)?;
            if let Some((_, e)) = errors.into_iter().next() {
                return Err(e);
            }
            files.extend(extra);
            ids.extend(more);
        }
        ids.sort();
        ids.dedup();
        Ok(Some(Self { plan, files, ids }))
    }

    pub fn admit(&self, o: &RunOptions<'_>, suite: &catalog::Suite) -> Result<()> {
        let Basis::Plan(r) = o.basis else {
            return Err(invalid("plan required"));
        };
        let cell = catalog::cell_id(suite, catalog::HOST);
        if !self.plan.cells.iter().flatten().any(|c| {
            c.id == cell
                && c.target == catalog::HOST
                && c.suite == suite.id
                && c.features == suite.features
        }) {
            return Err(invalid("cell not frozen in plan"));
        }
        for stage in &suite.stages {
            let t = catalog::tool(stage)?;
            let role = t.run_role();
            let build = role == p::Role::Build;
            if !build && o.dispatch_basis.is_none() {
                continue;
            }
            let refusal = || crate::Error::DispatchBasis {
                plan: r.key.to_string(),
                stage: stage.clone(),
                verdict: o.dispatch_basis.map(|v| v.key.to_string()),
            };
            let l = &o.limits;
            let mut views = p::BindingViews::default();
            for id in &self.ids {
                views.sets.insert(id.clone(), set(&self.files, l)?);
            }
            if !build {
                let Some(v) = o.dispatch_basis else { continue };
                views.sets.insert(p::ViewId::Delivery, set(&self.files, l)?);
                if v.format != p::CriticVerdict::FORMAT
                    || !matches!(p::validate(p::CriticVerdict::FORMAT, (p::ViewId::Delivery, &v.key), &views,l)?.record,
                        p::Record::CriticVerdict(v) if v.verdict == p::Verdict::Approve && &v.plan == r && v.work_id == self.plan.work_id)
                {
                    return Err(refusal());
                }
                continue;
            }
            // No attempt exists yet: bind the plan's declared subjects as the provisional
            // workspace inventory. Only the actual launch retains an inventory as evidence.
            let selection = catalog::selection(suite, &t, catalog::HOST)?;
            let mut inputs = Files::new();
            inputs.insert(
                "workspace-inventory.json".into(),
                critx_wire::inventory_bytes(&self.plan.scope.subjects, l)?,
            );
            for k in [&selection.catalog_entry, &selection.policy]
                .into_iter()
                .chain(selection.mapping.iter())
            {
                inputs.insert(k.to_string(), catalog::entry(k.as_str())?.to_vec());
            }
            let inv = inventory(&inputs, l)?;
            let ik = "dispatch-inputs.json";
            let mut n = 0;
            let rk = loop {
                let k = key(&format!("dispatch-preflight-{n}.json"))?;
                if !self.files.contains_key(k.as_str()) {
                    break k;
                }
                n += 1;
            };
            let mut run = serde_json::json!({"format":p::Run::FORMAT, "id":"preflight", "work_id":self.plan.work_id,
                "revision":1, "activity":stage, "stage_id":stage, "role":role,
                "plan":r, "cell_id":cell, "selection":selection, "target":catalog::HOST,
                "inputs":reference(ik,&inv,critx_wire::INVENTORY_FORMAT)?, "outputs":[], "outcome":"blocked"});
            if let Some(v) = o.dispatch_basis {
                run["dispatch_basis"] = serde_json::json!(v);
            }
            let bytes = critx_wire::canonical_json_bytes(&run)?;
            inputs.insert(ik.into(), inv);
            let attempt = p::ViewId::Attempt(rk.clone());
            let mut items: Vec<_> = self
                .files
                .iter()
                .map(|(k, b)| critx_wire::SealedArtifact { key: k, bytes: b })
                .collect();
            items.push(critx_wire::SealedArtifact {
                key: rk.as_str(),
                bytes: &bytes,
            });
            views.sets.insert(
                attempt.clone(),
                critx_wire::ArtifactSet::new(&items, l.artifacts)?,
            );
            views
                .sets
                .insert(p::ViewId::AttemptInputs(rk.clone()), set(&inputs, l)?);
            p::validate(p::Run::FORMAT, (attempt, &rk), &views, l).map_err(|e| {
                if e.pointer == "/dispatch_basis" {
                    refusal()
                } else {
                    e.into()
                }
            })?;
        }
        Ok(())
    }
}
pub(crate) fn resolve(
    o: &RunOptions<'_>,
    prepared: Option<&PlanBasis>,
    base: &mut Files,
) -> Result<Bound> {
    let root = o.plan_root.unwrap_or(o.workspace);
    let l = &o.limits;
    if let Basis::Plan(r) = o.basis {
        let p = prepared.ok_or_else(|| invalid("plan not preflighted"))?;
        base.extend(p.files.clone());
        return Ok(Bound {
            work_id: Some(p.plan.work_id.clone()),
            plan: Some(r.clone()),
            context: None,
        });
    }
    if o.dispatch_basis.is_some() {
        return Err(invalid("a consumed verdict must cite the selected plan"));
    }
    let context = match o.basis {
        Basis::Context(c) => {
            let (files, _, errors) = crate::check::closure(root, &c.profile, l)?;
            if let Some((_, e)) = errors.into_iter().next() {
                return Err(e);
            }
            base.extend(files);
            c.clone()
        }
        _ => workspace_context(root, l, base, o.changed)?,
    };
    if let Some(w) = o.planless {
        for b in w
            .requirements
            .iter()
            .map(critx_cert::raw)
            .chain(w.subjects.iter().cloned())
        {
            let bytes = original(root, b.key.as_str(), l)?;
            if binding(b.key.as_str(), &bytes)? != b {
                return Err(invalid(format!("planless binding differs: {}", b.key)));
            }
            base.insert(b.key.to_string(), bytes);
        }
    }
    let bindings = context
        .rules
        .iter()
        .chain(&context.catalog)
        .chain([&context.guidelines]);
    for b in bindings.cloned().chain([critx_cert::raw(&context.profile)]) {
        let k = b.key.as_str();
        if !base.contains_key(k) {
            base.insert(k.into(), original(root, k, l)?);
        }
        if binding(k, body(base, k)?)? != b {
            return Err(crate::refusal(
                "binding_mismatch",
                k,
                "/context",
                "restore the bound context",
            ));
        }
    }
    Ok(Bound {
        work_id: o.planless.map(|w| w.id.to_owned()),
        plan: None,
        context: Some(context),
    })
}
fn original(root: &Path, k: &str, l: &Limits) -> Result<Vec<u8>> {
    if let Some((_, b)) = p::BUILTIN_PROFILES.iter().find(|(s, _)| *s == k) {
        return Ok(b.to_vec());
    }
    read(root, k, l.artifacts.max_file_bytes)
}
fn workspace_context(
    root: &Path,
    l: &Limits,
    base: &mut Files,
    changed: Option<&[String]>,
) -> Result<p::Context> {
    let cfg = ".critx/workflow.json";
    let mut rules = Vec::new();
    let config = match read(root, cfg, l.json.max_bytes as u64) {
        Ok(b) => {
            require_source(root, cfg, l)?;
            let v = critx_wire::parse_bounded_json(&b, l.json)?;
            rules.push(binding(cfg, &b)?);
            base.insert(cfg.into(), b);
            v
        }
        Err(crate::Error::Refused {
            code: "missing_body",
            ..
        }) => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    if !config.is_object() {
        return Err(invalid("workspace configuration must be an object"));
    }
    let selected = config
        .get("profile")
        .map(|x| x.as_str().ok_or_else(|| invalid("profile selector")))
        .transpose()?
        .unwrap_or("quick@1.0.0");
    let (name, version) = selected
        .split_once('@')
        .ok_or_else(|| invalid("select name@version"))?;
    let installed = format!(".critx/installed/profiles/{name}/{version}.json");
    let k = if p::BUILTIN_PROFILES.iter().any(|(s, _)| *s == installed) {
        installed
    } else {
        format!(".critx/profiles/{name}/{version}.json")
    };
    let b = original(root, &k, l)?;
    let p::Record::Profile(profile) = p::decode(p::Profile::FORMAT, &b, l)? else {
        return Err(invalid("profile"));
    };
    if profile.name != name || profile.version != version {
        return Err(invalid("configured profile identity mismatch"));
    }
    let profile = reference(&k, &b, p::Profile::FORMAT)?;
    let (files, _, errors) = crate::check::closure(root, &profile, l)?;
    if let Some((_, e)) = errors.into_iter().next() {
        return Err(e);
    }
    for k in files.keys() {
        if !p::BUILTIN_PROFILES
            .iter()
            .any(|(installed, _)| installed == k)
        {
            require_source(root, k, l)?;
        }
    }
    let mut views = p::BindingViews::default();
    views.sets.insert(p::ViewId::Delivery, set(&files, l)?);
    let resolved = p::validate(
        p::Profile::FORMAT,
        (p::ViewId::Delivery, &profile.key),
        &views,
        l,
    )?
    .resolved_profile
    .ok_or_else(|| needed("profile defaults"))?;
    base.extend(files);
    let defaults = resolved.defaults;
    let mut risk = defaults.risk_class.ok_or_else(|| needed("risk_class"))?;
    if let Some(floor) = resolved.risk_floor {
        risk = risk.max(floor);
    }
    let mut triggers = Vec::new();
    let repo: std::collections::BTreeMap<String, p::RiskClass> = config
        .get("path_floors")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| invalid("path_floors must map globs to risk classes"))?
        .unwrap_or_default();
    for (pattern, floor) in resolved.path_floors.into_iter().chain(repo) {
        if changed.is_none_or(|paths| paths.iter().any(|p| matches_path(&pattern, p))) {
            risk = risk.max(floor);
            triggers.push(format!("path floor: {pattern}"));
        }
    }
    let (k, g) = match read(root, "critx-guidelines.lock", l.artifacts.max_file_bytes) {
        Ok(b) => {
            require_source(root, "critx-guidelines.lock", l)?;
            ("critx-guidelines.lock", b)
        }
        Err(crate::Error::Refused {
            code: "missing_body",
            ..
        }) => ("guidelines.lock", catalog::GUIDE.to_vec()),
        Err(e) => return Err(e),
    };
    let guidelines = binding(k, &g)?;
    base.insert(k.into(), g);
    Ok(p::Context {
        profile,
        guidelines,
        rules,
        catalog: vec![],
        risk_class: risk,
        rigor: defaults.rigor.ok_or_else(|| needed("rigor"))?,
        release_type: defaults
            .release_type
            .ok_or_else(|| needed("release_type"))?,
        triggers,
    })
}

// Repository floors use slash-separated globs. An unrecognized metacharacter
// conservatively selects the floor instead of weakening a workspace rule.
fn matches_path(pattern: &str, path: &str) -> bool {
    if pattern.contains(['[', ']', '{', '}', '\\']) {
        return true;
    }
    let chars: Vec<_> = path.chars().collect();
    let mut matches = vec![false; chars.len() + 1];
    matches[0] = true;
    let mut pattern = pattern.chars().peekable();
    while let Some(c) = pattern.next() {
        if c == '*' {
            let deep = pattern.next_if_eq(&'*').is_some();
            let before = matches.clone();
            for i in 1..=chars.len() {
                matches[i] |= matches[i - 1] && (deep || chars[i - 1] != '/');
            }
            if deep && pattern.next_if_eq(&'/').is_some() {
                for i in (1..=chars.len()).rev() {
                    matches[i] = before[i] || (chars[i - 1] == '/' && matches[i - 1]);
                }
            }
        } else {
            for i in (1..=chars.len()).rev() {
                matches[i] =
                    matches[i - 1] && (chars[i - 1] == c || c == '?' && chars[i - 1] != '/');
            }
            matches[0] = false;
        }
    }
    matches[chars.len()]
}
