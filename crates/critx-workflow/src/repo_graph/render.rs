//! Export `critx.repo-graph/2` to `regen.graph/1` ledgers and multi-depth `regen.diagram/1`
//! architecture books, render HTML/SVG views through `regen`, and seal `critx.inventory/1`.
use super::{EdgeLabel as _, NodeLabel as _};

mod bubbles;
mod ledger;
pub use bubbles::build_regen_bubble_book;

use super::{
    EdgeKind, GraphError, GraphNode, GraphView, NodeKind,
    overlay::{AnnotationStatus, EvaluatedAnnotation},
    scan::read_bounded_regular,
};
use crate::RepositoryRoot;
use critx_wire::{Bytes, Key, Limits, inventory_bytes, parse_unique_json, sha256_hex};
use serde_json::{Value, json};
use sha2::Digest as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_REGEN_GRAPH_NODES: usize = 1_024;
const MAX_REGEN_GRAPH_EDGES: usize = 1_800;
const MAX_REGEN_TEXT_BUDGET: usize = 780_000;
const MAX_VIEW_NODES: usize = 6;
const MAX_VIEW_EDGES: usize = 10;
const MAX_BUNDLE_FILES: usize = 512;
const MAX_BUNDLE_FILE_BYTES: u64 = 32 * 1024 * 1024;
const SUBPROCESS_LIMIT: Duration = Duration::from_secs(120);

const SENSITIVE_ENV_PREFIXES: &[&str] = &[
    "ANTHROPIC_",
    "AWS_",
    "AZURE_",
    "CLAUDE_",
    "CODEX_",
    "CRITX_TOKEN",
    "GCP_",
    "GEMINI_",
    "GH_",
    "GITHUB_",
    "GITLAB_",
    "GOOGLE_",
    "HF_",
    "MISTRAL_",
    "OPENAI_",
    "SSH_",
];

/// Build `regen.graph/1` and `regen.diagram/1` inputs, render interactive `ledger/` and
/// `architecture/` HTML/SVG outputs with `regen`, and seal `inventory.json`.
///
/// # Errors
/// Returns `GraphError` if `regen` cannot be resolved from trusted absolute paths, rendering fails,
/// or staging cannot be committed cleanly.
pub fn render_views(
    root: &RepositoryRoot,
    graph: &GraphView,
    target_dir: &Path,
    regen_override: Option<&Path>,
) -> Result<Value, GraphError> {
    let (regen_bin, regen_sha256, regen_source) = resolve_regen_binary(regen_override, root)?;
    let parent = target_dir.parent().ok_or_else(|| {
        GraphError::refuse(
            "invalid_render_parent",
            target_dir.to_string_lossy(),
            "render_dir must have an existing parent directory",
            "choose a child path under an existing directory",
        )
    })?;
    let stage = tempfile::tempdir_in(parent).map_err(|err| {
        GraphError::refuse(
            "render_stage_failed",
            parent.to_string_lossy(),
            format!("cannot create temporary render staging directory: {err}"),
            "verify directory write permissions",
        )
    })?;

    let graph_snapshot = graph.observed.encode().map_err(super::invalid)?;
    let regen_graph = build_regen_graph_doc(graph, &graph_snapshot);
    let diagram_book = build_regen_diagram_book(graph);

    write_stage_json(&stage.path().join("regen-graph-input.json"), &regen_graph)?;
    write_stage_json(&stage.path().join("repo-diagram.json"), &diagram_book)?;

    let stage_str = stage.path().to_str().ok_or_else(|| {
        GraphError::refuse(
            "non_utf8_render_dir",
            stage.path().to_string_lossy(),
            "render directory path must be valid UTF-8",
            "choose a UTF-8 output path",
        )
    })?;

    let graph_args = [
        "graph",
        "--root",
        stage_str,
        "--input",
        "regen-graph-input.json",
        "--output",
        "ledger",
        "--capacity",
        "large",
        "--json",
    ];
    run_regen(&regen_bin, &graph_args, stage.path(), "regen graph")?;

    let diagram_args = [
        "diagram",
        "--root",
        stage_str,
        "--input",
        "repo-diagram.json",
        "--output",
        "architecture",
        "--to",
        "html",
        "--capacity",
        "large",
        "--json",
    ];
    run_regen(&regen_bin, &diagram_args, stage.path(), "regen diagram")?;

    let bubble_status = ledger::bubbles(&regen_bin, stage.path(), stage_str, graph, false)?;
    let semantic = ledger::bubbles(&regen_bin, stage.path(), stage_str, graph, true)?;
    let bindings = json!({"graph_sha256":super::digest(&graph.observed)?,"overlay_sha256":graph.overlay.as_ref().map(super::digest).transpose()?,
        "manifest_sha256":graph.observed.manifest_sha256,"annotations":graph.annotations});
    write_stage_json(&stage.path().join("semantic/bindings.json"), &bindings)?;
    let bom = super::sbom::build(root, &graph.include_roots, false)?;
    ledger::publish(stage.path(), &bom)?;
    let inv_entries = write_stage_inventory(stage.path())?;

    fs::rename(stage.path(), target_dir).map_err(|err| {
        GraphError::refuse(
            "render_commit_failed",
            target_dir.to_string_lossy(),
            format!(
                "cannot move rendered views to {}: {err}",
                target_dir.display()
            ),
            "verify no concurrent process created render_dir",
        )
    })?;

    let view_count = diagram_book
        .get("views")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);

    Ok(json!({
        "render_dir": target_dir.to_string_lossy(),
        "regen_source": regen_source,
        "regen_sha256": regen_sha256,
        "ledger_html": target_dir.join("ledger/index.html").to_string_lossy(),
        "ledger_svg": target_dir.join("ledger/graph.svg").to_string_lossy(),
        "architecture_html": target_dir.join("architecture/index.html").to_string_lossy(),
        "diagram_views": view_count,
        "bubbles_html": target_dir.join("bubbles/index.html").to_string_lossy(),
        "bubbles_rendered": bubble_status,
        "semantic_rendered":semantic,
        "semantic_html":target_dir.join("semantic/index.html").to_string_lossy(),
        "sbom_html": target_dir.join("sbom/index.html").to_string_lossy(),
        "sbom": target_dir.join("sbom/sbom.cdx.json").to_string_lossy(),
        "sbom_sha256": sha256_hex(&bom.bytes).to_string(),
        "inventory": target_dir.join("inventory.json").to_string_lossy(),
        "inventory_entries": inv_entries,
    }))
}

/// Build a schema-valid `regen.graph/1` (`urn:regen:graph:data:1`) document from `GraphView`.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: maps typed repository nodes, availability statuses, and relation kinds into schema-valid regen.graph/1"
)]
pub fn build_regen_graph_doc(graph: &GraphView, snapshot_bytes: &[u8]) -> Value {
    let doc_id = sanitize_regen_id(&format!("repo-{}", graph.workspace_name));
    let owner = binding("critx.repo-graph/2");
    let obs_hex = raw_hex_sha256(snapshot_bytes);
    let observation = json!({
        "id": doc_id,
        "role": "repo-graph",
        "media_type": "application/json",
        "profile": owner,
        "bytes": snapshot_bytes.len(),
        "sha256": obs_hex,
        "display_name": "repo-graph.json",
    });

    let ann_by_id: BTreeMap<&str, &EvaluatedAnnotation> = graph
        .annotations
        .iter()
        .map(|a| (a.target_id.as_str(), a))
        .collect();

    // Prioritize architectural, assurance, requirement, contract, and module nodes before leaf tests.
    let mut ordered_nodes: Vec<&GraphNode> = graph
        .nodes
        .iter()
        .filter(|n| n.kind != NodeKind::Test || graph.nodes.len() <= 256)
        .collect();
    ordered_nodes.sort_by(|a, b| {
        node_priority(a.kind)
            .cmp(&node_priority(b.kind))
            .then_with(|| a.id.cmp(&b.id))
    });
    ordered_nodes.truncate(MAX_REGEN_GRAPH_NODES);

    let mut text_used = 2_048_usize;
    let node_budget_cap = (MAX_REGEN_TEXT_BUDGET * 55) / 100;
    let mut id_map: BTreeMap<&str, String> = BTreeMap::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    let mut regen_nodes = Vec::with_capacity(ordered_nodes.len());

    for node in ordered_nodes {
        let base = sanitize_regen_id(&node.id);
        let gid = allocate_unique_id(&base, &mut used_ids);
        let raw_label = match &node.path {
            Some(p) if p != &node.label => format!("[{}] {} ({p})", node.kind.as_str(), node.label),
            _ => format!("[{}] {}", node.kind.as_str(), node.label),
        };
        let label = clean_graph_text(&truncate_text(&raw_label, 96));
        let native_id = clean_graph_text(&format!("{}/{}", node.kind.as_str(), node.id));
        let cost = 360 + gid.len() + label.len() + native_id.len();
        if text_used + cost > node_budget_cap {
            break;
        }
        text_used += cost;
        id_map.insert(node.id.as_str(), gid.clone());

        let availability = match ann_by_id.get(node.id.as_str()).map(|a| a.status) {
            Some(AnnotationStatus::TargetMissing) => "unavailable",
            Some(AnnotationStatus::Stale) => "unknown",
            Some(AnnotationStatus::Fresh | AnnotationStatus::Unbound) | None => "available",
        };
        regen_nodes.push(json!({
            "id": gid,
            "label": label,
            "availability": availability,
            "subject": {
                "kind": "engine",
                "owner": owner,
                "observation": observation,
                "native_id": native_id,
            }
        }));
    }

    let undeclared = json!({
        "availability": "unknown",
        "binding": Value::Null,
        "detail": "structural",
    });

    let mut regen_edges = Vec::new();
    for edge in &graph.edges {
        if regen_edges.len() >= MAX_REGEN_GRAPH_EDGES {
            break;
        }
        let (Some(from_gid), Some(to_gid)) =
            (id_map.get(edge.from.as_str()), id_map.get(edge.to.as_str()))
        else {
            continue;
        };
        if from_gid == to_gid {
            continue;
        }
        let edge_cost = 290 + from_gid.len() + to_gid.len();
        if text_used + edge_cost > MAX_REGEN_TEXT_BUDGET {
            break;
        }
        text_used += edge_cost;
        let relation = match edge.kind {
            EdgeKind::DependsOn | EdgeKind::Imports | EdgeKind::ReadsInput => "derivation",
            EdgeKind::ImplementsRequirement
            | EdgeKind::VerifiesRequirement
            | EdgeKind::EvidencesGoal => "policy",
            EdgeKind::DeclaredLink => "model",
            EdgeKind::Contains => "reference",
        };
        let op_name = format!("critx.repo-graph/{}", edge.kind.as_str());
        regen_edges.push(json!({
            "id": format!("e{}", regen_edges.len() + 1),
            "relation": relation,
            "from": from_gid,
            "from_port": "source",
            "to": to_gid,
            "to_port": "target",
            "prerequisites": [],
            "transformation": {
                "id": format!("rel:{}", edge.kind.as_str()),
                "operation": binding(&op_name),
                "profile": owner,
                "resources": [],
                "declared_losses": [],
                "inverse": undeclared,
                "comparator": undeclared,
                "qualification": undeclared,
            },
            "evidence": [],
        }));
    }

    json!({
        "format": "regen.graph/1",
        "id": doc_id,
        "title": format!("Repository graph: {}", graph.workspace_name),
        "layer": "engine",
        "nodes": regen_nodes,
        "edges": regen_edges,
    })
}

/// Build a multi-view `regen.diagram/1` (`urn:regen:diagram:data:1`) interactive architecture book.
///
/// Every view strictly obeys `<= 6` nodes (`< 9` schema ceiling and `<= 6` per rank) and `<= 10`
/// forward DAG edges (`< 12` schema ceiling and strictly acyclic).
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: constructs root overview plus drill-down subsystem, package, and assurance sub-views within ReGen layout budgets"
)]
pub fn build_regen_diagram_book(graph: &GraphView) -> Value {
    let book_id = sanitize_diagram_id(&format!("arch_{}", graph.workspace_name));
    let ann_by_id: BTreeMap<&str, &EvaluatedAnnotation> = graph
        .annotations
        .iter()
        .map(|a| (a.target_id.as_str(), a))
        .collect();

    let mut in_deg: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<&str, usize> = BTreeMap::new();
    for edge in &graph.edges {
        if matches!(
            edge.kind,
            EdgeKind::Imports | EdgeKind::DependsOn | EdgeKind::DeclaredLink
        ) {
            *out_deg.entry(edge.from.as_str()).or_default() += 1;
            *in_deg.entry(edge.to.as_str()).or_default() += 1;
        }
    }

    let has_assurance = graph.stats.gsn_goals > 0 || graph.stats.requirements > 0;
    let max_primary_slots = if has_assurance {
        MAX_VIEW_NODES - 1
    } else {
        MAX_VIEW_NODES
    };

    let mut root_nodes = Vec::new();
    let mut child_views = Vec::new();
    // Map root diagram node index -> set of underlying GraphView node IDs for root-level edge rollups.
    let mut root_members: Vec<BTreeSet<String>> = Vec::new();

    // 1. Add authored subsystems first (up to 3 slots).
    for (idx, sub) in graph.subsystems.iter().take(3).enumerate() {
        if root_nodes.len() >= max_primary_slots {
            break;
        }
        let sub_graph_id = sub.id.clone();
        let node_did = format!("sub_{}", idx + 1);
        let child_view_id = format!("view_sub_{}", idx + 1);

        let member_nodes: Vec<&GraphNode> = graph
            .edges
            .iter()
            .filter(|e| e.from == sub_graph_id && e.kind == EdgeKind::Contains)
            .filter_map(|e| {
                graph
                    .nodes
                    .iter()
                    .find(|n| n.id == e.to && n.kind == NodeKind::Module)
            })
            .collect();

        let mut member_ids: BTreeSet<String> = member_nodes.iter().map(|n| n.id.clone()).collect();
        member_ids.insert(sub_graph_id.clone());

        let has_child = !member_nodes.is_empty();
        if has_child {
            child_views.push(build_module_subview(
                &child_view_id,
                &format!("Subsystem: {}", sub.title),
                &sub.summary,
                &sub.invariants,
                &member_nodes,
                graph,
                &in_deg,
                &out_deg,
                &ann_by_id,
            ));
        }

        let mut node_obj = json!({
            "id": node_did,
            "label": truncate_text(&sub.title, 40),
            "technical": format!("subsystem ({} modules)", member_nodes.len()),
            "focal": idx == 0,
            "description": describe_with_invariants(&sub.summary, &sub.invariants),
            "data": {"kind": "component", "role": "boundary"}
        });
        if has_child && let Some(map) = node_obj.as_object_mut() {
            map.insert("child".into(), json!(child_view_id));
        }
        root_nodes.push(node_obj);
        root_members.push(member_ids);
    }

    // 2. Fill remaining primary slots with top packages ranked by module count + degree.
    let mut pkgs: Vec<&GraphNode> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Package)
        .collect();
    pkgs.sort_by(|a, b| {
        let count_a = graph
            .nodes
            .iter()
            .filter(|m| m.kind == NodeKind::Module && m.package.as_deref() == Some(&a.label))
            .count();
        let count_b = graph
            .nodes
            .iter()
            .filter(|m| m.kind == NodeKind::Module && m.package.as_deref() == Some(&b.label))
            .count();
        count_b.cmp(&count_a).then_with(|| a.id.cmp(&b.id))
    });

    for (idx, pkg) in pkgs.into_iter().enumerate() {
        if root_nodes.len() >= max_primary_slots {
            break;
        }
        let node_did = format!("pkg_{}", idx + 1);
        let child_view_id = format!("view_pkg_{}", idx + 1);
        let pkg_mods: Vec<&GraphNode> = graph
            .nodes
            .iter()
            .filter(|m| m.kind == NodeKind::Module && m.package.as_deref() == Some(&pkg.label))
            .collect();

        let mut member_ids: BTreeSet<String> = pkg_mods.iter().map(|m| m.id.clone()).collect();
        member_ids.insert(pkg.id.clone());

        let has_child = !pkg_mods.is_empty();
        if has_child {
            let pkg_invariants = ann_by_id
                .get(pkg.id.as_str())
                .map_or(&[][..], |a| a.invariants.as_slice());
            let pkg_desc = ann_by_id
                .get(pkg.id.as_str())
                .map(|a| a.summary.as_str())
                .or(pkg.summary.as_deref())
                .unwrap_or("Package internal hub modules and dependencies.");
            child_views.push(build_module_subview(
                &child_view_id,
                &format!("Package: {}", pkg.label),
                pkg_desc,
                pkg_invariants,
                &pkg_mods,
                graph,
                &in_deg,
                &out_deg,
                &ann_by_id,
            ));
        }

        let desc = truncate_text(
            &ann_by_id
                .get(pkg.id.as_str())
                .map(|a| describe_with_invariants(&a.summary, &a.invariants))
                .or_else(|| pkg.summary.clone())
                .unwrap_or_else(|| format!("{} modules", pkg_mods.len())),
            220,
        );

        let mut node_obj = json!({
            "id": node_did,
            "label": truncate_text(&pkg.label, 40),
            "technical": format!("{} modules", pkg_mods.len()),
            "focal": root_nodes.is_empty(),
            "description": desc,
            "data": {"kind": "component", "role": "backend"}
        });
        if has_child && let Some(map) = node_obj.as_object_mut() {
            map.insert("child".into(), json!(child_view_id));
        }
        root_nodes.push(node_obj);
        root_members.push(member_ids);
    }

    // Fallback if a workspace has standalone modules without a Cargo.toml / package.json manifest.
    if root_nodes.is_empty() {
        let all_mods: Vec<&GraphNode> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Module)
            .collect();
        if all_mods.is_empty() {
            root_nodes.push(json!({
                "id": "workspace_empty",
                "label": truncate_text(&graph.workspace_name, 40),
                "technical": "0 modules",
                "focal": true,
                "description": "Empty workspace graph.",
                "data": {"kind": "component", "role": "input"}
            }));
            root_members.push(BTreeSet::new());
        } else {
            let sub = build_module_subview(
                "overview",
                &format!("{} modules", graph.workspace_name),
                "Top modules ranked by structural centrality.",
                &[],
                &all_mods,
                graph,
                &in_deg,
                &out_deg,
                &ann_by_id,
            );
            return json!({
                "format": "regen.diagram/1",
                "id": book_id,
                "title": truncate_text(&format!("{} repository architecture", graph.workspace_name), 58),
                "description": "Deterministic code, requirement, and GSN assurance overview.",
                "root": "overview",
                "views": [sub],
            });
        }
    }

    // 3. Add Assurance & Requirements rollup node if GSN goals or requirements exist.
    if has_assurance && root_nodes.len() < MAX_VIEW_NODES {
        let assurance_ids: BTreeSet<String> = graph
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    NodeKind::GsnGoal | NodeKind::GsnSolution | NodeKind::Requirement
                )
            })
            .map(|n| n.id.clone())
            .collect();
        let assurance_view = build_assurance_subview(graph);
        let has_child = assurance_view.is_some();
        if let Some(av) = assurance_view {
            child_views.push(av);
        }
        let mut node_obj = json!({
            "id": "assurance_hub",
            "label": "Assurance and requirements",
            "technical": format!(
                "{} goals, {} solutions, {} reqs",
                graph.stats.gsn_goals, graph.stats.gsn_solutions, graph.stats.requirements
            ),
            "description": "GSN goals, SHA-256 evidence solutions, and requirement trace links.",
            "data": {"kind": "component", "role": "store"}
        });
        if has_child && let Some(map) = node_obj.as_object_mut() {
            map.insert("child".into(), json!("view_assurance"));
        }
        root_nodes.push(node_obj);
        root_members.push(assurance_ids);
    }

    // Compute forward DAG rollup edges (`i < j`) across root nodes so layout is strictly acyclic.
    let mut root_edges = Vec::new();
    for i in 0..root_nodes.len() {
        for j in (i + 1)..root_nodes.len() {
            if root_edges.len() >= MAX_VIEW_EDGES {
                break;
            }
            let (Some(set_i), Some(set_j)) = (root_members.get(i), root_members.get(j)) else {
                continue;
            };
            let forward_count = graph
                .edges
                .iter()
                .filter(|e| {
                    !matches!(e.kind, EdgeKind::Contains)
                        && set_i.contains(&e.from)
                        && set_j.contains(&e.to)
                })
                .count();
            let reverse_count = graph
                .edges
                .iter()
                .filter(|e| {
                    !matches!(e.kind, EdgeKind::Contains)
                        && set_j.contains(&e.from)
                        && set_i.contains(&e.to)
                })
                .count();
            let total = forward_count + reverse_count;
            if total > 0
                && let (Some(id_i), Some(id_j)) = (
                    root_nodes
                        .get(i)
                        .and_then(|n| n.get("id"))
                        .and_then(Value::as_str),
                    root_nodes
                        .get(j)
                        .and_then(|n| n.get("id"))
                        .and_then(Value::as_str),
                )
            {
                root_edges.push(json!({
                    "id": format!("re{}", root_edges.len() + 1),
                    "from": id_i,
                    "to": id_j,
                    "label": format!("{total} links"),
                    "relation": "dependency"
                }));
            }
        }
    }

    let mut view_notes = vec![format!(
        "Indexed `{}` packages, `{}` modules, `{}` symbols, `{}` tests, `{}` GSN goals, and `{}` edges.",
        graph.stats.packages,
        graph.stats.modules,
        graph.stats.symbols,
        graph.stats.tests,
        graph.stats.gsn_goals,
        graph.stats.edges
    )];
    if graph.stats.fresh_annotations > 0 || graph.stats.stale_annotations > 0 {
        view_notes.push(format!(
            "Overlayd annotations: `{}` fresh, `{}` stale.",
            graph.stats.fresh_annotations, graph.stats.stale_annotations
        ));
    }

    let mut views = Vec::with_capacity(1 + child_views.len());
    views.push(json!({
        "id": "overview",
        "title": truncate_text(&format!("{} system overview", graph.workspace_name), 58),
        "description": "Select a subsystem, package, or assurance hub to inspect internal modules and invariants.",
        "size": "fit",
        "layout": {"kind": "architecture", "direction": "right"},
        "nodes": root_nodes,
        "edges": root_edges,
        "notes": view_notes,
    }));
    views.extend(child_views);

    json!({
        "format": "regen.diagram/1",
        "id": book_id,
        "title": truncate_text(&format!("{} repository architecture", graph.workspace_name), 58),
        "description": "Maintained by agents and authored by humans from critx.repo-graph/2 and critx.repo-graph-overlay/1.",
        "root": "overview",
        "views": views,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "J-INTERFACE: passes precomputed degree tables and evaluated annotations without rescanning the graph"
)]
fn build_module_subview(
    view_id: &str,
    title: &str,
    description: &str,
    invariants: &[String],
    modules: &[&GraphNode],
    graph: &GraphView,
    in_deg: &BTreeMap<&str, usize>,
    out_deg: &BTreeMap<&str, usize>,
    ann_by_id: &BTreeMap<&str, &EvaluatedAnnotation>,
) -> Value {
    let mut ranked: Vec<&GraphNode> = modules.to_vec();
    ranked.sort_by(|a, b| {
        let score_a = in_deg.get(a.id.as_str()).copied().unwrap_or(0) * 2
            + out_deg.get(a.id.as_str()).copied().unwrap_or(0)
            + usize::from(ann_by_id.contains_key(a.id.as_str())) * 5;
        let score_b = in_deg.get(b.id.as_str()).copied().unwrap_or(0) * 2
            + out_deg.get(b.id.as_str()).copied().unwrap_or(0)
            + usize::from(ann_by_id.contains_key(b.id.as_str())) * 5;
        score_b.cmp(&score_a).then_with(|| a.id.cmp(&b.id))
    });
    ranked.truncate(MAX_VIEW_NODES);

    let mut nodes = Vec::with_capacity(ranked.len());
    for (idx, m) in ranked.iter().enumerate() {
        let ann = ann_by_id.get(m.id.as_str()).copied();
        let desc = truncate_text(
            &match ann {
                Some(a) => {
                    let prefix = if a.status == AnnotationStatus::Stale {
                        "[STALE NOTE] "
                    } else {
                        ""
                    };
                    format!(
                        "{prefix}{}",
                        describe_with_invariants(&a.summary, &a.invariants)
                    )
                }
                None => m
                    .summary
                    .clone()
                    .unwrap_or_else(|| m.path.clone().unwrap_or_default()),
            },
            220,
        );
        let role = if ann.is_some_and(|a| !a.invariants.is_empty()) {
            "boundary"
        } else {
            "backend"
        };
        nodes.push(json!({
            "id": format!("{view_id}_m{}", idx + 1),
            "label": truncate_text(&m.label, 40),
            "technical": format!("{} symbols", m.symbols.len()),
            "focal": idx == 0,
            "description": desc,
            "data": {"kind": "component", "role": role}
        }));
    }

    let mut edges = Vec::new();
    for i in 0..ranked.len() {
        for j in (i + 1)..ranked.len() {
            if edges.len() >= MAX_VIEW_EDGES {
                break;
            }
            let (Some(mod_i), Some(mod_j)) = (ranked.get(i), ranked.get(j)) else {
                continue;
            };
            let direct = graph.edges.iter().find(|e| {
                matches!(e.kind, EdgeKind::Imports | EdgeKind::DeclaredLink)
                    && ((e.from == mod_i.id && e.to == mod_j.id)
                        || (e.from == mod_j.id && e.to == mod_i.id))
            });
            if let Some(found) = direct {
                let label = match found.kind {
                    EdgeKind::DeclaredLink => "contract",
                    _ => "imports",
                };
                edges.push(json!({
                    "id": format!("{view_id}_e{}", edges.len() + 1),
                    "from": format!("{view_id}_m{}", i + 1),
                    "to": format!("{view_id}_m{}", j + 1),
                    "label": label,
                    "relation": "dependency"
                }));
            }
        }
    }

    let view_notes: Vec<String> = invariants
        .iter()
        .take(4)
        .map(|inv| truncate_text(&format!("Invariant: {inv}"), 220))
        .collect();

    json!({
        "id": view_id,
        "title": truncate_text(title, 58),
        "description": truncate_text(description, 160),
        "size": "fit",
        "layout": {"kind": "architecture", "direction": "down"},
        "nodes": nodes,
        "edges": edges,
        "notes": view_notes,
    })
}

fn build_assurance_subview(graph: &GraphView) -> Option<Value> {
    let mut picks: Vec<&GraphNode> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, NodeKind::GsnGoal | NodeKind::Requirement))
        .take(MAX_VIEW_NODES)
        .collect();
    if picks.is_empty() {
        picks = graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::GsnSolution)
            .take(MAX_VIEW_NODES)
            .collect();
    }
    if picks.is_empty() {
        return None;
    }

    let nodes: Vec<Value> = picks
        .iter()
        .enumerate()
        .map(|(idx, n)| {
            json!({
                "id": format!("assure_n{}", idx + 1),
                "label": truncate_text(&n.label, 40),
                "technical": n.kind.as_str(),
                "focal": idx == 0,
                "description": truncate_text(n.summary.as_deref().unwrap_or_default(), 220),
                "data": {"kind": "component", "role": "store"}
            })
        })
        .collect();

    let mut edges = Vec::new();
    for i in 0..picks.len() {
        for j in (i + 1)..picks.len() {
            if edges.len() >= MAX_VIEW_EDGES {
                break;
            }
            let (Some(ni), Some(nj)) = (picks.get(i), picks.get(j)) else {
                continue;
            };
            let linked = graph
                .edges
                .iter()
                .any(|e| (e.from == ni.id && e.to == nj.id) || (e.from == nj.id && e.to == ni.id));
            if linked {
                edges.push(json!({
                    "id": format!("assure_e{}", edges.len() + 1),
                    "from": format!("assure_n{}", i + 1),
                    "to": format!("assure_n{}", j + 1),
                    "label": "supports",
                    "relation": "reference"
                }));
            }
        }
    }

    Some(json!({
        "id": "view_assurance",
        "title": "Assurance claims and requirements",
        "description": "Top GSN goals and requirements bound directly to repository files and SHA-256 digests.",
        "size": "fit",
        "layout": {"kind": "architecture", "direction": "down"},
        "nodes": nodes,
        "edges": edges,
    }))
}

const fn node_priority(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::Subsystem => 0,
        NodeKind::Package => 1,
        NodeKind::GsnGoal => 2,
        NodeKind::GsnSolution => 3,
        NodeKind::Requirement => 4,
        NodeKind::Contract => 5,
        NodeKind::Module => 6,
        NodeKind::Test => 7,
        NodeKind::Target => 8,
        NodeKind::Asset => 9,
    }
}

fn describe_with_invariants(summary: &str, invariants: &[String]) -> String {
    if invariants.is_empty() {
        return truncate_text(summary, 200);
    }
    let joined = invariants.join("; ");
    truncate_text(&format!("{summary} — Invariants: {joined}"), 240)
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let cleaned = clean_graph_text(text);
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut out: String = cleaned.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn clean_graph_text(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn sanitize_regen_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().clamp(1, 112));
    for byte in raw.bytes() {
        if out.len() >= 112 {
            break;
        }
        if byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('_');
        }
    }
    if out.is_empty()
        || !out
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
    {
        out.insert(0, 'n');
    }
    out
}

fn sanitize_diagram_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().clamp(1, 48));
    for byte in raw.bytes() {
        if out.len() >= 48 {
            break;
        }
        if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' {
            out.push(char::from(byte));
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || !out.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        out.insert(0, 'v');
    }
    out
}

fn allocate_unique_id(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut seq = 2_usize;
    loop {
        let candidate = format!("{base}_{seq}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        seq += 1;
    }
}

fn raw_hex_sha256(bytes: &[u8]) -> String {
    let digest = sha256_hex(bytes);
    digest.as_str().trim_start_matches("sha256:").to_owned()
}

fn binding(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1.0.0",
        "sha256": raw_hex_sha256(id.as_bytes()),
    })
}

fn write_stage_json(path: &Path, doc: &Value) -> Result<(), GraphError> {
    let mut bytes = serde_json::to_vec(doc).map_err(|err| {
        GraphError::refuse(
            "stage_json_encode_failed",
            path.to_string_lossy(),
            err.to_string(),
            "retry",
        )
    })?;
    bytes.push(b'\n');
    fs::write(path, &bytes).map_err(|err| {
        GraphError::refuse(
            "stage_json_write_failed",
            path.to_string_lossy(),
            format!("cannot write {}: {err}", path.display()),
            "check disk space and write permissions",
        )
    })
}

fn write_stage_inventory(stage_dir: &Path) -> Result<usize, GraphError> {
    let mut files = BTreeMap::new();
    collect_stage_files(stage_dir, stage_dir, &mut files)?;
    let mut entries = Vec::with_capacity(files.len());
    for (rel, bytes) in &files {
        if rel == "inventory.json" {
            continue;
        }
        let key = Key::parse(rel).map_err(|err| {
            GraphError::refuse(
                "unportable_render_key",
                rel,
                format!("rendered file name {rel} is not a portable inventory key: {err}"),
                "use portable ASCII identifiers",
            )
        })?;
        entries.push(Bytes::of(key, bytes));
    }
    let count = entries.len();
    let limits = Limits::default();
    let inv = inventory_bytes(&entries, &limits).map_err(|err| {
        GraphError::refuse(
            "inventory_encode_failed",
            "inventory.json",
            err.to_string(),
            "retry",
        )
    })?;
    fs::write(stage_dir.join("inventory.json"), inv).map_err(|err| {
        GraphError::refuse(
            "inventory_write_failed",
            "inventory.json",
            format!("cannot write inventory.json: {err}"),
            "check disk space and write permissions",
        )
    })?;
    Ok(count)
}

fn collect_stage_files(
    base: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), GraphError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        GraphError::refuse(
            "stage_readdir_failed",
            dir.to_string_lossy(),
            err.to_string(),
            "verify staging permissions",
        )
    })?;
    let mut sorted: Vec<_> = entries.filter_map(Result::ok).collect();
    sorted.sort_by_key(fs::DirEntry::file_name);
    for entry in sorted {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            GraphError::refuse(
                "stage_stat_failed",
                path.to_string_lossy(),
                err.to_string(),
                "retry",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(GraphError::refuse(
                "symlink_in_render_output",
                path.to_string_lossy(),
                "symbolic links are refused inside rendered bundles",
                "inspect the regen executable",
            ));
        }
        if meta.is_dir() {
            collect_stage_files(base, &path, out)?;
        } else if meta.is_file() {
            if out.len() >= MAX_BUNDLE_FILES {
                return Err(GraphError::refuse(
                    "render_bundle_too_many_files",
                    base.to_string_lossy(),
                    format!("rendered bundle exceeds {MAX_BUNDLE_FILES} files"),
                    "reduce diagram view count",
                ));
            }
            let rel = path
                .strip_prefix(base)
                .ok()
                .and_then(|p| p.to_str())
                .map(|s| s.replace(std::path::MAIN_SEPARATOR, "/"))
                .ok_or_else(|| {
                    GraphError::refuse(
                        "non_utf8_render_file",
                        path.to_string_lossy(),
                        "rendered file path must be UTF-8",
                        "use ASCII identifiers",
                    )
                })?;
            let bytes = read_bounded_regular(&path, MAX_BUNDLE_FILE_BYTES, &rel)?;
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

fn resolve_regen_binary(
    explicit: Option<&Path>,
    root: &RepositoryRoot,
) -> Result<(PathBuf, String, &'static str), GraphError> {
    if let Some(given) = explicit {
        if !given.is_absolute() {
            return Err(GraphError::refuse(
                "relative_regen_path",
                given.to_string_lossy(),
                "--regen must be an absolute filesystem path",
                "pass an absolute path such as /usr/local/bin/regen",
            ));
        }
        let sha = verify_executable_sha256(given, "--regen")?;
        return Ok((given.to_path_buf(), sha, "cli_flag"));
    }

    let host_cfg = root.state().canonical_path().join("critx-host.json");
    if host_cfg.is_file()
        && let Ok(bytes) = read_bounded_regular(&host_cfg, 256 * 1024, "critx-host.json")
        && let Ok(doc) = parse_unique_json(&bytes)
        && let Some(cfg_str) = doc
            .pointer("/tools/regen")
            .or_else(|| doc.get("regen"))
            .and_then(Value::as_str)
    {
        let cfg_path = PathBuf::from(cfg_str);
        if cfg_path.is_absolute()
            && let Ok(sha) = verify_executable_sha256(&cfg_path, "critx-host.json")
        {
            return Ok((cfg_path, sha, "critx_host_json"));
        }
    }

    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            if !dir.is_absolute() {
                continue;
            }
            for name in regen_exe_names() {
                let cand = dir.join(name);
                if let Ok(sha) = verify_executable_sha256(&cand, "PATH") {
                    return Ok((cand, sha, "env_path"));
                }
            }
        }
    }

    Err(GraphError::refuse(
        "regen_not_found",
        "regen",
        "cannot locate a trusted regen executable on absolute PATH entries or critx-host.json",
        "install regen on an absolute PATH directory, configure tools.regen in critx-host.json, or pass --regen /abs/path/to/regen",
    ))
}

#[cfg(windows)]
const fn regen_exe_names() -> &'static [&'static str] {
    &["regen.exe", "regen"]
}

#[cfg(not(windows))]
const fn regen_exe_names() -> &'static [&'static str] {
    &["regen"]
}

fn verify_executable_sha256(path: &Path, label: &str) -> Result<String, GraphError> {
    let meta = fs::metadata(path).map_err(|err| {
        GraphError::refuse(
            "regen_stat_failed",
            label,
            format!("cannot inspect {}: {err}", path.display()),
            "verify the regen binary path exists",
        )
    })?;
    if !meta.is_file() {
        return Err(GraphError::refuse(
            "regen_not_regular_file",
            label,
            format!("{} is not a regular file", path.display()),
            "pass the path to the regen executable file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(GraphError::refuse(
                "regen_not_executable",
                label,
                format!("{} is not executable", path.display()),
                "mark the regen binary executable (chmod +x)",
            ));
        }
    }
    let max_bin = 256 * 1024 * 1024_u64;
    if meta.len() > max_bin {
        return Err(GraphError::refuse(
            "regen_binary_too_large",
            label,
            "regen executable exceeds 256 MiB bound",
            "verify the binary path",
        ));
    }
    let mut file = fs::File::open(path).map_err(|err| {
        GraphError::refuse(
            "regen_open_failed",
            label,
            format!("cannot open {}: {err}", path.display()),
            "verify read permissions on regen",
        )
    })?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0_u8; 8 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            GraphError::refuse("regen_hash_failed", label, err.to_string(), "retry")
        })?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(71);
    hex.push_str("sha256:");
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

fn run_regen(
    regen_bin: &Path,
    args: &[&str],
    cwd: &Path,
    step_name: &str,
) -> Result<(), GraphError> {
    let mut cmd = Command::new(regen_bin);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for (key, _) in std::env::vars_os() {
        if let Some(k_str) = key.to_str() {
            let upper = k_str.to_ascii_uppercase();
            if SENSITIVE_ENV_PREFIXES.iter().any(|p| upper.starts_with(p))
                || upper.ends_with("_TOKEN")
                || upper.ends_with("_SECRET")
                || upper.ends_with("_API_KEY")
            {
                cmd.env_remove(&key);
            }
        }
    }

    let mut child = cmd.spawn().map_err(|err| {
        GraphError::refuse(
            "regen_spawn_failed",
            step_name,
            format!("cannot start {step_name}: {err}"),
            "verify the regen binary is executable for this architecture",
        )
    })?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(64 * 1024 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.take(512 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(done)) => break done,
            Ok(None) => {
                if start.elapsed() >= SUBPROCESS_LIMIT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GraphError::refuse(
                        "regen_timeout",
                        step_name,
                        format!(
                            "{step_name} exceeded {}s timeout",
                            SUBPROCESS_LIMIT.as_secs()
                        ),
                        "reduce graph size or inspect regen responsiveness",
                    ));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GraphError::refuse(
                    "regen_wait_failed",
                    step_name,
                    err.to_string(),
                    "retry",
                ));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    if status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&stderr)
        .lines()
        .next()
        .filter(|s| !s.trim().is_empty())
        .map_or_else(
            || {
                String::from_utf8_lossy(&stdout)
                    .lines()
                    .next()
                    .unwrap_or("regen exited non-zero")
                    .to_owned()
            },
            str::to_owned,
        );
    Err(GraphError::refuse(
        "regen_render_failed",
        step_name,
        format!("{step_name} exited non-zero: {detail}"),
        "inspect regen-graph-input.json or repo-diagram.json compatibility with regen",
    ))
}
