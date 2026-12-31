<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/hephaestus-static.svg">
  <img src="docs/assets/hephaestus-animated.svg" width="112" height="112" alt="Hephaestus">
</picture>

# Hephaestus: CritX Workflow

CritX Workflow 0.2.0 connects requirements, repository impact graphs, selected checks, agent execution, and human review to the exact revisions they describe. Work at the terminal, in CI, or alongside coding agents while staging immutable originals so another engineer can examine the same evidence offline with CritX CERT without your harness or database.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/workflow-loop-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/workflow-loop-light.svg">
  <img alt="Workflow maps the change, selects checks and brings planned work and optional agent critique into Review Studio. CERT examines the ADD bundle and verification recipe offline." src="docs/assets/workflow-loop-light.svg">
</picture>

## Agentic workflow enhancements in 0.2.0

Coding agents modify repositories faster than manual review can track, while long sessions lose earlier constraints and green pipelines hide skipped checks. CritX Workflow 0.2.0 combines six offline mechanisms under one byte-bound lifecycle across eight workspace crates built on CritX Foundation 0.4.0, ReGen 2.2.0, and CritX CERT 0.3.0.

| Capability | Mechanism | Primary commands and records |
| --- | --- | --- |
| Repository graphs and incremental campaigns | SHA-256-indexed repository graphs, compact briefs, linked-worktree partitioning, and incremental verification plans that widen explicitly when dependency data is incomplete. | `repo-graph brief`, `repo-graph build --render-dir`, `repo-graph partition`, `repo-graph merge-plan`, `verify --incremental` (`critx.repo-graph/2`, `critx.repo-brief/1`) |
| Lossless context management | Pure-Rust canonical capture, Pi v3 JSONL tree preservation, derived SQLite FTS5 (`porter unicode61` + trigram) search with raw byte-offset provenance, and linked summary DAGs in `critx-context`. | `context capture-pi`, `context search`, `context expand`, `context summary-dag`, `context portable` (`critx.context.summary-dag/1`) |
| Cross-provider delegation and Review Studio | Six-host delegation (`agy`, `omp`, `claude`, `vibe`, `codex`, `pi`) with write fences and isolated read-only critics, paired with the Mineral Argent Review Studio for code, diffs, repo-graph neighborhoods, Dialectical GSN `/2`, and `critx.assurance-set/1`. | `delegate roles`, `delegate run`, `review WORK --studio`, `review --package --studio`, `review assurance-case.json --studio` (`critx.review/1`) |
| Reconciled agent host setup | Declarative preview, installation, drift verification, and cleanup of `critx` and `critx-assurance` skills, hooks, and stdio MCP registrations for Claude Code and Antigravity (`host` feature). | `host plan`, `host install`, `host check`, `host status`, `host uninstall` (`critx-host-install/1`) |
| ReGen-backed infrastructure and durable workflows | Deterministic runner topologies staged offline through ReGen (`"applied": false` by default; explicit CLI `--apply` for host changes) and replay-deterministic `critx-duroxide` workstation missions and release rounds. | `infra init`, `infra setup`, `infra verify`, `mission --sqlite`, `critx-workflow-release train` (`critx.infra-setup/1`, `critx.duroxide.mission/1`) |
| Assurance-driven handoff | Deterministic CERT policy derivation, six `CX-ADD-*` gates, verification recipes, and sealed original inventories for producer-free offline examination. | `add policy`, `add check`, `add bundle`, `project recipe`, `handoff` (`critx.add-bundle/2`, `critx.verification-recipe/1`) |

Workflow records and freezes supplied bytes without certifying a system, granting domain acceptance, or authorizing a release; accountable engineers retain those decisions.

## Install

Install the published binaries from crates.io with the pinned Rust toolchain (`1.100.1` in `rust-toolchain.toml`), Git, a native linker, and a C compiler:

```sh
cargo install critx-workflow --locked
cargo install critx-runners --locked
cargo install critx-cert --locked --features cli
cargo install regen-cli --locked
```

For containerized ReGen 2.2.0 execution without a local Rust build of `regen`, pull the published release container image (use `@sha256:...` from the release manifest for immutable digest pinning):

```sh
podman pull ghcr.io/critx-ai/regen:v2.2.0
```

`critx-cert` 0.3.0 requires `--features cli` for operational CLI commands (pass `--features cli,mcp` to also install `critx-cert-mcp`). Add `--features mcp` when installing `critx-workflow` to include the `critx-workflow-mcp` stdio server, `--features mutate` for interactive Review Studio file write-back and GSN editing, or `--features durable-sqlite` / `--features durable-release` on Linux and macOS for embedded SQLite missions and SQLite or PostgreSQL release rounds. To build directly from a source checkout with sibling repositories instead of crates.io, [resolve the locked dependencies](#resolve-the-locked-dependencies) first.

## Start with your project

Run `critx-workflow capabilities` at the project root on any [supported system](https://critx.ai/workflow/getting-started/#build-requirements) and compare `result.operations` with `result.unavailable`. Local change selection, GSN drafting, and portable context inspection need neither an agent harness nor a database server.

For a [C, C++, or Rust repository](docs/content/en/pages/verification-routes.md), `project init` creates verification settings and `project migrate` stages a gap plan for an existing build without replacing its manifests. For a read-only supplier checkout, `critx-workflow --root firmware project attach --overlay assessment` keeps all Workflow state outside the source tree; reuse `--root firmware --overlay assessment` on subsequent commands.

Drafting and inspecting a Goal Structuring Notation (GSN) argument works in any writable directory without Git. Change selection requires full Git history so Workflow can compare working files against the diff commit while reading governing rules from the policy commit:

- [Start a new project](https://critx.ai/workflow/getting-started/#new-project): commit `critx-guidelines.lock` and check definitions with the initial sources, and pass `--base HEAD` when no remote-tracking ref or operator pin is configured.
- [Use an existing checkout](https://critx.ai/workflow/getting-started/#existing-project): keep full history and verify `critx-guidelines.lock` at the policy commit, or pin the governing commit in `targets.json` ([policy source](https://critx.ai/workflow/workflows/#policy-source)); `--base` shifts only the comparison revision.

### Trace a change through the repository

Start with `critx-workflow repo-graph brief` to obtain a bounded `critx.repo-brief/1` digest of the source snapshot, packages, entry points, checks, and open GSN claims. Check `missing` and `omitted` before relying on its scope.

With `regen` on `PATH`, run `critx-workflow repo-graph build --render-dir NEW_DIR` to index the workspace as `critx.repo-graph/2` and publish offline views ([repository graphs](docs/content/en/pages/repo-graph.md)). Narrow multi-repository checkouts with `--include-root DIR`.

- Open `semantic/index.html` for an interactive `bubble_graph` grouping subsystems, packages, and modules.
- Open `architecture/index.html` to traverse dependencies and GSN claims across zoom levels, or `ledger/index.html` to filter the full graph ledger.
- Inspect the CycloneDX 1.6 inventory at `sbom/sbom.cdx.json` or generate it directly with `critx-workflow repo-graph sbom`.

Record subsystem boundaries, SHA-256-bound invariants, and declared cross-language links separately from the observed index with `repo-graph overlay add-subsystem`, `annotate`, and `link`. When `repo-graph check` flags a stale note after a source edit, review the changed file before rebinding it with `verify-note`.

### Run an incremental campaign

In a checkout with a verification catalog, `critx-workflow verify --incremental --plan-only` computes the affected checks since `HEAD` and states explicitly when incomplete dependency extraction widens selection. Run `critx-workflow verify --incremental` with the matching runner toolchain and cached dependencies; Linux execution uses the [validation guard and user service manager](docs/content/en/pages/verification-routes.md).

Inspect the private campaign journal with `verify status RUN`. After an interruption, `verify --incremental --resume-from latest` rechecks inputs and original receipts before reusing prior stage results. With the `mcp` feature, [`critx_workflow_verify`](docs/content/en/pages/cli-and-mcp.md) exposes `plan`, `run`, and `status`.

## Implement and check the change

1. Scope the edit. For a routine change, run `critx-workflow work quick --base HEAD`; for a requirement-driven edit, run `critx-workflow work change spec.md --base HEAD` and inspect the imported scope. Neither command dispatches tests.
2. Freeze a plan for consequential work. [Select a profile](docs/content/en/pages/workflows.md) defining expected outputs, verification cells, and review routes, then [challenge the GSN argument](docs/content/en/pages/assurance-driven-development.md) before implementation using the [critx-assurance skill](skills/critx-assurance/SKILL.md) to uncover missing premises.
3. Run mapped suites and retain attempts. Inspect `critx-runners capabilities`; when an installed suite covers the inputs and target, run `critx-workflow run WORK` and compare required test populations against [recorded attempts](docs/content/en/pages/evidence.md). Otherwise execute the project's own test command separately. Keep `.critx/work/WORK/` private and reassess evidence whenever an input changes.
4. Review and hand over originals. [Review delivered units](docs/content/en/pages/change-review.md) in Review Studio, evaluate criteria with `critx-workflow decide WORK`, and stage the selected originals and inventory with `critx-workflow handoff WORK --output ../handoff` for offline examination in [CritX CERT](https://critx.ai/cert/assurance-cases/#case-check).

## Worked examples

Inspect the [engineering projects and open-source integrations](examples/projects/README.md) to compare requirements against the assertions that actually ran, or inspect [Workflow's own assurance case](docs/content/en/pages/product-case.md).

To examine a synthetic test receipt with `critx-runners` on `PATH`, run the following command from the Workflow checkout:

```sh
critx-runners check crates/critx-runners/catalog/fixtures/failed-test/a1-test.json
```

Expect exit `1`: `fixture::checks::addition` expected `42` and observed `41`. Exit `2` indicates missing or unreliable support; inspect the cited files. Checking a record executes nothing from the fixture.

## Select a chapter edit

Add a sentence to a chapter in a disposable local clone and inspect the paths Workflow selects against `HEAD`. Keep the same shell if you continue to the heading exercise below; both walkthroughs use `jq`, and the heading exercise also uses Python 3 on `x86_64` Linux, `x86_64` Windows, or `aarch64` (ARM64) macOS.

POSIX shell:

```sh
cargo --config ci/cargo-siblings.toml build --locked -p critx-workflow -p critx-runners
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
trial=$(mktemp -d)
git clone --quiet --local --no-hardlinks . "$trial/chapter"
cd "$trial/chapter"
printf '\nKeep the original when you save a review.\n' >> crates/critx-workflow/tests/fixtures/lifecycle/chapter.md
critx-workflow work quick --base HEAD --work-id first > "$trial/selection.json"
jq -ec '.result | {work_id, changed: .selection.changed}' "$trial/selection.json"
```

```text
{"work_id":"first","changed":["crates/critx-workflow/tests/fixtures/lifecycle/chapter.md"]}
```

Windows PowerShell or PowerShell 7:

```powershell
cargo --config ci/cargo-siblings.toml build --locked -p critx-workflow -p critx-runners; if ($LASTEXITCODE -ne 0) { throw 'cargo failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PWD\target" }
$env:Path = "$target\debug;$env:Path"
$trial = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
git clone --quiet --local --no-hardlinks . "$trial/chapter"; if ($LASTEXITCODE -ne 0) { throw 'git failed' }
Set-Location "$trial/chapter"
[IO.File]::AppendAllText((Join-Path $PWD 'crates/critx-workflow/tests/fixtures/lifecycle/chapter.md'), "`nKeep the original when you save a review.`n")
$selected = critx-workflow work quick --base HEAD --work-id first; if ($LASTEXITCODE -ne 0) { throw ($selected -join "`n") }
$selected | jq -ec '.result | {work_id, changed: .selection.changed}'
```

```text
{"work_id":"first","changed":["crates/critx-workflow/tests/fixtures/lifecycle/chapter.md"]}
```

`first` is the work ID grouping this change and its records. Inspect `$trial/selection.json` (POSIX) or `$selected` (PowerShell) for the base commit and selected activities, then remain in the trial clone for the next section.

## Review a JSON heading

Freeze a `reviewed` plan against an original JSON document before changing its heading from `"Record"` to `"Record handling"`, run the installed `json-syntax` check, and derive review units (`examples/reviewed-heading/prepare.py` selects the catalog cell for `x86_64` Linux, `x86_64` Windows, or `aarch64` (ARM64) macOS).

POSIX shell:

```sh
python3 examples/reviewed-heading/prepare.py "$trial/heading"
cd "$trial/heading"
critx-workflow work reviewed plan.json --base HEAD > "$trial/plan.json"
printf '%s\n' '{"heading":"Record handling"}' > subject.json
critx-workflow run heading > "$trial/run.json"
jq -ec '.result.detail.cells[].report.detail.attempted_stages[] | {stage, outcome}' "$trial/run.json"
critx-workflow review heading > "$trial/review.json"
```

```text
{"stage":"json-syntax","outcome":"completed"}
```

Windows PowerShell or PowerShell 7:

```powershell
py -3 examples/reviewed-heading/prepare.py "$trial/heading"; if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the example' }
Set-Location "$trial/heading"
$planned = critx-workflow work reviewed plan.json --base HEAD; if ($LASTEXITCODE -ne 0) { throw ($planned -join "`n") }
[IO.File]::WriteAllText((Join-Path $PWD 'subject.json'), '{"heading":"Record handling"}' + "`n")
$run = critx-workflow run heading; if ($LASTEXITCODE -ne 0) { throw ($run -join "`n") }
$run | jq -ec '.result.detail.cells[].report.detail.attempted_stages[] | {stage, outcome}'
$review = critx-workflow review heading; if ($LASTEXITCODE -ne 0) { throw ($review -join "`n") }
```

```text
{"stage":"json-syntax","outcome":"completed"}
```

The `json-syntax` stage completed; if it is absent, inspect the cell report for a blocked launch or unavailable tool. Syntax validity leaves the wording decision to a reviewer.

## Judge the heading in the studio

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/heading-studio-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/heading-studio-light.png">
  <img alt="Review studio with the edited JSON heading “Record handling” selected and neither passage judged yet" src="docs/assets/heading-studio-light.png">
</picture>

Run `critx-workflow review heading --studio` from the heading project and open the loopback address it prints. A local account or configured name in `reviewer.json` records session provenance without authenticating the person; never operate the studio on another person's behalf. Skip this step to read the decision without recording a judgment.

Select the heading under **Draft selection**, then open **Finish review** to inspect both passages for criterion `AC-1`: the 21-byte baseline and the 30-byte edit. Choose a verdict, click **Save**, and wait for `Saved revision N: PATH` before stopping the studio with Ctrl+C; `subject.json` remains unmodified.

## Read the decision

Evaluate criterion `AC-1` alongside overall delivery fulfillment:

```sh
critx-workflow decide heading > "$trial/decision.json"
jq -ec '.result | {criteria: (.results | map_values(.status)), state}' "$trial/decision.json"
```

```text
{"criteria":{"AC-1":"accepted_on_evidence"},"state":"unfulfilled"}
```

Windows PowerShell or PowerShell 7:

Use `jq` here as well because the root checkout includes an empty JSON key that Windows PowerShell's `ConvertFrom-Json` rejects.

```powershell
$decision = critx-workflow decide heading; if ($LASTEXITCODE -ne 0) { throw ($decision -join "`n") }
$decision | jq -ec '.result | {criteria: (.results | map_values(.status)), state}'
```

```text
{"criteria":{"AC-1":"accepted_on_evidence"},"state":"unfulfilled"}
```

`AC-1` is `accepted_on_evidence`, while overall delivery stays `unfulfilled`: the syntax stage does not cover every member obligation, and a local studio judgment alone does not establish independent delivery review.

Run `critx-workflow dash` from the heading project to inspect saved plans, runs, and decisions read-only in a browser; stop the server with Ctrl+C.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/heading-dash-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/heading-dash-light.png">
  <img alt="Read-only dashboard listing the decision, JSON syntax run and plan; the selected decision shows revision 1 and its SHA-256 digest" src="docs/assets/heading-dash-light.png">
</picture>

The repository's [requirements record](docs/requirements.md) defines the identifiers cited in source and test doc comments.

## Resolve the locked dependencies

To build from a source checkout with sibling repositories, use Foundation at `b86812301dac7b67175e3c04f76fd519bd34865d` and CERT at `150f8b9e64521c27abe82c7b76f0840565685bc1` for the shared graph and ADD readers.

Place the matching checkouts beside Workflow at `../ReGen` (`2.2.0`), `../critx-foundation` (`0.4.0`), and `../critx-cert` (`0.3.0`). Cargo resolves those paths through `ci/cargo-siblings.toml` and builds `critx-review` from this workspace.

Install Git, `rustup`, a native linker, and a C compiler (the default `archive` feature compiles `zstd-sys`, and Review Studio and optional SQLite backends compile bundled SQLite). On Windows, install Git for Windows, the MSVC C++ build tools, and the Windows SDK. Only the walkthrough scripts require `jq` and Python 3 (`py` on Windows).

POSIX shell:

```sh
cargo --config ci/cargo-siblings.toml fetch --locked
```

Windows PowerShell or PowerShell 7:

```powershell
cargo --config ci/cargo-siblings.toml fetch --locked; if ($LASTEXITCODE -ne 0) { throw 'cargo fetch failed' }
```

Once dependencies are cached, add `--offline` to subsequent Cargo builds or proceed to [Select a chapter edit](#select-a-chapter-edit).

## Deepen verification, review, and coordination

### Review passages, repo-graph neighborhoods, and assurance arguments

Open `critx-workflow review WORK --studio` to judge a planned delivery, `review --package --studio` for tracked files in a checkout, or `review --suite` followed by `review --suite --package NAME --studio` across a directory of repositories. Review Studio uses the Mineral Argent surface, renders syntax-highlighted code and diffs via `regen_render::syntax`, shows digest-matched repository-graph neighborhoods, and previews structured `critx.assurance-set/1`, `critx.add-bundle/2`, and `critx.repo-graph/2` records alongside their exact UTF-8 source bytes.

For a Dialectical GSN case (`critx.assurance-case/2`), run `critx-workflow review assurance-case.json --studio`; build with `--features mutate` to [edit the argument](crates/critx-review/README.md#edit-an-assurance-case) and preview **Challenge** counter-goals before applying changes.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/gsn-studio-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/gsn-studio-light.png">
  <img alt="Review Studio shows an undeveloped alarm goal, its operating limits and the controls for editing or challenging the claim." src="docs/assets/gsn-studio-light.png">
</picture>

For cross-family critique inside Studio, select an installed [**Ask agent** preset](crates/critx-workflow/HOSTS.md#review-studio-acp-preset-for-antigravity). The `agy`, `omp`, `claude`, `vibe`, and `codex` presets support the Agent Client Protocol (ACP); `claude`, `vibe`, and `codex` also support single-turn CLI fallback, and `pi` runs a single CLI turn with MCP disabled in **Agent settings**. In Argument view, **Ask agent** transmits the entire case including paths and digests; in **Source & review**, it sends the selected passage together with touching or overlapping remarks (including hidden remarks and earlier agent answers), and enabled MCP tools in the configured harness can read additional workspace data. Check **Inspect remark context** before submitting sensitive drafts; agent replies record no reviewer judgment.

### Prepare assurance-driven evidence for offline examination

[Assurance-driven development](docs/content/en/pages/assurance-driven-development.md) (ADD) binds claims to verification receipts and review judgments. Keep policy, delivery bundle, and verification recipe directories separate:

1. Derive a deterministic `critx-cert-policy/1` policy from requirements, a deployment manifest, or a GSN case with `critx-workflow add policy --output POLICY_DIR` (`--requirements`, `--deployment`, or `--case`).
2. Evaluate the six `CX-ADD-*` gates against the current repository graph and saved review with `critx-workflow add check --auto-graph --review REVIEW`, inspecting missing subjects and open findings.
3. Seal the originals and inventory as `critx.add-bundle/2` with `critx-workflow add bundle --auto-graph --review REVIEW --output NEW_DIR`. Before delivery review, pass `--allow-design-only` instead of `--review REVIEW` to cover design evidence alone.

Use `project recipe --output RECIPE_DIR` to stage a `critx.verification-recipe/1` record with tool inputs and optional reports, then [hand over the bundle](docs/content/en/pages/handoff.md) for offline examination with `critx-cert`.

### Coordinate worktrees, hosts, and runner infrastructure

Partition writes across linked Git worktrees with `repo-graph partition`, then dispatch each worker under its fence via `delegate run ROLE --brief FILE --cwd WORKTREE --fence ROW.json`. Workflow executes the writer in a private projection and verifies changed paths before applying the patch. Compare committed candidates with `repo-graph merge-plan` to identify joint checks, and inspect structural deltas with `repo-graph diff`.

Configure workers in an operator-owned [delegation role table](docs/content/en/pages/agents.md). `delegate --host` selects `agy`, `omp`, `claude`, `vibe`, `codex`, or `pi`; GPT roles accept `--speed standard|fast|ultrafast`. For interactive editor integration, use `critx-workflow host plan`, `host install`, and `host check` (`--host claude-code` or `--host agy`) to reconcile project skills, hooks, and `critx-workflow-mcp` registrations ([host installation](docs/content/en/pages/host-install.md)).

For [runner infrastructure](docs/content/en/pages/infrastructure.md), `infra init` generates a hardened stack, `infra setup` transforms topologies and verifies rollout waves offline through ReGen (`"applied": false` by default), and `infra verify` audits the staged inventory. Only explicit CLI `--apply` mutates local services.

### Recover session context and durable missions

In a [private Linux or macOS session](docs/content/en/pages/context.md), `context capture-pi FILE` preserves Pi v3 JSONL session trees in `--mode active-leaf` (`ActiveLeaf`) or `--mode full-tree` (`FullTree`). For producer output exceeding 4 KiB, [stream an observation](crates/critx-context/README.md#preserve-producer-output-and-pi-sessions) before assembling prompts.

`context search` indexes captures in a disposable SQLite FTS5 (`porter unicode61` + trigram) sidecar and returns raw byte-offset provenance; `context expand` authenticates requested bytes directly against original chunks. A `critx.context.summary-dag/1` graph links derived summaries to verifiable source ranges retrievable via `context summary-dag expand`.

On Linux and macOS, enable `durable-sqlite` for [workstation missions](docs/content/en/pages/other-commands.md#resume-engineering-work-on-a-workstation). `mission --sqlite PATH` maintains a private embedded history for `critx.duroxide.verify-campaign/1`, `critx.duroxide.delegated-work/1`, and `critx.duroxide.context-compact/1` without a PostgreSQL server. Enable `durable-release` for interrupted SQLite or PostgreSQL release rounds; see the [platform feature matrix](docs/content/en/pages/crates.md).

## Workspace crates

| Crate | Scope |
| --- | --- |
| [`critx-workflow`](crates/critx-workflow/README.md) | CLI (`critx-workflow`, `critx-workflow-release`), stdio MCP (`critx-workflow-mcp`), lifecycle, `repo-graph`, `add`, `infra`, `delegate`, `host`, and `mission`. |
| [`critx-runners`](crates/critx-runners/README.md) | Compiled verification suites, package replay, stage containment, `PiRunner`, and merged `critx_runners::engine` admission and local execution. |
| [`critx-review`](crates/critx-review/README.md) | Immutable `critx.review/1` revisions, Mineral Argent Review Studio, Dialectical GSN `/2` and `assurance-set/1` inspection, and six-harness ACP/CLI assistance. |
| [`critx-context`](crates/critx-context/README.md) | Lossless context archive, Pi v3 JSONL tree capture, SQLite FTS5 search with raw byte-offset provenance, and `critx.context.summary-dag/1`. |
| [`critx-duroxide`](crates/critx-duroxide/README.md) | Replay-deterministic `durable-sqlite` workstation missions and SQLite/PostgreSQL release-round orchestration (enabled via `critx-workflow`'s `durable-release` feature on Unix). |
| [`critx-state`](crates/critx-state/README.md) | File, `redb`, `SQLite`, and `PostgreSQL` governance, curated knowledge stores, execution ledgers, and `durable-sqlite` bindings. |
| [`critx-dash`](crates/critx-dash/README.md) | Read-only loopback dashboard for frozen plans, execution attempts, and durable release rounds. |
| [`critx-regen`](crates/critx-regen/README.md) | Requirement-set importer and offline manual publisher built on ReGen 2.2.0. |

[Read the manual](docs/content/en/pages/index.md) | [Architecture](docs/content/en/pages/architecture.md) | [Build an offline copy](docs/README.md) | [Examples](examples/projects/README.md) | [Agent guidance](AGENTS.md) | [Contribute](CONTRIBUTING.md) | [Release notes](CHANGELOG.md) | [Sustainable Use License 1.0](LICENSE) and [notices](NOTICE.md)
