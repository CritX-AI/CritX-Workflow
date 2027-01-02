//! Observed repository graph, architectural overlay and bounded projections.
pub mod brief;
pub mod fence;
pub(crate) mod impact;
pub(crate) mod snapshot;
mod structural;
mod targets;
mod view;
pub mod worktree;
use critx_protocol::repo_graph as protocol;
pub use critx_protocol::repo_graph::{
    EdgeKind, GRAPH_OVERLAY_FORMAT as OVERLAY_RECORD_FORMAT, GraphEdge, GraphOverlay, NodeKind,
    REPO_GRAPH_FORMAT as GRAPH_RECORD_FORMAT, RepoGraph,
};
pub use view::GraphView;
pub mod overlay;
pub mod query;
pub mod render;
mod sbom;
pub mod scan;

use crate::{RepositoryRoot, terminal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Default workspace-relative location of the built repository graph.
pub const DEFAULT_GRAPH_REL: &str = ".critx/repo-graph.json";
/// Default workspace-relative location of the authored architectural overlay.
pub const DEFAULT_OVERLAY_REL: &str = ".critx/repo-graph.overlay.json";

pub(crate) const MAX_GRAPH_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_OVERLAY_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) trait NodeLabel {
    fn as_str(&self) -> &'static str;
    fn parse(name: &str) -> Option<NodeKind>;
}
impl NodeLabel for NodeKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Target => "target",
            Self::Package => "package",
            Self::Module => "module",
            Self::Test => "test",
            Self::Contract => "contract",
            Self::Requirement => "requirement",
            Self::GsnGoal => "gsn_goal",
            Self::GsnSolution => "gsn_solution",
            Self::Subsystem => "subsystem",
        }
    }

    /// Parse a lowercase node kind filter.
    fn parse(name: &str) -> Option<Self> {
        match name {
            "asset" => Some(Self::Asset),
            "target" => Some(Self::Target),
            "package" => Some(Self::Package),
            "module" => Some(Self::Module),
            "test" => Some(Self::Test),
            "contract" => Some(Self::Contract),
            "requirement" => Some(Self::Requirement),
            "gsn_goal" => Some(Self::GsnGoal),
            "gsn_solution" => Some(Self::GsnSolution),
            "subsystem" => Some(Self::Subsystem),
            _ => None,
        }
    }
}

pub(crate) trait EdgeLabel {
    fn as_str(&self) -> &'static str;
}
impl EdgeLabel for EdgeKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::ReadsInput => "reads_input",
            Self::DependsOn => "depends_on",
            Self::Contains => "contains",
            Self::Imports => "imports",
            Self::ImplementsRequirement => "implements_requirement",
            Self::VerifiesRequirement => "verifies_requirement",
            Self::EvidencesGoal => "evidences_goal",
            Self::DeclaredLink => "declared_link",
        }
    }
}

/// A source symbol extracted from a module with 1-based line provenance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SymbolEntry {
    pub name: String,
    pub kind: String,
    pub line: usize,
}

/// One typed vertex in `critx.repo-graph/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<SymbolEntry>,
}

/// Summary statistics for `critx.repo-graph/2`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct GraphStats {
    pub packages: usize,
    pub modules: usize,
    pub symbols: usize,
    pub tests: usize,
    pub contracts: usize,
    pub requirements: usize,
    pub gsn_goals: usize,
    pub gsn_solutions: usize,
    pub subsystems: usize,
    pub edges: usize,
    pub fresh_annotations: usize,
    pub stale_annotations: usize,
}

/// Provenance of a authored architectural note or link.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars"))]
pub enum AuthorKind {
    Human,
    Agent,
}

/// Structured failure returned by repository graph operations.
#[derive(Debug)]
pub struct GraphError {
    pub(crate) details: Box<Value>,
    pub code: &'static str,
    pub location: String,
    pub message: String,
    pub next: String,
    pub exit_code: u8,
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} ({})", self.code, self.message, self.location)
    }
}

impl std::error::Error for GraphError {}

impl GraphError {
    pub(crate) fn refuse(
        code: &'static str,
        location: impl Into<String>,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Self {
        Self {
            code,
            location: location.into(),
            message: message.into(),
            next: next.into(),
            details: Box::default(),
            exit_code: 2,
        }
    }

    pub(crate) fn drift(
        code: &'static str,
        location: impl Into<String>,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Self {
        Self {
            code,
            location: location.into(),
            message: message.into(),
            next: next.into(),
            details: Box::default(),
            exit_code: 1,
        }
    }
}

/// Unified request accepted by both `critx-workflow repo-graph` and `critx_repo_graph`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(
    feature = "mcp",
    schemars(crate = "rmcp::schemars", extend("type" = "object"))
)]
pub enum RepoGraphRequest {
    /// Assign writes and reads in worker waves. Supply tasks inline.
    Partition {
        base: String,
        #[cfg_attr(feature = "mcp", schemars(length(min = 1, max = 256)))]
        tasks: Vec<worktree::Task>,
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(range(min = 1, max = 32)))]
        workers: Option<usize>,
    },
    /// Compare distinct committed revisions descended from base. Worktree paths are CLI-only.
    MergePlan {
        base: String,
        #[cfg_attr(feature = "mcp", schemars(length(min = 2, max = 32)))]
        worktrees: Vec<String>,
    },
    /// Compare the structure and architectural boundaries of two revisions.
    Diff { base: String, merged: String },
    /// Project the orientation record, using the same focus on CLI and MCP.
    Brief {
        #[serde(default)]
        focus: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(extend("enum" = ["json", "markdown", "terminal", null])))]
        format: Option<String>,
    },
    /// Scan the workspace, merge `.critx/repo-graph.overlay.json`, and optionally render `ReGen` HTML/SVG views.
    Build {
        /// Workspace directories to scan. An empty list selects the whole workspace.
        #[serde(default)]
        include_roots: Vec<String>,
        /// Workspace-relative destination for `critx.repo-graph/2` (defaults to `.critx/repo-graph.json`).
        #[serde(default)]
        output: Option<String>,
        /// Fresh directory for the graph ledger, architecture, repository sizes and SBOM.
        #[serde(default)]
        render_dir: Option<String>,
        /// Optional absolute `regen` executable path (CLI only; refused over MCP).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(skip))]
        regen: Option<String>,
    },
    /// Inventory reachable dependencies and local license evidence offline.
    Sbom {
        #[serde(default)]
        include_roots: Vec<String>,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        include_dev: bool,
    },
    /// Return a compact architectural digest of packages, subsystems, central hubs, coverage, and stale notes.
    Overview {
        /// Optional package or subsystem ID to zoom into.
        #[serde(default)]
        focus: Option<String>,
        /// Optional workspace-relative graph file (rebuilds in memory when absent).
        #[serde(default)]
        graph: Option<String>,
        /// Optional workspace-relative `critx.test-discovery/1` JSON manifest to summarize discovered vs. skipped test suites.
        #[serde(default)]
        discovery: Option<String>,
        /// Optional workspace-relative `critx.examination/1` JSON artifact to summarize obligation outcomes.
        #[serde(default)]
        examination: Option<String>,
    },
    /// Search symbols, modules, requirements, `GSN` nodes and notes by term, node or kind.
    #[cfg_attr(feature = "mcp", schemars(extend("anyOf" = [
        {"required":["term"],"properties":{"term":{"type":"string"}}},
        {"required":["node"],"properties":{"node":{"type":"string"}}},
        {"required":["kind"],"properties":{"kind":{"type":"string"}}}
    ])))]
    Query {
        /// Substring or identifier query across IDs, paths, symbols, statements, and authored notes.
        #[serde(default)]
        term: Option<String>,
        /// Exact node ID to inspect.
        #[serde(default)]
        node: Option<String>,
        /// Optional node kind filter (`package`, `module`, `test`, `contract`, `requirement`, `gsn_goal`, `gsn_solution`, `subsystem`).
        #[serde(default)]
        kind: Option<String>,
        /// Hop radius for incoming/outgoing neighbor expansion (`0..=4`, default `1`).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(range(max = 4)))]
        neighbors: Option<usize>,
        /// Maximum matched items to return (`1..=100`, default `20`).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(range(min = 1, max = 100)))]
        limit: Option<usize>,
        /// Optional workspace-relative graph file.
        #[serde(default)]
        graph: Option<String>,
    },
    /// Trace dependent modules, tests, requirements, `GSN` claims and invariants for `changed` or `git_diff`.
    #[cfg_attr(feature = "mcp", schemars(extend("anyOf" = [
        {"required":["changed"],"properties":{"changed":{"minItems":1}}},
        {"required":["git_diff"],"properties":{"git_diff":{"const":true}}}
    ])))]
    Impact {
        /// Workspace-relative changed file paths or node IDs.
        #[serde(default)]
        changed: Vec<String>,
        /// Also include files modified in `git diff` against `base` (or `HEAD`).
        #[serde(default)]
        git_diff: bool,
        /// Optional Git revision for `git_diff`.
        #[serde(default)]
        base: Option<String>,
        /// Optional workspace-relative graph file.
        #[serde(default)]
        graph: Option<String>,
    },
    /// Find the shortest directed dependency or trace path between two nodes.
    Path {
        /// Source node ID.
        from: String,
        /// Target node ID.
        to: String,
        /// Maximum hops (`1..=16`, default `8`).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(range(min = 1, max = 16)))]
        max_hops: Option<usize>,
        /// Optional workspace-relative graph file.
        #[serde(default)]
        graph: Option<String>,
    },
    /// Co-maintain human and agent architectural subsystems, invariants, annotations, and links in `.critx/repo-graph.overlay.json`.
    Overlay {
        /// Select `add_subsystem`, `annotate`, `link`, `input` or `verify_note` with `op.kind`.
        op: overlay::OverlayOp,
    },
    /// Verify `.critx/repo-graph.json` and `.critx/repo-graph.overlay.json` against current working-tree `SHA-256` digests.
    Check {
        /// Optional workspace-relative graph file.
        #[serde(default)]
        graph: Option<String>,
    },
}

/// Completed outcome envelope for CLI and MCP callers.
#[derive(Clone, Debug)]
pub struct RepoGraphOutcome {
    pub record: Value,
    pub exit_code: u8,
}

impl RepoGraphRequest {
    /// Decode one bounded, unique-key operation without dispatching it.
    ///
    /// # Errors
    /// Malformed, excessive and unknown request fields are refused.
    pub fn decode(bytes: &[u8]) -> Result<Self, GraphError> {
        if bytes.len() > 1024 * 1024 {
            return Err(invalid("request exceeds 1 MiB"));
        }
        let v = critx_wire::parse_unique_json(bytes).map_err(invalid)?;
        serde_json::from_value(v).map_err(invalid)
    }

    /// Stable command label for structured responses.
    #[must_use]
    pub const fn command_name(&self) -> &'static str {
        match self {
            Self::Partition { .. } => "repo-graph-partition",
            Self::MergePlan { .. } => "repo-graph-merge-plan",
            Self::Diff { .. } => "repo-graph-diff",
            Self::Brief { .. } => "repo-graph-brief",
            Self::Build { .. } => "repo-graph-build",
            Self::Sbom { .. } => "repo-graph-sbom",
            Self::Overview { .. } => "repo-graph-overview",
            Self::Query { .. } => "repo-graph-query",
            Self::Impact { .. } => "repo-graph-impact",
            Self::Path { .. } => "repo-graph-path",
            Self::Overlay { .. } => "repo-graph-overlay",
            Self::Check { .. } => "repo-graph-check",
        }
    }
}

/// Execute a repository graph request against `root`.
///
/// When `from_mcp` is `true`, untrusted `--regen` executable overrides and paths escaping `root`
/// are refused fail-closed (`AoU-6`).
#[must_use]
pub fn execute(
    root: &RepositoryRoot,
    request: &RepoGraphRequest,
    from_mcp: bool,
) -> RepoGraphOutcome {
    let command = request.command_name();
    match dispatch(root, request, from_mcp) {
        Ok((result, exit_code)) => RepoGraphOutcome {
            record: Value::Object(serde_json::Map::from_iter([
                ("ok".to_owned(), (exit_code == 0).into()),
                ("command".to_owned(), command.into()),
                ("result".to_owned(), result),
            ])),
            exit_code,
        },
        Err(err) => err.outcome(command),
    }
}

impl GraphError {
    /// Preserve typed diagnostics for failures before and during graph dispatch.
    #[must_use]
    pub fn outcome(self, command: &str) -> RepoGraphOutcome {
        let mut error = match *self.details {
            Value::Object(fields) => fields,
            _ => serde_json::Map::new(),
        };
        error.insert("code".into(), self.code.into());
        error.insert("where".into(), terminal::line(self.location).into());
        error.insert("message".into(), terminal::line(self.message).into());
        error.insert("next".into(), terminal::line(self.next).into());
        RepoGraphOutcome {
            record: json!({"ok":false,"command":command,"error":error}),
            exit_code: self.exit_code,
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: routes all repository graph requests across CLI and MCP trust boundaries"
)]
fn dispatch(
    root: &RepositoryRoot,
    request: &RepoGraphRequest,
    from_mcp: bool,
) -> Result<(Value, u8), GraphError> {
    if serde_json::to_vec(request).map_err(invalid)?.len() > 1024 * 1024 {
        return Err(invalid("request exceeds 1 MiB"));
    }
    match request {
        RepoGraphRequest::Partition {
            base,
            tasks,
            workers,
        } => worktree::partition(root, base, tasks, *workers),
        RepoGraphRequest::MergePlan { base, worktrees } => {
            worktree::plan(root, base, worktrees, from_mcp)
        }
        RepoGraphRequest::Diff { base, merged } => worktree::diff(root, base, merged),
        RepoGraphRequest::Brief { focus, format } => {
            let record = brief::current(root, focus.as_deref())?;
            Ok((
                brief::project(&record, format.as_deref().unwrap_or("json"))?,
                0,
            ))
        }
        RepoGraphRequest::Build {
            include_roots,
            output,
            render_dir,
            regen,
        } => {
            if from_mcp && regen.is_some() {
                return Err(GraphError::refuse(
                    "mcp_regen_override_refused",
                    "regen",
                    "MCP callers cannot select an executable path; configure tools.regen in critx-host.json or PATH",
                    "omit regen from critx_repo_graph arguments",
                ));
            }
            let out_rel = output.as_deref().unwrap_or(DEFAULT_GRAPH_REL);
            let out_path = resolve_workspace_write_path(root, out_rel)?;
            let graph = scan::build_scoped(root, include_roots)?;
            let graph_bytes = graph.observed.encode().map_err(invalid)?;
            let graph_sha256 = critx_wire::sha256_hex(&graph_bytes).to_string();
            commit_json(&out_path, &graph_bytes)?;
            drop(graph_bytes);
            let orientation = brief::build(root, &graph, None);
            if let Ok(b) = &orientation
                && out_rel == DEFAULT_GRAPH_REL
                && include_roots.is_empty()
            {
                brief::publish(root, b)?;
            }

            let render_summary = if let Some(dir_str) = render_dir {
                let target_dir = resolve_render_dir(root, dir_str, from_mcp)?;
                let regen_override = regen.as_deref().map(PathBuf::from);
                Some(render::render_views(
                    root,
                    &graph,
                    &target_dir,
                    regen_override.as_deref(),
                )?)
            } else {
                None
            };

            Ok((
                json!({
                    "format": GRAPH_RECORD_FORMAT,
                    "workspace_name": graph.workspace_name,
                    "include_roots":graph.include_roots,
                    "output": out_rel,
                    "graph_sha256": graph_sha256,
                    "stats": graph.stats,"complete":graph.observed.complete,"unresolved":graph.observed.unresolved,
                    "manifest_sha256":graph.observed.manifest_sha256,"brief_error":orientation.err().map(|e|e.to_string()),
                    "render": render_summary,
                }),
                0,
            ))
        }
        RepoGraphRequest::Sbom {
            include_roots,
            output,
            include_dev,
        } => sbom::execute(root, include_roots, output.as_deref(), *include_dev),
        RepoGraphRequest::Overview {
            focus,
            graph,
            discovery,
            examination,
        } => {
            let loaded = load_or_build_graph(root, graph.as_deref())?;
            let (disc_summary, exam_summary) = crate::add_loop::evidence::load_for_repo_graph(
                root,
                discovery.as_deref(),
                examination.as_deref(),
            )?;
            let mut summary = query::overview(&loaded, focus.as_deref())?;
            if let Value::Object(fields) = &mut summary {
                if let Some(disc) = disc_summary {
                    fields.insert("test_discovery".to_owned(), disc);
                }
                if let Some(exam) = exam_summary {
                    fields.insert("examination".to_owned(), exam);
                }
            }
            Ok((summary, 0))
        }
        RepoGraphRequest::Query {
            term,
            node,
            kind,
            neighbors,
            limit,
            graph,
        } => {
            let loaded = load_or_build_graph(root, graph.as_deref())?;
            let res = query::run_query(
                &loaded,
                term.as_deref(),
                node.as_deref(),
                kind.as_deref(),
                neighbors.unwrap_or(1),
                limit.unwrap_or(20),
            )?;
            Ok((res, 0))
        }
        RepoGraphRequest::Impact {
            changed,
            git_diff,
            base,
            graph,
        } => {
            let loaded = load_or_build_graph(root, graph.as_deref())?;
            let res = query::run_impact(root, &loaded, changed, *git_diff, base.as_deref())?;
            Ok((res, 0))
        }
        RepoGraphRequest::Path {
            from,
            to,
            max_hops,
            graph,
        } => {
            let loaded = load_or_build_graph(root, graph.as_deref())?;
            let res = query::find_path(&loaded, from, to, max_hops.unwrap_or(8))?;
            Ok((res, 0))
        }
        RepoGraphRequest::Overlay { op } => {
            let res = overlay::apply_overlay_op(root, op)?;
            Ok((res, 0))
        }
        RepoGraphRequest::Check { graph } => query::check_freshness(root, graph.as_deref()),
    }
}

pub(crate) fn load_or_build_graph(
    root: &RepositoryRoot,
    explicit: Option<&str>,
) -> Result<GraphView, GraphError> {
    let rel = explicit.unwrap_or(DEFAULT_GRAPH_REL);
    let path = resolve_workspace_read_path(root.state(), rel)?;
    if path.is_file() {
        let bytes = scan::read_bounded_regular(&path, MAX_GRAPH_BYTES, rel)?;
        if explicit.is_some() || !legacy_cache(&bytes) {
            let graph =
                RepoGraph::decode(&bytes, &critx_wire::Limits::default()).map_err(invalid)?;
            let overlay = overlay::load_overlay(root, &graph)?;
            let current = explicit.is_some()
                || snapshot::working(
                    root,
                    &graph
                        .include_roots
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                )?
                .digest()?
                    == graph.manifest_sha256;
            if current {
                return GraphView::new(graph, overlay);
            }
            return scan::build_scoped(
                root,
                &graph
                    .include_roots
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            );
        }
    } else if explicit.is_some() {
        return Err(GraphError::refuse(
            "missing_repo_graph",
            rel,
            "graph file does not exist",
            "run repo-graph build or omit --graph",
        ));
    }
    scan::build_scoped(root, &[])
}

pub(crate) fn legacy_cache(bytes: &[u8]) -> bool {
    critx_wire::parse_unique_json(bytes)
        .is_ok_and(|v| v.get("format") == Some(&json!("critx.repo-graph/1")))
}

/// All projections are assembled from named fields. Refuse a non-object
/// instead of using Value's panicking mutable index.
pub(crate) fn put(record: &mut Value, key: &str, v: Value) -> Result<(), GraphError> {
    record
        .as_object_mut()
        .ok_or_else(|| invalid("expected named record"))?
        .insert(key.into(), v);
    Ok(())
}

pub(crate) fn invalid(error: impl std::fmt::Display) -> GraphError {
    GraphError::refuse(
        "invalid_repo_graph",
        "repo-graph",
        error.to_string(),
        "check the named inputs and rebuild the repository graph",
    )
}

pub(crate) fn digest(value: &impl Serialize) -> Result<critx_wire::Sha256Hex, GraphError> {
    Ok(critx_wire::sha256_hex(
        &critx_wire::canonical_json_bytes(value).map_err(invalid)?,
    ))
}

const AUTHORITY: critx_protocol::add::AddAuthorityBoundary =
    critx_protocol::add::AddAuthorityBoundary {
        release_authorized: false,
        domain_acceptance: false,
    };

pub(crate) fn resolve_workspace_read_path(
    root: &RepositoryRoot,
    rel: &str,
) -> Result<PathBuf, GraphError> {
    validate_safe_rel(rel)?;
    root.resolve(Path::new(rel)).map_err(|err| {
        GraphError::refuse(
            "invalid_relative_path",
            rel,
            err.to_string(),
            "select a path without symbolic links",
        )
    })
}

pub(crate) fn resolve_workspace_write_path(
    root: &RepositoryRoot,
    rel: &str,
) -> Result<PathBuf, GraphError> {
    let full = resolve_workspace_read_path(root.state(), rel)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            GraphError::refuse(
                "mkdir_failed",
                rel,
                format!("cannot create parent directory for {rel}: {err}"),
                "verify workspace write permissions",
            )
        })?;
    }
    Ok(full)
}

fn resolve_render_dir(
    root: &RepositoryRoot,
    dir_str: &str,
    from_mcp: bool,
) -> Result<PathBuf, GraphError> {
    let requested = Path::new(dir_str);
    // On Windows a rooted path can replace the workspace directory without
    // specifying a drive, so is_absolute() alone misses /tmp and \tmp.
    if from_mcp && requested.has_root() {
        return Err(GraphError::refuse(
            "mcp_render_dir_must_be_relative",
            dir_str,
            "MCP render_dir must be a relative path inside the workspace without traversal",
            "pass a workspace-relative path such as .critx/repo-views",
        ));
    }
    let candidate = if root.is_overlay() {
        root.output(requested).map_err(|err| {
            GraphError::refuse(
                "invalid_render_dir",
                dir_str,
                err.to_string(),
                "choose a fresh directory in the overlay",
            )
        })?
    } else if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        if from_mcp {
            validate_safe_rel(dir_str)?;
        }
        root.canonical_path().join(requested)
    };
    let parent = candidate
        .parent()
        .ok_or_else(|| {
            GraphError::refuse(
                "invalid_render_dir",
                dir_str,
                "render_dir has no parent directory",
                "choose a fresh child directory inside an existing parent",
            )
        })?
        .canonicalize()
        .map_err(|err| {
            GraphError::refuse(
                "missing_render_parent",
                dir_str,
                format!("cannot resolve render_dir parent: {err}"),
                "create the parent directory first",
            )
        })?;
    let leaf = candidate.file_name().ok_or_else(|| {
        GraphError::refuse(
            "invalid_render_dir",
            dir_str,
            "render_dir must name a new directory",
            "choose a fresh directory name",
        )
    })?;
    let resolved = parent.join(leaf);
    if from_mcp && !resolved.starts_with(root.state().canonical_path()) {
        return Err(GraphError::refuse(
            "mcp_render_dir_escapes_root",
            dir_str,
            "MCP render_dir must stay within the attached workspace root",
            "choose a relative directory inside the workspace",
        ));
    }
    if fs::symlink_metadata(&resolved).is_ok() {
        return Err(GraphError::refuse(
            "render_dir_exists",
            resolved.to_string_lossy(),
            "render_dir already exists; choose a fresh output directory",
            "pass a non-existing --render-dir path",
        ));
    }
    Ok(resolved)
}

fn validate_safe_rel(rel: &str) -> Result<(), GraphError> {
    let path = Path::new(rel);
    if rel.is_empty()
        || path.is_absolute()
        || rel.contains('\\')
        || path.components().any(|c| {
            !matches!(c, std::path::Component::Normal(_))
                || c.as_os_str()
                    .eq_ignore_ascii_case(std::ffi::OsStr::new(".git"))
        })
    {
        return Err(GraphError::refuse(
            "invalid_relative_path",
            rel,
            "expected a workspace-relative path without '..' traversal or .git segments",
            "pass a clean relative path such as .critx/repo-graph.json",
        ));
    }
    Ok(())
}

// Refuse a record that the next command could not reopen. Count the final LF
// and stop serialization before allocating space for an oversized document.
pub(crate) fn encode_json(
    key: &str,
    value: &impl Serialize,
    ceiling: u64,
) -> Result<Vec<u8>, GraphError> {
    struct Buffer {
        bytes: Vec<u8>,
        ceiling: u64,
    }
    impl std::io::Write for Buffer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if (self.bytes.len() + data.len()) as u64 >= self.ceiling {
                return Err(std::io::ErrorKind::FileTooLarge.into());
            }
            self.bytes.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut out = Buffer {
        bytes: Vec::new(),
        ceiling,
    };
    serde_json::to_writer_pretty(&mut out, value).map_err(|err| {
        if err.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) {
            let mut error = GraphError::refuse(
                "limit_exceeded",
                key,
                format!("encoded {key} exceeds {ceiling} bytes"),
                "narrow --include-root or reduce the authored overlay; the file was not replaced",
            );
            *error.details = json!({"budget":"max_file_bytes", "ceiling":ceiling});
            return error;
        }
        GraphError::refuse(
            "json_encode_failed",
            key,
            err.to_string(),
            "check the graph inputs",
        )
    })?;
    out.bytes.push(b'\n');
    Ok(out.bytes)
}

fn commit_json(path: &Path, bytes: &[u8]) -> Result<(), GraphError> {
    crate::lifecycle::store::atomic(path, bytes, true).map_err(|err| {
        GraphError::refuse(
            "json_write_failed",
            path.to_string_lossy(),
            format!("cannot commit {}: {err}", path.display()),
            "verify directory write permissions",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{
        AuthorKind, RepoGraphRequest, execute,
        overlay::OverlayOp,
        render::{build_regen_diagram_book, build_regen_graph_doc},
        scan::build_graph,
    };
    use crate::RepositoryRoot;
    use std::fs;

    #[test]
    fn encoded_document_limit_counts_escapes_and_final_newline() -> Result<(), super::GraphError> {
        let expected = b"\"\\n\"\n";
        for ceiling in [5, 6] {
            assert_eq!(super::encode_json("graph", &"\n", ceiling)?, expected);
        }
        assert_eq!(
            super::encode_json("graph", &"\n", 4)
                .err()
                .map(|err| err.code),
            Some("limit_exceeded")
        );
        Ok(())
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "J-TEST: exercises full repo-graph lifecycle and ReGen document builders"
    )]
    fn unit_graph_lifecycle_and_regen_projections_succeed() -> Result<(), Box<dyn std::error::Error>>
    {
        let tmp = tempfile::tempdir()?;
        let ws = tmp.path().canonicalize()?;
        fs::create_dir_all(ws.join("src"))?;
        fs::write(
            ws.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(
            ws.join("src/lib.rs"),
            "//! Implements: REQ-1\npub mod engine;\npub fn boot() { engine::step(); }\n",
        )?;
        fs::write(
            ws.join("src/engine.rs"),
            "//! Engine core.\npub fn step() {}\n/// Verifies: REQ-1\n#[test]\nfn check_step() { step(); }\n",
        )?;

        let root = RepositoryRoot::open_absolute(&ws)?;

        let overlay_sub = execute(
            &root,
            &RepoGraphRequest::Overlay {
                op: OverlayOp::AddSubsystem {
                    id: "core".to_owned(),
                    title: "Core Engine".to_owned(),
                    summary: "Deterministic execution core.".to_owned(),
                    invariants: vec!["No ambient host mutation".to_owned()],
                    members: vec!["src".to_owned()],
                    closed: false,
                },
            },
            true,
        );
        assert_eq!(overlay_sub.exit_code, 0);

        let overlay_note = execute(
            &root,
            &RepoGraphRequest::Overlay {
                op: OverlayOp::Annotate {
                    target_id: "src/engine.rs".to_owned(),
                    author: AuthorKind::Human,
                    role: Some("architect".to_owned()),
                    summary: "Pure step transition.".to_owned(),
                    invariants: vec!["Must remain pure".to_owned()],
                    bind_sha256: true,
                },
            },
            false,
        );
        assert_eq!(overlay_note.exit_code, 0);

        let built = execute(
            &root,
            &RepoGraphRequest::Build {
                include_roots: Vec::new(),
                output: None,
                render_dir: None,
                regen: None,
            },
            true,
        );
        assert_eq!(built.exit_code, 0);

        let ov = execute(
            &root,
            &RepoGraphRequest::Overview {
                focus: Some("core".to_owned()),
                graph: None,
                discovery: None,
                examination: None,
            },
            true,
        );
        assert_eq!(ov.exit_code, 0);

        let q = execute(
            &root,
            &RepoGraphRequest::Query {
                term: Some("step".to_owned()),
                node: None,
                kind: None,
                neighbors: Some(1),
                limit: Some(10),
                graph: None,
            },
            true,
        );
        assert_eq!(q.exit_code, 0);

        let imp = execute(
            &root,
            &RepoGraphRequest::Impact {
                changed: vec!["src/engine.rs".to_owned()],
                git_diff: false,
                base: None,
                graph: None,
            },
            true,
        );
        assert_eq!(imp.exit_code, 0);

        let path_out = execute(
            &root,
            &RepoGraphRequest::Path {
                from: "src/lib.rs".to_owned(),
                to: "src/engine.rs".to_owned(),
                max_hops: Some(4),
                graph: None,
            },
            true,
        );
        assert_eq!(path_out.exit_code, 0);

        let fresh = execute(&root, &RepoGraphRequest::Check { graph: None }, true);
        assert_eq!(fresh.exit_code, 0);

        let graph = build_graph(&root)?;
        let rg = build_regen_graph_doc(&graph, b"{}");
        assert_eq!(
            rg.get("format").and_then(serde_json::Value::as_str),
            Some("regen.graph/1")
        );
        let diag = build_regen_diagram_book(&graph);
        assert_eq!(
            diag.get("format").and_then(serde_json::Value::as_str),
            Some("regen.diagram/1")
        );
        Ok(())
    }
}
