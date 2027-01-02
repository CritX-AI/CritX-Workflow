# critx-review

`critx-review` (`0.1.0` in the CritX Workflow `0.2.0` workspace) freezes attributed review revisions (`critx.review/1`), serves the local Mineral Argent Review Studio for code, diffs, repository-graph neighborhoods, Dialectical GSN `/2` cases, and `critx.assurance-set/1` collections, and routes read-only review assistance across six agent harnesses.

Use `critx_review::save(review)` to publish an immutable `Snapshot` exposing `review()` and canonical `bytes()`. When starting a follow-on plan, `carry_remarks` preserves prior statements and attribution, and `retain_remark_context` retains the units and original bindings referenced by historical remarks. Read-only consumers without the writer can enable `review` on Foundation's [`critx-protocol`](https://github.com/CritX-AI/CritX-Foundation/tree/main/crates/critx-protocol) and call `review::check` or `review::check_published`.

The [Workflow requirements record](../../docs/requirements.md) defines the `DD` and `AC` identifiers cited in module and test doc comments.

## Feature boundary

Default features are empty so record saving, Myers diff derivation, and reduction helpers compile with only `critx-wire` and `critx-protocol/review`.

| Feature | Capabilities | Requirements |
| --- | --- | --- |
| `render` | ReGen HTML/Tera templates and `ArtifactTheme` (`Hephaestus` and `Ares`) palettes. | `regen-core`, `regen-render/review` |
| `store` | SQLite session cache and immutable saved generation storage without HTTP or ACP. | C compiler (bundled `rusqlite`) |
| `studio` | Loopback Mineral Argent Review Studio, `regen_render::syntax` highlighting, diagram books, structured inspectors, and session persistence. | Enables `render` and `store` |
| `acp` | Six-harness ACP and single-turn CLI agent assistance with read-only MCP tool filtering. | `regen-core`, `toml`, `shell-words` (plus `rustix` on Unix) |
| `mutate` | Subject file write-back (`Write to FILE`) and typed `critx.assurance-case/2` argument editing. | Paired with `studio` |

Serde and `serde_json` must match `critx-wire` without `preserve_order` or `arbitrary_precision`. `review::graph` validates caller-selected graph, traversal, risk, and gap views (depth 32, 64 MiB budget); payload formats never select readers automatically.

## Review Studio (Mineral Argent)

Call `studio::serve(options, review, originals, ready)` (or `serve_until` for async shutdown) with `Options::local(work_root, actor)` pointing at the coordinating `.critx/work` directory. Open the printed loopback URL, which exchanges a single-use fragment for an `HttpOnly`, same-site cookie; `local-session` provenance identifies the session without authenticating the person.

Studio renders on the Mineral Argent dark and light theme planes (`Space Grotesk`, `Exo 2`, and `Terminess Nerd Font Mono`, tabular numerals, and explicit semantic status tokens separated from material ink):

- **Syntax-highlighted code and diff views:** `regen_render::syntax` highlights source chunks (up to 8 MiB of added markup, mapping C/C++/Lean/XML/CSS to compatible scanners) and renders unified changed hunks (bounded to 256 KiB / 2,000 changed lines on whole-document fallbacks). Highlighting is presentation-only; every anchor and review unit addresses the unmodified UTF-8 byte offsets.
- **Repository-graph neighborhoods:** hosts populate `Options::neighbors` from a loaded `critx.repo-graph/2` snapshot; Studio exposes incoming and outgoing links on each non-deleted subject only when the reviewed file's SHA-256 matches the graph binding.
- **Structured reading views:** alongside exact source bytes, Studio renders dedicated reading views for `critx.assurance-case/2` and `critx.assurance-set/1` (via host `studio::CaseReader`, including clickable digest-matched member links), `critx.add-bundle/2` (all six `CX-ADD-*` gates and coverage summary), `critx.repo-graph/2` (node/symbol counts), `critx.repo-graph-overlay/1` (live Fresh/Stale/Unbound annotation binding checks), `critx.repo-brief/1`, `regen.diagram/1` interactive books, SVGs, and rectangular CSV/TSV tables (up to 4 MiB, 128 columns, first 200 rows).

The SQLite cache under `<work_root>/<work_id>/sessions/` stores unsaved working state and undo/redo steps checked against `/api/state`'s revision. **Save** writes immutable `<work_root>/<work_id>/review/<id>-r<n>.json` records and `blobs/<sha256>` originals (optionally coordinated through `studio::SaveSink`) without altering opened files. **Write to FILE** (`mutate`) checks the destination against the host-bound `SourceFile` base or the session's last explicit write. `store::latest` reads the newest digest-verified revision without SQLite.

<details>
<summary>Review units, waivers, packet coverage, and route witness rules</summary>

- **Unit derivation (`review::derive_requirements`):** selects whole originals for additions, deletions, and non-UTF-8 pairs, and Myers shortest insertion/deletion scripts over LF-delimited lines (retaining CR and missing final LF) for changed UTF-8 pairs. Limits: 65,536 line edits, 33,554,432 diff work units, 64 MiB combined changed input, and 65,536 emitted units; exceeding any limit refuses with `limit` rather than falling back to whole files. Unit IDs in `critx.review-requirements/1` are `u4-` plus lowercase SHA-256 of canonical `[logical_path, side, start, end, criterion]`.
- **Coverage and remarks (`review::check`, `review::closed_remarks`):** joins derived units by ID, logical path, length, digest, criterion, and located text within a shared 512 MiB work budget (`review::check_with_budget` lowers it). `critx.review/1` requires `waivers` (`[]` when empty); at most one current waiver (`mechanical`, `sampled`, or `excluded`) per unit is tracked in `coverage.waived` without fabricating a judgment or blocking a live verdict. Under **Finish review**, finding severity equals the highest open cited remark; changing a verdict withdraws rather than hides the earlier finding.
- **Packet review (`review::packet::review_set`, `PacketReview::with_coverage`):** pins actors by user identity under a shared 512 MiB budget, keeps clean current judgments while yielding to conflicting concerns, omits waived items, and breaks ties by least `(review.key, review.sha256, unit, user)`.
- **Route witnesses (`review::route::route_witnesses`):** requires both the admission and delegation receipt pins from the caller's admission journal (never from the review itself). One receipt may witness multiple units from one origin; collisions across origins witness none, and refusals return stable `NoWitness::code` values. Witnesses do not authenticate actors or decide independence policy.

</details>

### Six-harness ACP and CLI assistance

Select a remark, Markdown block, or code span and open **Ask agent** (`G`) to run `Explain`, `Summarise`, `Questions`, `Diagram`, or `Propose` (`acp::ask`).

In **Source & review**, **Ask agent** sends the selected text and your prompt. Select a remark to include only that remark, even after disposition, as long as its anchor still matches the current revision.

Without a selected remark, Studio sends no remarks for a whole document. For a passage, it includes only pending remarks with matching anchors that overlap the selected bytes. It excludes disposed remarks, unmatched anchors and earlier agent answers. A point anchor counts at either endpoint. List filters only control navigation. Open **Inspect remark context** to check which remarks will go to the agent before sending.

The prompt limit is 16 KiB of UTF-8 text. Open **Source and ACP limits** to check the document digest and the 16 MiB limit on encoded context. **Propose refinement** previews a complete diff before optional application, and neither answers nor applied proposals record a judgment.

`presets::Config::load` ships six built-in presets and supports custom operator catalogs (`review-agents.toml`):

| Preset | Transport | Notes |
| --- | --- | --- |
| `agy` | ACP | Launches `agy acp --include-default-customizations=false` and verifies `plan` mode, model, and thinking effort before sending text. |
| `omp` | ACP | Writes an isolated OMP configuration with memory, tools, extensions, skills, context files, and sessions disabled; optional read-only MCP servers only. |
| `claude`, `vibe`, `codex` | ACP preferred; single-turn CLI fallback | Enforces read-only permission filtering when MCP is enabled. |
| `pi` | Single-turn CLI | Reads only supplied text with MCP disabled in **Agent settings**. |

When MCP is enabled, the shared harness filter admits only read-only actions across `regen`, `critx-workflow` (including `critx_repo_graph` queries), and `critx-cert`; those tools can still read additional workspace data beyond the selected passage. To isolate reviewers from author state, the launcher strips Claude session variables (preserving `CLAUDE_CONFIG_DIR`), Anthropic, `herdr`, Bedrock bearer-token, and OMP/Pi profile variables, and exports `CRITX_MEMORY_MODE=none` and `OMP_MEMORY_BACKEND=off`. **Cancel request** stops the turn without retracting already transmitted bytes.

### Edit an assurance case

Open a Dialectical GSN case (`critx.assurance-case/2`) with `critx-workflow review assurance-case.json --studio` to inspect structural support alongside recorded status and evidence digests. Build Workflow with `--features mutate` to edit the graph and preview **Challenge** counter-goals.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../docs/assets/gsn-studio-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../docs/assets/gsn-studio-light.png">
  <img alt="Review Studio with the undeveloped alarm goal selected, its operating limits in context and the Challenge control in the inspector" src="../../docs/assets/gsn-studio-light.png">
</picture>

Start from the root goal or **Element or relation** (which works even if a diagram fails to render), follow undeveloped goals, defeats, and challenges, and verify relative paths and SHA-256 digests under **Evidence and citations**. Use **Challenge** on an element or strategy to preview a counter-goal and its impact on support; **Apply changes** records an undoable draft edit, **Save** writes a review revision, and only **Write to** updates the file on disk.

In Argument view, **Ask agent** sends the entire case (including paths and digests), its base digest, and your prompt without attaching external evidence files or review remarks, while enabled MCP tools in the configured harness can read additional workspace data. Switch to **Source & review** to send a passage with [only the selected remark or matching pending remarks](#six-harness-acp-and-cli-assistance). Check **Inspect remark context** before sending.

Hosts bind `Options::argument` (`studio::Argument`) and, under `mutate`, `studio::ArgumentEditor`. Workflow enforces 1–16 operations per proposal, 64 KiB proposal JSON, 16 KiB prompt, 1 MiB case size, 1,024 nodes, 1,024 links, and 8 MiB per evidence file; agents cannot invent file paths, evidence, or `supported` status, and **Save** rechecks all bindings.

## Group items by touched support

`critx_review::reduction::admissible_units` validates that packet items sharing a touched occurrence carry identical unit labels. The Kani harness in `proofs/kani/` verifies this property up to three items, three support rows, and two touched occurrences (see `proofs/results.json`). Packet decisions themselves use `review::packet::review_set` or `PacketReview::with_coverage`.
