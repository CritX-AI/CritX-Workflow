+++
title = "Repository graphs"
description = "Trace a code change to affected tests, requirements, and GSN claims."
assurance = ["critx-workflow:G14", "critx-workflow:G26", "assurance:RepoGraph"]
template = "page.html"
slug = "repo-graph"
nav = "repo-graph"
+++

:::lead
Find the files and requirements affected by a change before selecting tests. Workflow builds a repository graph from source files, requirement tags and assurance cases. It binds architectural annotations to the files they describe so a changed digest flags a note for review.
:::

Start with `critx-workflow repo-graph brief`. Its `critx.repo-brief/1` record contains the source digest, packages, entry points, checks and open claims that fit in 8,192 bytes. Inspect `omitted` and `missing` before using it. Select a package with `--focus` or read the same observations with `--format terminal`. The MCP tool `critx_repo_graph` accepts `{"action":"brief"}`.

Use `build` for the full index. Add `--render-dir` to publish a new directory with the graph ledger, architecture diagrams, directory sizes, semantic views and offline inventory. Rendering requires ReGen with the bubble graph layout. The semantic book at `semantic/index.html` groups files by subsystem, package and module. Open a file to see symbols and assurance links. Each file contributes its bytes to one primary owner. Other memberships appear as references. The accompanying bindings identify the graph, architectural overlay and source manifest used for that export.

```sh
critx-workflow repo-graph build --render-dir ../repo-views
critx-workflow repo-graph overlay add-subsystem --id safety-core --title "Safety Core" \
  --summary "Fail-closed limit evaluation." --invariant "Zero ambient host I/O" --member crates/core/src
critx-workflow repo-graph impact --changed crates/core/src/engine.rs
critx-workflow repo-graph check
```

In a checkout containing several repositories, run `critx-workflow repo-graph build --include-root firmware --include-root drivers` to index only those directories. The graph records `include_roots` for subsequent checks, overlay updates and ADD refreshes. Rebuild without the options to restore full discovery. The scanner refuses irregular files, non-UTF-8 source, inputs over 2 MiB and selections over 16,384 files. A saved graph must fit in 16 MiB and a architectural overlay in 4 MiB. Narrow the selection when a refusal names one of these limits.

When package names repeat, use the manifest path or the qualified ID, such as `pkg:firmware:data:Cargo.toml`. Local Cargo dependencies follow their declared paths. The nearest `docs/requirements.md` scopes each trace: `req:AC-1` at the root and `req:firmware:AC-1` in a nested project are separate requirements. Changing a requirements table selects every indexed row in that file. Rebuild older graphs and review declared references to ambiguous names before relying on them.

`impact` follows recorded edges and counts inferred dependencies and declared links in `dependency_breakdown`. A quoted C or C++ include resolves relative to the including file when the target is indexed. Static extraction can miss macros, fully qualified Rust paths and headers found through external search paths. At CP1, compare the result with independently identified consumers and declare links for missing dependencies. If any selected path is absent, the command exits 2 and lists `error.unmatched_targets`.

For a [read-only subject](/workflow/verification-routes/#quickstart), use `critx-workflow --root firmware --overlay assessment repo-graph build --render-dir views`. The graph and annotations live under `assessment/.critx/` and ReGen writes its views to `assessment/views/`. C and C++ source files and headers appear as modules with file digests. Declare `Implements:` and `Verifies:` links in line comments or single-line and multiline block comments, including Doxygen comments. The scanner also reads overlay case documents and skips private work records and staged inventory directories. The overlay scan accepts up to 16,384 directory entries. Use CTest or GoogleTest discovery to determine which tests the build actually includes.

Impact follows inputs to consuming targets. It reports build targets, verification packages, suites, gates and the witnesses connecting them. Inspect `fallbacks` for incomplete extraction or tracked files with unknown consumers. A wider selection still needs test results. The `runner_binary_affected` flag distinguishes changes to the shipping runner from changes confined to its test targets.

## Combine observed code structure with authored invariants

Workflow rebuilds the observed index from the workspace and keeps subsystem definitions and annotations in a separate overlay. When a file changes, its bound notes remain visible but become stale. Review the changed file before binding its notes to the new digest.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"repo-graph-layers", "title":"Repository graph and freshness checks",
  "description":"The freshness gate checks for drift in the saved graph and stale annotations on changed files.",
  "interactive": false,
  "root":"layers", "views":[{
    "id":"layers", "title":"Repository graph and freshness checks", "size":"fit",
    "description":"The freshness gate checks for drift in the saved graph and stale annotations on changed files.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"modules","label":"Packages and modules","technical":"Contracts and GSN links","data":{"kind":"component","role":"input"}},
      {"id":"subsystems","label":"Subsystems","technical":"SHA-256 annotations","data":{"kind":"component","role":"input"}},
      {"id":"observed","label":"Observed index","technical":"Workspace scan"},
      {"id":"overlay","label":"Architectural overlay","technical":"Authored invariants"},
      {"id":"graph","label":"Repository graph","technical":"critx.repo-graph/2","focal":true},
      {"id":"mcp","label":"Agent queries","technical":"critx_repo_graph"},
      {"id":"regen","label":"ReGen views","technical":"--render-dir"},
      {"id":"check","label":"Freshness gate","technical":"repo-graph check"}
    ],
    "edges":[
      {"id":"modules-observed","from":"modules","to":"observed"},
      {"id":"subsystems-overlay","from":"subsystems","to":"overlay"},
      {"id":"observed-graph","from":"observed","to":"graph"},
      {"id":"overlay-graph","from":"overlay","to":"graph"},
      {"id":"graph-mcp","from":"graph","to":"mcp"},
      {"id":"graph-regen","from":"graph","to":"regen"},
      {"id":"graph-check","from":"graph","to":"check"}
    ]
  }]
}
```

## Build the repository graph and render ReGen views

Index the workspace into `.critx/repo-graph.json` and optionally project HTML and SVG views through `regen`.

1. Run `critx-workflow repo-graph build` from your workspace root. Expect exit `0` and a JSON summary reporting `"format": "critx.repo-graph/2"`, `"graph_sha256"`, and `result.stats` (`packages`, `modules`, `symbols`, `tests`, `contracts`, `requirements`, `gsn_goals`, `gsn_solutions`, and `edges`); if a tracked source file exceeds the 2 MiB regular-file bound or traverses a symbolic link, `build` refuses fail-closed with the offending path in `error.where`.
2. Run `critx-workflow repo-graph build --render-dir ../repo-views` (adding `--regen /abs/path/to/regen` if `regen` is neither on an absolute `PATH` entry nor configured under `tools.regen` in `critx-host.json`). Expect exit `0` and a fresh `../repo-views/` bundle containing `ledger/index.html`, `ledger/filtered.html`, `ledger/graph.svg`, `architecture/index.html`, and `inventory.json`; if `--render-dir` already exists, choose a fresh directory name.
3. Open `../repo-views/architecture/index.html` in a browser to explore the multi-depth `regen.diagram/1` architecture book (drilling down from subsystems and packages into ranked hub modules and GSN claims), or open `../repo-views/ledger/index.html` to filter the full `regen.graph/1` dependency and policy ledger; run `critx-cert audit ../repo-views/inventory.json` when auditing the rendered bundle offline.

## Plan changes in linked worktrees

Use Git revisions from one repository. `partition --base HEAD --tasks tasks.json --workers 3` reads an array of tasks. Each task has a unique `id` and arrays of `targets`, `writes`, `reads` and prerequisite IDs in `needs`. A path ending in `/` includes descendants. Every other path names a single file. Give proposed files an explicit key or parent. Stable reads can be shared. A write that intersects a stable read moves to a separate wave. The finalizer integrates changes to shared locks, lint inventories, the case and changelog.

Pass one assignment row to `delegate run ROLE --brief BRIEF --cwd WORKTREE --fence ROW.json`. Workflow checks the linked worktree against the planned base, runs the writer in a private projection and checks all changed paths before applying a patch. A rejected patch stays in private run state.

Use `repo-graph merge-plan --base BASE LEFT RIGHT` on committed candidates. Tier 0 has disjoint impacts. Tier 1 needs combined checks on shared consumers. Tier 2 identifies upstream work to land first. Tier 3 requires reconciliation. Inspect `blocked`, `pending` and the witness paths. A clean merge simulation changes no branch and earns no test credit. Run `repo-graph diff BASE MERGED` to inspect dependency cycles, boundary findings, coverage changes and review units. Repeat after finalizer changes.

## Declare subsystems, invariants, and SHA-256-bound notes

Store lasting architectural groupings and invariants in `.critx/repo-graph.overlay.json` (`critx.repo-graph-overlay/1`) so humans and agents refine a shared mental model across commits.

1. Group related directories or node IDs into a named subsystem with `critx-workflow repo-graph overlay add-subsystem --id lifecycle-core --title "Lifecycle Core" --summary "Plan admission, check dispatch, and decision evaluation." --invariant "Missing checks never count as passes" --member crates/critx-workflow/src/lifecycle`. Expect exit `0` and `"updated": "subsystem"`; commit `.critx/repo-graph.overlay.json` when you want teammates and CI to share the architectural overlay.
2. Attach a `SHA-256`-bound note and invariant to a critical module with `critx-workflow repo-graph overlay annotate --target crates/critx-workflow/src/assurance_case.rs --author human --role architect --summary "Dialectical GSN validator and fold engine." --invariant "Unargued hypothesis counter-goals remain undeveloped"`. Expect exit `0` and the file's current digest in `result.change.bound_sha256`; pass `--author agent` when an agent records findings for human inspection, or `--no-bind-sha256` for path-independent notes.
3. Record cross-boundary contracts that static imports cannot express (for example between a TypeScript viewer and a JSON Schema) using `critx-workflow repo-graph overlay link --from web/viewer.ts --to schemas/telemetry.schema.json --relation architectural_contract --rationale "Viewer renders only schema-validated envelopes" --author human`. Expect exit `0` and a typed `declared_link` edge included in future queries, impact checks, and ReGen diagrams.
4. Run `critx-workflow repo-graph check` after changing files or annotations. Exit `0` requires the entire saved graph to match the live index and each bound note to match its target. On exit `1`, inspect `changed_sections`, the node lists and `stale_annotations`. Even a changed edge with unchanged file digests makes the graph stale. Review the affected invariant before `repo-graph overlay verify-note --target PATH --author human`. Rebuild to refresh the index.

The first read of a supported legacy overlay keeps the original file for recovery. Ambiguous names, conflicting originals and unsupported declarations stop migration. A stale digest stays stale. To add an input missed by static extraction, use `repo-graph overlay input --target TARGET --key KEY --input-kind runtime --rationale TEXT`. Add `--tree` for a directory.

## Query symbols and blast radius from CLI or MCP

Interactive coding agents attached via [`critx-workflow-mcp`](/workflow/agents/) can call `critx_repo_graph` directly (`{"action": "overview"}`, `{"action": "query", "term": "..."}`, `{"action": "impact", "changed": ["..."]}`) instead of issuing repeated directory searches.

1. Run `critx-workflow repo-graph overview` (or pass `--focus PACKAGE_OR_SUBSYSTEM`) at the start of a task. Expect a compact structural digest listing declared subsystems and invariants, workspace packages, the top ten central hub modules by importer and import degree, crate entrypoints, and any `stale` annotations needing review.
2. Locate definitions and callers with `critx-workflow repo-graph query --term RepositoryRoot --neighbors 2`. Choose `0` to omit edges or `1` through `4` to walk incoming and outgoing edges separately, nearest first. Beyond the first hop, each row names both ends and its `hop`. Each match shows the first 16 matching symbols in source order and up to 32 edges per direction. Repeated test names in one file carry an `@line` suffix. Use `impact` for transitive changes or `path` for a specific connection.
3. Compute the transitive blast radius before or after editing a file with `critx-workflow repo-graph impact --changed crates/critx-regen/src/requirements.rs` (or `--git-diff --base HEAD` in a Git checkout). Expect exit `0` with `affected_packages`, `affected_modules`, `recommended_tests` to run, `affected_requirements`, upward-propagated `affected_gsn` claims (`Sn*` through `G1`), and `active_invariants` from any touched node or enclosing subsystem.
4. Trace how a source module connects to a downstream package or GSN goal with `critx-workflow repo-graph path --from crates/critx-regen/src/requirements.rs --to gsn-goal:G1`. Expect exit `0` with `"found": true` and each hop's directed edge kind (`evidences_goal`, `imports`, `depends_on`, or `declared_link`).

Over MCP (`AoU-6`), `critx_repo_graph` confines all reads and writes to the operator-selected `--root` directory and refuses `--regen` executable overrides (`mcp_regen_override_refused`) as well as absolute or traversing `render_dir` paths.
