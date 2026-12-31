+++
title = "Check assurance from a terminal or agent"
description = "Find Workflow commands by task and compare CLI operations with their MCP requests."
assurance = ["critx-workflow:G27", "critx-workflow:G28", "critx-workflow:G29", "critx-workflow:G33", "assurance:AddLoop"]
template = "page.html"
slug = "cli-and-mcp"
nav = "cli-and-mcp"
+++

Run `critx-workflow capabilities` to see which operations and providers your build supports. To use the tools over [MCP](/workflow/agents/), select a build with the `mcp` feature and start `critx-workflow-mcp --root ABS_WORKSPACE`.

:::heading level=2 id=commands
Commands
:::

Use the command names below after `critx-workflow`. Replace `WORK` with the work ID returned by `work`. To reconstruct a delivery, [follow the records](/workflow/reference/) from the original selection to the decision.

:::heading level=3 id=plan
Plan, select, and run
:::

| Command | Task | Result / MCP tool |
| --- | --- | --- |
| `capabilities` | Check available operations and [build features](/workflow/crates/). | `critx_workflow_capabilities` |
| `project` | [Initialize, migrate or attach](#project) a project and stage a recipe or [target records](#target-records). | `critx_workflow_project` |
| `guidelines update` | [Compare or update](/workflow/reference/#guidelines) the policy lock and Cargo lints. | `critx_workflow_guidelines_update` |
| `work` | [Select checks or freeze a plan](/workflow/workflows/) with `quick`, `change`, `mission` or `release`. | `critx_workflow_work` |
| `run WORK` | Execute selected checks on an available runner and [reconcile attempts](/workflow/workflows/#reconcile). | `critx_workflow_run` |

:::heading level=3 id=review
Review, decide, and authorize
:::

| Command | Task | Result / MCP tool |
| --- | --- | --- |
| `dash` | [Find an attempt](/workflow/evidence/) and inspect stage receipts. | Local dashboard |
| `review WORK` | [Inspect with `--inspect` or save a revision](#inspect-review). | `critx_workflow_review` |
| `decide WORK` | [Evaluate delivery criteria](/workflow/change-review/) against the supplied evidence. | `critx_workflow_decide` |
| `authorize ROUND` | Display the [release sheet](/workflow/other-commands/#recover-a-round) on the release host. | `critx_workflow_authorize` returns terminal instructions only. |

:::heading level=3 id=cases
Assurance cases and ADD
:::

| Command | Task | Result / MCP tool |
| --- | --- | --- |
| `gsn` | [Draft or challenge a case](/workflow/assurance-driven-development/#case-commands), trace impact or inventory the originals. | `critx_workflow_gsn` |
| `assurance-case-inspect`, `assurance-case-plan` | Check bindings and identify unsupported claims. | `critx_workflow_assurance_case_inspect`, `critx_workflow_assurance_case_plan` |
| `assurance-case-fold`, `assurance-case-project` | [Bind results to a successor](/workflow/assurance-driven-development/#fold-evidence) or project a diagram. | `critx_workflow_assurance_case_fold` for the fold. The CLI writes the projection. |
| `assurance-set-plan`, `assurance-set-refresh`, `assurance-set-check` | [Order case repairs and check cross-case support](/workflow/assurance-driven-development/#linked-cases). | Work order, updated set descriptor or binding report |
| `add policy` | [Derive examination criteria](#policy) from requirements, a deployment or a case. | `critx_workflow_add` |
| `add check`, `add bundle`, `add status` | [Check the ADD gates and seal or inspect a handoff](#add). | `critx_workflow_add` |

:::heading level=3 id=agents
Agent context, graphs, and infrastructure
:::

| Command | Task | Result / MCP tool |
| --- | --- | --- |
| `context`, `memory` | [Inspect messages and retrieve context](/workflow/context/#connect-an-mcp-client) within the attached roots. | `critx_context`, `critx_memory` |
| `repo-graph` | [Build, query and annotate](#graphs) code and assurance relationships. | `critx_repo_graph` |
| `infra` | [Stage and verify](#infra) a runner environment. Use the CLI for live changes. | `critx_workflow_infra` for dry runs |
| `host`, `delegate` | [Install a host integration](/workflow/host-install/) or [dispatch a configured role](/workflow/agents/#delegate). | Local configuration or dispatch record |

:::heading level=3 id=packaging
Packaging, privacy, and signing
:::

| Command | Task | Result / MCP tool |
| --- | --- | --- |
| `handoff WORK --output DIR` | [Stage a frozen delivery](/workflow/handoff/#select) for offline examination. | `critx.inventory/1` and originals |
| `archive`, `archive-verify`, `archive-restore` | [Pack, check or restore](/workflow/archive/) the selected files. | Archive, manifest check or restored files |
| `privacy` | [Scan for sensitive data](/workflow/other-commands/) or prepare disclosure copies. | Findings or separate public and restricted records |
| `artifact-sign`, `artifact-verify` | [Sign or authenticate a bundle](/workflow/guides/ARTIFACT-SIGNING.md) against the selected trust roots. | Detached signature or verification report |

:::heading level=3 id=shared-options
Shared options
:::

- `--root REPO` selects the workspace for relative paths and work records. The CLI defaults to the current directory.
- `--overlay DIR` places Workflow state outside a read-only subject. Choose a disjoint directory. The flag overrides `CRITX_OVERLAY_DIR`.
- For lifecycle checks, exit `0` means the operation succeeded, `1` reports a failed check or finding, and `2` signals invalid input, refusal or a blocked operation. Inspect the result for the affected stage or criterion. A successful inspection can still report an incomplete case.

:::heading level=2 id=project
Select the subject and its state directory
:::

The CLI accepts `--root` and `--overlay` before or after a project subcommand. For an external project over stdio, start `critx-workflow-mcp --root ABS_REPO --overlay ABS_STATE`. The server binds both directories for the session. A project request may repeat the absolute `overlay` as a consistency check. It cannot redirect the server to another directory.

| CLI after `critx-workflow` | Arguments for `critx_workflow_project` |
| --- | --- |
| `project init --lang c --domain tool --strength V3` | `{"action":"init","lang":"c","domain":"tool","strength":"V3"}` |
| `project migrate --target-strength V4 --output adoption` | `{"action":"migrate","target_strength":"V4","output":"adoption"}` |
| `project attach --domain safety-critical` | `{"action":"attach","domain":"safety-critical"}` |
| `project recipe --output delivery --record-output ctest=report.xml` | `{"action":"recipe","output":"delivery","record_output":["ctest=report.xml"]}` |

Initialize a writable root without an overlay. Attach only with an overlay. Use relative MCP paths for files and output directories. See [verification routes](/workflow/verification-routes/) for the generated files, language choices and report formats.

:::heading level=2 id=target-records
Stage samples and paired traces over MCP
:::

Call `critx_workflow_project` with the same workspace keys as the [measurement command](/workflow/verification-routes/#measurement). Send one object per channel. The integer bounds use the declared scale.

```json
{
  "action": "measurement", "id": "response",
  "environment": "hil_bench", "required_environment": "hil_bench",
  "target_id": "board-2", "clock_domain": "monotonic_us",
  "artifact": "controller.bin", "stimulus": "steps.jsonl", "samples": "samples.csv",
  "channels": [
    {"id": "response", "column": "response_us", "unit": "us", "scale": 10,
     "min_samples": 2, "min_value": 0, "max_value": 125, "requirement_ids": ["R1"]}
  ],
  "output": "measured"
}
```

For [instrumentation equivalence](/workflow/verification-routes/#equivalence), name the distinct images and the two traces from the same stimulus corpus. Supply both timing limits together. Choose a sink only when the probes share no mutable control state and allocate nothing in the control loop.

```json
{
  "action": "equivalence", "id": "probes", "environment": "hil_bench",
  "instrumentation_kind": "tracing", "probe_sink": "ring_buffer",
  "uninstrumented_artifact": "controller.bin", "instrumented_artifact": "traced.bin",
  "stimulus_corpus": "steps.jsonl",
  "uninstrumented_trace": "base.jsonl", "instrumented_trace": "traced.jsonl",
  "deadline_us": 15, "max_overhead_us": 2, "require_instrumented_within_deadline": true,
  "requirement_ids": ["R1"], "output": "paired"
}
```

Inspect `result.record` and `result.inventory` in the reply. The CLI and MCP produce identical record bytes for equal inputs. Use `result.project_formats` from `critx_workflow_capabilities` to match each action to its reader.

:::heading level=2 id=inspect-review
Inspect a review without saving
:::

Use a work ID (`WORK`) or workspace-relative path (`FILE`) to compare delivered files with their baseline before recording a revision. Each removed or added hunk receives its own review unit per criterion, so judging one line does not cover another.

| CLI after `critx-workflow` | Arguments for `critx_workflow_review` |
| --- | --- |
| `review WORK --inspect` | `{"action":"inspect","work":"WORK"}` |
| `review FILE --inspect` | `{"action":"inspect","work":"FILE"}` |
| `review WORK` | `{"action":"save","work":"WORK"}` |
| `review WORK --draft notes.json` | `{"action":"save","work":"WORK","draft":"notes.json"}` |

For a worked example, inspect `heading` or `subject.json` in the [reviewed heading checkout](https://github.com/CritX-AI/CritX-Workflow/tree/main/examples/reviewed-heading) after changing `subject.json` to observe separate `AC-1` units for the removed and added lines.

The MCP action is required. Inspection accepts a work ID or one workspace-relative file, without a draft. It writes neither review state nor a journal. Saving appends an immutable revision. Supply `draft` only for an annotated `critx.review/1` based on the latest saved revision. On the CLI, `review FILE` without `--inspect` or `--draft` normally opens Review Studio.

1. Read `result.selection`. For planned work, compare the objective, scope and criteria with `result.scope.plan`. For a change selected without a plan, check the base commit, activities, skipped inputs and imported `requirement_sets`. A selected check does not establish that it ran.
2. Check `result.units[].side` and `unit.subject`. Read the original at `input.key` under the attached root. If `input.commit` is present, read the Git blob at `COMMIT:KEY` instead of the working file. Match the length and SHA-256 in `unit.anchor.revision`, then read `unit.anchor.target.span` from `start` up to but excluding `end` in bytes. Compare that span’s digest with `unit.item_sha256`. The future review’s `revision.key` need not exist yet.
3. Check `result.saved.review` for the latest publication, or `saved: null` if none exists. Compare its scope and subjects with the current ones. Follow `saved.remarks[].evidence` to `saved.evidence`. When a cited path changed, `saved.retained_inputs` maps the key to the retained copy that matched the binding. Restore missing or altered published bytes at the indicated key rather than substituting an older save.
4. Read `result.unjudged` and each unit’s `reason`. A missing unit, stale binding, changed plan, waiver or absence of a judgment leaves work for the reviewer. `current_claim` means a saved judgment matches this unit. Check `saved.open_remarks`, `saved.unlocated_remarks` and `saved.claimed_closures` even when the count is zero. Only the [checkout decision](/workflow/change-review/) evaluates witnessed review credit.

If another command holds the work lock, let it finish before inspecting again. Repeat inspection after an edit; an earlier report does not reserve a revision or authorize a save.

:::heading level=2 id=add
Check and seal ADD evidence
:::

| CLI after `critx-workflow` | Arguments for `critx_workflow_add` |
| --- | --- |
| `add check --auto-graph` | `{"action":"check","auto_graph":true}` |
| `add check --auto-graph --discovery disc.json --examination exam.json` | `{"action":"check","auto_graph":true,"discovery":"disc.json","examination":"exam.json"}` |
| `add bundle --output out/candidate --id rc1 --auto-graph --review review.json` | `{"action":"bundle","output":"out/candidate","id":"rc1","auto_graph":true,"review":["review.json"]}` |
| `add status` | `{"action":"status"}` |
| `add status --bundle out/candidate` | `{"action":"status","bundle":"out/candidate"}` |
| `add policy --requirements req-set.json --output out/req-policy` | `{"action":"policy","requirements":"req-set.json","output":"out/req-policy"}` |
| `add policy --deployment compose.yaml --from compose --output out/deploy-policy` | `{"action":"policy","deployment":"compose.yaml","from":"compose","output":"out/deploy-policy"}` |
| `add policy --case assurance-case.json --output out/case-policy` | `{"action":"policy","case":"assurance-case.json","output":"out/case-policy"}` |

For a design handoff, pass `--allow-design-only` or `"allow_design_only":true`. Check `review_coverage.candidate_review_satisfied` before using the result for delivery.

Both transports select `assurance-case.json`, `.critx/repo-graph.json`, the optional `.critx/repo-graph.overlay.json`, and `critx-guidelines.lock`. Override them with `--case`, `--graph`, `--graph-overlay`, and `--lock`. Use `--infra` for an inventory or its directory, `--review` for saved reviews or critic verdicts, and optional `--discovery` or `--examination` to attach `critx.test-discovery/1` suite populations and `critx.examination/1` obligation counts alongside the requirement-to-test trace summary (`add status --bundle` also detects those artifacts automatically when sealed inside a bundle).

:::heading level=2 id=policy
Generate examination policies from project inputs
:::

Use `add policy` (`{"action":"policy", ...}`) to derive deterministic `critx-cert-policy/1` (`release: "Hephaestus"`) criteria and a `critx.inventory/1` bundle instead of hand-authoring policy JSON:

- Pass `--requirements FILE` with a frozen `critx-plan/1`, a `regen.requirement-set/1` record, or an external specification (`--from rst-needs|reqif|needs-json|sysml|sysml-json`, plus optional `--needs-config` and `--mapping` via ReGen) to emit `binding_field_equals`, `binding_matches`, and native `artifact_valid` criteria; inputs without explicit verification bindings refuse fail-closed with exit `2`.
- Pass `--deployment FILE` (`--from compose|k8s|pod|nixos|quadlet|ansible|terraform|puppet|chef|salt`) to normalize the stack into `workload.json` (`critx.workload-spec/2`) via ReGen and pin every service's SHA-256 image digest, `read_only_rootfs` flag, and published port mappings; unpinned `:latest` or digest-less images refuse fail-closed.
- Pass `--case FILE` (`critx.assurance-case/2`) to emit `artifact_valid`, `assurance_case_structure`, `assurance_case_evidence_binding`, and `assurance_case_completeness` criteria together with `binding_matches` rows for every bound `Sn*` solution path.

On the CLI, `--regen ABS_PATH` selects an explicit ReGen binary; MCP requests refuse `regen` overrides (`AoU-6`) and resolve `tools.regen` from `critx-host.json` or absolute `PATH` entries. Pass `--discovery FILE` and `--examination FILE` to `repo-graph overview` (`critx_repo_graph` with `{"action":"overview","discovery":"...","examination":"..."}`) to inspect listed versus skipped test suites and CERT obligation counts next to the requirement trace graph.

When no transformation applies, use `--defer-transform NOTE` with a note such as `"J-DEFERRED: This change has no derived formats."`. The `critx_workflow_add` tool takes the corresponding `snake_case` field names without leading hyphens, such as `auto_graph` and `defer_transform`. Supply `review` as an array and use relative paths under the attached root without symlinks.

Workflow looks for `regen.project.json` in the root, `docs/`, and `guide/`. Project file paths start at the project directory. A completed `regen-metrics.json` in any of these locations can bind a conversion when each input, output, and evidence ID names a local file with the recorded length and SHA-256. Put an exact case projection in `projection.json` or a transformation receipt with workspace-relative `inputs` and `outputs` byte bindings in `.critx/transformations/`. Check the gate notes before retrying. Choose an empty or new output directory outside the indexed source paths, such as `out/candidate`.

ADD charges reads across the request, including evidence, graph sources, and the final copy. The default limits are 256 MiB per file, 4 GiB across reads, and 65,536 entries for discovery. A `limit_exceeded` refusal identifies the exhausted budget in `error.where`. Reduce the selected inputs and retry.

For a [local policy change](/workflow/assurance-driven-development/#working-tree), call `critx_workflow_guidelines_update` with `{"from":"sources/guidelines","working_tree":true,"check":true}`. Omit `check` to update the lock and applicable Cargo lints. Use the CLI when the policy checkout is a sibling of the attached root.

:::heading level=2 id=graphs
Inspect the repository graph and edit its architectural overlay
:::

| CLI after `critx-workflow` | Arguments for `critx_repo_graph` |
| --- | --- |
| `repo-graph build --render-dir views` | `{"action":"build","render_dir":"views"}` |
| `repo-graph overview --focus critx-workflow` | `{"action":"overview","focus":"critx-workflow"}` |
| `repo-graph query --term RepositoryRoot --neighbors 2` | `{"action":"query","term":"RepositoryRoot","neighbors":2}` |
| `repo-graph impact --changed crates/critx-workflow/src/mcp/mod.rs` | `{"action":"impact","changed":["crates/critx-workflow/src/mcp/mod.rs"]}` |
| `repo-graph path --from mod:src/lib.rs --to gsn-goal:G1` | `{"action":"path","from":"mod:src/lib.rs","to":"gsn-goal:G1"}` |
| `repo-graph overlay annotate --target src/lib.rs --author agent --summary "..."` | `{"action":"overlay","op":{"kind":"annotate","target_id":"src/lib.rs","author":"agent","summary":"..."}}` |
| `repo-graph check` | `{"action":"check"}` |

When an external `--overlay` is attached, `critx_repo_graph` writes `.critx/repo-graph.json`, `.critx/repo-graph.overlay.json`, and any `render_dir` book inside the overlay without modifying the subject checkout. In multi-repository umbrella roots containing multiple distinct `critx.assurance-case/2` documents, goal and solution node IDs carry their `case.id` prefix (`gsn-goal:CASE:ID`, `gsn-solution:CASE:ID`) and resolve cross-case `away_goal` edges automatically.

:::heading level=2 id=infra
Stage and verify runner infrastructure
:::

| CLI after `critx-workflow` | Arguments for `critx_workflow_infra` |
| --- | --- |
| `infra init --output verify-cell --format compose --with-validators` | `{"action":"init","output":"verify-cell","format":"compose","with_validators":true}` |
| `infra setup --input verify-cell/compose.yaml --from compose --to compose,k8s,quadlet --output verify-bundle` | `{"action":"setup","input":"verify-cell/compose.yaml","from":"compose","to":["compose","k8s","quadlet"],"output":"verify-bundle"}` |
| `infra verify --bundle verify-bundle` | `{"action":"verify","bundle":"verify-bundle"}` |
| `infra status --bundle verify-bundle` | `{"action":"status","bundle":"verify-bundle"}` |
| `infra teardown --bundle verify-bundle` | `{"action":"teardown","bundle":"verify-bundle"}` |

Over MCP, `critx_workflow_infra` operates strictly in dry-run staging and verification mode (`AoU-6`): requests setting `apply: true` or supplying an explicit `regen` executable path refuse fail-closed with exit `2`. Run live container or service provisioning (`--apply`) explicitly from the CLI after inspecting the staged `critx.inventory/1` and `rollout.json` startup waves.


## Select incremental verification

Run `critx-workflow verify --incremental --base HEAD --plan-only` to inspect affected catalog cells, omitted checks and fallback reasons. A stage identifies a host or a container. Use `--targets`, `--stages` and `--suites` with comma-separated IDs to narrow the selection. Omitting `--plan-only` writes a private campaign before dispatch. Linux execution needs the pinned guard and a working user service manager. When shipping runner inputs change, the guarded worker builds a private runner and Workflow executable from the selected snapshot, then compares the runner capabilities with the campaign. A failed build, a different catalog, missing transport or an unavailable durable registry leaves the affected work pending.

Use `verify status RUN` to reopen a journal, or `verify --incremental --resume-from latest` to compare against the previous snapshot. `--keep-build-cache` retains build products. Only validated original receipts can earn reuse. A clean comparison returns `no_changes` and earns no test credit. A settled incremental selection can return `incremental_passed`. Full release mode rejects filters, cache retention and resumed work. Neither result grants domain acceptance or release authority.

The MCP tool `critx_workflow_verify` accepts actions `plan`, `run` and `status`. Send filter arrays with a plan or run, and a `run_id` with status. Release execution is CLI-only.

## Export raw context citations

With the `cli,lcm` features and an accessible native archive, run `critx-workflow context summary-dag export DAG_ID NODE_ID --output NEW_DIR` with the session options. The export expands children to authenticated source ranges, checks whole captures and writes `citations.json` alongside each capture's manifest, raw bytes and distinct chunks. A citation binds a zero-based byte offset, length and range digest to a logical key. Long ranges split at 16,384 bytes. Keep the directory private because it contains complete originals, including bytes outside the cited ranges.
