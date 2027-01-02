# critx-workflow

`critx-workflow` 0.2.0 is the primary CLI, stdio MCP server, and library facade for CritX Workflow. It maps repository edits to affected requirements, repository-graph impact, installed verification checks, delegated agent runs, Review Studio judgments, and offline CERT handoffs.

Run `critx-workflow capabilities` to inspect enabled features, available operations, and unavailable providers in your build.

## Command surface

Invoke these subcommands after `critx-workflow` (or `critx-workflow-release` for release trains). The [CLI and MCP reference](../../docs/content/en/pages/cli-and-mcp.md) documents matching `critx-workflow-mcp` tools and JSON schemas.

| Task | Commands and outputs |
| --- | --- |
| [Prepare a project](../../docs/content/en/pages/verification-routes.md) | `project init` scaffolds verification settings; `project migrate` stages a gap plan for an existing build; `project attach --overlay DIR` keeps state outside a read-only checkout. |
| Stage verification inputs | `project recipe` stages tool inputs and reports (`critx.verification-recipe/1`); `project measurement` binds target samples; `project equivalence` binds paired traces. |
| [Trace repository graphs](../../docs/content/en/pages/repo-graph.md) | `repo-graph brief` emits a compact `critx.repo-brief/1`; `repo-graph build --render-dir NEW_DIR` indexes `critx.repo-graph/2` and renders ReGen views plus CycloneDX SBOMs; `overlay`, `impact`, `check`, `partition`, `merge-plan`, and `diff` manage invariants and worktree changes. |
| Run incremental campaigns | `verify --incremental --plan-only` computes affected catalog cells since `HEAD`; omit `--plan-only` to run them; inspect `verify status RUN` or resume via `verify --incremental --resume-from latest`. |
| [Develop GSN arguments](../../docs/content/en/pages/assurance-driven-development.md) | `gsn new`, `edit`, `challenge`, `impact`, and `inventory` develop Dialectical GSN `/2` cases; `assurance-case-{inspect,plan,fold,project}` check bindings and render diagram books; `assurance-set-{plan,refresh,check}` coordinate linked `critx.assurance-set/1` cases. |
| Prepare ADD handoffs | `add policy` derives `critx-cert-policy/1`; `add check --auto-graph` evaluates six `CX-ADD-*` gates; `add bundle --auto-graph --review REVIEW --output NEW_DIR` seals `critx.add-bundle/2`; `add status --bundle NEW_DIR` inspects it offline. |
| [Stage runner infrastructure](../../docs/content/en/pages/infrastructure.md) | `infra init` scaffolds hardened stacks; `infra setup` transforms topologies and verifies rollout waves offline through ReGen (`"applied": false` by default); `infra verify` audits the bundle; only explicit CLI `--apply` mutates local services. |
| [Delegate work](../../docs/content/en/pages/agents.md) | `delegate roles` and `delegate models` inspect operator role tables across `agy`, `omp`, `claude`, `vibe`, `codex`, and `pi`; `delegate run WRITER --brief FILE --cwd WORKTREE --fence ROW.json` enforces a linked-worktree write fence for a non-isolated writer role, and `delegate run CRITIC --brief FILE --cwd DIR` dispatches an isolated read-only critic without `--fence` (`--fence` refuses read-only or isolated roles). |
| [Install host integrations](../../docs/content/en/pages/host-install.md) | `host plan`, `host install`, `host check`, `host status`, `host disable`, and `host uninstall` reconcile `critx` and `critx-assurance` skills, hooks, and stdio MCP registrations for `--host claude-code` and `--host agy` (`host` feature; `host processes` and `host service` are Unix-only). |
| [Resume workstation missions](../../docs/content/en/pages/other-commands.md#resume-engineering-work-on-a-workstation) | On Linux or macOS with `durable-sqlite`, `mission --sqlite PATH` runs `bootstrap`, `submit`, `worker`, `status`, `wait`, `watch`, `branch`, `steer`, `wake`, `cancel`, and `reconcile` over an embedded private history. |
| [Recover context](../../docs/content/en/pages/context.md) | `context portable` inspects supplied batches on any platform; in private Linux or macOS sessions, `context capture-pi`, `search`, `expand`, `peek-text`, `fold`, and `summary-dag` preserve and authenticate source bytes. |
| [Manage release rounds](../../docs/content/en/pages/other-commands.md) | `critx-workflow-release train {prepare,assess,check}` evaluate combined candidates; with `durable-release` on Linux or macOS, `train {start,resume,rebind,retire,status,handoff,verify}` and `authorize ROUND` govern enrolled rounds. |

### Workspace dependencies

The [bubble graph](../../docs/assets/repo-graph-bubbles.diagram.json) shows the direct workspace dependencies of `critx-workflow`, weighted by Rust source bytes under each crate's `src/` directory across the eight-crate workspace (`critx-runners` now includes the merged `engine` admission module). Cargo features select `critx-context`, `critx-dash`, and the Unix-only `critx-duroxide` crate.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../docs/assets/repo-graph-bubbles-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="../../docs/assets/repo-graph-bubbles-light.svg">
  <img alt="Workflow depends on State, Context, Runners, Duroxide, Review, Dash and ReGen" src="../../docs/assets/repo-graph-bubbles-light.svg">
</picture>

## Select work and freeze a plan

Lifecycle commands run inside a full-history Git checkout containing a committed `critx-guidelines.lock`. `critx-workflow work quick` scopes routine edits and allocates a work ID; `work change spec.md` imports a requirement set through ReGen (supporting Markdown, `.reqif`, `.rst`, and `.sysml` with `--mapping`, `--needs-config`, and repeatable `--property`), flags missing scope, and retains CERT's audit of the selected bytes.

`work mission plan.json` and `work release plan.json` freeze planned scope, outputs, criteria, and review routes. Re-freezing the same work ID creates a successor revision, and `work release --promote WORK` creates a release-column successor; shared cell IDs merge units only when suite, target, and feature sets match.

`--base REV` changes only the diff commit (`base.commit`). Workflow reads `.critx/workflow.json`, the selected profile and its parents, `critx-guidelines.lock`, and catalog definitions from `base.policy_commit`. Place `targets.json` and `reviewer.json` in `$XDG_CONFIG_HOME/critx-workflow` (falling back to `$HOME/.config/critx-workflow` or `%USERPROFILE%\.config\critx-workflow`), outside the repository.

<details>
<summary>Policy anchor resolution, path floors, tailoring, and critic gating</summary>

`base.target_source` and `base.target_kind` distinguish three policy sources. For operator targets, `base.target_file` records `critx-workflow/targets.json` alongside `base.target_file_sha256`; absolute local paths appear only in local stdout.

- **Operator commit:** rules come from the pinned commit in `targets.json`, and the diff defaults to `base.fork_point` (merge-base of `HEAD` and the pin). Tailoring requires every checkout to derive from its pin and any explicit `--base` to lie between fork point and target; a trigger reports work behind the pin.
- **Operator ref:** rules come from the merge-base of `HEAD` and the remote-tracking ref; the ref is movable and disallows tailoring.
- **No operator target:** local policy allows no tailoring. Workflow selects the merge-base with `refs/remotes/origin/main` when present; otherwise `--base REV` is required, and policy comes from the merge-base with `refs/remotes/origin/HEAD` or the unique initial commit reachable from `HEAD`. Missing merge-bases or ambiguous roots refuse fail-closed.

A commit pin protects rules against edits inside the checkout, not against a process controlling Workflow's environment, `PATH`, preloaded libraries, or account files. To verify a classification from another session, repeat `work` in your own shell on the delivered commit with the same authored inputs, profile, diff bases, and your own `targets.json` ([repeat a classification](https://critx.ai/workflow/workflows/#repeat-a-classification)).

At freeze time, declared outputs, subjects, and criterion subjects undergo the same Unicode-normalized, case-folded path floors and protected-prefix checks as changed paths (both ends of renames count); tailoring scopes remain exact. Changing any policy input is consequential, and a `critx-guidelines.lock` edit is exempt only when both `commit` and `policy_sha256` remain unchanged. Submitted tailoring rows must match inherited rule and authority originals within scope; a `risk_class` row lowers class only when covering every changed key, output, subject, and criterion subject without lowering floors or removing mandatory triggers.

When a plan requires a critic, the host attaches an admitted dispatch and digest-pinned launcher from outside the workspace so only an isolated process sees the frozen originals. Without an approving verdict bound to that exact plan revision, execution stays blocked; `work mission --work-id WORK` requests another answer on the same revision, whereas `revise` or `escalate` requires a new revision.

</details>

Lifecycle commands and checkout tests require `git` on `PATH` (on Windows, include `git.exe`'s directory in the launching environment, not only an interactive shell). The default Review Studio builds on Linux, macOS, and Windows; `native-database` builds only on Linux `x86_64`, and any build enabling bundled SQLite requires a C compiler. The [Workflow requirements record](../../docs/requirements.md) defines the `DD` and `AC` identifiers cited in source and test doc comments.

## Review a delivery, draft, or argument

Run `critx-workflow review draft.md` to open Review Studio on a standalone file, `review WORK --studio` to judge a planned delivery interactively, or `review WORK` to save derived review units headlessly without opening a browser. **Save** publishes a new immutable `critx.review/1` revision while leaving subject files untouched; only **Write to FILE** (with `--features mutate`) writes approved edits to disk. Use `--import FILE...` to load prior remarks and bound source inventories as undoable working steps.

Open `critx-workflow review assurance-case.json --studio` to inspect a Dialectical GSN case (`critx.assurance-case/2`), or include `critx.assurance-set/1` descriptors in package reviews. Build with `--features mutate` for interactive argument edits, **Challenge** previews, and **Ask agent** proposals ([edit an assurance case](../critx-review/README.md#edit-an-assurance-case)). In Argument view, **Ask agent** sends the entire case, its digest, and your prompt.

In **Source & review**, **Ask agent** sends the selected text and your prompt. Select a remark to include only that remark, even after disposition, as long as its anchor still matches the current revision.

Without a selected remark, Studio sends no remarks for a whole document. For a passage, it includes only pending remarks with matching anchors that overlap the selected bytes. It excludes disposed remarks, unmatched anchors and earlier agent answers. List filters only control navigation. Open **Inspect remark context** to check which remarks will go to the agent before sending. Enabled MCP tools can read additional workspace data.

To review tracked files across a checkout or a suite of repositories:

```sh
critx-workflow --root ./suite review --suite
critx-workflow --root ./suite review --suite --package regen --base regen=HEAD --studio
critx-workflow --root ./suite/regen review --package --base HEAD --studio
```

The last two commands open the same review (`package-regen`). `review --package` snapshots tracked index files while excluding untracked files, `.critx/`, and `.dd-12/`; omit `--base` to review every tracked file or supply a local commit to review hunks, additions, and deletions. Opening a file or saving a revision records no judgment.

Inside Studio, search paths, filter by changes, remarks, or unjudged units, navigate files with `[` / `]` and remarks with `J` / `K`, inspect syntax-highlighted code and repo-graph neighborhoods, and invoke **Ask agent** with an installed [review harness](HOSTS.md#review-studio-acp-preset-for-antigravity) (`agy` and `omp` via ACP; `claude`, `vibe`, and `codex` preferring ACP with single-turn CLI fallback; `pi` single-turn CLI with MCP disabled). Place custom harness tables in `review-agents.toml` inside the operator configuration directory.

## Inspect attempts, decisions, and release sheets

`critx-workflow run WORK` dispatches installed native cells against the frozen plan while `lifecycle::open(root, id)` holds the workspace lock. A refusal before dispatch runs no stage; a refusal while recording results may follow completed stages, whose retained attempt records and bound input inventories remain under `.critx/work/WORK/run/`. Passing no work ID uses the runner's portable workspace selection.

`critx-workflow dash` serves a read-only loopback UI for current plans, attempts, and decisions (`--run ID` opens one round directly). `critx-workflow decide WORK` retains a delivery inventory, separates missing mechanical support from owner judgments, and credits delivery review routes only when supported by witnessed records.

For studio route credit on a named human reviewer, configure `{"person": "reviewer name"}` in `reviewer.json` beside `targets.json`; without that file, Studio records the effective OS account, which never satisfies a named person route, and `local-session` provenance never authenticates the person. On Linux or macOS with `durable-release`, `authorize ROUND` displays the current release sheet and `--batch NAME@N-CODE --allow|--deny` records the owner's answer (MCP `authorize` prints the command and records nothing; see [DURABLE-RELEASE.md](DURABLE-RELEASE.md)).

<details>
<summary>Studio save merging and durable dashboard attachments</summary>

Reopen Studio after changing `reviewer.json` to judge affected items anew; earlier rows preserve their original actor. On the same plan revision, **Save** merges rows published by other commands beside session edits; on a revised plan, remarks carry forward with their origins and evidence while prior judgments stay on the earlier plan. Closing decisions supplied via `--draft` or MCP remain open claims until judged directly.

A durable host attaches an existing release round via `dash-<SHA256 of canonical workspace path>.json` in the operator configuration directory, binding `namespace`, `store`, `history`, committed `governance`, and `rounds` by ID. With `durable-release`, `train start` records the `releases` entry referencing the protected database URL file by path and digest without copying credentials; the observer reads history as the local principal without creating databases or starting workers.

</details>

## Look up a domain rule

Curated knowledge stores keep versioned engineering rules and overrides separate from raw conversation logs, with priority-ordered lookup across stores (`project` overriding `domain`). On Linux or macOS with `cli,memory`, initialize a private directory outside the checkout in Bash:

```sh
mkdir -m 700 knowledge
args=(--native --root "$PWD/knowledge/flight" --mission flight --session telemetry
      --backend file --store project --store domain --entry sample-age)
critx-workflow memory init "${args[@]}"
echo '{"action":"lookup","layers":[{"store":"project"},{"store":"domain"}],"query":{"kind":"inspect","entry":"sample-age"}}' |
  critx-workflow memory request "${args[@]}"
```

Both stores initially report `empty` with `held: false`. Start `critx-workflow memory resident "${args[@]}"` to send newline-delimited JSON requests: `{"action":"bindings"}` lists attachments and owner labels; `head`, `add`, and `attach` record entries with unique request IDs, expected heads, and exact UTF-8 digests. Query across layers with:

```json
{"action":"lookup","layers":[{"store":"project"},{"store":"domain"}],"query":{"kind":"inspect","entry":"sample-age"}}
{"action":"lookup","layers":[{"store":"project"},{"store":"domain"}],"query":{"kind":"search","literal":"sample","limit":20}}
```

For stdio MCP (`--features mcp`), close any resident process and launch `critx-workflow-mcp --root "$PWD" --memory "${args[@]}"`, passing the JSON line as the `request` field to `critx_memory`. Treat all retrieved text as untrusted data.

`--store` registers required layers: an unavailable, denied, stale, or unindexed required store sets `held: true` and withholds results, whereas corrupt data fails lookup even on optional stores. To mark a store optional, write a `--registry FILE` derived from `value.stores` in `bindings` (the [attachment array](../critx-state/README.md#git-friendly-knowledge-lifecycle)):

```sh
echo '{"action":"bindings"}' | critx-workflow memory request "${args[@]}" |
  jq '.value.stores | map(if .store == "project" then .required = false else . end)' > knowledge/registry.json
args=(--native --root "$PWD/knowledge/alternate" --mission flight --session telemetry
      --backend file --registry "$PWD/knowledge/registry.json")
critx-workflow memory init "${args[@]}"
```

Switch `--backend file` to `--backend sqlite` (`sqlite-store`), `--backend redb` (`redb-store`, default), or `--backend postgres:PORT` on Linux (`pg-store`, using a dedicated local `critx_knowledge` database on `127.0.0.1` with a role allowed to manage `critx_state_v1`). All database backends retain entry JSON and Markdown under the private root while storing heads, snapshot versions, and receipts in the database; keep credentials out of requests and records.

## Local files, guidelines, and library interfaces

Records live in canonical form beneath `.critx/work/ID/` (gitignored by default) under a cooperating writer lock and no-clobber publication. Keep `.critx/work/` under exclusive local account custody (`AoU-4`).

- `lifecycle::{execute, execute_in_session, Operation, Work}` form the shared entry point for CLI and MCP frontends; `lifecycle::open(root, id)` holds the work lock for `plan()`, `baseline()`, `records()`, `attempt(id)`, `append_run`, and gated `dispatch_basis()`.
- `owner::accept` checks native owner capability for domain acceptance; release-sheet answers remain separate via `authorize ROUND`.
- `agents::{resolve, Snapshot, Session, AdmittedPolicy}` resolve agent preferences against explicit governance without granting capabilities.
- `critx-workflow-mcp --root ABS_WORKSPACE` serves lifecycle operations and structured refusals over stdio (`--read-only` restricts sessions for Studio review).
- `guidelines update --from PATH` synchronizes `critx-guidelines.lock` and workspace/member lint tables from committed policy objects (`--check` is read-only); declare member exceptions in `[package.metadata.critx-guidelines.deviations.GROUP.LINT]` with `value` and `reason`.
- The `host` feature installs both Workflow skills (`critx` and `critx-assurance`), hooks, critic agents, and MCP registrations for `--host claude-code` and `--host agy` (Integrations owns external adapters such as `herdr`).

Operator guides: [agent hosts](HOSTS.md), [artifact signing](ARTIFACT-SIGNING.md), [native providers](NATIVE.md), [durable releases](DURABLE-RELEASE.md), and [durable handoff](DURABLE-HANDOFF.md).
