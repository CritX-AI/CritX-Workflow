//! Architectural declarations. Only the one-shot importer understands v1.
use super::{
    AUTHORITY, AuthorKind, DEFAULT_OVERLAY_REL, GraphError, GraphNode, GraphOverlay,
    MAX_OVERLAY_BYTES, NodeKind, RepoGraph, commit_json, digest, invalid, protocol,
    resolve_workspace_read_path, resolve_workspace_write_path, scan,
};
use crate::RepositoryRoot;
use critx_wire::{Key, Limits, Sha256Hex};
pub use protocol::AnnotationStatus;
use protocol::{Author, BoundAnnotation, DeclaredInput, DeclaredLink, OverlaySubsystem, Relation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const LEGACY: &str = ".critx/repo-graph.forge.json";
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct EvaluatedAnnotation {
    #[serde(flatten)]
    pub note: BoundAnnotation,
    pub status: AnnotationStatus,
    pub current_sha256: Option<Sha256Hex>,
}
impl std::ops::Deref for EvaluatedAnnotation {
    type Target = BoundAnnotation;
    fn deref(&self) -> &Self::Target {
        &self.note
    }
}
impl From<AuthorKind> for Author {
    fn from(a: AuthorKind) -> Self {
        match a {
            AuthorKind::Agent => Self::Agent,
            AuthorKind::Human => Self::Human,
        }
    }
}
/// Mutation operations for `.critx/repo-graph.overlay.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(
    feature = "mcp",
    schemars(crate = "rmcp::schemars", extend("type" = "object"))
)]
pub enum OverlayOp {
    /// Create or update a logical architectural subsystem grouping path prefixes or node IDs.
    AddSubsystem {
        id: String,
        title: String,
        summary: String,
        #[serde(default)]
        invariants: Vec<String>,
        #[serde(default)]
        members: Vec<String>,
        #[serde(default)]
        closed: bool,
    },
    /// Attach or update a human/agent architectural summary and invariants on a target node.
    Annotate {
        target_id: String,
        author: AuthorKind,
        #[serde(default)]
        role: Option<String>,
        summary: String,
        #[serde(default)]
        invariants: Vec<String>,
        /// Bind the annotation to the target file's current `SHA-256` so edits mark it `stale`.
        #[serde(default = "default_true")]
        bind_sha256: bool,
    },
    /// Record an explicit architectural dependency or boundary contract between two nodes.
    Link {
        from: String,
        to: String,
        #[serde(default = "default_link_kind")]
        relation: String,
        rationale: String,
        author: AuthorKind,
    },
    /// Declare an additional input read by a target.
    Input {
        target_id: String,
        key: String,
        #[serde(default)]
        tree: bool,
        input_kind: String,
        rationale: String,
        author: AuthorKind,
    },
    /// Re-bind an existing annotation's `bound_sha256` to the target file's current `SHA-256` after review.
    VerifyNote {
        target_id: String,
        author: AuthorKind,
    },
}

const fn default_true() -> bool {
    true
}

fn default_link_kind() -> String {
    "architectural_contract".to_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyFile {
    pub format: String,
    #[serde(default)]
    pub subsystems: Vec<LegacySubsystem>,
    #[serde(default)]
    pub annotations: Vec<LegacyAnnotation>,
    #[serde(default)]
    pub links: Vec<LegacyEdge>,
}

/// Logical architectural domain grouping workspace path prefixes or node IDs.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacySubsystem {
    pub id: String,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
}

/// Architectural note or safety invariant bound to a graph node.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyAnnotation {
    pub target_id: String,
    pub author: AuthorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_sha256: Option<String>,
}

/// Custom architectural or cross-boundary relation recorded in `.critx/repo-graph.overlay.json`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub rationale: String,
    pub author: AuthorKind,
}

pub(crate) fn resolve_target_node_id(query: &str, nodes: &[GraphNode]) -> Option<String> {
    if nodes.iter().any(|n| n.id == query) {
        return Some(query.to_owned());
    }
    let with_sub = format!("subsystem:{query}");
    if nodes.iter().any(|n| n.id == with_sub) {
        return Some(with_sub);
    }
    let with_pkg = format!("pkg:{query}");
    if nodes.iter().any(|n| n.id == with_pkg) {
        return Some(with_pkg);
    }
    nodes
        .iter()
        .find(|n| {
            matches!(
                n.kind,
                NodeKind::Module | NodeKind::Contract | NodeKind::Package
            ) && n.path.as_deref() == Some(query)
        })
        .or_else(|| nodes.iter().find(|n| n.path.as_deref() == Some(query)))
        .map(|n| n.id.clone())
}

fn validate_slug(id: &str, what: &str) -> Result<(), GraphError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok {
        return Err(GraphError::refuse(
            "invalid_identifier",
            what,
            format!("{what} must be 1..=64 ASCII letters, digits, '-' or '_'"),
            "choose a portable slug identifier",
        ));
    }
    Ok(())
}

fn empty(graph: &RepoGraph) -> GraphOverlay {
    GraphOverlay {
        format: GraphOverlay::FORMAT.into(),
        workspace_id: graph.workspace_id.clone(),
        subsystems: vec![],
        annotations: vec![],
        links: vec![],
        inputs: vec![],
        authority_boundary: AUTHORITY,
    }
}

fn aliases(graph: &RepoGraph) -> BTreeMap<String, BTreeSet<String>> {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for n in &graph.nodes {
        let mut add = |name: String| {
            names.entry(name).or_default().insert(n.id.clone());
        };
        add(n.id.clone());
        if n.kind == NodeKind::Package {
            add(format!("pkg:{}", n.label));
            add(n.label.clone());
        }
        if let Some(b) = &n.source {
            let key = b.key.as_str();
            match n.kind {
                NodeKind::Module | NodeKind::Contract | NodeKind::Package | NodeKind::Asset => {
                    add(key.into());
                    add(format!(
                        "{}:{key}",
                        if n.kind == NodeKind::Module {
                            "mod"
                        } else {
                            "contract"
                        }
                    ));
                }
                NodeKind::Test => {
                    add(format!("test:{key}#{}", n.label));
                    if let Some(line) = n.line {
                        add(format!("test:{key}#{}@{line}", n.label));
                    }
                }
                _ => {}
            }
        }
    }
    names
}

type Names = BTreeMap<String, BTreeSet<String>>;

fn one(names: &Names, name: &str) -> Result<String, GraphError> {
    names
        .get(name)
        .filter(|v| v.len() == 1)
        .and_then(|v| v.first())
        .cloned()
        .ok_or_else(|| {
            GraphError::refuse(
                "unknown_target_node",
                name,
                format!("missing or ambiguous member {name}"),
                "select an exact node ID from repo-graph query",
            )
        })
}
fn members(graph: &RepoGraph, names: &Names, raw: &[String]) -> Result<Vec<String>, GraphError> {
    let mut result = BTreeSet::new();
    for m in raw {
        if names.contains_key(m) {
            result.insert(one(names, m)?);
            continue;
        }
        let prefix = format!("{}/", m.trim_end_matches('/'));
        let mut found = false;
        for n in &graph.nodes {
            if n.source
                .as_ref()
                .is_some_and(|s| s.key.as_str().starts_with(&prefix))
            {
                result.insert(n.id.clone());
                found = true;
            }
        }
        if !found {
            return Err(invalid(format!("unresolved member {m}")));
        }
    }
    Ok(result.into_iter().collect())
}
fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}
fn relation(s: &str) -> Result<Relation, GraphError> {
    serde_json::from_value(json!(s))
        .map_err(|error| invalid(format!("unsupported declaration relation {s} ({error})")))
}
fn sort(data: &mut GraphOverlay) {
    data.subsystems.sort_by(|a, b| a.id.cmp(&b.id));
    data.annotations.sort_by(|a, b| a.id.cmp(&b.id));
    data.links.sort_by(|a, b| a.id.cmp(&b.id));
    data.inputs.sort_by(|a, b| a.id.cmp(&b.id));
}

/// Convert one legacy architectural overlay against a fixed observation.
///
/// # Errors
/// Rejects ambiguous names, positional objects, unsupported forms and invalid joins.
pub fn upgrade(bytes: &[u8], graph: &RepoGraph) -> Result<GraphOverlay, GraphError> {
    if bytes.len() as u64 > MAX_OVERLAY_BYTES {
        return Err(invalid(LEGACY));
    }
    let doc = critx_wire::parse_unique_json(bytes).map_err(invalid)?;
    if !doc.is_object()
        || ["annotations", "subsystems", "links"].iter().any(|k| {
            doc.get(k).and_then(Value::as_array).is_some_and(|rows| {
                rows.iter().any(|row| {
                    !row.is_object() || row.get("author").is_some_and(|a| !a.is_string())
                })
            })
        })
    {
        return Err(invalid("expected named legacy declarations"));
    }
    let old: LegacyFile = serde_json::from_value(doc).map_err(invalid)?;
    if !matches!(
        old.format.as_str(),
        "critx.repo-graph-forge/1" | "critx.repo-forge/1"
    ) {
        return Err(invalid(old.format));
    }
    let mut names = aliases(graph);
    let mut data = empty(graph);
    for s in &old.subsystems {
        let id = format!("subsystem:{}", s.id);
        for name in [&s.id, &id] {
            names.entry(name.clone()).or_default().insert(id.clone());
        }
    }
    for s in old.subsystems {
        data.subsystems.push(OverlaySubsystem {
            id: format!("subsystem:{}", s.id),
            title: s.title,
            summary: s.summary,
            members: members(graph, &names, &s.members)?,
            invariants: sorted(s.invariants),
            closed: false,
        });
    }
    let mut occurrences = BTreeMap::new();
    for n in old.annotations {
        let pin = digest(&n)?;
        let occurrence = occurrences.entry(pin.clone()).or_insert(0_u32);
        *occurrence += 1;
        let target_id = if names.contains_key(&n.target_id) {
            one(&names, &n.target_id)?
        } else {
            super::view::stable_id(&n.target_id)
        };
        data.annotations.push(BoundAnnotation {
            id: format!("note:{pin}:{occurrence}"),
            target_id,
            author: n.author.into(),
            role: n.role,
            summary: n.summary,
            invariants: sorted(n.invariants),
            bound_sha256: n
                .bound_sha256
                .as_deref()
                .map(|s| Sha256Hex::parse(s.strip_prefix("sha256:").unwrap_or(s)))
                .transpose()
                .map_err(invalid)?,
            citations: vec![],
        });
    }
    for (i, l) in old.links.into_iter().enumerate() {
        data.links.push(DeclaredLink {
            id: format!("link:{}:{i}", digest(&l)?),
            from: one(&names, &l.from)?,
            to: one(&names, &l.to)?,
            relation: relation(&l.kind)?,
            rationale: l.rationale,
            author: l.author.into(),
        });
    }
    sort(&mut data);
    protocol::resolve(graph, Some(&data)).map_err(invalid)?;
    Ok(data)
}

pub(crate) fn load_overlay(
    root: &RepositoryRoot,
    graph: &RepoGraph,
) -> Result<Option<GraphOverlay>, GraphError> {
    let path = resolve_workspace_read_path(root.state(), DEFAULT_OVERLAY_REL)?;
    let legacy = resolve_workspace_read_path(root.state(), LEGACY)?;
    let saved = if path.exists() {
        Some(
            GraphOverlay::decode(
                &scan::read_bounded_regular(&path, MAX_OVERLAY_BYTES, DEFAULT_OVERLAY_REL)?,
                &Limits::default(),
            )
            .map_err(invalid)?,
        )
    } else {
        None
    };
    if !legacy.exists() {
        return Ok(saved);
    }
    let bytes = scan::read_bounded_regular(&legacy, MAX_OVERLAY_BYTES, LEGACY)?;
    let marker = ".critx/cache/overlay-upgrade.sha256";
    let pin = critx_wire::sha256_hex(&bytes);
    if saved.is_some() {
        let receipt = resolve_workspace_read_path(root.state(), marker)?;
        if receipt.is_file()
            && scan::read_bounded_regular(&receipt, 64, marker)? == pin.as_str().as_bytes()
        {
            return Ok(saved);
        }
        return Err(invalid(format!(
            "conflicting declarations at {LEGACY} and {DEFAULT_OVERLAY_REL}"
        )));
    }
    let data = upgrade(&bytes, graph)?;
    let body = data.encode().map_err(invalid)?;
    if root.read_only {
        return Ok(Some(data));
    }
    commit_json(
        &resolve_workspace_write_path(root, marker)?,
        pin.as_str().as_bytes(),
    )?;
    commit_json(
        &resolve_workspace_write_path(root, DEFAULT_OVERLAY_REL)?,
        &body,
    )?;
    Ok(Some(data))
}

pub(crate) fn apply_overlay_op(root: &RepositoryRoot, op: &OverlayOp) -> Result<Value, GraphError> {
    let path = resolve_workspace_read_path(root.state(), super::DEFAULT_GRAPH_REL)?;
    let roots = if path.exists() {
        super::load_or_build_graph(root, None)?.include_roots
    } else {
        vec![]
    };
    let graph = scan::observe(root, &roots)?;
    let mut data = load_overlay(root, &graph)?.unwrap_or_else(|| empty(&graph));
    let (change, bind) = mutate(&graph, &mut data, op)?;
    refresh(&graph, &mut data, bind)?;
    let bytes = data.encode().map_err(invalid)?;
    commit_json(
        &resolve_workspace_write_path(root, DEFAULT_OVERLAY_REL)?,
        &bytes,
    )?;
    if path.exists() {
        commit_json(&path, &graph.encode().map_err(invalid)?)?;
    }
    Ok(
        json!({"overlay_file":DEFAULT_OVERLAY_REL,"change":change,"subsystems":data.subsystems.len(),"annotations":data.annotations.len(),"links":data.links.len(),"inputs":data.inputs.len()}),
    )
}

fn refresh(
    graph: &RepoGraph,
    data: &mut GraphOverlay,
    bind: Option<String>,
) -> Result<(), GraphError> {
    sort(data);
    let view = protocol::resolve(graph, Some(data)).map_err(invalid)?;
    if let Some(id) = bind {
        let hashes = view.current_digests().clone();
        let note = data
            .annotations
            .iter()
            .find(|n| n.id == id)
            .ok_or_else(|| invalid(&id))?;
        let current = hashes
            .get(note.target_id.as_str())
            .ok_or_else(|| invalid(&note.target_id))?
            .clone();
        if let Some(note) = data.annotations.iter_mut().find(|n| n.id == id) {
            note.bound_sha256 = Some(current);
        }
    }
    Ok(())
}

fn mutate(
    graph: &RepoGraph,
    data: &mut GraphOverlay,
    op: &OverlayOp,
) -> Result<(Value, Option<String>), GraphError> {
    let names = overlay_names(graph, data);
    let mut bind = None;
    let change = match op {
        OverlayOp::AddSubsystem {
            id,
            title,
            summary,
            invariants,
            members: raw,
            closed,
        } => {
            let (id, members) = group_members(graph, &names, id, raw)?;
            data.subsystems.retain(|s| s.id != id);
            data.subsystems.push(OverlaySubsystem {
                id: id.clone(),
                title: title.clone(),
                summary: summary.clone(),
                members,
                invariants: sorted(invariants.clone()),
                closed: *closed,
            });
            json!({"updated":"subsystem","id":id})
        }
        OverlayOp::Annotate {
            target_id,
            author,
            role,
            summary,
            invariants,
            bind_sha256,
        } => {
            let target_id = one(&names, target_id)?;
            let id = format!("note:{}", digest(&(&target_id, author, role))?);
            let citations = data
                .annotations
                .iter()
                .find(|n| n.id == id)
                .map_or_else(Vec::new, |n| n.citations.clone());
            data.annotations.retain(|n| n.id != id);
            data.annotations.push(BoundAnnotation {
                id: id.clone(),
                target_id: target_id.clone(),
                author: (*author).into(),
                role: role.clone(),
                summary: summary.clone(),
                invariants: sorted(invariants.clone()),
                bound_sha256: None,
                citations,
            });
            if *bind_sha256 {
                bind = Some(id.clone());
            }
            json!({"updated":"annotation","id":id,"target_id":target_id})
        }
        OverlayOp::VerifyNote { target_id, author } => {
            let note = select_note(data, &names, target_id)?;
            note.author = (*author).into();
            bind = Some(note.id.clone());
            json!({"updated":"verified_note","id":note.id})
        }
        OverlayOp::Link {
            from,
            to,
            relation: kind,
            rationale,
            author,
        } => {
            let id = declare_link(data, &names, from, to, kind, rationale, *author)?;
            json!({"updated":"link","id":id})
        }
        OverlayOp::Input {
            target_id,
            key,
            tree,
            input_kind,
            rationale,
            author,
        } => {
            let target_id = one(&names, target_id)?;
            let id = format!("input:{}", digest(&(&target_id, key, tree, input_kind))?);
            data.inputs.retain(|i| i.id != id);
            data.inputs.push(DeclaredInput {
                id: id.clone(),
                target_id,
                key: Key::parse(key).map_err(invalid)?,
                tree: *tree,
                kind: serde_json::from_value(json!(input_kind)).map_err(invalid)?,
                rationale: rationale.clone(),
                author: (*author).into(),
            });
            json!({"updated":"input","id":id})
        }
    };
    Ok((change, bind))
}

fn overlay_names(graph: &RepoGraph, data: &GraphOverlay) -> Names {
    let mut names = aliases(graph);
    for s in &data.subsystems {
        names.entry(s.id.clone()).or_default().insert(s.id.clone());
        if let Some(short) = s.id.strip_prefix("subsystem:") {
            names.entry(short.into()).or_default().insert(s.id.clone());
        }
    }
    names
}

fn select_note<'a>(
    data: &'a mut GraphOverlay,
    names: &Names,
    target_id: &str,
) -> Result<&'a mut BoundAnnotation, GraphError> {
    let target = one(names, target_id).ok();
    let mut matching = data
        .annotations
        .iter_mut()
        .filter(|n| n.id == target_id || Some(&n.target_id) == target.as_ref());
    let note = matching.next().ok_or_else(|| invalid(target_id))?;
    if matching.next().is_some() {
        return Err(invalid("ambiguous annotation, use its note ID"));
    }
    Ok(note)
}

fn group_members(
    graph: &RepoGraph,
    names: &Names,
    id: &str,
    raw: &[String],
) -> Result<(String, Vec<String>), GraphError> {
    validate_slug(id, "subsystem id")?;
    let id = format!("subsystem:{id}");
    let members = members(graph, names, raw)?;
    Ok((id, members))
}

fn declare_link(
    data: &mut GraphOverlay,
    names: &Names,
    from: &str,
    to: &str,
    kind: &str,
    rationale: &str,
    author: AuthorKind,
) -> Result<String, GraphError> {
    let (from, to) = (one(names, from)?, one(names, to)?);
    let id = format!("link:{}", digest(&(&from, &to, kind))?);
    data.links.retain(|l| l.id != id);
    data.links.push(DeclaredLink {
        id: id.clone(),
        from,
        to,
        relation: relation(kind)?,
        rationale: rationale.to_owned(),
        author: author.into(),
    });
    Ok(id)
}

#[cfg(test)]
#[test]
fn input_alias_updates_the_canonical_record() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    std::fs::create_dir(tmp.path().join("src"))?;
    std::fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )?;
    std::fs::write(tmp.path().join("src/lib.rs"), "")?;
    let root = RepositoryRoot::open_absolute(tmp.path())?;
    let graph = scan::build_graph(&root)?.observed;
    let mut overlay = empty(&graph);
    let canonical = one(&aliases(&graph), "src/lib.rs")?;
    for (target_id, rationale) in [
        ("src/lib.rs".to_owned(), "first"),
        (canonical.clone(), "updated"),
    ] {
        mutate(
            &graph,
            &mut overlay,
            &OverlayOp::Input {
                target_id,
                key: "Cargo.toml".into(),
                tree: false,
                input_kind: "runtime".into(),
                rationale: rationale.into(),
                author: AuthorKind::Agent,
            },
        )?;
    }
    assert_eq!(overlay.inputs.len(), 1);
    let input = overlay.inputs.first().ok_or("missing input")?;
    assert_eq!(input.target_id, canonical);
    assert_eq!(input.rationale, "updated");
    Ok(())
}
