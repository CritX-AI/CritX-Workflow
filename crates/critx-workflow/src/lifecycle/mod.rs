//! Work preparation, append-only records and shared command results.
#[cfg(feature = "cli")]
pub mod application;
mod assessment;
mod critic;
pub use critic::NativeCritic;
pub(crate) mod git;
pub mod owner;
mod plan;
mod review;
#[cfg(feature = "graph")]
pub(crate) use review::anchor_revisions;
pub use review::{ReviewAct, ReviewSession};
pub(crate) mod store;
pub mod train;
use crate::RepositoryRoot;
use critx_protocol as protocol;
use critx_wire::{Bytes, Key, Limits, RecordRef, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
pub use store::Bodies;
use store::{Store, bind};
mod handle;
#[cfg(feature = "cli")]
pub mod handoff;
mod journal;
mod runner;
pub use handle::{WorkHandle, WorkRecord, open};
pub type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars"))]
pub struct Work {
    pub profile: Option<String>,
    pub base: Option<String>,
    #[serde(default)]
    pub bases: BTreeMap<String, String>,
    pub source: Option<String>,
    pub work_id: Option<String>,
    #[serde(default)]
    pub promote: bool,
    pub mapping: Option<String>,
    pub needs_config: Option<String>,
    #[serde(default)]
    pub properties: Vec<String>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    family_map: Option<String>,
    guidelines_source: Option<String>,
    #[serde(default)]
    review_keys: Vec<String>,
    #[serde(default)]
    policies: Vec<String>,
    #[serde(default)]
    catalog: Vec<String>,
    #[serde(default)]
    rules: Vec<String>,
    profile: Option<String>,
    #[serde(default)]
    path_floors: BTreeMap<String, protocol::RiskClass>,
}
#[derive(Debug, Serialize, Deserialize)]
struct Selection {
    context: protocol::Context,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inputs: Option<RecordRef>,
    #[serde(default)]
    tailorings: Vec<protocol::Tailoring>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tailoring_lines: Vec<String>,
    changed: Vec<Key>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    documentation_changes: BTreeSet<Key>,
    activities: BTreeSet<String>,
    requirements: Vec<RecordRef>,
    subjects: Vec<Bytes>,
    observed_commit: String,
    base_commit: String,
    base: git::Base,
    undeclared: Value,
    skipped: Vec<String>,
}
fn quoted(text: &str) -> String {
    use std::fmt::Write;
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if crate::error::control(c) => {
                write!(out, "\\u{:04x}", u32::from(c)).expect("writing to a String");
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn tailoring_lines(rows: &[protocol::Tailoring], classes_checked: bool) -> Vec<String> {
    let note = if classes_checked {
        ""
    } else {
        "; class not checked against the locked guidelines; set guidelines_source in the trusted .critx/workflow.json to check it"
    };
    rows.iter()
        .map(|t| {
            format!(
                "{} {}: {}; owner {}; revisit {}{note}",
                t.rule.as_str(),
                json!(t.scope),
                quoted(&t.reason),
                quoted(t.owner_ref.key.as_str()),
                quoted(&t.revisit)
            )
        })
        .collect()
}
fn show_tailorings(mut output: Value, rows: &[protocol::Tailoring], lines: &[String]) -> Value {
    output["tailorings"] = json!(rows);
    if !rows.is_empty() {
        output["tailoring_lines"] = json!(lines);
    }
    output
}
/// A configuration member selects only files in its own base repository.
fn configured(
    context: &protocol::Context,
    base: &Bodies,
    key: &Key,
    select: impl Fn(&Config, &str) -> bool,
) -> Result<bool> {
    let evidence = context
        .rules
        .iter()
        .find(|b| {
            b.key.as_str().starts_with(".critx/work/")
                && b.key.as_str().contains("/classification/")
        })
        .and_then(|b| base.get(&b.key))
        .ok_or("missing frozen classification")?;
    let evidence = parse(evidence)?;
    let repos = evidence["repositories"]
        .as_object()
        .ok_or("missing repository classification")?;
    for rule in &context.rules {
        let Some(prefix) = rule.key.as_str().strip_suffix(".critx/workflow.json") else {
            continue;
        };
        if (!prefix.is_empty() && !prefix.ends_with('/'))
            || !repos.contains_key(prefix.trim_end_matches('/'))
        {
            continue;
        }
        let Some(local) = key.as_str().strip_prefix(prefix) else {
            continue;
        };
        let bytes = base.get(&rule.key).ok_or("missing frozen configuration")?;
        let config: Config = serde_json::from_value(parse(bytes)?)?;
        if select(&config, local) {
            return Ok(true);
        }
    }
    Ok(false)
}
fn classification(p: &protocol::Plan, base: &Bodies) -> Result<Value> {
    let classified = p
        .context
        .rules
        .iter()
        .find(|b| {
            b.key
                .as_str()
                .starts_with(&format!(".critx/work/{}/classification/", p.work_id))
        })
        .ok_or("missing frozen classification")?;
    parse(
        base.get(&classified.key)
            .ok_or("missing classification bytes")?,
    )
}
fn selected(work: &Store) -> Result<Selection> {
    Ok(serde_json::from_value(parse_bounded_json(
        &work.read(&work.key("selection/work-r1.json")?)?,
        Limits::default().json,
    )?)?)
}
fn fresh() -> Result<String> {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).map_err(|_| "work ID source unavailable")?;
    Ok(format!(
        "w-{}",
        critx_wire::sha256_hex(&b)
            .as_str()
            .get(..24)
            .ok_or("work ID length")?
    ))
}
pub(crate) fn input_key(name: &str) -> Result<Key> {
    let k = Key::parse(name)?;
    k.check_destination()?;
    if k.as_str()
        .split('/')
        .any(|s| s.eq_ignore_ascii_case(".git"))
    {
        return Err("Git internals are not subjects".into());
    }
    Ok(k)
}
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(crate) struct Located {
    pub(crate) key: String,
    pub(crate) pointer: String,
    message: String,
}
fn located(
    key: &str,
    pointer: &str,
    error: impl std::fmt::Display,
) -> Box<dyn std::error::Error + Send + Sync> {
    Box::new(Located {
        key: key.into(),
        pointer: pointer.into(),
        message: error.to_string(),
    })
}
fn parse(bytes: &[u8]) -> Result<Value> {
    Ok(parse_bounded_json(bytes, Limits::default().json)?)
}
struct ProfileRules {
    resolved: protocol::ResolvedProfile,
    declarations: Vec<(Key, Vec<protocol::Tailoring>)>,
}
fn profile(root: &Path, rev: &str, selection: &str) -> Result<(RecordRef, ProfileRules, Bodies)> {
    resolve_profile(selection, |key| git::object(root, rev, key))
}

fn resolve_profile(
    selection: &str,
    mut read: impl FnMut(&Key) -> Result<Vec<u8>>,
) -> Result<(RecordRef, ProfileRules, Bodies)> {
    let (name, version) = selection.split_once('@').unwrap_or((selection, "1.0.0"));
    store::id(name)?;
    let repo_key = Key::parse(&format!(".critx/profiles/{name}/{version}.json"))?;
    repo_key.check_destination()?;
    let builtins: BTreeMap<_, _> = protocol::BUILTIN_PROFILES.iter().copied().collect();
    let builtin = Key::parse(&format!(".critx/installed/profiles/{name}/{version}.json"))?;
    let key = if builtins.contains_key(builtin.as_str()) {
        builtin
    } else {
        repo_key
    };
    let mut bodies = Bodies::new();
    let mut declarations = Vec::new();
    let mut next = Some(key.clone());
    while let Some(k) = next.take() {
        if bodies.len() >= 64 || bodies.contains_key(&k) {
            return Err("profile chain too deep or cyclic".into());
        }
        let bytes = match builtins.get(k.as_str()) {
            Some(v) => v.to_vec(),
            None => read(&k)?,
        };
        let protocol::Record::Profile(p) =
            protocol::decode(protocol::Profile::FORMAT, &bytes, &Limits::default())?
        else {
            return Err("expected profile".into());
        };
        if k == key && (p.name != name || p.version != version) {
            return Err("profile name/version mismatch".into());
        }
        next = p.extends.as_ref().map(|r| r.key.clone());
        for citation in p
            .tailorings
            .iter()
            .flatten()
            .map(|t| &t.owner_ref)
            .chain(p.deferrals.iter().flatten().map(|d| &d.owner_ref))
        {
            bodies.insert(citation.key.clone(), read(&citation.key)?);
        }
        if let Some(rows) = p.tailorings {
            declarations.push((k.clone(), rows));
        }
        bodies.insert(k, bytes);
    }
    // The protocol README defines plan order: root profile first, then descendants, then plan rows.
    declarations.reverse();
    let mut views = protocol::BindingViews::default();
    views
        .sets
        .insert(protocol::ViewId::Delivery, store::artifacts(&bodies)?);
    let checked = protocol::validate(
        protocol::Profile::FORMAT,
        (protocol::ViewId::Delivery, &key),
        &views,
        &Limits::default(),
    )?;
    let reference = bind(
        key.clone(),
        bodies.get(&key).ok_or("missing selected profile")?,
        protocol::Profile::FORMAT,
    );
    Ok((
        reference,
        ProfileRules {
            resolved: checked.resolved_profile.ok_or("unresolved profile")?,
            declarations,
        },
        bodies,
    ))
}
fn catalog_metadata(key: &Key, bytes: &[u8]) -> Result<Value> {
    if let Ok(tool) = critx_runners::catalog::entry(key.as_str())
        && tool == bytes
        && let Some(id) = key
            .as_str()
            .strip_prefix("tools/")
            .and_then(|k| k.strip_suffix(".toml"))
    {
        let tool = critx_runners::catalog::tool(id)?;
        return Ok(json!({"policy":format!("tools/{}.policy.json",tool.policy)}));
    }
    parse(bytes)
}
fn base(root: &Path, rev: &str, k: &str) -> Result<Option<Vec<u8>>> {
    let key = input_key(k)?;
    let listed = git::git(root, &["ls-tree", "-z", rev, "--", k])?;
    if listed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(git::object(root, rev, &key)?))
    }
}
fn same_lock_policy(old: Option<&[u8]>, new: Option<&[u8]>) -> bool {
    let (Some(old), Some(new)) = (
        old.and_then(|b| parse(b).ok()),
        new.and_then(|b| parse(b).ok()),
    ) else {
        return false;
    };
    ["commit", "policy_sha256"]
        .iter()
        .all(|&k| old[k].is_string() && old[k] == new[k])
}
struct Classified {
    basis: git::Base,
    head: String,
    changed: Vec<Key>,
    context: protocol::Context,
    bodies: Bodies,
    resolved: protocol::ResolvedProfile,
    docs: Vec<globset::GlobMatcher>,
    floors: BTreeMap<String, protocol::RiskClass>,
    matchers: Vec<Floor>,
    minimum_risk: protocol::RiskClass,
}
#[derive(Default)]
struct PlanningInput {
    document: Option<Value>,
    description: Option<(Key, Vec<u8>, crate::release_description::ReleaseDescription)>,
    declarations: Vec<(Key, Vec<protocol::Tailoring>)>,
    row_record: Option<String>,
    classes_checked: bool,
}
fn classify(
    tree: &Path,
    root: &RepositoryRoot,
    req: &Work,
    repo: &str,
    leader: bool,
    config_dir: Option<&Path>,
    input: &mut PlanningInput,
) -> Result<Classified> {
    let head = git::head(tree)?;
    let explicit = req
        .bases
        .get(repo)
        .map(String::as_str)
        .or(req.base.as_deref());
    let basis = git::base_revision(tree, explicit, config_dir).map_err(|e| {
        let message = match config_dir {
            Some(_) => format!("{}: {e}", git::PINS_FILE),
            None => e.to_string(),
        };
        located(".critx/workflow.json", "/base", message)
    })?;
    let rev = basis.policy_commit.as_str();
    let rules = base(tree, rev, ".critx/workflow.json")?;
    let config: Config = rules
        .as_deref()
        .map(parse)
        .transpose()?
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let name = req
        .profile
        .as_deref()
        .or(config.profile.as_deref())
        .unwrap_or("quick@1.0.0");
    let (
        p,
        ProfileRules {
            resolved,
            declarations,
        },
        mut bodies,
    ) = profile(tree, rev, name)?;
    let mut changed = git::changes(tree, &basis.commit)
        .map_err(|e| located(".critx/workflow.json", "/changed", e))?;
    let lock = Key::parse("critx-guidelines.lock")?;
    let bytes = if leader && root.is_overlay() {
        store::regular(root, &lock)?
    } else if leader {
        git::object(tree, rev, &lock)?
    } else {
        base(tree, rev, lock.as_str())?.unwrap_or_default()
    };
    let guidelines = Bytes::of(lock.clone(), &bytes);
    let classes = config
        .guidelines_source
        .as_deref()
        .map(|dir| -> Result<_> {
            let source = RepositoryRoot::open_absolute(tree)?.resolve(Path::new(dir))?;
            crate::guidelines::locked_classes(&source, &bytes)
        })
        .transpose()
        .map_err(|e| located(".critx/workflow.json", "/guidelines_source", e))?;
    if leader {
        input.classes_checked = classes.is_some();
    }
    let check_rows = |key: &str, rows: &[protocol::Tailoring]| -> Result<()> {
        let Some(classes) = &classes else {
            return Ok(());
        };
        for (i, row) in rows.iter().enumerate() {
            let class = row
                .reason
                .split_once(": ")
                .map_or(row.reason.as_str(), |(id, _)| id);
            if !classes.contains(class) {
                return Err(located(
                    key,
                    &format!("/tailorings/{i}/reason"),
                    format!("class {class} not listed in locked justifications.json"),
                ));
            }
        }
        Ok(())
    };
    let mut context = protocol::Context {
        profile: p,
        guidelines,
        rules: vec![],
        catalog: vec![],
        risk_class: resolved.defaults.risk_class.ok_or("profile risk missing")?,
        rigor: resolved.defaults.rigor.ok_or("profile rigor missing")?,
        release_type: resolved
            .defaults
            .release_type
            .ok_or("profile column missing")?,
        triggers: vec![],
    };
    if let Some(table) = base(tree, &rev, ".critx/verification.json")? {
        let k = Key::parse(".critx/verification.json")?;
        context.rules.push(Bytes::of(k.clone(), &table));
        bodies.insert(k, table);
    }
    if let Some(bytes) = rules {
        let key = Key::parse(".critx/workflow.json")?;
        context.rules.push(Bytes::of(key.clone(), &bytes));
        bodies.insert(key, bytes);
    }
    for (record, rows) in &declarations {
        if !rows.is_empty() && input.row_record.is_none() {
            input.row_record = Some(record.to_string());
        }
        check_rows(record.as_str(), rows)?;
    }
    if leader {
        input.declarations = declarations;
    }
    if leader && resolved.steps.get(&protocol::Step::Plan) == Some(&true) {
        let source = req.source.as_deref().ok_or("supply the plan")?;
        let value = match input.document.take() {
            Some(value) => value,
            None => parse(&store::regular(root, &input_key(source)?)?)
                .map_err(|e| located(source, "", e))?,
        };
        if let Some(rows) = value.get("tailorings") {
            let declared = Vec::deserialize(rows).map_err(|e| located(source, "/tailorings", e))?;
            check_rows(source, &declared)?;
            if !declared.is_empty() && input.row_record.is_none() {
                input.row_record = Some(source.into());
            }
        }
        input.document = Some(value);
    }
    bodies.insert(lock.clone(), bytes);
    let mut minimum_risk = resolved.risk_floor.unwrap_or(protocol::RiskClass::Routine);
    let mut docs = Vec::new();
    for (keys, catalog) in [
        (config.rules.as_slice(), false),
        (config.catalog.as_slice(), true),
    ] {
        for name in keys {
            let key = input_key(name)?;
            let bytes = git::object(tree, &rev, &key)?;
            if catalog {
                context.catalog.push(Bytes::of(key.clone(), &bytes));
                let entry = catalog_metadata(&key, &bytes)?;
                if let Some(policy) = entry.get("policy") {
                    let name = policy
                        .as_str()
                        .or_else(|| policy["key"].as_str())
                        .ok_or("invalid catalog policy")?;
                    let policy = input_key(name)?;
                    let data = git::object(tree, &rev, &policy)?;
                    context.rules.push(Bytes::of(policy.clone(), &data));
                    bodies.insert(policy, data);
                }
                if entry["activity"] == "documentation" {
                    for pattern in entry["inputs"]
                        .as_array()
                        .ok_or("catalog inputs must be an array")?
                    {
                        docs.push(
                            globset::Glob::new(
                                pattern
                                    .as_str()
                                    .ok_or("expected documentation input glob")?,
                            )?
                            .compile_matcher(),
                        );
                    }
                }
            } else {
                context.rules.push(Bytes::of(key.clone(), &bytes));
            }
            bodies.insert(key, bytes);
        }
    }
    for name in config
        .family_map
        .iter()
        .chain(&config.review_keys)
        .chain(&config.policies)
    {
        let k = input_key(name)?;
        let b = git::object(tree, &rev, &k)?;
        context.rules.push(Bytes::of(k.clone(), &b));
        bodies.insert(k, b);
    }
    if let Some(note) = basis.tailoring_limit() {
        context.triggers.push(note);
    }
    if basis.outside_target {
        context.triggers.push(format!(
            "explicit base {} outside target {}; policy at {rev}",
            basis.commit, basis.target
        ));
    }
    let floors = merged_floors(&resolved, config.path_floors);
    let matchers = floor_matchers(&floors)?;
    let working_lock_changed = changed.contains(&lock);
    let mut committed_lock_changed = false;
    if basis.commit != basis.fork_point {
        let delta = git::git(
            tree,
            &[
                "diff-tree",
                "-r",
                "--no-renames",
                "--name-only",
                "-z",
                &basis.fork_point,
                &basis.commit,
                "--",
            ],
        )?;
        for name in delta.split(|&c| c == 0).filter(|s| !s.is_empty()) {
            let name = std::str::from_utf8(name)?;
            if name.starts_with(".critx/work/") {
                continue;
            }
            let key = input_key(name)?;
            committed_lock_changed |= key == lock;
            let folded = folded(name);
            if protected_prefixes(&folded).next().is_some()
                || bodies.contains_key(&key)
                || matchers
                    .iter()
                    .any(|(_, glob, _)| glob.is_match(folded.as_ref()))
            {
                changed.push(key);
            }
        }
        changed.sort();
        changed.dedup();
    }
    // Compare each edge, so a working-tree revert cannot conceal a committed policy change.
    let mut lock_policy_changed = false;
    if working_lock_changed || committed_lock_changed {
        let fork_lock = if basis.fork_point != rev {
            base(tree, &basis.fork_point, lock.as_str())?
        } else {
            None
        };
        let at_fork = if basis.fork_point != rev {
            fork_lock.as_deref()
        } else {
            bodies.get(&lock).map(Vec::as_slice)
        };
        let diff_lock = if committed_lock_changed {
            base(tree, &basis.commit, lock.as_str())?
        } else {
            None
        };
        let lock_at_diff = if committed_lock_changed {
            diff_lock.as_deref()
        } else {
            at_fork
        };
        lock_policy_changed = committed_lock_changed && !same_lock_policy(at_fork, lock_at_diff);
        if working_lock_changed && !lock_policy_changed {
            let checkout = RepositoryRoot::open_absolute(tree)?;
            let current = store::regular(&checkout, &lock).ok();
            lock_policy_changed = !same_lock_policy(lock_at_diff, current.as_deref());
        }
    }
    for key in &changed {
        minimum_risk = minimum_risk.max(path_risk(key.as_str(), &matchers, &mut context.triggers));
        if !protected(key.as_str())
            && bodies.contains_key(key)
            && (*key != lock || lock_policy_changed)
        {
            minimum_risk = minimum_risk.max(protocol::RiskClass::Consequential);
            context.triggers.push(format!("policy input: {key}"));
        }
    }
    context.risk_class = context.risk_class.max(minimum_risk);
    Ok(Classified {
        basis,
        head,
        changed,
        context,
        bodies,
        resolved,
        docs,
        floors,
        matchers,
        minimum_risk,
    })
}
pub(crate) const PROTECTED: [&str; 3] = [".critx/", ".github/workflows/", "policies/"];
pub(crate) fn folded(path: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::UnicodeNormalization;
    if path.is_ascii() {
        return if path.bytes().any(|b| b.is_ascii_uppercase()) {
            path.to_ascii_lowercase().into()
        } else {
            path.into()
        };
    }
    // '/' is invariant and a normalization boundary, so this folds each component as KeyIndex does.
    unicase::UniCase::unicode(path.nfc().collect::<String>())
        .to_folded_case()
        .nfc()
        .collect::<String>()
        .into()
}
fn protected_prefixes(folded: &str) -> impl Iterator<Item = &'static str> {
    PROTECTED.into_iter().filter(move |p| folded.starts_with(p))
}
fn protected(path: &str) -> bool {
    protected_prefixes(&folded(path)).next().is_some()
}
type Floor = (String, globset::GlobMatcher, protocol::RiskClass);
fn merged_floors(
    resolved: &protocol::ResolvedProfile,
    configured: BTreeMap<String, protocol::RiskClass>,
) -> BTreeMap<String, protocol::RiskClass> {
    let mut floors = resolved.path_floors.clone();
    for (key, value) in configured {
        let floor = floors.entry(key).or_insert(value);
        *floor = (*floor).max(value);
    }
    floors
}

#[cfg(feature = "graph")]
pub(crate) struct BriefPolicy {
    pub profile: RecordRef,
    pub checks: BTreeSet<String>,
    pub guidelines: Option<String>,
    pub rules: Vec<String>,
    pub patterns: BTreeMap<String, protocol::RiskClass>,
    matchers: Vec<Floor>,
    pub minimum: protocol::RiskClass,
}

#[cfg(feature = "graph")]
impl BriefPolicy {
    pub fn floor(&self, key: &str) -> protocol::RiskClass {
        self.minimum
            .max(path_risk(key, &self.matchers, &mut Vec::new()))
    }
}

// Orientation describes the selected working bytes. Only classify() admits policy
// from the trusted Git basis for a lifecycle decision.
#[cfg(feature = "graph")]
pub(crate) fn brief_policy(root: &RepositoryRoot) -> Result<BriefPolicy> {
    let read = |key: &Key| -> Result<_> {
        let path = root.require_file(Path::new(key.as_str()))?;
        Ok(crate::repo_graph::scan::read_bounded_regular(
            &path,
            2 << 20,
            "profile",
        )?)
    };
    let key = input_key(".critx/workflow.json")?;
    let config: Config = if root.resolve(Path::new(key.as_str()))?.try_exists()? {
        serde_json::from_value(parse(&read(&key)?)?)?
    } else {
        Config::default()
    };
    let (profile, rules, _) =
        resolve_profile(config.profile.as_deref().unwrap_or("quick@1.0.0"), read)?;
    let resolved = rules.resolved;
    let patterns = merged_floors(&resolved, config.path_floors);
    Ok(BriefPolicy {
        profile,
        checks: resolved.checks,
        minimum: resolved
            .defaults
            .risk_class
            .max(resolved.risk_floor)
            .unwrap_or(protocol::RiskClass::Routine),
        matchers: floor_matchers(&patterns)?,
        patterns,
        guidelines: config.guidelines_source,
        rules: config.rules,
    })
}

fn floor_matchers(floors: &BTreeMap<String, protocol::RiskClass>) -> Result<Vec<Floor>> {
    floors
        .iter()
        .map(|(glob, risk)| {
            Ok((
                glob.clone(),
                globset::Glob::new(&folded(glob))?.compile_matcher(),
                *risk,
            ))
        })
        .collect()
}
fn path_risk(path: &str, floors: &[Floor], triggers: &mut Vec<String>) -> protocol::RiskClass {
    let mut risk = protocol::RiskClass::Routine;
    let folded = folded(path);
    for (name, pattern, floor) in floors {
        if pattern.is_match(folded.as_ref()) {
            risk = risk.max(*floor);
            triggers.push(format!("{name}: {path}"));
        }
    }
    if protected_prefixes(&folded).next().is_some() {
        risk = risk.max(protocol::RiskClass::Consequential);
        triggers.push(path.into());
    }
    risk
}
fn impacted(k: &Key, floors: &[Floor], docs: &[globset::GlobMatcher]) -> BTreeSet<String> {
    let mut out = BTreeSet::from([if docs.iter().any(|m| m.is_match(k.as_str())) {
        "documentation"
    } else {
        "native-portable"
    }
    .to_string()]);
    let folded = folded(k.as_str());
    for (name, glob, _) in floors {
        if glob.is_match(folded.as_ref()) {
            out.insert(name.clone());
        }
    }
    out.extend(protected_prefixes(&folded).map(str::to_owned));
    out
}
fn prepare(root: &RepositoryRoot, req: Work, critic: Option<&NativeCritic<'_>>) -> Result<Value> {
    if req.promote {
        return plan::promote(root, &req, critic);
    }
    if req.source.is_none()
        && matches!(req.profile.as_deref(), Some("mission" | "release"))
        && let Some(id) = req.work_id.as_ref()
    {
        let work = Store::open(root, id, false)?;
        let (key, p) = work.latest_plan()?;
        if (req.profile.as_deref() == Some("release")) != p.release.is_some() {
            return Err("selected profile differs from frozen plan".into());
        }
        let baseline = plan::baseline(&work, &key)?;
        let conflicts = plan::conflicts(&p, &baseline)?;
        if !conflicts.is_empty() {
            return Err(conflicts.join("; ").into());
        }
        critic::approval(&work, &key, critic.map(|c| c.journal))?;
        let answer = critic::route(&work, &p, &key, &baseline, critic)?;
        return plan::show_plan_tailorings(
            json!({"work_id":id,"plan":work.saved(&key,protocol::Plan::FORMAT)?,"critic":answer,"dispatched":false}),
            &p,
            &baseline,
        );
    }
    let config = crate::user_state::directory(root.canonical_path(), true)?;
    prepare_checkouts(root, req, critic, Some(&config))
}
fn prepare_checkouts(
    root: &RepositoryRoot,
    req: Work,
    critic: Option<&NativeCritic<'_>>,
    config_dir: Option<&Path>,
) -> Result<Value> {
    let coord = root.canonical_path();
    let mut input = PlanningInput::default();
    let named = if matches!(req.profile.as_deref(), Some("mission" | "release")) {
        req.source
            .as_deref()
            .map(|src| -> Result<BTreeMap<String, String>> {
                let mut plan = parse(&store::regular(root, &input_key(src)?)?)?;
                if let Some(value) = plan.as_object_mut().and_then(|v| v.remove("description")) {
                    let key = input_key(
                        value
                            .as_str()
                            .ok_or("supply the release description's logical key")?,
                    )?;
                    let bytes = store::regular(root, &key)?;
                    let description = crate::release_description::ReleaseDescription::read(&bytes)?;
                    input.description = Some((key, bytes, description));
                }
                let repos = serde_json::from_value(
                    plan.get("observed_commits").cloned().unwrap_or(json!({})),
                )?;
                input.document = Some(plan);
                Ok(repos)
            })
            .transpose()?
            .unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let mut repos = Vec::new();
    if coord.join(".git").exists() || named.is_empty() {
        repos.push((String::new(), coord.to_path_buf()));
    }
    for name in named.keys() {
        store::id(name)?;
        let dir = root.resolve(Path::new(name))?;
        if !dir.join(".git").exists() {
            return Err(located(name, "/observed_commits", "not a repository root"));
        }
        repos.push((name.clone(), dir));
    }
    if req.bases.keys().any(|k| !named.contains_key(k)) {
        return Err(located(
            ".critx/workflow.json",
            "/bases",
            "explicit base for an unobserved repository",
        ));
    }
    // The policy publisher needs no self-lock. Keep reading the plan's policy
    // anchor from a consumer's operator-selected Git base, never candidate HEAD.
    if let Some((_, _, description)) = &input.description
        && let Some(source) = description
            .intent()
            .pointer("/policy/source")
            .and_then(Value::as_str)
        && repos.first().is_some_and(|(name, _)| name == source)
        && let Some(leader) = repos.iter().position(|(id, _)| {
            id != source
                && description
                    .intent()
                    .pointer("/policy/locks")
                    .is_some_and(|locks| locks.get(id).is_some())
        })
    {
        repos.swap(0, leader);
    }
    let mut classifications = BTreeMap::new();
    let mut all = Vec::new();
    for (name, dir) in repos {
        let c = classify(
            &dir,
            root,
            &req,
            &name,
            all.is_empty(),
            config_dir,
            &mut input,
        )?;
        let mut scope = BTreeSet::new();
        for k in &c.changed {
            scope.extend(impacted(k, &c.matchers, &c.docs));
        }
        let docs: Vec<_> = c.docs.iter().map(|g| g.glob().glob()).collect();
        classifications.insert(name.clone(),json!({"base":c.basis,"head":c.head,"changed":c.changed,"scope":scope,"floors":c.floors,"documentation":docs,"rules":c.context.rules,"catalog":c.context.catalog,"profile":c.context.profile,"risk_class":c.context.risk_class,"triggers":c.context.triggers}));
        all.push((name, c));
    }
    if let Some(record) = &input.row_record {
        for (name, c) in &all {
            if let Some(limit) = c.basis.tailoring_limit() {
                let hint = if c.basis.target_kind == "commit" {
                    format!("pins: {}", git::PINS_FILE)
                } else {
                    format!(
                        "pin a full commit ID in {} to use tailorings",
                        git::PINS_FILE
                    )
                };
                return Err(located(
                    record,
                    "/tailorings/0",
                    format!("{limit} ({}); {hint}", git::display_path(&coord.join(name))),
                ));
            }
            if c.basis.source != "explicit" {
                continue;
            }
            let dir = coord.join(name);
            let trusted = !c.basis.outside_target
                && (c.basis.commit == c.basis.policy_commit
                    || git::git(
                        &dir,
                        &[
                            "merge-base",
                            "--is-ancestor",
                            &c.basis.policy_commit,
                            &c.basis.commit,
                        ],
                    )
                    .is_ok());
            if !trusted {
                return Err(located(
                    record,
                    "/tailorings/0",
                    format!(
                        "explicit base {} in {} is not the default merge-base or a later target commit",
                        c.basis.commit,
                        git::display_path(&dir)
                    ),
                ));
            }
        }
    }
    let minimum_risk = all
        .iter()
        .map(|(_, c)| c.minimum_risk)
        .max()
        .ok_or("no repository base")?;
    let mut iter = all.into_iter();
    let (first, leader) = iter.next().ok_or("no repository base")?;
    let rev = leader.basis.commit.clone();
    let basis = leader.basis.clone();
    let head = leader.head.clone();
    let resolved = leader.resolved;
    let docs = leader.docs;
    let mut context = leader.context;
    let mut bodies = leader.bodies;
    let mut changed = leader.changed;
    if !first.is_empty() {
        let prefix = |k: &Key| input_key(&format!("{first}/{k}"));
        let mut prefixed = Bodies::new();
        for b in context.rules.iter_mut().chain(&mut context.catalog) {
            let k = prefix(&b.key)?;
            let bytes = bodies.get(&b.key).ok_or("missing base bytes")?;
            b.key = k.clone();
            prefixed.insert(k, bytes.clone());
        }
        bodies.extend(prefixed);
        changed = changed.iter().map(prefix).collect::<Result<Vec<_>>>()?;
    }
    for (name, c) in iter {
        let key = |k: &Key| -> Result<Key> {
            if name.is_empty() {
                Ok(k.clone())
            } else {
                input_key(&format!("{name}/{k}"))
            }
        };
        changed.extend(c.changed.iter().map(key).collect::<Result<Vec<_>>>()?);
        if name.is_empty() {
            continue;
        }
        context.risk_class = context.risk_class.max(c.context.risk_class);
        context
            .triggers
            .extend(c.context.triggers.iter().map(|t| format!("{name}: {t}")));
        for (rows, target) in [
            (&c.context.rules, &mut context.rules),
            (&c.context.catalog, &mut context.catalog),
        ] {
            for b in rows {
                let k = key(&b.key)?;
                let bytes = &c.bodies[&b.key];
                target.push(Bytes::of(k.clone(), bytes));
                bodies.insert(k, bytes.clone());
            }
        }
    }
    if resolved.steps.get(&protocol::Step::Plan) == Some(&true) {
        return plan::freeze(
            root,
            req,
            input,
            context,
            minimum_risk,
            bodies,
            &basis,
            &head,
            &changed,
            &classifications,
            critic,
        );
    }
    if context.risk_class != protocol::RiskClass::Routine
        || resolved.steps.get(&protocol::Step::Critic) == Some(&true)
    {
        let note = if input
            .declarations
            .iter()
            .flat_map(|(_, rows)| rows)
            .any(|row| row.rule == protocol::Rule::RiskClass)
        {
            "; risk_class rows lower only planned work, at freezing; planless work keeps the profile's class"
        } else {
            ""
        };
        return Err(format!(
            "plan required for {:?}: {}{note}",
            context.risk_class,
            context.triggers.join(", ")
        )
        .into());
    }
    let work_id = match req.work_id {
        Some(id) => id,
        None => fresh()?,
    };
    let work = Store::open(root, &work_id, true)?;
    let entry = work.key("selection/work-r1.json")?;
    if root.resolve(Path::new(entry.as_str()))?.exists() || !work.list("plan")?.is_empty() {
        return Err("work ID already exists".into());
    }
    let inherited: Vec<_> = input
        .declarations
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .collect();
    let mut selection = Selection {
        context,
        inputs: None,
        tailoring_lines: tailoring_lines(&inherited, input.classes_checked),
        tailorings: inherited,
        changed,
        documentation_changes: BTreeSet::new(),
        activities: resolved.checks,
        observed_commit: head,
        base_commit: rev,
        base: basis,
        skipped: vec![],
        undeclared: json!({}),
        requirements: vec![],
        subjects: vec![],
    };
    for key in &selection.changed {
        let s = key.as_str();
        // A normative lock change requires a plan before this selection can be reached.
        if s == "critx-guidelines.lock" || docs.iter().any(|matcher| matcher.is_match(s)) {
            selection.activities.insert("documentation".into());
            selection.documentation_changes.insert(key.clone());
        } else {
            selection.activities.insert("native-portable".into());
        }
    }
    if resolved.steps.get(&protocol::Step::Requirements) == Some(&true) {
        let source = req.source.as_deref().ok_or("supply a requirement source")?;
        let body = store::regular(root, &input_key(source)?)?;
        let read =
            |k: &String| -> Result<_> { Ok((k.clone(), store::regular(root, &input_key(k)?)?)) };
        let mapping = req.mapping.as_ref().map(read).transpose()?;
        let config = req.needs_config.as_ref().map(read).transpose()?;
        let properties = req
            .properties
            .iter()
            .map(read)
            .collect::<Result<Vec<_>>>()?;
        fn borrow((s, b): &(String, Vec<u8>)) -> (&str, &[u8]) {
            (s.as_str(), b.as_slice())
        }
        let imported = critx_regen::requirements::import(
            (source, &body),
            &critx_regen::requirements::Resources {
                mapping: mapping.as_ref().map(borrow),
                needs_configuration: config.as_ref().map(borrow),
                properties: &properties.iter().map(borrow).collect::<Vec<_>>(),
            },
            &regen_core::contracts::Limits::bounded(),
            &regen_core::NeverCancel,
        )?;
        let bytes = imported.set.canonical_bytes()?;
        let key = work.stage("requirements", "requirements", 1)?;
        work.write(&key, &bytes, false)?;
        selection
            .requirements
            .push(bind(key, &bytes, critx_regen::requirements::FORMAT));
        selection.undeclared = serde_json::to_value(imported.undeclared)?;
        selection.skipped = imported.skipped;
        selection.activities.insert("trace".into());
        bodies.insert(input_key(source)?, body);
        for (k, v) in mapping.into_iter().chain(config).chain(properties) {
            bodies.insert(input_key(&k)?, v);
        }
        for key in &selection.changed {
            if root.resolve(Path::new(key.as_str()))?.exists() {
                let b = store::regular(root, key)?;
                selection.subjects.push(Bytes::of(key.clone(), &b));
                bodies.insert(key.clone(), b);
            }
        }
    } else if req.source.is_some() {
        return Err("selected profile does not take a source".into());
    } else if selection.activities.remove("trace") {
        selection
            .skipped
            .push("trace: not applicable (no requirement set selected)".into());
    }
    for r in &selection.requirements {
        bodies.insert(r.key.clone(), work.read(&r.key)?);
    }
    let inventory = work.view(&bodies)?;
    selection.inputs = Some(inventory.clone());
    let examination = if selection.requirements.is_empty() {
        None
    } else {
        bodies.insert(inventory.key.clone(), work.read(&inventory.key)?);
        let mut views = protocol::BindingViews::default();
        views
            .sets
            .insert(protocol::ViewId::Delivery, store::artifacts(&bodies)?);
        let result = critx_cert::examine(
            critx_cert::Purpose::Audit,
            &critx_cert::Selection {
                inventory: Some(inventory),
                ..Default::default()
            },
            views,
            &Limits::default(),
        )?;
        let data = result.canonical_bytes()?;
        let key = work.stage("examination", "import-audit", 1)?;
        work.write(&key, &data, false)?;
        Some(bind(key, &data, critx_cert::FORMAT))
    };
    work.write(&entry, &canonical_json_bytes(&selection)?, false)?;
    Ok(show_tailorings(
        json!({"work_id":work_id,"selection":selection,"undeclared":selection.undeclared,"skipped":selection.skipped,"examination":examination,"execution":"selected"}),
        &selection.tailorings,
        &selection.tailoring_lines,
    ))
}
#[derive(Debug)]
pub enum Operation {
    Capabilities,
    PacketAdapt(String),
    PacketDisclose {
        input: String,
        output: std::path::PathBuf,
    },
    NativeValidate {
        input: String,
        kind: String,
    },
    NativeBytes {
        content: String,
        kind: String,
    },
    Work(Work),
    Run(String),
    #[cfg(feature = "cli")]
    Handoff(handoff::Handoff),
    InspectReview {
        work: String,
    },
    Review {
        work: String,
        draft: Option<String>,
    },
    McpReview {
        work: String,
        draft: Option<String>,
    },
    Decide {
        work: String,
        owner: Option<String>,
    },
    /// Show a release round's sheet or record the person's answer to it.
    Authorize(Box<owner::AnswerRequest>),
    Guidelines {
        source: std::path::PathBuf,
        check: bool,
        working_tree: bool,
    },
    OperatorGuidelines {
        source: std::path::PathBuf,
        check: bool,
        working_tree: bool,
    },
}
impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Self::NativeValidate { .. } | Self::NativeBytes { .. } => "native-validate",
            Self::PacketAdapt(_) => "packet-adapt",
            Self::PacketDisclose { .. } => "packet-disclose",
            Self::Capabilities => "capabilities",
            Self::Work(_) => "work",
            Self::Run(_) => "run",
            #[cfg(feature = "cli")]
            Self::Handoff(_) => "handoff",
            Self::InspectReview { .. } | Self::Review { .. } | Self::McpReview { .. } => "review",
            Self::Decide { .. } => "decide",
            Self::Authorize(_) => "authorize",
            Self::Guidelines { .. } | Self::OperatorGuidelines { .. } => "guidelines",
        }
    }
}
pub(crate) fn refused(cmd: &str, code: Value, message: String, at: Value, next: Value) -> Value {
    let mut message = message;
    if message.len() > 4096 {
        message.truncate(message.floor_char_boundary(4096));
        message.push_str("… [truncated]");
    }
    json!({"ok":false,"command":cmd,"error":{"code":code,"message":message,"where":at,"next":next}})
}
pub(crate) fn refusal_location(r: &protocol::Refusal) -> Value {
    let mut at = json!({"pointer":r.pointer});
    if let Some(key) = &r.key {
        at["key"] = json!(key);
    }
    if let Some(site) = &r.node_pointer {
        at["node_pointer"] = json!(site);
    }
    if let Some(inventory) = &r.inventory_key {
        at["inventory_key"] = json!(inventory);
    }
    if let Some(position) = &r.position {
        at["position"] = json!(position);
    }
    at
}
fn operator_source(source: &Path, working_tree: bool) -> Result<std::path::PathBuf> {
    let unavailable = |e: std::io::Error| -> Box<dyn std::error::Error + Send + Sync> {
        if e.kind() == std::io::ErrorKind::NotFound {
            crate::guidelines::source_unavailable(source).into()
        } else {
            e.into()
        }
    };
    if working_tree {
        // Resolve the host's temporary-directory alias before walking the selected
        // checkout. The checkout itself and each user-selected component must be real.
        let mut path = if source.is_absolute() {
            std::path::PathBuf::new()
        } else {
            std::env::current_dir()?
        };
        for part in source.components() {
            path.push(part);
            if matches!(part, std::path::Component::Prefix(_)) {
                continue;
            }
            if path.symlink_metadata().map_err(unavailable)?.is_symlink() {
                #[cfg(target_os = "macos")]
                if path != source && matches!(path.to_str(), Some("/tmp" | "/var")) {
                    path = path.canonicalize().map_err(unavailable)?;
                    continue;
                }
                return Err(crate::ToolingError::SymlinkRejected { path }.into());
            }
        }
    }
    source.canonicalize().map_err(unavailable)
}

/// Both transports return this record, including a corrective action on refusal.
pub fn execute(root: &RepositoryRoot, op: Operation) -> Value {
    execute_in_session(root, op, None, None, None)
}
/// The application reads only this workspace's local publications, not an embedding host's journal.
pub fn decide_local(root: &RepositoryRoot, id: &str) -> Value {
    let op = Operation::Decide {
        work: id.into(),
        owner: None,
    };
    let store = Store::open(root, id, false).and_then(|w| journal::local(&w));
    match store {
        Ok(journal) => execute_in_session(
            root,
            op,
            None,
            None,
            Some(&ReviewSession { journal: &journal }),
        ),
        Err(_) => execute(root, op),
    }
}
/// A native host may attach an authenticated, current instruction capability. CLI/MCP bytes never create it.
pub fn execute_in_session(
    root: &RepositoryRoot,
    op: Operation,
    native: Option<&owner::NativeOwner<'_>>,
    critic: Option<&NativeCritic<'_>>,
    review_session: Option<&ReviewSession<'_>>,
) -> Value {
    let cmd = op.name();
    let mcp_review = matches!(op, Operation::McpReview { .. });
    let result: Result<Value> = (|| match op {
        Operation::Capabilities => {
            let mut commands = vec![
                "capabilities",
                "work",
                "run",
                "review",
                "decide",
                "guidelines update",
                "native-validate",
                "assurance-case-inspect",
                "assurance-case-plan",
                "assurance-case-fold",
                "assurance-set-check",
                "assurance-set-plan",
                "assurance-set-refresh",
                "gsn",
            ];
            commands.extend(crate::assurance_case::gsn::COMMANDS);
            if cfg!(any(feature = "cli", feature = "mcp")) {
                commands.extend([
                    "repo-graph",
                    "repo-graph brief",
                    "repo-graph diff",
                    "repo-graph partition",
                    "repo-graph merge-plan",
                    "repo-graph build",
                    "repo-graph sbom",
                    "repo-graph overview",
                    "repo-graph query",
                    "repo-graph impact",
                    "repo-graph path",
                    "repo-graph overlay",
                    "repo-graph overlay add-subsystem",
                    "repo-graph overlay annotate",
                    "repo-graph overlay link",
                    "repo-graph overlay input",
                    "repo-graph overlay verify-note",
                    "repo-graph check",
                    "verify",
                    "verify status",
                    "add",
                    "add check",
                    "add bundle",
                    "add status",
                    "add policy",
                    "infra",
                    "infra init",
                    "infra setup",
                    "infra verify",
                    "infra status",
                    "infra teardown",
                    "project",
                    "project init",
                    "project migrate",
                    "project attach",
                    "project recipe",
                    "project measurement",
                    "project equivalence",
                ]);
            }
            if cfg!(feature = "cli") {
                commands.extend([
                    "packet-project",
                    "packet-disclose",
                    "packet-adapt",
                    "privacy",
                    "evaluate",
                    "dossier-review",
                    "assurance-check",
                    "serve",
                    "assurance-case-project",
                    "dash",
                    "handoff",
                    "delegate",
                    "delegate roles",
                    "delegate models",
                    "delegate run",
                    "delegate list",
                    "delegate status",
                ]);
            }
            if cfg!(all(unix, feature = "durable-release")) {
                commands.push("mission");
            }
            if cfg!(all(feature = "cli", feature = "host")) {
                commands.extend([
                    "host",
                    "host plan",
                    "host install",
                    "host uninstall",
                    "host check",
                    "host enable",
                    "host disable",
                    "host status",
                    "host hook",
                    "host run",
                    "host herdr-event",
                ]);
                if cfg!(unix) {
                    commands.extend(["host service", "host processes"]);
                }
            }
            if cfg!(feature = "mcp") {
                commands.push("mcp");
            }
            if cfg!(all(feature = "cli", feature = "artifact-signing")) {
                commands.extend(["artifact-sign", "artifact-verify"]);
            }
            if cfg!(all(feature = "cli", feature = "archive")) {
                commands.extend(["archive", "archive-verify", "archive-restore"]);
            }
            let unix_memory = cfg!(any(target_os = "linux", target_os = "macos"));
            let frontend = cfg!(any(feature = "cli", feature = "mcp"));
            if unix_memory && frontend && cfg!(feature = "memory") {
                commands.push("memory");
                if cfg!(feature = "cli") {
                    commands.extend([
                        "memory init",
                        "memory open",
                        "memory request",
                        "memory resident",
                    ]);
                }
            }
            if frontend && cfg!(feature = "lcm") {
                commands.extend(["context", "context portable"]);
                if unix_memory {
                    commands.extend([
                        "context status",
                        "context checkpoint",
                        "context capture",
                        "context capture-pi",
                        "context search",
                        "context expand",
                        "context peek-text",
                        "context summary-dag",
                        "context summary-dag record",
                        "context summary-dag verify",
                        "context summary-dag expand",
                        "context fold",
                        "context peek",
                        "context verify",
                    ]);
                    if cfg!(feature = "cli") {
                        commands.extend(["context summary-dag export", "context resident"]);
                    }
                }
            }
            // Every build answers `authorize`: with the durable release round it shows and
            // records an answer; without it, it refuses and says which build does.
            commands.push("authorize");
            let linux = cfg!(all(target_os = "linux", target_arch = "x86_64"));
            if linux && cfg!(all(feature = "native", feature = "cli")) {
                commands.push("native");
            }
            if linux && cfg!(all(feature = "native-database", feature = "cli")) {
                commands.push("database");
            }
            let mut unavailable = json!({"release_lifecycle_authorization":"Local release promotion uses operator approval, not a lifecycle authorization"});
            let features = json!({"studio":cfg!(all(feature="cli",feature="review")),"runner":true,
                "verification_engine":cfg!(feature="verify-engine"),
                "verification_mission_compiler":cfg!(all(unix,feature="durable-release")),
                "verification_remote_transport":false,
                "verification_gate_dispatch":false,
                "cli":cfg!(feature="cli"),"mcp":cfg!(feature="mcp"),"host":cfg!(all(feature="cli",feature="host")),"archive":cfg!(all(feature="cli",feature="archive")),"artifact_signing":cfg!(all(feature="cli",feature="artifact-signing")),"native":linux&&cfg!(all(feature="cli",feature="native")),"release_train":cfg!(feature="cli"),"release_tool":cfg!(all(unix,feature="durable-release")),"engine_bridge":linux&&cfg!(all(feature="cli",feature="engine-bridge")),"native_database":linux&&cfg!(all(feature="cli",feature="native-database")),"memory":unix_memory&&cfg!(all(any(feature="cli",feature="mcp"),feature="memory")),"mcp_memory":unix_memory&&cfg!(all(feature="memory",feature="mcp")),
                "gsn":true, "gsn_cli_output":cfg!(feature="cli"), "studio_mutation":cfg!(feature="mutate"),
                "lcm":cfg!(all(any(feature="cli",feature="mcp"),feature="lcm")),
                "native_context":unix_memory&&cfg!(all(any(feature="cli",feature="mcp"),feature="lcm")),
                "mcp_context":cfg!(all(feature="lcm",feature="mcp")),
                "host_service":cfg!(all(feature="cli",feature="host",unix)),"host_processes":cfg!(all(feature="cli",feature="host",unix)),"critic_configured":critic.is_some(),"owner_attached":native.is_some()});
            for (name, present) in features.as_object().into_iter().flatten() {
                if present == false {
                    unavailable[name] = "unavailable in this build or session".into();
                }
            }
            let release_formats: Vec<_> = crate::release_description::RELEASE_FORMATS
                .iter()
                .map(|&(format, owner, status)| {
                    let status = match (format, status) {
                        ("critx.release-train/2", _) if cfg!(feature = "cli") => "prepare",
                        (_, "prepare") if !cfg!(feature = "cli") => "known_only",
                        _ => status,
                    };
                    json!({"format":format,"owner":owner,"status":status})
                })
                .collect();
            let project_formats = if cfg!(any(feature = "cli", feature = "mcp")) {
                json!({
                    "recipe":critx_protocol::verification::VerificationRecipe::FORMAT,
                    "measurement":critx_protocol::measurement::TARGET_MEASUREMENT_FORMAT,
                    "equivalence":critx_protocol::equivalence::INSTRUMENTATION_EQUIVALENCE_FORMAT,
                })
            } else {
                json!({})
            };
            Ok(
                json!({"operations":commands,"project_formats":project_formats,"profiles":["quick","change","mission","release"],"native_kinds":crate::native_records::NativeKind::ALL,"release_formats":release_formats,"features":features,"unavailable":unavailable}),
            )
        }
        Operation::NativeBytes { content, kind } => {
            let kind = crate::native_records::NativeKind::parse(&kind)
                .ok_or("unknown native record kind")?;
            Ok(crate::native_records::validate(kind, content.as_bytes())?)
        }
        Operation::NativeValidate { input, kind } => {
            let kind = crate::native_records::NativeKind::parse(&kind)
                .ok_or("unknown native record kind")?;
            Ok(crate::native_records::validate(
                kind,
                &store::regular(root, &input_key(&input)?)?,
            )?)
        }
        Operation::PacketAdapt(input) => crate::packet::adapt_file(root, &input),
        Operation::PacketDisclose { input, output } => {
            crate::packet::disclose_to(root, &input, &output)
        }
        Operation::Work(req) => prepare(root, req, critic),
        #[cfg(feature = "cli")]
        Operation::Handoff(request) => request.stage(root),
        Operation::Run(id) => runner::run(
            root,
            (!id.is_empty()).then_some(id.as_str()),
            critic.map(|c| c.journal),
        ),
        Operation::InspectReview { work } => review::inspect(root, &work),
        Operation::Review { work, draft } | Operation::McpReview { work, draft } => {
            if draft.is_none()
                && work.ends_with(".json")
                && let Some(kind) = crate::operations::classify(root, Path::new(&work))?
                && kind.kind == "assurance_dossier"
            {
                Ok(json!({"review":crate::assurance::review(root,Path::new(&work))?}))
            } else {
                review::save(root, &work, draft.as_deref(), mcp_review)
            }
        }
        Operation::Decide { work, owner: None } => {
            let journal = review_session
                .map(|s| s.journal)
                .or_else(|| native.map(|o| o.mission))
                .or_else(|| critic.map(|c| c.journal));
            plan::decide(root, &work, review_session, journal)
        }
        Operation::Decide {
            work,
            owner: Some(source),
        } => {
            if native.is_none() {
                return Err("authenticated owner input unavailable in this build".into());
            }
            owner::accept(
                root,
                &work,
                &store::regular(root, &input_key(&source)?)?,
                native,
            )
        }
        Operation::Authorize(request) => plan::authorize(root, &request),
        Operation::Guidelines {
            source,
            check,
            working_tree,
        } => {
            let path = match root.resolve(&source) {
                Err(
                    crate::ToolingError::PathEscapesRepository { .. }
                    | crate::ToolingError::InvalidRelativePath { .. },
                ) => return Err(crate::guidelines::source_unavailable(&source).into()),
                result => result?,
            };
            if !path.try_exists()? {
                return Err(crate::guidelines::source_unavailable(&source).into());
            }
            crate::guidelines::update_from(root, &path, check, working_tree)
        }
        Operation::OperatorGuidelines {
            source,
            check,
            working_tree,
        } => {
            let path = operator_source(&source, working_tree)?;
            crate::guidelines::update_from(root, &path, check, working_tree)
        }
    })();
    match result {
        Ok(value) => json!({"ok":true,"command":cmd,"result":value}),
        Err(e) => {
            let message = e.to_string();
            let mut next = json!("fix_input");
            let mut code = json!("invalid_input");
            let mut at = json!({"pointer":""});
            if let Some(r) = e.downcast_ref::<protocol::Refusal>() {
                next = json!(r.next);
                code = json!(r.code);
                at = refusal_location(r);
            } else if let Some(r) = e.downcast_ref::<critx_runners::Error>() {
                let detail = r.diagnostic();
                code = detail["code"].clone();
                if let Some(action) = detail.get("next") {
                    next = action.clone();
                }
                at = json!({"key":detail["key"],"pointer":detail["pointer"]});
                for field in ["node_pointer", "inventory_key", "position"] {
                    if let Some(value) = detail.get(field) {
                        at[field] = value.clone();
                    }
                }
            } else if e.downcast_ref::<owner::AnswerNotAdmitted>().is_some() {
                code = json!("answer_not_admitted");
                next = json!("show_sheet");
            } else if let Some(plan) = e.downcast_ref::<plan::UnconfirmedPlan>() {
                code = json!("checkout_plan_unconfirmed");
                at = json!({"key":plan.0,"pointer":""});
            } else if let Some(r) = e.downcast_ref::<Located>() {
                at = json!({"key":r.key,"pointer":r.pointer});
            } else if message.contains("unavailable in this build") {
                next = json!("needs_feature");
                if cmd == "authorize" {
                    next = json!(
                        "cargo build --release -p critx-workflow --features durable-release --bins"
                    );
                }
                code = json!("unavailable");
            } else if let Ok(wire) = e.downcast::<critx_wire::WireError>() {
                let r = protocol::Refusal::from(*wire);
                if r.code == critx_wire::Code::Limit
                    || r.position.is_some()
                    || r.inventory_key.is_some()
                {
                    at = refusal_location(&r);
                }
            }
            refused(cmd, code, message, at, next)
        }
    }
}
