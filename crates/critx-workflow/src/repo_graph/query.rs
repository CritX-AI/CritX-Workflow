//! Token-efficient overview, targeted symbol/node search, transitive blast-radius impact,
//! shortest-path traversal, and `SHA-256` freshness checking.
use super::{
    NodeLabel as _,
    impact::{Network, Set},
    snapshot,
};

use super::{
    DEFAULT_GRAPH_REL, EdgeKind, GraphEdge, GraphError, GraphNode, GraphView, NodeKind,
    load_or_build_graph,
    overlay::{AnnotationStatus, resolve_target_node_id},
    resolve_workspace_read_path, scan,
};
use crate::RepositoryRoot;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: builds focused architectural digest across packages, subsystems, ranked hubs, entrypoints, and stale notes"
)]
pub(crate) fn overview(graph: &GraphView, focus: Option<&str>) -> Result<Value, GraphError> {
    let mut in_deg: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<&str, usize> = BTreeMap::new();
    for edge in &graph.edges {
        if matches!(edge.kind, EdgeKind::Imports | EdgeKind::DependsOn) {
            *out_deg.entry(edge.from.as_str()).or_default() += 1;
            *in_deg.entry(edge.to.as_str()).or_default() += 1;
        }
    }

    let focus_id = focus.and_then(|f| resolve_target_node_id(f, &graph.nodes));
    if let Some(raw_focus) = focus
        && focus_id.is_none()
    {
        return Err(GraphError::refuse(
            "unknown_focus_target",
            raw_focus,
            format!("focus {raw_focus} matches no package, subsystem, or module"),
            "run repo-graph overview without --focus to list packages and subsystems",
        ));
    }

    let focus_members: Option<BTreeSet<&str>> = focus_id.as_deref().map(|fid| {
        let mut set = BTreeSet::from([fid]);
        for edge in &graph.edges {
            if edge.from == fid && edge.kind == EdgeKind::Contains {
                set.insert(edge.to.as_str());
            }
        }
        set
    });

    let in_scope = |node: &GraphNode| -> bool {
        match &focus_members {
            Some(members) => {
                members.contains(node.id.as_str())
                    || focus_id
                        .as_deref()
                        .and_then(|fid| fid.strip_prefix("pkg:"))
                        .is_some_and(|pkg_name| node.package.as_deref() == Some(pkg_name))
            }
            None => true,
        }
    };

    let mut modules_by_package = HashMap::new();
    for node in &graph.nodes {
        if node.kind == NodeKind::Module
            && let Some(pkg) = node.package.as_deref()
        {
            *modules_by_package.entry(pkg).or_insert(0_usize) += 1;
        }
    }

    let packages: Vec<Value> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Package && in_scope(n))
        .map(|n| {
            let mod_count = modules_by_package
                .get(n.label.as_str())
                .copied()
                .unwrap_or(0);
            json!({
                "id": n.id,
                "name": n.label,
                "manifest": n.path,
                "modules": mod_count,
                "depends_on": out_deg.get(n.id.as_str()).copied().unwrap_or(0),
                "dependents": in_deg.get(n.id.as_str()).copied().unwrap_or(0),
            })
        })
        .collect();

    let mut modules_ranked: Vec<(&GraphNode, usize, usize)> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Module && in_scope(n))
        .map(|n| {
            let ind = in_deg.get(n.id.as_str()).copied().unwrap_or(0);
            let outd = out_deg.get(n.id.as_str()).copied().unwrap_or(0);
            (n, ind, outd)
        })
        .collect();
    let compare = |a: &(&GraphNode, usize, usize), b: &(&GraphNode, usize, usize)| {
        (b.1 * 2 + b.2)
            .cmp(&(a.1 * 2 + a.2))
            .then_with(|| a.0.id.cmp(&b.0.id))
    };
    if modules_ranked.len() > 10 {
        modules_ranked.select_nth_unstable_by(10, compare);
        modules_ranked.truncate(10);
    }
    modules_ranked.sort_unstable_by(compare);

    let central_hubs: Vec<Value> = modules_ranked
        .iter()
        .map(|(n, ind, outd)| {
            json!({
                "id": n.id,
                "path": n.path,
                "package": n.package,
                "importers": ind,
                "imports": outd,
                "symbols": n.symbols.len(),
                "summary": n.summary,
            })
        })
        .collect();

    let entrypoints: Vec<Value> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Module && in_scope(n))
        .filter(|n| {
            n.path.as_deref().is_some_and(|p| {
                let fname = std::path::Path::new(p).file_name().and_then(|f| f.to_str());
                matches!(fname, Some("main.rs" | "lib.rs")) || p.contains("/src/bin/")
            })
        })
        .take(16)
        .map(|n| {
            json!({
                "id": n.id,
                "path": n.path,
                "package": n.package,
                "summary": n.summary,
            })
        })
        .collect();

    let subsystems: Vec<Value> = graph
        .subsystems
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
                "summary": s.summary,
                "invariants": s.invariants,
                "members": s.members,
            })
        })
        .collect();

    let stale_notes: Vec<Value> = graph
        .annotations
        .iter()
        .filter(|a| {
            matches!(
                a.status,
                AnnotationStatus::Stale | AnnotationStatus::TargetMissing
            )
        })
        .map(|a| {
            json!({
                "target_id": a.target_id,
                "author": a.author,
                "status": a.status,
                "summary": a.summary,
            })
        })
        .collect();

    let requirement_trace = crate::add_loop::evidence::summarize_requirement_trace(&graph.observed);

    Ok(json!({
        "workspace_name": graph.workspace_name,
        "focus": focus_id,
        "stats": graph.stats,
        "requirement_trace": requirement_trace,
        "subsystems": subsystems,
        "packages": packages,
        "central_hubs": central_hubs,
        "entrypoints": entrypoints,
        "stale_annotations": stale_notes,
    }))
}

// Most source paths already have the requested case. Reuse one buffer for
// the others; matching is ASCII-insensitive, not a Unicode normalization.
fn folded<'a>(value: &'a str, scratch: &'a mut String) -> &'a str {
    if value.bytes().any(|b| b.is_ascii_uppercase()) {
        value.clone_into(scratch);
        scratch.make_ascii_lowercase();
        scratch
    } else {
        value
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: scores node, path, symbol, summary, and declared invariant matches and attaches bounded incoming/outgoing neighbors"
)]
pub(crate) fn run_query(
    graph: &GraphView,
    term: Option<&str>,
    exact_node: Option<&str>,
    kind_filter: Option<&str>,
    neighbors_hops: usize,
    limit: usize,
) -> Result<Value, GraphError> {
    if term.is_none() && exact_node.is_none() && kind_filter.is_none() {
        return Err(GraphError::refuse(
            "empty_query",
            "query",
            "supply --term TEXT, --node ID, or --kind KIND",
            "pass --term with a symbol, file, requirement, or GSN identifier",
        ));
    }
    let parsed_kind = match kind_filter {
        Some(k) => Some(NodeKind::parse(k).ok_or_else(|| {
            GraphError::refuse(
                "unknown_node_kind",
                "--kind",
                format!(
                    "unknown node kind {k:?}; choose package, module, test, contract, requirement, gsn_goal, gsn_solution, or subsystem"
                ),
                "use a supported --kind filter",
            )
        })?),
        None => None,
    };

    if neighbors_hops > 4 || !(1..=100).contains(&limit) {
        return Err(GraphError::refuse(
            "invalid_query_bounds",
            "query",
            "expected 0 to 4 hops and 1 to 100 matches",
            "choose --neighbors 0..4 and --limit 1..100",
        ));
    }
    let hops = neighbors_hops;
    let needle = term.map(str::to_ascii_lowercase);
    let resolved_exact = exact_node.and_then(|q| resolve_target_node_id(q, &graph.nodes));
    if let Some(raw) = exact_node
        && resolved_exact.is_none()
    {
        return Err(GraphError::refuse(
            "node_not_found",
            raw,
            format!("node {raw} does not exist in the repository graph"),
            "search with --term first to find matching node IDs",
        ));
    }

    let ann_by_target: BTreeMap<&str, &super::overlay::EvaluatedAnnotation> = graph
        .annotations
        .iter()
        .map(|a| (a.target_id.as_str(), a))
        .collect();

    let mut scratch = String::new();
    let mut matches = Vec::new();
    for node in &graph.nodes {
        if let Some(k) = parsed_kind
            && node.kind != k
        {
            continue;
        }
        if let Some(target_id) = &resolved_exact
            && &node.id != target_id
        {
            continue;
        }
        let mut score = 0_i32;
        if let Some(q) = &needle {
            let label_match = folded(&node.label, &mut scratch).contains(q);
            if node.id.eq_ignore_ascii_case(q) || node.label.eq_ignore_ascii_case(q) {
                score += 100;
            } else if label_match || folded(&node.id, &mut scratch).contains(q) {
                score += 50;
            }
            if let Some(p) = &node.path
                && (if p == &node.label {
                    label_match
                } else {
                    folded(p, &mut scratch).contains(q)
                })
            {
                score += 40;
            }
            for sym in &node.symbols {
                let name = folded(&sym.name, &mut scratch);
                if name == q {
                    score += 90;
                } else if name.contains(q) {
                    score += 35;
                }
            }
            if let Some(sum) = &node.summary
                && folded(sum, &mut scratch).contains(q)
            {
                score += 20;
            }
            if let Some(ann) = ann_by_target.get(node.id.as_str())
                && (folded(&ann.summary, &mut scratch).contains(q)
                    || ann
                        .invariants
                        .iter()
                        .any(|inv| folded(inv, &mut scratch).contains(q)))
            {
                score += 30;
            }
            if score == 0 {
                continue;
            }
        } else {
            score = 10;
        }
        matches.push((score, node));
    }

    let compare = |a: &(i32, &GraphNode), b: &(i32, &GraphNode)| {
        b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id))
    };
    if matches.len() > limit {
        matches.select_nth_unstable_by(limit, compare);
        matches.truncate(limit);
    }
    matches.sort_unstable_by(compare);

    // One-hop searches only need edges incident on a returned match.
    let mut incoming = HashMap::new();
    let mut outgoing = HashMap::new();
    if let [(.., node)] = matches.as_slice()
        && hops == 1
    {
        let id = node.id.as_str();
        incoming.insert(
            id,
            graph
                .edges
                .iter()
                .filter(|e| e.to == id)
                .take(MAX_NEIGHBORS)
                .collect(),
        );
        outgoing.insert(
            id,
            graph
                .edges
                .iter()
                .filter(|e| e.from == id)
                .take(MAX_NEIGHBORS)
                .collect(),
        );
    } else if hops > 0 && !matches.is_empty() {
        if hops == 1 {
            for (_, node) in &matches {
                incoming.insert(node.id.as_str(), Vec::new());
                outgoing.insert(node.id.as_str(), Vec::new());
            }
        }
        for edge in &graph.edges {
            for (index, key) in [(&mut incoming, &edge.to), (&mut outgoing, &edge.from)] {
                let edges = if hops == 1 {
                    let Some(edges) = index.get_mut(key.as_str()) else {
                        continue;
                    };
                    edges
                } else {
                    index.entry(key.as_str()).or_default()
                };
                if edges.len() < MAX_NEIGHBORS {
                    edges.push(edge);
                }
            }
        }
    }

    let results: Vec<Value> = matches
        .into_iter()
        .map(|(score, node)| {
            let mut syms = Vec::new();
            if let Some(q) = &needle {
                for sym in node
                    .symbols
                    .iter()
                    .filter(|sym| folded(&sym.name, &mut scratch).contains(q))
                    .take(16)
                {
                    syms.push(json!({
                        "name": sym.name,
                        "kind": sym.kind,
                        "line": sym.line,
                        "location": format!("{}:{}", node.path.as_deref().unwrap_or(""), sym.line),
                    }));
                }
            }
            let incoming = collect_neighbors(&incoming, &node.id, hops, true);
            let outgoing = collect_neighbors(&outgoing, &node.id, hops, false);
            let annotation = ann_by_target.get(node.id.as_str()).copied();
            json!({
                "id": node.id,
                "kind": node.kind,
                "label": node.label,
                "path": node.path,
                "line": node.line,
                "package": node.package,
                "sha256": node.sha256,
                "summary": node.summary,
                "score": score,
                "matched_symbols": syms,
                "total_symbols": node.symbols.len(),
                "overlay_annotation": annotation,
                "incoming": incoming,
                "outgoing": outgoing,
            })
        })
        .collect();

    Ok(Value::Object(serde_json::Map::from_iter([
        ("count".to_owned(), results.len().into()),
        ("matches".to_owned(), Value::Array(results)),
    ])))
}

const MAX_NEIGHBORS: usize = 32;

fn collect_neighbors(
    index: &HashMap<&str, Vec<&GraphEdge>>,
    start: &str,
    hops: usize,
    incoming: bool,
) -> Vec<Value> {
    let Some(first) = index.get(start) else {
        return Vec::new();
    };
    let adjacent = |edge: &GraphEdge| {
        if incoming {
            json!({"from": edge.from, "kind": edge.kind, "detail": edge.detail})
        } else {
            json!({"to": edge.to, "kind": edge.kind, "detail": edge.detail})
        }
    };
    if hops == 1 || first.len() == MAX_NEIGHBORS {
        return first.iter().map(|edge| adjacent(edge)).collect();
    }
    let mut result = Vec::new();
    let mut queue = VecDeque::from([(start, 1)]);
    let mut visited = BTreeSet::from([start]);
    while let Some((id, depth)) = queue.pop_front() {
        let Some(edges) = index.get(id) else { continue };
        for edge in edges {
            let next = if incoming {
                edge.from.as_str()
            } else {
                edge.to.as_str()
            };
            result.push(if depth == 1 {
                adjacent(edge)
            } else {
                json!({"from": edge.from, "to": edge.to, "kind": edge.kind,
                       "detail": edge.detail, "hop": depth})
            });
            if result.len() == MAX_NEIGHBORS {
                return result;
            }
            if depth < hops && visited.insert(next) {
                queue.push_back((next, depth + 1));
            }
        }
    }
    result
}

fn propagate<'a>(reached: &mut BTreeSet<&'a str>, next: &HashMap<&str, Vec<&'a str>>) {
    let mut queue: VecDeque<_> = reached.iter().copied().collect();
    while let Some(curr) = queue.pop_front() {
        if let Some(targets) = next.get(curr) {
            for &target in targets {
                if reached.insert(target) {
                    queue.push_back(target);
                }
            }
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: propagates reverse code impact, test obligations, requirement traces, GSN goal impact, and governing authored invariants"
)]
pub(crate) fn run_impact(
    root: &RepositoryRoot,
    graph: &GraphView,
    explicit_changed: &[String],
    git_diff: bool,
    base_rev: Option<&str>,
) -> Result<Value, GraphError> {
    let mut network = Network::default();
    network.include(graph);
    let mut changed = Set::new();
    let mut base_hash = None;
    let previous = if git_diff {
        let (old, view) = snapshot::at(root.canonical_path(), base_rev.unwrap_or("HEAD"))?;
        let current = snapshot::working(root, &graph.include_roots)?;
        base_hash = Some(old.digest()?);
        changed = snapshot::changed(&old, &current);
        network.include(&view);
        Some(view)
    } else {
        None
    };
    let mut direct = Set::new();
    let mut unmatched = Set::new();
    for key in explicit_changed {
        if network.owners.contains_key(key) {
            changed.insert(key.clone());
        } else if let Some(id) = resolve_target_node_id(key, &graph.nodes) {
            direct.insert(id);
        } else {
            unmatched.insert(key.clone());
        }
    }
    if !unmatched.is_empty() {
        let mut err = GraphError::refuse(
            "unmatched_impact_paths",
            "changed",
            "some requested keys have no indexed source",
            "check include roots or compare with --git-diff",
        );
        *err.details = json!({"unmatched_targets":unmatched});
        return Err(err);
    }
    if direct.is_empty() && changed.is_empty() && !git_diff {
        return Err(GraphError::refuse(
            "empty_impact_selection",
            "changed",
            "no changes selected",
            "use --changed or --git-diff",
        ));
    }
    let (mut seeds, fallbacks) = network.seeds(&changed);
    seeds.extend(direct);
    let touched: Set = seeds
        .iter()
        .filter(|s| !s.starts_with("file:"))
        .cloned()
        .collect();
    if !fallbacks.is_empty() {
        network.widen(&mut seeds);
    }
    let closure = network.propagate(&[seeds]);
    let affected_targets: Set = network
        .targets
        .iter()
        .filter(|id| closure.reaches(id))
        .cloned()
        .collect();
    let runner_binary_affected = network.shipping.iter().any(|id| closure.reaches(id));
    let mut affected_suites = closure.project("suite:");
    if runner_binary_affected {
        for suite in critx_runners::catalog::suites() {
            let suite = suite.map_err(super::invalid)?;
            if suite.workspace == graph.workspace_name {
                affected_suites.insert(suite.id);
            }
        }
    }
    let witnesses: BTreeMap<_, _> = affected_targets
        .iter()
        .map(|id| (id, closure.path(id, 1)))
        .collect();
    let by_id: BTreeMap<_, _> = previous
        .iter()
        .flat_map(|g| &g.nodes)
        .chain(&graph.nodes)
        .map(|n| (n.id.as_str(), n))
        .collect();
    let impacted_code: BTreeSet<_> = closure.bits.keys().map(String::as_str).collect();
    let mut evidence: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in previous.iter().flat_map(|g| &g.edges).chain(&graph.edges) {
        if e.kind == EdgeKind::EvidencesGoal {
            evidence.entry(&e.from).or_default().push(&e.to);
        }
    }
    let mut affected_packages: Set = closure
        .project("check:")
        .iter()
        .map(|s| format!("pkg:{s}"))
        .collect();
    let mut affected_modules = BTreeSet::new();
    let mut recommended_tests = BTreeSet::new();
    let mut affected_requirements = BTreeSet::new();
    let mut affected_gsn = BTreeSet::new();

    for &id in &impacted_code {
        if let Some(&node) = by_id.get(id) {
            match node.kind {
                NodeKind::Package => {
                    affected_packages.insert(node.id.clone());
                }
                NodeKind::Module => {
                    if let Some(pkg) = &node.package {
                        affected_packages.insert(format!("pkg:{pkg}"));
                    }
                    if let Some(p) = &node.path
                        && (p.contains("/tests/") || p.starts_with("tests/"))
                    {
                        recommended_tests.insert(p.clone());
                    }
                    if node.symbols.iter().any(|s| s.kind == "test")
                        && let Some(p) = &node.path
                    {
                        recommended_tests.insert(p.clone());
                    }
                    affected_modules.insert(id);
                }
                NodeKind::Test => {
                    if let Some(p) = &node.path {
                        recommended_tests.insert(format!("{p}#{}", node.label));
                    }
                }
                NodeKind::Requirement => {
                    affected_requirements.insert(id);
                }
                NodeKind::GsnGoal | NodeKind::GsnSolution => {
                    affected_gsn.insert(id);
                }
                _ => {}
            }
        }
    }

    let mut inferred_edges = 0_usize;
    let mut declared_links = 0_usize;
    let mut touched_subsystems = BTreeSet::new();
    for edge in &graph.edges {
        if impacted_code.contains(edge.to.as_str()) {
            match edge.kind {
                EdgeKind::Imports | EdgeKind::DependsOn => inferred_edges += 1,
                EdgeKind::DeclaredLink => declared_links += 1,
                EdgeKind::Contains if edge.from.starts_with("subsystem:") => {
                    touched_subsystems.insert(edge.from.as_str());
                }
                _ => {}
            }
        }
        if matches!(
            edge.kind,
            EdgeKind::ImplementsRequirement | EdgeKind::VerifiesRequirement
        ) && impacted_code.contains(edge.from.as_str())
        {
            affected_requirements.insert(edge.to.as_str());
        }
    }
    for edge in &graph.edges {
        if edge.kind == EdgeKind::VerifiesRequirement
            && affected_requirements.contains(edge.to.as_str())
            && let Some(test_node) = by_id.get(edge.from.as_str())
            && let Some(p) = &test_node.path
        {
            if test_node.kind == NodeKind::Test {
                recommended_tests.insert(format!("{p}#{}", test_node.label));
            } else {
                recommended_tests.insert(p.clone());
            }
        }
    }

    for &id in &impacted_code {
        if let Some(goals) = evidence.get(id) {
            affected_gsn.extend(goals.iter().copied());
        }
    }
    propagate(&mut affected_gsn, &evidence);

    // Gather authored invariants & notes governing any impacted node or enclosing subsystem.
    let mut active_invariants = Vec::new();
    for ann in &graph.annotations {
        if impacted_code.contains(ann.target_id.as_str())
            || affected_packages.contains(&ann.target_id)
            || affected_gsn.contains(ann.target_id.as_str())
            || affected_requirements.contains(ann.target_id.as_str())
            || touched_subsystems.contains(ann.target_id.as_str())
        {
            active_invariants.push(json!({
                "source": ann.target_id,
                "author": ann.author,
                "status": ann.status,
                "summary": ann.summary,
                "invariants": ann.invariants,
            }));
        }
    }
    for sub in &graph.subsystems {
        let sub_id = sub.id.clone();
        if !sub.invariants.is_empty()
            && (touched_subsystems.contains(sub_id.as_str())
                || impacted_code.contains(sub_id.as_str()))
        {
            active_invariants.push(json!({
                "source": sub_id,
                "title": sub.title,
                "summary": sub.summary,
                "invariants": sub.invariants,
            }));
        }
    }

    Ok(json!({
        "touched_seeds": touched,"changed":changed,"base_manifest_sha256":base_hash,
        "manifest_sha256":graph.observed.manifest_sha256,"affected_targets":affected_targets,
        "affected_suites":affected_suites,"affected_gates":closure.project("gate:"),"runner_binary_affected":runner_binary_affected,
        "witnesses":witnesses,"fallbacks":fallbacks,
        "unmatched_targets": [],
        "include_roots": graph.include_roots,
        "dependency_breakdown": {
            "inferred_edges": inferred_edges,
            "declared_links": declared_links,
        },
        "extraction_limits": "Static import heuristics miss arbitrary fully-qualified Rust paths, macros and external include search paths. Add declared links for known gaps. Reconcile consumers independently at CP1.",
        "affected_packages": affected_packages,
        "affected_modules": affected_modules,
        "recommended_tests": recommended_tests,
        "affected_requirements": affected_requirements,
        "affected_gsn": affected_gsn,
        "active_invariants": active_invariants,
    }))
}

pub(crate) fn find_path(
    graph: &GraphView,
    from_raw: &str,
    to_raw: &str,
    max_hops: usize,
) -> Result<Value, GraphError> {
    let from_id = resolve_target_node_id(from_raw, &graph.nodes).ok_or_else(|| {
        GraphError::refuse(
            "unknown_from_node",
            from_raw,
            format!("source {from_raw} matches no node in the repository graph"),
            "query the node ID first with repo-graph query",
        )
    })?;
    let to_id = resolve_target_node_id(to_raw, &graph.nodes).ok_or_else(|| {
        GraphError::refuse(
            "unknown_to_node",
            to_raw,
            format!("target {to_raw} matches no node in the repository graph"),
            "query the node ID first with repo-graph query",
        )
    })?;
    if !(1..=16).contains(&max_hops) {
        return Err(GraphError::refuse(
            "invalid_path_bound",
            "max_hops",
            "expected a path limit from 1 to 16 hops",
            "choose --max-hops 1..16",
        ));
    }
    let bound = max_hops;

    if from_id == to_id {
        return Ok(json!({
            "found": true,
            "hops": 0,
            "nodes": [from_id],
            "steps": [],
        }));
    }

    let mut adj: BTreeMap<&str, Vec<&GraphEdge>> = BTreeMap::new();
    for edge in &graph.edges {
        adj.entry(edge.from.as_str()).or_default().push(edge);
    }

    let mut visited: BTreeSet<&str> = BTreeSet::from([from_id.as_str()]);
    let mut prev: BTreeMap<&str, (&str, &GraphEdge)> = BTreeMap::new();
    let mut queue: VecDeque<(&str, usize)> = VecDeque::from([(from_id.as_str(), 0)]);

    for list in adj.values_mut() {
        list.sort_by_key(|e| &e.to);
    }
    let mut exhausted = false;
    let mut reached = false;
    while let Some((curr, depth)) = queue.pop_front() {
        if depth >= bound {
            exhausted |= adj
                .get(curr)
                .is_some_and(|edges| edges.iter().any(|e| !visited.contains(e.to.as_str())));
            continue;
        }
        if let Some(out_edges) = adj.get(curr) {
            for edge in out_edges {
                let next = edge.to.as_str();
                if visited.insert(next) {
                    prev.insert(next, (curr, edge));
                    if next == to_id {
                        reached = true;
                        break;
                    }
                    queue.push_back((next, depth + 1));
                }
            }
        }
        if reached {
            break;
        }
    }

    if !reached {
        return Ok(json!({
            "found": false,"exhausted":exhausted,
            "from": from_id,
            "to": to_id,
            "max_hops": bound,
            "steps": [],
        }));
    }

    let mut steps = Vec::new();
    let mut chain = vec![to_id.clone()];
    let mut cursor = to_id.as_str();
    while let Some(&(parent, edge)) = prev.get(cursor) {
        steps.push(json!({
            "from": edge.from,
            "to": edge.to,
            "kind": edge.kind,
            "detail": edge.detail,
        }));
        chain.push(parent.to_owned());
        cursor = parent;
    }
    steps.reverse();
    chain.reverse();

    Ok(json!({
        "found": true,
        "hops": steps.len(),
        "nodes": chain,
        "steps": steps,
    }))
}

pub(crate) fn check_freshness(
    root: &RepositoryRoot,
    explicit_graph: Option<&str>,
) -> Result<(Value, u8), GraphError> {
    let rel = explicit_graph.unwrap_or(DEFAULT_GRAPH_REL);
    let saved_path = resolve_workspace_read_path(root, rel)?;
    if !saved_path.is_file() {
        return Err(GraphError::drift(
            "graph_not_built",
            rel,
            format!("saved repository graph {rel} is absent"),
            "run critx-workflow repo-graph build to index the workspace",
        ));
    }
    let saved = load_or_build_graph(root, Some(rel))?;
    let live = scan::build_scoped(root, &saved.include_roots)?;

    // Match ADD's full-record comparison: identical file hashes do not imply
    // identical links, requirements, package ownership or annotation text.
    let mut changed_sections = Vec::new();
    let mut added_nodes = Vec::new();
    let mut removed_nodes = Vec::new();
    let mut modified_nodes = Vec::new();
    if saved.nodes != live.nodes {
        changed_sections.push("nodes");
        let old: BTreeMap<_, _> = saved.nodes.iter().map(|n| (&n.id, n)).collect();
        let new: BTreeMap<_, _> = live.nodes.iter().map(|n| (&n.id, n)).collect();
        for (&id, node) in &new {
            match old.get(id) {
                None => added_nodes.push(id),
                Some(prior) if prior != node => modified_nodes.push(id),
                Some(_) => {}
            }
        }
        removed_nodes.extend(old.keys().filter(|id| !new.contains_key(**id)).copied());
    }
    for (name, changed) in [
        (
            "workspace_name",
            saved.workspace_name != live.workspace_name,
        ),
        ("include_roots", saved.include_roots != live.include_roots),
        ("edges", saved.edges != live.edges),
        ("subsystems", saved.subsystems != live.subsystems),
        ("annotations", saved.annotations != live.annotations),
        ("stats", saved.stats != live.stats),
        (
            "manifest",
            saved.observed.manifest_sha256 != live.observed.manifest_sha256,
        ),
        ("targets", saved.observed.targets != live.observed.targets),
        ("inputs", saved.observed.inputs != live.observed.inputs),
        (
            "completeness",
            saved.observed.complete != live.observed.complete
                || saved.observed.omitted_sources != live.observed.omitted_sources
                || saved.observed.unresolved != live.observed.unresolved,
        ),
    ] {
        if changed {
            changed_sections.push(name);
        }
    }

    let stale_annotations: Vec<Value> = live
        .annotations
        .iter()
        .filter(|a| {
            matches!(
                a.status,
                AnnotationStatus::Stale | AnnotationStatus::TargetMissing
            )
        })
        .map(|a| {
            json!({
                "target_id": a.target_id,
                "author": a.author,
                "status": a.status,
                "bound_sha256": a.bound_sha256,
                "current_sha256": a.current_sha256,
            })
        })
        .collect();

    let graph_in_sync = changed_sections.is_empty();
    let notes_fresh = stale_annotations.is_empty();
    let fresh = graph_in_sync && notes_fresh;

    let report = json!({
        "fresh": fresh,
        "graph_in_sync": graph_in_sync,
        "notes_fresh": notes_fresh,
        "graph_file": rel,
        "changed_sections": changed_sections,
        "added_nodes": added_nodes,
        "removed_nodes": removed_nodes,
        "modified_nodes": modified_nodes,
        "stale_annotations": stale_annotations,
    });
    Ok((report, u8::from(!fresh)))
}
