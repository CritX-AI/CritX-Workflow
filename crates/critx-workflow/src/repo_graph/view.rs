//! A non-serializable projection of the two validated originals for search and rendering.
use super::{
    EdgeKind, GraphEdge, GraphError, GraphNode, GraphOverlay, GraphStats, NodeKind, RepoGraph,
    SymbolEntry, invalid, overlay::EvaluatedAnnotation, protocol,
};
use protocol::{AnnotationStatus, Origin, OverlaySubsystem};
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct GraphView {
    pub observed: RepoGraph,
    pub overlay: Option<GraphOverlay>,
    pub workspace_name: String,
    pub include_roots: Vec<String>,
    pub stats: GraphStats,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub subsystems: Vec<OverlaySubsystem>,
    pub annotations: Vec<EvaluatedAnnotation>,
}

// Reserve a digest namespace for keys that cannot be represented literally.
// The Protocol index also rejects collisions between logical identifiers.
pub(super) fn stable_id(key: &str) -> String {
    let id = key.replace(['/', '#', '@'], ":");
    if id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
    {
        id
    } else {
        format!("id:{}", critx_wire::sha256_hex(key.as_bytes()))
    }
}

pub(super) fn edge(
    from: &str,
    to: &str,
    kind: EdgeKind,
    detail: Option<String>,
) -> Result<GraphEdge, GraphError> {
    let mut row = GraphEdge {
        id: String::new(),
        from: from.into(),
        to: to.into(),
        kind,
        detail,
    };
    row.id = row.derived_id().map_err(invalid)?;
    Ok(row)
}

impl GraphView {
    /// Resolve observed and declared relationships without changing either original.
    ///
    /// # Errors
    /// Invalid records, unknown members and inconsistent joins are refused.
    pub fn new(observed: RepoGraph, overlay: Option<GraphOverlay>) -> Result<Self, GraphError> {
        let view = protocol::resolve(&observed, overlay.as_ref()).map_err(invalid)?;
        let mut nodes = observations(&observed);
        let mut annotations = Vec::new();
        let mut subsystems = Vec::new();
        if let Some(data) = &overlay {
            subsystems.clone_from(&data.subsystems);
            for s in &subsystems {
                nodes.push(GraphNode {
                    id: s.id.clone(),
                    kind: NodeKind::Subsystem,
                    label: s.title.clone(),
                    summary: Some(s.summary.clone()),
                    path: None,
                    line: None,
                    package: None,
                    language: None,
                    byte_len: None,
                    sha256: None,
                    symbols: vec![],
                });
            }
            for note in &data.annotations {
                annotations.push(EvaluatedAnnotation {
                    note: note.clone(),
                    status: *view
                        .annotations()
                        .get(note.id.as_str())
                        .ok_or_else(|| invalid(&note.id))?,
                    current_sha256: view.current_digests().get(note.target_id.as_str()).cloned(),
                });
            }
        }
        let mut edges = Vec::with_capacity(view.relations().len());
        for r in view.relations() {
            let detail = match r.origin {
                Origin::Observed(e) => {
                    edges.push(e.clone());
                    continue;
                }
                Origin::Membership(_) => None,
                Origin::Binding(b) => Some(format!("{:?}", b.kind)),
                Origin::Declaration(d) => Some(d.id.clone()),
                Origin::Link(l) => Some(format!("{:?}: {}", l.relation, l.rationale)),
            };
            edges.push(edge(r.from, r.to, r.kind, detail)?);
        }
        edges.sort_by(|a, b| a.identity().cmp(&b.identity()));
        edges.dedup();
        let stats = statistics(
            &nodes,
            &edges,
            &annotations,
            subsystems.len(),
            protocol::trace(&view).stale_overlay_notes,
        );
        Ok(Self {
            workspace_name: observed.workspace_id.clone(),
            include_roots: observed
                .include_roots
                .iter()
                .map(ToString::to_string)
                .collect(),
            observed,
            overlay,
            stats,
            nodes,
            edges,
            subsystems,
            annotations,
        })
    }
}

fn statistics(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    annotations: &[EvaluatedAnnotation],
    subsystems: usize,
    stale_annotations: usize,
) -> GraphStats {
    let count = |kind| nodes.iter().filter(|n| n.kind == kind).count();
    GraphStats {
        packages: count(NodeKind::Package),
        modules: count(NodeKind::Module),
        contracts: count(NodeKind::Contract),
        requirements: count(NodeKind::Requirement),
        symbols: nodes.iter().map(|n| n.symbols.len()).sum(),
        tests: count(NodeKind::Test).max(
            nodes
                .iter()
                .flat_map(|n| &n.symbols)
                .filter(|s| s.kind == "test")
                .count(),
        ),
        gsn_goals: count(NodeKind::GsnGoal),
        gsn_solutions: count(NodeKind::GsnSolution),
        subsystems,
        edges: edges.len(),
        fresh_annotations: annotations
            .iter()
            .filter(|a| a.status == AnnotationStatus::Fresh)
            .count(),
        stale_annotations,
    }
}

fn observations(observed: &RepoGraph) -> Vec<GraphNode> {
    let packages: BTreeMap<_, _> = observed
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Package)
        .map(|n| (&n.id, &n.label))
        .collect();
    observed
        .nodes
        .iter()
        .map(|n| GraphNode {
            id: n.id.clone(),
            kind: n.kind,
            label: n.label.clone(),
            path: n.source.as_ref().map(|s| s.key.to_string()),
            line: n.line.and_then(|l| usize::try_from(l).ok()),
            language: n.language.clone(),
            package: n
                .package
                .as_ref()
                .and_then(|id| packages.get(id))
                .map(|s| (*s).clone()),
            byte_len: n.source.as_ref().map(|s| s.byte_len),
            sha256: n.source.as_ref().map(|s| s.sha256.to_string()),
            summary: n.summary.clone(),
            symbols: n
                .symbols
                .iter()
                .map(|s| SymbolEntry {
                    name: s.name.clone(),
                    kind: s.kind.clone(),
                    line: usize::try_from(s.line).unwrap_or(usize::MAX),
                })
                .collect(),
        })
        .collect()
}
