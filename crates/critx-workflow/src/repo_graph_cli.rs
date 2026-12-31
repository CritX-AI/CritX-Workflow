//! CLI subcommand parser for `critx-workflow repo-graph`.

use clap::{Args, Subcommand, ValueEnum};
use critx_workflow::{
    RepositoryRoot,
    repo_graph::{AuthorKind, RepoGraphRequest, execute, overlay::OverlayOp},
    terminal,
};
use std::process::ExitCode;

#[derive(Debug, Args)]
#[command(
    after_help = "Exit 0 indicates success, 1 reports findings or drift, and 2 signals refusal or invalid input. A successful brief prints the result directly."
)]
pub(super) struct RepoGraphCli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Assign non-overlapping writes and stable reads in worker waves.
    Partition {
        #[arg(long)]
        base: String,
        #[arg(long)]
        tasks: std::path::PathBuf,
        #[arg(long)]
        workers: Option<usize>,
        /// Print the structured result (the default).
        #[arg(long)]
        json: bool,
    },
    /// Compare committed revisions or clean linked worktrees in disposable Git storage.
    MergePlan {
        #[arg(long)]
        base: String,
        #[arg(num_args=2..=32)]
        worktrees: Vec<String>,
    },
    /// Compare typed structure and architectural boundaries.
    Diff { base: String, merged: String },
    /// Display a portable orientation record (up to 8192 canonical bytes).
    Brief {
        #[arg(long)]
        focus: Option<String>,
        /// Select json, markdown or terminal.
        #[arg(long, default_value = "json")]
        format: String,
    },
    /// Scan the workspace, merge `.critx/repo-graph.overlay.json`, and optionally render `ReGen` HTML/SVG views.
    Build {
        /// Restrict discovery to this workspace directory (repeatable).
        #[arg(long = "include-root", value_name = "REL_DIR")]
        include_roots: Vec<String>,
        /// Workspace-relative destination for `critx.repo-graph/2`.
        #[arg(long, default_value = ".critx/repo-graph.json")]
        output: String,
        /// Fresh directory for the graph ledger, architecture, repository sizes and SBOM.
        #[arg(long, value_name = "NEW_DIR")]
        render_dir: Option<String>,
        /// Optional explicit absolute path to the `regen` executable.
        #[arg(long, value_name = "ABS_PATH")]
        regen: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
    /// Generate a `CycloneDX` 1.6 inventory and license summary offline.
    Sbom {
        /// Restrict discovery to this workspace directory (repeatable).
        #[arg(long = "include-root", value_name = "REL_DIR")]
        include_roots: Vec<String>,
        /// Write the inventory to a workspace-relative file.
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
        /// Include development dependencies.
        #[arg(long)]
        include_dev: bool,
    },
    /// Return a compact architectural digest of packages, subsystems, central hubs, coverage, and stale notes.
    Overview {
        /// Optional package or subsystem ID to zoom into.
        #[arg(long)]
        focus: Option<String>,
        /// Optional workspace-relative graph file (rebuilds in memory if absent).
        #[arg(long)]
        graph: Option<String>,
        /// Optional workspace-relative `critx.test-discovery/1` JSON manifest.
        #[arg(long, value_name = "FILE")]
        discovery: Option<String>,
        /// Optional workspace-relative `critx.examination/1` JSON artifact.
        #[arg(long, value_name = "FILE")]
        examination: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
    /// Search symbols (`file:line`), modules, requirements, `GSN` claims, and authored notes with neighbor expansion.
    Query {
        /// Substring or identifier query across IDs, paths, symbols, statements, and authored notes.
        #[arg(long)]
        term: Option<String>,
        /// Exact node ID or file path to inspect.
        #[arg(long)]
        node: Option<String>,
        /// Optional node kind filter (`package`, `module`, `test`, `contract`, `requirement`, `gsn_goal`, `gsn_solution`, `subsystem`).
        #[arg(long)]
        kind: Option<String>,
        /// Hop radius for incoming/outgoing neighbor expansion (`0..=4`).
        #[arg(long, default_value_t = 1)]
        neighbors: usize,
        /// Maximum matched items to return (`1..=100`).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Optional workspace-relative graph file.
        #[arg(long)]
        graph: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
    /// Compute the transitive blast radius of modified files (dependents, tests, requirements, `GSN` claims, and invariants).
    Impact {
        /// Comma-separated workspace-relative changed file paths or node IDs.
        #[arg(long, value_delimiter = ',')]
        changed: Vec<String>,
        /// Include modified files from `git diff`.
        #[arg(long)]
        git_diff: bool,
        /// Optional Git revision for `--git-diff` (defaults to `HEAD`).
        #[arg(long)]
        base: Option<String>,
        /// Optional workspace-relative graph file.
        #[arg(long)]
        graph: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
    /// Find the shortest directed dependency or trace path between two nodes.
    Path {
        /// Source node ID or file path.
        #[arg(long)]
        from: String,
        /// Target node ID or file path.
        #[arg(long)]
        to: String,
        /// Maximum traversal hops (`1..=16`).
        #[arg(long, default_value_t = 8)]
        max_hops: usize,
        /// Optional workspace-relative graph file.
        #[arg(long)]
        graph: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
    /// Co-maintain human and agent architectural subsystems, invariants, notes, and links in `.critx/repo-graph.overlay.json`.
    Overlay {
        #[command(subcommand)]
        command: OverlayCmd,
    },
    /// Verify `.critx/repo-graph.json` and `.critx/repo-graph.overlay.json` against live working-tree `SHA-256` digests.
    Check {
        /// Optional workspace-relative graph file.
        #[arg(long)]
        graph: Option<String>,
        /// Emit structured JSON output (default).
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum OverlayCmd {
    /// Create or update a logical architectural subsystem grouping path prefixes or node IDs.
    AddSubsystem {
        /// Portable subsystem slug (`[A-Za-z0-9_-]{1,64}`).
        #[arg(long)]
        id: String,
        /// Human-readable title.
        #[arg(long)]
        title: String,
        /// Architectural summary.
        #[arg(long)]
        summary: String,
        /// Repeatable architectural or safety invariant.
        #[arg(long = "invariant")]
        invariants: Vec<String>,
        /// Repeatable workspace path prefix or node ID belonging to this subsystem.
        #[arg(long = "member", value_delimiter = ',')]
        members: Vec<String>,
        #[arg(long)]
        closed: bool,
    },
    /// Attach or update a `SHA-256`-bound human/agent summary and invariants on a target node.
    Annotate {
        /// Target node ID or workspace-relative file path.
        #[arg(long)]
        target: String,
        /// Provenance of the annotation (`human` or `agent`).
        #[arg(long, value_enum, default_value_t = CliAuthor::Human)]
        author: CliAuthor,
        /// Optional role identifier (for example `architect` or `critic`).
        #[arg(long)]
        role: Option<String>,
        /// Concise architectural summary.
        #[arg(long)]
        summary: String,
        /// Repeatable invariant attached to the node.
        #[arg(long = "invariant")]
        invariants: Vec<String>,
        /// Omit `SHA-256` binding so file edits do not mark the note `stale`.
        #[arg(long)]
        no_bind_sha256: bool,
    },
    /// Record an explicit architectural dependency or boundary contract between two nodes.
    Link {
        /// Source node ID or file path.
        #[arg(long)]
        from: String,
        /// Target node ID or file path.
        #[arg(long)]
        to: String,
        /// Relation label (for example `architectural_contract` or `forbids`).
        #[arg(long, default_value = "architectural_contract")]
        relation: String,
        /// Rationale explaining the declared link.
        #[arg(long)]
        rationale: String,
        /// Provenance of the link (`human` or `agent`).
        #[arg(long, value_enum, default_value_t = CliAuthor::Human)]
        author: CliAuthor,
    },
    /// Add a file or directory as a target input.
    Input {
        #[arg(long)]
        target: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        tree: bool,
        #[arg(long, default_value = "runtime")]
        input_kind: String,
        #[arg(long)]
        rationale: String,
        #[arg(long,value_enum,default_value_t=CliAuthor::Human)]
        author: CliAuthor,
    },
    /// Re-bind an existing annotation's `bound_sha256` to the target file's current `SHA-256` after review.
    VerifyNote {
        /// Target node ID or workspace-relative file path.
        #[arg(long)]
        target: String,
        /// Reviewer provenance (`human` or `agent`).
        #[arg(long, value_enum, default_value_t = CliAuthor::Human)]
        author: CliAuthor,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum CliAuthor {
    Human,
    Agent,
}

impl From<CliAuthor> for AuthorKind {
    fn from(value: CliAuthor) -> Self {
        match value {
            CliAuthor::Human => Self::Human,
            CliAuthor::Agent => Self::Agent,
        }
    }
}

impl RepoGraphCli {
    #[expect(
        clippy::too_many_lines,
        reason = "J-INTERFACE: maps exhaustive CLI subcommand variants directly into RepoGraphRequest"
    )]
    pub(super) fn execute(&self, root: &RepositoryRoot) -> ExitCode {
        let req = match &self.action {
            Action::Partition {
                base,
                tasks,
                workers,
                json: _,
            } => match critx_workflow::repo_graph::worktree::tasks(tasks) {
                Ok(tasks) => RepoGraphRequest::Partition {
                    base: base.clone(),
                    tasks,
                    workers: *workers,
                },
                Err(err) => {
                    let outcome = err.outcome("repo-graph-partition");
                    return ExitCode::from(terminal::deliver(outcome.record, outcome.exit_code));
                }
            },
            Action::MergePlan { base, worktrees } => RepoGraphRequest::MergePlan {
                base: base.clone(),
                worktrees: worktrees.clone(),
            },
            Action::Diff { base, merged } => RepoGraphRequest::Diff {
                base: base.clone(),
                merged: merged.clone(),
            },
            Action::Brief { focus, format } => RepoGraphRequest::Brief {
                focus: focus.clone(),
                format: Some(format.clone()),
            },
            Action::Build {
                include_roots,
                output,
                render_dir,
                regen,
                json: _,
            } => RepoGraphRequest::Build {
                include_roots: include_roots.clone(),
                output: Some(output.clone()),
                render_dir: render_dir.clone(),
                regen: regen.clone(),
            },
            Action::Sbom {
                include_roots,
                output,
                include_dev,
            } => RepoGraphRequest::Sbom {
                include_roots: include_roots.clone(),
                output: output.clone(),
                include_dev: *include_dev,
            },
            Action::Overview {
                focus,
                graph,
                discovery,
                examination,
                json: _,
            } => RepoGraphRequest::Overview {
                focus: focus.clone(),
                graph: graph.clone(),
                discovery: discovery.clone(),
                examination: examination.clone(),
            },
            Action::Query {
                term,
                node,
                kind,
                neighbors,
                limit,
                graph,
                json: _,
            } => RepoGraphRequest::Query {
                term: term.clone(),
                node: node.clone(),
                kind: kind.clone(),
                neighbors: Some(*neighbors),
                limit: Some(*limit),
                graph: graph.clone(),
            },
            Action::Impact {
                changed,
                git_diff,
                base,
                graph,
                json: _,
            } => RepoGraphRequest::Impact {
                changed: changed.clone(),
                git_diff: *git_diff,
                base: base.clone(),
                graph: graph.clone(),
            },
            Action::Path {
                from,
                to,
                max_hops,
                graph,
                json: _,
            } => RepoGraphRequest::Path {
                from: from.clone(),
                to: to.clone(),
                max_hops: Some(*max_hops),
                graph: graph.clone(),
            },
            Action::Overlay { command } => {
                let op = match command {
                    OverlayCmd::AddSubsystem {
                        id,
                        title,
                        summary,
                        invariants,
                        members,
                        closed,
                    } => OverlayOp::AddSubsystem {
                        id: id.clone(),
                        title: title.clone(),
                        summary: summary.clone(),
                        invariants: invariants.clone(),
                        members: members.clone(),
                        closed: *closed,
                    },
                    OverlayCmd::Annotate {
                        target,
                        author,
                        role,
                        summary,
                        invariants,
                        no_bind_sha256,
                    } => OverlayOp::Annotate {
                        target_id: target.clone(),
                        author: (*author).into(),
                        role: role.clone(),
                        summary: summary.clone(),
                        invariants: invariants.clone(),
                        bind_sha256: !*no_bind_sha256,
                    },
                    OverlayCmd::Link {
                        from,
                        to,
                        relation,
                        rationale,
                        author,
                    } => OverlayOp::Link {
                        from: from.clone(),
                        to: to.clone(),
                        relation: relation.clone(),
                        rationale: rationale.clone(),
                        author: (*author).into(),
                    },
                    OverlayCmd::Input {
                        target,
                        key,
                        tree,
                        input_kind,
                        rationale,
                        author,
                    } => OverlayOp::Input {
                        target_id: target.clone(),
                        key: key.clone(),
                        tree: *tree,
                        input_kind: input_kind.clone(),
                        rationale: rationale.clone(),
                        author: (*author).into(),
                    },
                    OverlayCmd::VerifyNote { target, author } => OverlayOp::VerifyNote {
                        target_id: target.clone(),
                        author: (*author).into(),
                    },
                };
                RepoGraphRequest::Overlay { op }
            }
            Action::Check { graph, json: _ } => RepoGraphRequest::Check {
                graph: graph.clone(),
            },
        };
        let outcome = execute(root, &req, false);
        if matches!(req, RepoGraphRequest::Brief { .. }) && outcome.exit_code == 0 {
            let value = outcome
                .record
                .get("result")
                .unwrap_or(&serde_json::Value::Null);
            if let Some(text) = value.as_str() {
                return ExitCode::from(terminal::deliver(text, 0));
            }
            if let Ok(bytes) = critx_wire::canonical_json_bytes(value)
                && let Ok(body) = String::from_utf8(bytes)
            {
                return ExitCode::from(terminal::deliver(body, 0));
            }
        }
        ExitCode::from(terminal::deliver(outcome.record, outcome.exit_code))
    }
}
