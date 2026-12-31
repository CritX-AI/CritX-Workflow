+++
title = "Set up a project"
description = "Establish a baseline and run checks in a new or existing checkout."
assurance = ["critx-workflow:G28", "critx-workflow:G29", "assurance:ProjectModes"]
template = "page.html"
slug = "getting-started"
nav = "getting-started"
+++

:::lead
Choose where to keep verification settings before selecting checks. Workflow can initialize a build, inspect an existing project without replacing its build files, or keep all Workflow state outside a read-only checkout. Planning needs the CLI and the project files. Selecting changes against a baseline also requires Git history.
:::

:::actions primary=true
- [Start a new project](#new-project)
- [Use an existing checkout](#existing-project)
- [Use an external overlay](#external-overlay)
:::

To [draft and challenge a GSN assurance case](/workflow/assurance-driven-development/#draft-case) before creating a repository, run `critx-workflow gsn new` in any writable directory; GSN drafting and inspection need neither Git history nor a runner cell.

:::note
Workflow and `critx-workflow-mcp` run standalone. [CritX Integrations](https://github.com/CritX-AI/CritX-Integrations) provides optional integrations for Antigravity, Claude Code, OMP, Codex, and Mistral Vibe, plus `herdr` shell panes. Options include three-server MCP catalogs, opt-in lossless context templates, cross-family delegation presets, and host hooks or plugins. For built-in host setup, see [Optimize your harness and install Workflow](/workflow/host-install/).
:::

:::heading level=2 id=stepwise-adoption
Stepwise adoption
:::

You can adopt the CritX toolchain in three steps, starting with a single part of your repository. Each step retains the commands and artifacts introduced in the previous one.

| Adoption rung | When to use it | Core commands and artifacts |
| --- | --- | --- |
| Step 1: Day-one local utility | Individual daily coding with zero repository ceremony | Run `critx-workflow work quick` for change scoping, `repo-graph impact --git-diff` for blast-radius queries, lossless `context` folding across AI hosts, and standalone `regen convert` or `regen edit` for structured files. |
| Step 2: Team repository and CI gates | Shared branches where skipped tests or deployment drift must fail CI | Pin `critx-guidelines.lock`, import specs via `work change`, generate `critx-cert-policy/1` and `critx.inventory/1` bundles from requirements or deployments with `add policy`, and catch skipped exit-77 suites or unpinned images offline via `critx-cert`. |
| Step 3: Full assurance-driven design | Consequential or safety-critical boundaries and formal releases | Dispatch cross-family isolated critics (`delegate`), stage ReGen-hardened runner cells (`infra`), record human sign-off in Review Studio, seal `critx.add-bundle/2` handoffs, and verify linked Dialectical GSN `/2` assurance sets. |

:::heading level=2 id=prepare-tools
Prepare the tools
:::

Change selection requires `critx-workflow` and a full-history Git repository (shallow or grafted clones are refused because they cannot anchor a trusted merge base). Build `critx-workflow` and `critx-runners` together from the locked workspace; [provision container or cluster runner cells](/workflow/infrastructure/) only when testing across multi-service or cross-platform topologies.

1. Build the locked binaries from the Workflow checkout root (follow [Supported systems](#build-requirements) first if dependencies are not cached; add `--offline` once cached) and prepend the target directory to `PATH`. Expect exit `0`; if Cargo reports a lockfile or toolchain mismatch, let `rustup` install the toolchain pinned in `rust-toolchain.toml`.

```sh
cargo --config ci/cargo-siblings.toml build --locked -p critx-workflow -p critx-runners
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
```

```powershell
cargo --config ci/cargo-siblings.toml build --locked -p critx-workflow -p critx-runners; if ($LASTEXITCODE -ne 0) { throw 'cargo failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PWD\target" }
$env:Path = "$target\debug;$env:Path"
```

2. Run `critx-workflow capabilities` in the same shell. Expect `"ok": true` with `work`, `run`, `infra`, `review`, and `handoff` in `result.operations`; if a required capability appears in `result.unavailable`, check the [platform feature matrix](/workflow/crates/).
3. Run `critx-runners capabilities` to inspect compiled catalog suites for your host target (such as `json-syntax` and `json-keys`). Expect `"ok": true`; project `.critx/` files map activities to compiled catalog suites rather than executing arbitrary repository binaries (`AoU-6`).

:::heading level=2 id=new-project
Start a new project
:::

For a new Rust tool, generate the Cargo workspace, lint tables and nextest configuration. The optional Guidelines argument names a Git checkout. Workflow reads its committed policy and writes the corresponding lock.

```sh
critx-workflow --root decoder project init --lang rust --domain tool --strength V3 --guidelines critx-guidelines
```

Inspect `decoder/.critx/project.json` and `decoder/verification-recipe.json`. For C or C++, select `--lang c` or `--lang cpp` to generate CMake and CTest presets. Use `--lang polyglot` for a mixed build. With `--domain safety-critical`, also inspect `proof-tools.toml` for the initial checking bounds.

1. State the first behavior you intend to verify and map either your project's own test command or an [installed catalog suite](#handbook) to its tracked inputs.
2. Generate `critx-guidelines.lock` ([Establish a policy baseline](#doc-heading-1)) and commit it in your **initial Git commit** alongside your source files and any `.critx/` catalog mappings. Expect a clean initial commit; without a remote-tracking branch or operator target pin, pass `--base HEAD` on subsequent selections while Workflow reads policy from that unique root commit.
3. Edit a tracked file and [select and run your first check](#first-check), or [freeze a mission plan](/workflow/workflows/) first when changing consequential boundaries.

:::heading level=2 id=existing-project
Use an existing checkout
:::

Preserve an existing Cargo, CMake or Make build and identify missing checks for the next release.

```sh
critx-workflow --root service project migrate --target-strength V3 --output adoption
critx-workflow --root service project recipe --from adoption --output review-inputs
```

Read `service/adoption/migration-plan.json` for the detected layout and gaps. Establish a [lint baseline](/workflow/verification-routes/#choose) before comparing new findings. The second command stages the current inputs and the plan's recipe for assessment.

1. Verify which [policy commit](/workflow/workflows/#policy-source) governs your repository (`targets.json` operator pin, remote merge base such as `origin/main`, or unique root commit).
2. Confirm `critx-guidelines.lock` exists at that policy commit; if absent, [establish and commit a policy baseline](#doc-heading-1) and advance your shared branch or pin the new commit in `targets.json` (`--base HEAD` shifts only the diff base, never the policy commit).
3. [Map or choose a check](#doc-heading-2) for your next edit and compare any prior [attempt inventories](/workflow/evidence/) by SHA-256 rather than file path alone.

:::heading level=2 id=external-overlay
Use an external overlay
:::

For a read-only supplier delivery, run these commands from its parent directory. Use a fresh sibling directory without symbolic links.

```sh
critx-workflow --root firmware project attach --overlay assessment --domain safety-critical --strength V4
critx-workflow --root firmware --overlay assessment repo-graph build
critx-workflow --root firmware --overlay assessment project recipe --output baseline
```

Find the root binding in `assessment/project.json`, the graph in `assessment/.critx/` and the recipe and inventory in `assessment/baseline/`. The checkout keeps its original build settings. For multiple calls, [set the overlay in the environment](/workflow/verification-routes/#choose). For a policy lock in the overlay, pass the same root and overlay to `guidelines update`. The update leaves the subject's Cargo manifests untouched.

:::heading level=3 id=doc-heading-1
Establish a policy baseline
:::

1. Obtain a clean checkout of [`critx-guidelines`](https://github.com/CritX-AI/CritX-Guidelines) at your chosen policy revision (`../critx-guidelines` below). If your repository has a root `Cargo.toml`, include `[workspace]`, copy `[workspace.lints]` from the policy's `lints/workspace-lints.toml`, and set `[lints] workspace = true` in every member (`[package.metadata.critx-guidelines.deviations]` records justified exceptions starting with `J-CLASS:`).
2. Run `guidelines update` to synchronize lints in the root workspace and standalone nested workspaces and write `critx-guidelines.lock`, then verify idempotence with `--check`. Expect `"ok": true` on both calls; if a lint deviation lacks a valid justification class, fix the manifest and rerun before committing.

```sh
critx-workflow guidelines update --from ../critx-guidelines
critx-workflow guidelines update --from ../critx-guidelines --check
```

:::heading level=3 id=doc-heading-2
Choose a check
:::

Inspect `.critx/workflow.json` and `.critx/verification.json` at the policy commit if present, matching `catalog_checks` against `critx-runners capabilities`. With `critx-guidelines.lock` alone, non-documentation edits select the `native-portable` activity; use `work quick` to record the selection and run your project's own test command, or follow the [handbook mapping](#handbook) to wire an installed runner suite such as `json-syntax` to `subject.json`.

:::heading level=2 id=first-check
Select and run the check
:::

1. Select a routine working-tree edit (`{"heading":"Record handling"}` in `settings.json` or `subject.json`) from your project root. Expect exit `0` and inspect `changed`, `activities`, `base.commit`, and `base.policy_commit` under `result.selection`; if `first` is already in use, pick a fresh [work ID](term:work-id), noting that a [selection](term:selection) records scope rather than a passing test.

```sh
critx-workflow work quick --base HEAD --work-id first
```

2. Run `critx-workflow run first` when an installed suite is mapped to the activity (expect `result.exit == 0` and `"outcome": "completed"` for `json-syntax`; on exit `2`, inspect `result.detail.unavailable_checks`), or run your project's own test command directly (`jq -e --arg expected "Record handling" '.heading == $expected' settings.json`, which exits `0` on match and `1` on mismatch without creating a runner attempt).
3. Retain failed attempts for audit, fix any defect, and re-select under a new work ID; use `critx-workflow dash` to browse `.critx/work/WORK/` records on loopback, or run `critx-workflow handoff WORK --output ../handoff` to stage originals for [offline CERT audit](/workflow/handoff/).

:::details summary="Private work directories, user state paths, and the handbook catalog fixture"

Workflow stores selections, blobs, plans, reviews, and decisions under `.critx/work/WORK/` (keep private and gitignored) while storing operator configuration under `$XDG_CONFIG_HOME/critx-workflow` (`~/.config/critx-workflow`) and runtime journals under `$XDG_STATE_HOME/critx-workflow` (`~/.local/state/critx-workflow`), enforcing one writer per working tree (`AoU-4`).

:::

:::heading level=2 id=handbook
Example: map a handbook edit to a syntax check
:::

1. In an empty directory beside the `critx-workflow` checkout, create `.critx` and `tools` directories and copy the policy lock plus `json-syntax` tool and policy files (`POSIX` or `PowerShell`).

```sh
mkdir -p .critx tools
catalog=../critx-workflow/crates/critx-runners/catalog/tools
cp ../critx-workflow/critx-guidelines.lock .
cp "$catalog/json-syntax.toml" "$catalog/no-error-findings.policy.json" tools/
```

```powershell
New-Item -ItemType Directory .critx, tools -Force | Out-Null
$catalog = '../critx-workflow/crates/critx-runners/catalog/tools'
Copy-Item ../critx-workflow/critx-guidelines.lock .
Copy-Item "$catalog/json-syntax.toml", "$catalog/no-error-findings.policy.json" tools/
```

2. Write `subject.json` (`{"heading":"Record"}`), `.critx/workflow.json` (`{"catalog":["docs.json","tools/json-syntax.toml"]}`), `docs.json` (`{"activity":"documentation","inputs":["subject.json"]}`), and `.critx/verification.json` (`{"format":"critx.guideline-verification/2","activities_by_release_type":[{"id":"documentation","catalog_checks":["json-syntax"]}]}`).
3. Commit all seven files in your initial Git commit, update `subject.json` to `{"heading":"Record handling"}` without committing, and run [Select and run the check](#first-check) to observe `json-syntax` complete.

:::heading level=2 id=build-requirements
Supported systems
:::

Use the Rust toolchain pinned in `rust-toolchain.toml` (`1.100.1`) with Git, `rustup`, and a system C compiler/linker (`xcode-select --install` on macOS, distro C toolchain on Linux, MSVC Build Tools + Windows SDK + Git for Windows on Windows). Check the [platform feature matrix](/workflow/crates/) before enabling optional native or database features.

| Operating system | Target triple |
| --- | --- |
| Windows 11 x64 or ARM64 (build 26200+) | `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` |
| Linux x86_64 or ARM64 (glibc 2.44+) | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` |
| macOS 27+ on Apple silicon | `aarch64-apple-darwin` |

## Resolve the locked dependencies

Use Foundation at `b86812301dac7b67175e3c04f76fd519bd34865d` and CERT at `150f8b9e64521c27abe82c7b76f0840565685bc1` for the shared graph and ADD readers.

Place the matching Foundation 0.4.0, CERT 0.3.0 and ReGen 2.2.0 sources beside Workflow as `../critx-foundation`, `../critx-cert` and `../ReGen`. Cargo reads the sibling paths from `ci/cargo-siblings.toml`. Use the same configuration for each build. The disposable exercises also use `jq` and Python 3 (`py` on Windows).

POSIX shell:

```sh
cargo --config ci/cargo-siblings.toml fetch --locked
```

Windows PowerShell or PowerShell 7:

```powershell
cargo --config ci/cargo-siblings.toml fetch --locked; if ($LASTEXITCODE -ne 0) { throw 'cargo fetch failed' }
```

## Select a chapter edit

Try planless change selection in a disposable local clone without modifying your checkout.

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

`first` is the [work ID](term:work-id) binding the chapter edit; remain in the `$trial/chapter` clone for the planned exercise next.

## Review a JSON heading

Freeze a planned `reviewed` [profile](term:profile) [plan revision](term:plan-revision) (routine planned work without a [critic](term:critic-verdict)) before editing `subject.json`, execute `json-syntax`, and derive [review units](term:review-unit).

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

To judge the wording interactively, run `critx-workflow review heading --studio` (or inspect the [recorded thermostat review](/workflow/review-example/index.html)), select the 21-byte baseline and 30-byte edited units under **Finish review**, save a verdict, and stop with Ctrl+C.

## Read the decision

Evaluate criterion `AC-1` and overall delivery fulfillment with `decide`:

```sh
critx-workflow decide heading > "$trial/decision.json"
jq -ec '.result | {criteria: (.results | map_values(.status)), state}' "$trial/decision.json"
```

```text
{"criteria":{"AC-1":"accepted_on_evidence"},"state":"unfulfilled"}
```

Windows PowerShell or PowerShell 7:

```powershell
$decision = critx-workflow decide heading; if ($LASTEXITCODE -ne 0) { throw ($decision -join "`n") }
$decision | jq -ec '.result | {criteria: (.results | map_values(.status)), state}'
```

```text
{"criteria":{"AC-1":"accepted_on_evidence"},"state":"unfulfilled"}
```

`AC-1` is `accepted_on_evidence` from `json-syntax`, while overall delivery stays `unfulfilled` until required test-member and witnessed-review obligations close. Next, [choose a work profile](/workflow/workflows/), [provision runner infrastructure](/workflow/infrastructure/), [orchestrate agent workers and critics](/workflow/agents/), or [stage an assessor handoff](/workflow/handoff/).
