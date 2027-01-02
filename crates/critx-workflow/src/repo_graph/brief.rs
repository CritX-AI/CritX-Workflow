//! Clock-free, compact orientation. The full graph remains the query authority.
mod sources;
use super::{
    AUTHORITY, EdgeKind, GraphError, GraphView, NodeKind, RepositoryRoot, commit_json, digest,
    invalid, overlay::resolve_target_node_id, protocol::TargetScope, snapshot,
};
use critx_protocol::repo_brief::{MAX_REPO_BRIEF_BYTES, RepoBrief, Section};
use critx_wire::{Limits, canonical_json_bytes, sha256_hex};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const CACHE: &str = ".critx/cache/repo-brief.json";
const STAMP: &str = ".critx/cache/repo-brief.sha256";
const GAPS: &str = "evidence/gaps.md";
const LEGACY_GAPS: &str = "GAPS.md";

fn gap_file(root: &RepositoryRoot) -> Result<Option<(&'static str, PathBuf)>, GraphError> {
    for key in [GAPS, LEGACY_GAPS] {
        let path = super::resolve_workspace_read_path(root, key)?;
        if path.is_file() {
            return Ok(Some((key, path)));
        }
    }
    Ok(None)
}

fn generator() -> (String, critx_wire::Sha256Hex, critx_wire::Sha256Hex, Value) {
    (
        env!("CARGO_PKG_VERSION").into(),
        sha256_hex(include_bytes!("brief.rs")),
        sha256_hex(include_bytes!("brief/sources.rs")),
        critx_runners::capabilities()
            .get("catalog_sha256")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

// The stamp also covers presence and bytes of the on-disk graph. An
// absent graph can be synthesized from the same manifest. A replacement,
// including a differently scoped one, must pass the shared reader again.
fn stamp(root: &RepositoryRoot, bytes: &[u8]) -> Result<Vec<u8>, GraphError> {
    let mut pins = Vec::new();
    for (name, limit) in [
        (super::DEFAULT_GRAPH_REL, super::MAX_GRAPH_BYTES),
        (super::DEFAULT_OVERLAY_REL, super::MAX_OVERLAY_BYTES),
        (super::overlay::LEGACY, super::MAX_OVERLAY_BYTES),
        (".critx/cache/overlay-upgrade.sha256", 256),
    ] {
        let path = super::resolve_workspace_read_path(root.state(), name)?;
        let pin = if path.try_exists().map_err(invalid)? {
            Some(sha256_hex(&super::scan::read_bounded_regular(
                &path, limit, name,
            )?))
        } else {
            None
        };
        pins.push((name, pin));
    }
    let env = sources::environment(root)?;
    canonical_json_bytes(&(
        sha256_hex(bytes),
        digest(&(
            generator(),
            pins,
            env,
            // Removing an ignored gap file leaves the manifest unchanged.
            gap_file(root)?.map(|(key, _)| key),
            sha256_hex(include_bytes!("../../assets/brief-invariants.json")),
        ))?,
    ))
    .map_err(invalid)
}

fn cached(root: &RepositoryRoot, current: bool) -> Option<RepoBrief> {
    let read = |key, limit| {
        super::scan::read_bounded_regular(
            &super::resolve_workspace_read_path(root.state(), key).ok()?,
            limit,
            key,
        )
        .ok()
    };
    let bytes = read(CACHE, MAX_REPO_BRIEF_BYTES as u64)?;
    let seal = read(STAMP, 256)?;
    let (content, _): (critx_wire::Sha256Hex, critx_wire::Sha256Hex) =
        serde_json::from_slice(&seal).ok()?;
    if content != sha256_hex(&bytes) {
        return None;
    }
    let b = RepoBrief::decode(&bytes, &Limits::default()).ok()?;
    if b.focus.is_some() {
        return None;
    }
    if !current {
        return Some(b);
    }
    // Overlays and configured policies can cite sources outside the manifest.
    if root.is_overlay()
        || root.canonical_path().join(".critx/workflow.json").exists()
        || seal != stamp(root, &bytes).ok()?
    {
        return None;
    }
    let snap = snapshot::working(root, &[]).ok()?;
    if b.manifest_sha256 != snap.digest().ok()?
        || b.git_tree != snap.tree
        || [
            "assurance-case.json",
            GAPS,
            LEGACY_GAPS,
            "critx-guidelines.lock",
        ]
        .iter()
        .any(|key| root.canonical_path().join(key).exists() && !snap.files.contains_key(*key))
    {
        return None;
    }
    Some(b)
}

pub(super) fn publish(root: &RepositoryRoot, b: &RepoBrief) -> Result<(), GraphError> {
    let bytes = b.encode().map_err(invalid)?;
    let seal = stamp(root, &bytes)?;
    commit_json(&super::resolve_workspace_write_path(root, CACHE)?, &bytes)?;
    commit_json(&super::resolve_workspace_write_path(root, STAMP)?, &seal)
}

fn short(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.get(..s.floor_char_boundary(160))
        .unwrap_or_default()
        .trim()
        .into()
}
fn sort_rows(v: &mut [Value]) {
    v.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
}

fn assurance(
    root: &RepositoryRoot,
    g: &GraphView,
    missing: &mut BTreeSet<&str>,
) -> Result<Value, GraphError> {
    let mut gaps = Vec::new();
    let mut notes = Vec::new();
    let case = Path::new("assurance-case.json");
    let (mut roots, open) = if root.canonical_path().join(case).is_file() {
        crate::assurance_case::brief_claims(root, case).map_err(invalid)?
    } else {
        missing.insert("case");
        (vec![], BTreeSet::new())
    };
    for row in &mut roots {
        row["statement"] = json!(short(
            row["statement"]
                .as_str()
                .ok_or_else(|| invalid("missing statement"))?
        ));
    }
    if let Some((key, path)) = gap_file(root)? {
        let bytes = super::scan::read_bounded_regular(&path, super::scan::MAX_SOURCE_BYTES, key)?;
        for (i, line) in std::str::from_utf8(&bytes)
            .map_err(invalid)?
            .lines()
            .enumerate()
        {
            let text = short(line);
            if !text.is_empty() && !text.starts_with('#') {
                gaps.push(json!({
                    "id": format!("gap:{}", sha256_hex(line.as_bytes())),
                    "key": key, "line": i + 1, "summary": text
                }));
            }
        }
        sort_rows(&mut gaps);
        gaps.dedup_by(|a, b| a["id"] == b["id"]);
    } else {
        missing.insert("gaps");
    }
    for a in &g.annotations {
        let mut row =
            json!({"id":a.id,"target_id":a.target_id,"author":a.author,"status":a.status});
        if let Some(hash) = &a.bound_sha256 {
            crate::repo_graph::put(&mut row, "bound_sha256", json!(hash))?;
        }
        if let Some(hash) = &a.current_sha256 {
            crate::repo_graph::put(&mut row, "current_sha256", json!(hash))?;
        }
        notes.push(row);
    }
    notes.sort_by_key(|r| !matches!(r["status"].as_str(), Some("stale" | "target_missing")));
    Ok(
        json!({"roots":roots,"notes":notes,"open":open,"gaps":gaps,"opened":[],"resolved":[],"newly_stale":[]}),
    )
}

fn change_sets(now: &mut Value, prior: &RepoBrief) -> Result<(), GraphError> {
    use critx_protocol::repo_graph::AnnotationStatus::{Stale, TargetMissing};
    let previous: BTreeSet<_> = prior.assurance.open.iter().cloned().collect();
    let current: BTreeSet<String> = serde_json::from_value(now["open"].clone()).map_err(invalid)?;
    let stale: BTreeSet<_> = prior
        .assurance
        .notes
        .iter()
        .filter(|n| matches!(n.status, Stale | TargetMissing))
        .map(|n| n.id.as_str())
        .collect();
    let newly_stale: BTreeSet<_> = now["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| matches!(r["status"].as_str(), Some("stale" | "target_missing")))
        .filter_map(|r| r["id"].as_str())
        .filter(|id| !stale.contains(id))
        .map(str::to_owned)
        .collect();
    now["opened"] = json!(current.difference(&previous).collect::<Vec<_>>());
    now["resolved"] = json!(previous.difference(&current).collect::<Vec<_>>());
    now["newly_stale"] = json!(newly_stale);
    Ok(())
}

fn fit(mut v: Value) -> Result<RepoBrief, GraphError> {
    // Keep complete rows. Priorities are independent of protocol ordering.
    let sections = [
        ("/modules", "modules", 26, 2),
        ("/protected_paths", "paths", 32, 2),
        ("/invariants", "invariants", 64, 17),
        ("/subsystems", "subsystems", 16, 1),
        ("/assurance/gaps", "gaps", 32, 1),
        ("/packages", "packages", 32, 1),
        ("/checks", "checks", 32, 4),
        ("/build/feature_sets", "features", 32, 4),
        ("/assurance/notes", "notes", 32, 1),
        ("/assurance/open", "open", 32, 1),
        ("/assurance/roots", "roots", 16, 6),
        ("/assurance/opened", "opened", 32, 1),
        ("/assurance/resolved", "resolved", 32, 1),
        ("/assurance/newly_stale", "newly_stale", 32, 1),
    ];
    let mut omitted = BTreeMap::new();
    for (path, name, max, _) in sections {
        let list = v
            .pointer_mut(path)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid(path))?;
        if list.len() > max {
            omitted.insert(name, list.len() - max);
            list.truncate(max);
        }
    }
    loop {
        crate::repo_graph::put(
            &mut v,
            "omitted",
            Value::Array(
                omitted
                    .iter()
                    .map(|(section, count)| json!({"section":section,"count":count}))
                    .collect(),
            ),
        )?;
        if canonical_json_bytes(&v).map_err(invalid)?.len() <= MAX_REPO_BRIEF_BYTES {
            break;
        }
        let (path, name, _, _) = sections
            .iter()
            .filter(|(p, _, _, _)| {
                v.pointer(p)
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            })
            .max_by_key(|(p, _, _, min)| {
                v.pointer(p)
                    .and_then(Value::as_array)
                    .map_or(0, |a| a.len().saturating_sub(*min))
            })
            .ok_or_else(|| invalid("brief identity exceeds 8192 bytes"))?;
        v.pointer_mut(path)
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop)
            .ok_or_else(|| invalid(path))?;
        *omitted.entry(*name).or_insert(0) += 1;
    }
    for (path, _, _, _) in sections {
        if let Some(rows) = v.pointer_mut(path).and_then(Value::as_array_mut) {
            if path == "/protected_paths" {
                rows.sort_by(|a, b| a["pattern"].as_str().cmp(&b["pattern"].as_str()));
            } else {
                sort_rows(rows);
            }
        }
    }
    RepoBrief::decode(
        &canonical_json_bytes(&v).map_err(invalid)?,
        &Limits::default(),
    )
    .map_err(invalid)
}

pub(crate) fn build(
    root: &RepositoryRoot,
    g: &GraphView,
    focus: Option<&str>,
) -> Result<RepoBrief, GraphError> {
    let snap = snapshot::working(root, &g.include_roots)?;
    if snap.digest()? != g.observed.manifest_sha256 {
        return Err(invalid("stale graph, rebuild before orientation"));
    }
    let focus = focus
        .map(|s| resolve_target_node_id(s, &g.nodes).ok_or_else(|| invalid(s)))
        .transpose()?;
    let graph_sha256 = digest(&g.observed)?;
    let overlay_sha256 = g.overlay.as_ref().map(digest).transpose()?;
    let mut missing = BTreeSet::new();
    let (protected, invariants) = sources::policy(root, &snap, &mut missing)?;
    let Orientation {
        modules,
        packages,
        names,
    } = orientation(g, focus.as_deref());
    let groups:Vec<_>=g.subsystems.iter().map(|s|json!({"id":s.id,"title":short(&s.title),"members":s.members.iter().take(32).collect::<Vec<_>>()})).collect();
    let CatalogView {
        features,
        checks,
        triples,
    } = catalog(g, &names)?;
    if checks.is_empty() {
        missing.insert("catalog");
    }
    let mut build = json!({"locked":true,"offline":true,"triples":triples,"feature_sets":features});
    sources::environment(root)?.project(&mut build, &names, &mut missing)?;
    let mut assurance = assurance(root, g, &mut missing)?;
    let inputs = digest(&(
        generator(),
        &graph_sha256,
        &overlay_sha256,
        &snap.tree,
        &focus,
        &missing,
        &assurance,
        &protected,
        &invariants,
        &build,
    ))?;
    let prior = if g.include_roots.is_empty() && focus.is_none() {
        cached(root, false).filter(|b| b.workspace_id == g.workspace_name)
    } else {
        None
    };
    if let Some(b) = prior.as_ref()
        && b.inputs_sha256 == inputs
    {
        return Ok(b.clone());
    }
    // A truncated open set or note list cannot establish absence.
    let baseline = if let Some(b) = prior.filter(|b| {
        !b.omitted
            .iter()
            .any(|o| matches!(o.section, Section::Open | Section::Notes))
    }) {
        change_sets(&mut assurance, &b)?;
        Some(sha256_hex(&b.encode().map_err(invalid)?))
    } else {
        missing.insert("baseline");
        None
    };
    let mut v = json!({"format":RepoBrief::FORMAT,"workspace_id":g.workspace_name,"graph_sha256":graph_sha256,
        "manifest_sha256":g.observed.manifest_sha256,"inputs_sha256":inputs,"packages":packages,"subsystems":groups,
        "modules":modules,
        "build":build,
        "protected_paths":protected,"invariants":invariants,"checks":checks,"assurance":assurance,"missing":missing,"omitted":[],"authority_boundary":AUTHORITY});
    if let Some(hash) = baseline {
        crate::repo_graph::put(&mut v, "baseline_sha256", json!(hash))?;
    }
    if let Some(pin) = overlay_sha256 {
        crate::repo_graph::put(&mut v, "overlay_sha256", json!(pin))?;
    }
    if let Some(tree) = snap.tree {
        crate::repo_graph::put(&mut v, "git_tree", json!(tree))?;
    }
    if let Some(id) = focus {
        crate::repo_graph::put(&mut v, "focus", json!(id))?;
    }
    fit(v)
}

/// Read current inputs and cache an unfocused record only in writable sessions.
///
/// # Errors
/// Returns the reader refusal for a stale source, invalid case or oversized projection.
pub fn current(root: &RepositoryRoot, focus: Option<&str>) -> Result<RepoBrief, GraphError> {
    if !root.read_only
        && focus.is_none()
        && let Some(b) = cached(root, true)
    {
        return Ok(b);
    }
    let view = super::load_or_build_graph(root, None)?;
    let brief = build(root, &view, focus)?;
    if !root.read_only && focus.is_none() && view.include_roots.is_empty() {
        publish(root, &brief)?;
    }
    Ok(brief)
}

pub(super) fn project(b: &RepoBrief, format: &str) -> Result<Value, GraphError> {
    if format == "json" {
        return serde_json::to_value(b).map_err(invalid);
    }
    if !matches!(format, "markdown" | "terminal") {
        return Err(invalid("select json, markdown or terminal"));
    }
    let heading = if format == "markdown" { "# " } else { "" };
    let mut text = format!(
        "{heading}{}\nGraph {}\nCargo --locked --offline\n",
        b.workspace_id, b.graph_sha256
    );
    if let (Some(guard), Some(memory), Some(seconds)) =
        (&b.build.guard, b.build.memory_mib, b.build.seconds)
    {
        let _ = writeln!(
            text,
            "{guard} --memory-mib {memory} --seconds {seconds} -- cargo …"
        );
    }
    for c in &b.checks {
        let _ = writeln!(text, "{}", c.command);
        if let Some(f) = b.build.feature_sets.iter().find(|f| f.id == c.id) {
            let _ = writeln!(
                text,
                "  {} {}",
                if f.defaults {
                    "default features"
                } else {
                    "--no-default-features"
                },
                if f.features.is_empty() {
                    String::new()
                } else {
                    format!("--features {}", f.features.join(","))
                }
            );
        }
    }
    for m in &b.modules {
        let _ = writeln!(text, "{}  {}", m.id, m.key);
    }
    for c in &b.assurance.roots {
        let _ = writeln!(text, "{} ({})  {}", c.id, c.status, c.statement);
    }
    let _ = writeln!(text, "Missing inputs {:?}", b.missing);
    Ok(Value::String(text))
}

struct Orientation {
    modules: Vec<Value>,
    packages: Vec<Value>,
    names: BTreeMap<String, String>,
}
fn orientation(g: &GraphView, focus: Option<&str>) -> Orientation {
    let mut modules = vec![];
    let mut packages = vec![];
    let mut incoming = BTreeMap::<_, BTreeSet<_>>::new();
    let mut outgoing = BTreeMap::<_, BTreeSet<_>>::new();
    for e in &g.observed.edges {
        if matches!(e.kind, EdgeKind::Imports | EdgeKind::DependsOn) {
            incoming.entry(&e.to).or_default().insert(&e.from);
            outgoing.entry(&e.from).or_default().insert(&e.to);
        }
    }
    let entries: BTreeSet<_> = g
        .observed
        .targets
        .iter()
        .filter_map(|t| t.entry.as_ref())
        .collect();
    let mut names = BTreeMap::new();
    for n in &g.observed.nodes {
        let Some(pin) = &n.source else {
            continue;
        };
        let deps = outgoing.get(&n.id);
        match n.kind {
            NodeKind::Package => {
                let mut roles = BTreeSet::new();
                for t in g
                    .observed
                    .targets
                    .iter()
                    .filter(|t| t.package.as_ref() == Some(&n.id))
                {
                    match t.scope {
                        TargetScope::Lib => {
                            roles.insert("lib");
                        }
                        TargetScope::Bin => {
                            roles.insert(if t.name.contains("mcp") { "mcp" } else { "cli" });
                        }
                        _ => {}
                    }
                }
                if pin.key.as_str().contains("/proofs/") {
                    roles.insert("proof");
                }
                if roles.is_empty() {
                    roles.insert("other");
                }
                names.insert(n.label.clone(), n.id.clone());
                packages.push(json!({"id":n.id,"name":n.label,"manifest":pin.key,"roles":roles,"depends_on":deps.into_iter().flatten().take(32).collect::<Vec<_>>()}));
            }
            NodeKind::Module => {
                let key = pin.key.as_str();
                let rank = if matches!(
                    key,
                    "src/add_bundle.rs"
                        | "src/main.rs"
                        | "src/bin/critx-cert-mcp.rs"
                        | "crates/critx-workflow/src/main.rs"
                        | "crates/critx-workflow/src/bin/critx-workflow-mcp.rs"
                ) {
                    0
                } else if entries.contains(&n.id) {
                    1
                } else {
                    2
                };
                let ins = incoming.get(&n.id).map_or(0, BTreeSet::len);
                let outs = deps.map_or(0, BTreeSet::len);
                modules.push(((Some(n.id.as_str())!=focus,rank,std::cmp::Reverse(2*ins+outs),&n.id),
                    json!({"id":n.id,"key":pin.key,"entry":entries.contains(&n.id),"importers":ins,"imports":outs})));
            }
            _ => {}
        }
    }
    modules.sort_by(|a, b| a.0.cmp(&b.0));
    packages.sort_by_key(|p| p["id"].as_str() != focus && p["name"] != g.workspace_name);
    Orientation {
        modules: modules.into_iter().map(|(_, m)| m).collect(),
        packages,
        names,
    }
}

struct CatalogView {
    features: Vec<Value>,
    checks: Vec<Value>,
    triples: BTreeSet<String>,
}
fn catalog(g: &GraphView, names: &BTreeMap<String, String>) -> Result<CatalogView, GraphError> {
    let mut triples = BTreeSet::new();
    let mut features = vec![];
    let mut checks = vec![];
    let primary = [
        "workflow-combined",
        "workflow-runner",
        "workflow-shared",
        "workflow-durable",
        "workflow-default-build",
        "cert-combined",
        "cert-library",
        "cert-cli",
        "cert-mcp",
    ];
    for s in critx_runners::catalog::suites() {
        let mut s = s.map_err(invalid)?;
        if s.workspace != g.workspace_name {
            continue;
        }
        let owners: BTreeSet<_> = s.packages.iter().filter_map(|p| names.get(p)).collect();
        if owners.is_empty() {
            continue;
        }
        s.targets.sort();
        s.features.sort();
        triples.extend(s.targets.iter().cloned());
        let Some(owner) = owners.first() else {
            continue;
        };
        features.push(
            json!({"id":s.id,"package":owner,"defaults":s.default_features,"features":s.features}),
        );
        checks.push(json!({"id":s.id,"owners":owners,"features":[s.id],"triples":s.targets,"command":format!("critx-runners run {} --workspace ROOT --out NEW",s.id)}));
    }
    for list in [&mut features, &mut checks] {
        list.sort_by_key(|row| {
            primary
                .iter()
                .position(|id| row["id"] == *id)
                .unwrap_or(usize::MAX)
        });
    }
    Ok(CatalogView {
        features,
        checks,
        triples,
    })
}
