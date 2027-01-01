+++
title = "Choose a profile, evidence, and checks"
description = "Match each claim to a verification strength, freeze the expected checks, and reconcile their results locally or in CI."
assurance = ["critx-workflow:G3", "critx-workflow:G6", "critx-workflow:G7", "critx-workflow:G8", "critx-workflow:G22", "critx-workflow:G29", "assurance:ADD", "assurance:AddLoop"]
template = "page.html"
slug = "workflows"
nav = "workflows"
+++

:::lead
Choose a work [profile](term:profile) for the consequences of the change. For each claim, specify the [observation that would refute it](#evidence) and the [verification strength](#strength) needed to expose that failure. After the run, [compare the results with the planned checks](#reconcile).
:::

Workflow reads `critx-guidelines.lock` from a trusted Git policy commit. The rules set a minimum risk class for the affected paths and operations. Workflow freezes the [selection](term:selection) or [plan revision](term:plan-revision) before dispatching `critx-runners` [cells](term:cell). [CERT](https://critx.ai/cert/) can examine the [staged handoff](/workflow/handoff/) offline.

| Engineering task | Starting command | Default floor and gate |
| --- | --- | --- |
| Local refactor or typo fix without new obligations | `critx-workflow work quick` | Routine, scope-limited; selects affected checks without a spec or plan. |
| Requirement-backed feature or bug fix | `critx-workflow work change spec.md` | Routine, engineered; imports requirements via ReGen and checks trace tags. |
| Refusal-rule, parser-limit, secret, or cross-component change | `critx-workflow work mission plan.json` | Consequential, engineered; freezes baseline, cells, plan critic, and review routes. |
| Release candidate preparation and promotion | `critx-workflow work release plan.json` | Severe, release-grade; binds the GSN argument, target cells, and release activities. |

To derive a CERT policy and inventory from a specification, deployment or case, use [`critx-workflow add policy`](/workflow/assurance-driven-development/#generate-policy). You can do this independently of the four profiles.

## Select the project and the check independently

Use [project setup](/workflow/verification-routes/#choose) to select the build and state directory. Choose a work profile for the consequences of the change. A V4 recipe can propose a Kani or CBMC harness, while a mission plan fixes which property, target, tool and bound must pass for this revision.

For a migrated build, compare each `gap_steps` entry with the installed suites in `critx-runners capabilities`. Bind the applicable cells in the plan and use `critx-workflow run WORK` to collect their receipts. Keep separately produced tool reports with the same revision and [stage them by step ID](/workflow/verification-routes/#stage). Creating a recipe runs no cells.

## Scale scrutiny through stepwise adoption

Adopt these profiles incrementally as risk and team coordination grow:

1. Start locally on day one (Step 1) with `work quick`, `repo-graph overview` and `impact` queries, lossless `context` folding across agent sessions, and standalone `regen convert` or `regen edit` passes without adding configuration files to the repository.
2. Introduce team CI gates (Step 2) by committing `critx-guidelines.lock`, importing requirements through `work change`, generating `critx-cert-policy/1` and `critx.inventory/1` bundles from specs or deployment manifests with `add policy`, and pairing `critx-cert` with `critx.test-discovery/1` so skipped exit-77 binaries cannot masquerade as green runs.
3. Move consequential and severe work to full assurance-driven design (Step 3) with cross-family isolated critics (`delegate`), ReGen-staged hardened runner cells (`infra`), witnessed Review Studio judgments, sealed `critx.add-bundle/2` handoffs, and linked Dialectical GSN `/2` assurance sets.

## Classify the mandatory risk floor

Apply the highest risk floor triggered across all touched repositories, path rules, and external effects before writing code. Path matchers flag protected files automatically, while domain engineers remain responsible for raising `context.risk_class` whenever a calculation affects physical safety or external obligations.

- Routine work covers reversible local edits, enrolled catalog runs, local commits, and private branch pushes without public release.
- Consequential work covers parser bounds, refusals, credentials, privileges, trust boundaries, `unsafe` blocks, check criteria, reversible external effects, and policy-input edits.
- Severe work covers releases, irreversible shared state mutations, and safety-critical cyber-physical control paths.

When `work quick` or `work change` refuses with `plan required`, carry the requirement IDs into a `mission` or `release` plan rather than splitting the diff to evade the trigger.

:::heading level=2 id=evidence
Specify a discriminating pass condition
:::

1. Select a requirement or [GSN goal](/workflow/assurance-driven-development/). State the input domain, target platform, expected output and tolerance independently of the implementation. If no observation could refute the claim, narrow it before choosing a tool.
2. Choose a boundary input or inject a fault that exposes a plausible defect. Pair it with a positive control that a correct implementation must accept. This also exposes a component that rejects every input.
3. Identify the required test binaries, cases, outputs and target cells before discovery. Record them with the requirement or freeze them in the plan so a missing binary remains visible in the expected population.

The rigor level determines how far the result applies. `exploratory`, `scope_limited` and `prototype` describe bounded observations. `engineered` requires an explicit population and pass criterion. For `release_grade` and `critical`, reconcile every required output across all declared target cells.

:::heading level=2 id=strength
Match verification strength to the failure mode
:::

Choose a [verification route for the implementation language](/workflow/verification-routes/#strength) that can expose the failure. A larger set of examples still leaves untested boundaries open. For a proof, check the assumptions about the execution environment on the target.

| Strength | What to check | Evidence to retain |
| --- | --- | --- |
| [![](/workflow/assets/ranks/v1.svg) `V1`](nobr) independent review | The design selects the correct clock or counter. | Digest of the reviewed bytes, witness of the review route, findings and dispositions. |
| [![](/workflow/assets/ranks/v2.svg) `V2`](nobr) worked examples | A replay triggers the specified failover. | Test IDs, target revision and assertions reached. |
| [![](/workflow/assets/ranks/v3.svg) `V3`](nobr) systematic testing | The component handles limits, input partitions and target configurations. | Boundary matrix, property or fuzzing budgets, native target cells and applicable ReGen conversion losses. |
| [![](/workflow/assets/ranks/v4.svg) `V4`](nobr) bounded proof | Arithmetic or dispatch preserves an invariant within stated bounds. | Kani or CBMC harness digest, reachability, unwind assertions and stub assumptions. |
| [![](/workflow/assets/ranks/v5.svg) `V5`](nobr) tied model proof | State transitions preserve a property across all admitted schedules. | Proved contract, preconditions, source binding and exhaustive agreement for a separate model. |

For a `V4` claim, match the [recorded harness digest](/workflow/reference/proofs/) and bounds to the implementation. A proof over admitted integer widths still relies on the hardware interface supplying values in that range.

Under `CX-VERIFY-TIE`, transferring a theorem from a separate model to shipped code requires exhaustive mechanical agreement, including encodings, rejection paths and side effects. Sampled agreement supports V2, or V3 with systematic class coverage. An untied model describes intent. For Frama-C WP or source-derived SMT, retain the contracts, generated goals, tool pins and unresolved obligations.

## Import a requirement set with change

For requirement-backed work, author a Markdown table (`ID`, `Shall`, `Acceptance`, `Strength`, plus optional `Domain` and `Targets`) or supply a ReqIF, Sphinx-Needs, or SysML v2 source supported by ReGen. Tag Rust items with `Implements: REQ-ID` and tests with `Verifies: REQ-ID` in doc comments.

For a chapter edit, save the following requirement in `spec.md`.

```markdown
# Chapter requirements

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| REQ-DOC-1 | The chapter shall name its subject. | The heading names the subject. | V2 |
```

1. Run `critx-workflow work change spec.md --base HEAD --work-id chapter-edit` (adding `--mapping`, `--needs-config`, or `--property` when importing external formats). Expect exit `0` and inspect `result.undeclared` and `result.skipped`; if required scope fields are undeclared, complete them in `spec.md` before coding.
2. Inspect `result.selection.requirements` and `result.examination` (`critx.examination/1`) to confirm every requirement imported without unexpected conversion loss. If an identifier or constraint was dropped during format conversion, inspect the ReGen loss report before implementing.
3. Implement the code and test changes, then re-select under a fresh [work ID](term:work-id) if you edited files after the initial import so `result.selection.changed` binds the final working tree.

## Freeze, execute, and review a planned mission

Adapt [`examples/chapter-plan.json`](https://github.com/CritX-AI/CritX-Workflow/blob/main/examples/chapter-plan.json) or [`examples/reviewed-heading/plan.json`](https://github.com/CritX-AI/CritX-Workflow/blob/main/examples/reviewed-heading/plan.json) with your baseline subjects, expected outputs, verification cells, plan critic, and delivery reviewer routes (assigning a distinct model family for consequential or severe agent work).

1. Run `critx-workflow work mission plan.json --base HEAD` before editing subject files. Expect exit `0` with `result.plan` recording the frozen revision key and SHA-256; if route conflicts or missing baseline files are reported, fix `plan.json` and rerun.
2. Obtain an approving [critic verdict](term:critic-verdict) when required (`critx-workflow work --work-id WORK --critic`; see [When a plan needs a critic](#when-a-plan-needs-a-critic)). Expect `"ok": true` for that exact revision; freezing a new revision invalidates any prior approval.
3. Implement the change within the frozen output scope and run `critx-workflow run WORK` on an [enrolled or provisioned runner cell](/workflow/infrastructure/). Expect exit `0` when all mapped stages pass; on exit `1` (check failure) or exit `2` (`unavailable_checks` or blocked cells), inspect `result.detail.cells`, keep the failed attempt, and run uncovered project tests separately without counting them toward plan cells.
4. Run `critx-workflow review WORK --studio` to record [live passage judgments](/workflow/change-review/) (or `critx-workflow review WORK` to save derived units first), then run `critx-workflow decide WORK`. Expect each criterion status and the overall delivery state (`fulfilled`, `awaiting_acceptance`, or `unfulfilled`); promote release candidates afterward with `critx-workflow work release --promote WORK`, noting that promotion never authorizes publication (`AoU-5`).

:::heading level=2 id=ci
Run a change in CI
:::

Execute CI checks in an isolated checkout with full Git history, pinned binaries ([provisioned via `critx-workflow infra`](/workflow/infrastructure/) or locked container digests), and an independently chosen comparison commit `BASE` rather than untrusted webhook payloads (`AoU-6`).

1. Run selection and stage execution into an output directory outside the working tree (`POSIX` or `PowerShell`). Expect exit `0` when mapped suites complete and pass; if `BASE` was mistakenly set to `HEAD` on a clean commit, `changed` will be empty and miss the committed diff.

```sh
set -eu
records=$(mktemp -d)
critx-workflow work quick --base "$BASE" --work-id ci-check > "$records/selection.json"
critx-workflow run ci-check > "$records/run.json"
```

```powershell
$records = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))
critx-workflow work quick --base $env:BASE --work-id ci-check | Out-File "$records/selection.json" -Encoding utf8
if ($LASTEXITCODE) { exit $LASTEXITCODE }
critx-workflow run ci-check | Out-File "$records/run.json" -Encoding utf8
if ($LASTEXITCODE) { exit $LASTEXITCODE }
```

2. Retain `$records` and any failed stage receipts as private job diagnostics without publishing `.critx/work/` or local journals publicly. For cross-machine reproduction or assessor delivery, export a [verification package](/workflow/package/) or stage an offline [handoff](/workflow/handoff/).

:::heading level=2 id=reconcile
Reconcile attempts, reuse bounds, and open gaps
:::

1. Trace each requirement from `Implements:` and `Verifies:` tags to the [recorded attempt](/workflow/evidence/). Compare the planned population with `nextest` discovery, then compare discovery with the JUnit results for that attempt. An absent, skipped or stale member leaves its criterion unmet.
2. Keep a failure followed by a pass on the same inputs open as a possible nondeterminism issue. After a fix, cite both attempts so a reviewer can check that the test exposed the fault.
3. Rerun affected checks after edits. Reuse an earlier result only when the property, domain, target, tool digest, features, Cargo lockfile and subject bytes match. Report separate denominators for requirements, platforms, format transformations, lines and branches.

Record unresolved assumptions and tool limits as undeveloped GSN goals. For a proposed deferral, identify the owner and the condition for reopening it. Carry these gaps into [`critx-workflow decide WORK`](/workflow/evidence/) and the [assessor handoff](/workflow/assurance-driven-development/#case-handoff). Use the [assurance guidelines](https://critx.ai/guidelines/assurance/) and [verification rules](https://critx.ai/guidelines/verification/) to identify which claims still need evidence.

:::heading level=2 id=policy-source
Select the policy source
:::

`--base REV` chooses the diff comparison commit (`base.commit`), whereas Workflow always reads profiles, catalogs, and path floors from a trusted anchor (`base.policy_commit`) so working-tree edits cannot alter policy rules.

- An operator commit pin in `targets.json` fixes `base.policy_commit` to that exact 40-hex commit ID and is required whenever a plan declares rule tailoring.
- A movable remote-tracking ref uses the merge-base of `HEAD` and that ref without admitting tailoring.
- Local policy (when `targets.json` is absent) uses the merge-base of `HEAD` with `refs/remotes/origin/main` (or, when `--base` is supplied, `refs/remotes/origin/HEAD` or the unique initial commit) without admitting tailoring.

For an attached subject, supply `--root` and `--overlay` together. The external Guidelines lock belongs to the operator-selected overlay. The subject's Git history still supplies the comparison and policy revisions. A recipe can be staged before selecting a Git change.

To pin a checkout, map its canonical root path to a trusted commit SHA in `$XDG_CONFIG_HOME/critx-workflow/targets.json` (default `~/.config/critx-workflow/targets.json`, outside the workspace):

```json
{"/Users/you/src/project": "0123456789abcdef0123456789abcdef01234567"}
```

:::details summary="Tailoring rules, Unicode path folding, and successor plan revisions"

- Every tailoring row in a plan must cite an inherited discretionary rule, an exact key scope, an authority original, a revisit condition, and a `reason` starting with a valid justification class (`J-FALSE-POSITIVE`, `J-GENERATED`, `J-PLATFORM`, `J-INTERFACE`, `J-TEST`, `J-PERFORMANCE`, or `J-DEFERRED`). Tailoring cannot lower mandatory triggers, undercut path floors, or apply to planless work.
- Workflow evaluates path floors and protected prefixes after Unicode normalization and case folding of each path component across renames, working-tree edits, and commits between `base.fork_point` and `base.commit`. An edit to `critx-guidelines.lock` counts as presentation-only solely when both `commit` and `policy_sha256` remain unchanged.
- Freezing `critx-workflow work reviewed plan.json --base HEAD` a second time writes `.critx/work/heading/plan/plan-r2.json`; runs, critic approvals, and review judgments remain bound to the exact revision they cite.

:::

:::heading level=2 id=repeat-a-classification
Repeat a classification
:::

When reviewing a delivery produced in an untrusted or external session, re-run classification in your own shell against the delivered commit using a disposable `XDG_STATE_HOME` outside the checkout.

1. Run the original `work` command in a clean full-history clone with a fresh `XDG_STATE_HOME`, then inspect the frozen plan's effective `risk_class`, `triggers`, and per-repository anchors with `jq`. Expect `base.policy_commit` and `base.target_file_sha256` to match the sender's record; if they differ, evaluate the change under your own pinned policy before accepting any check results.

```sh
set -eu
XDG_STATE_HOME=$(mktemp -d)
export XDG_STATE_HOME
result=$(critx-workflow work reviewed plan.json --base HEAD)
plan=$(printf '%s\n' "$result" | jq -er '.result.plan.key')
jq '.context | {risk_class, triggers}' "$plan"
digest=$(jq -er '.work_id as $id | .context.rules[] | select(.key | startswith(".critx/work/\($id)/classification/")) | .sha256' "$plan")
jq '.repositories | map_values({risk_class, triggers, base})' "$(dirname "$(dirname "$plan")")/blobs/$digest"
```

:::heading level=2 id=when-a-plan-needs-a-critic
When a plan needs a critic
:::

Consequential and severe plans require an approving [critic verdict](term:critic-verdict) on the active [plan revision](term:plan-revision) before `critx-workflow run WORK` dispatches any check stage.

1. Run `critx-workflow work mission examples/chapter-plan.json --base HEAD | jq '.result | {plan, critic}'` in a disposable checkout. Expect `result.plan` to be bound while `result.critic` reports `unavailable` on the bare CLI without a configured critic; run `critx-workflow work --work-id chapter --critic` in an admitted [agent host](/workflow/agents/) to record the critic's review of that revision.
2. Verify the critic approved the active revision before running `critx-workflow run chapter`. If `run` refuses prior to dispatch, zero stages executed; if `run` refuses while recording outputs, inspect saved attempts in [`dash`](/workflow/evidence/) before retrying, then proceed to [Review Studio](/workflow/change-review/).
