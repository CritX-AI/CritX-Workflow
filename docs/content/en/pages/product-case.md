+++
title = "Workflow assurance case"
description = "Trace Workflow’s assurance claims to their code and tests."
assurance = ["critx-workflow:G1", "critx-workflow:G11", "critx-workflow:G12", "critx-workflow:G13", "critx-workflow:G14", "critx-workflow:G30"]
template = "page.html"
slug = "product-case"
nav = "product-case"
+++

:::lead
Use Workflow’s assurance case to identify the faults its checks can detect and the evidence you still need from your target. Each solution binds an implementation, test procedure or review record by SHA-256.
:::

## Map your tool reliance to Workflow's GSN claims

Start with [`assurance-case.json`](https://github.com/CritX-AI/CritX-Workflow/blob/main/assurance-case.json) from the exact Workflow checkout you use. Follow the branch that covers the decision you need to make.

- **Plan and run checks.** Compare imported requirements with the selected cells, tool definitions and policy lock. Check the runner configuration and any critic approval required by the resolved policy against the frozen revision.
- **Evaluate a delivery.** Reconcile each discovery list with its own attempt and each review witness with the current delivery. A filtered population can hide a missing test.
- **Recover private state.** Check completion receipts before repeating interrupted work. Verify each context capture independently.
- **Prepare a handoff.** Trace affected interfaces in the [repository graph](/workflow/repo-graph/) and inspect the [ADD gates](/workflow/assurance-driven-development/#add) before sealing the candidate.
- **Check project boundaries.** Inspect the [state directory](/workflow/verification-routes/#choose), staged originals and environment declarations. Check request provenance for a local preview and extraction limits for a package.

## Read a review without changing it

Run `critx-workflow review WORK --inspect` or use [the read-only MCP request](/workflow/cli-and-mcp/). Workflow compares the current selection with the saved plan and original files. Compare the bytes before and after the edit, then check open remarks and the reasons each unit remains unjudged. If the original has changed, the saved judgment no longer applies.

Before asking an agent for help, check the text, remarks and file digest in the preview. Studio tests use a local ACP peer to check what the agent receives. Asking for an explanation records no review decision.

To check whether a judgment earns credit, match the planned reviewer and the unit revision to the Studio receipt, verified person attestation or admitted agent dispatch. A witness for another unit earns no credit even when the text is identical.

## Scope and delivery transfer boundaries

The case binds implementation sources, test procedures and guidance. Context `C1` and assumption `A1` scope the argument to a trusted host and a single writer. A Studio receipt records local session provenance. A system assessment still needs its own hazard analysis, expected interfaces, target triples and test populations.

| Supported branch | Fault prevented in repository verification | Operational obligation for a target delivery |
| --- | --- | --- |
| `G4`, `G7`, and defeated `CG5` | Reconciliation detects a missing report member (`Sn3`). A filter applied before discovery can remove the same test from both lists (`Sn28`). | Compare both lists with the independent target list in the [test procedure](/workflow/verification-routes/#tests) (`Sn32`). Check the effective inputs, including path overrides, before reusing a result. |
| `G8` and `G6` | Replaying a judgment across identical text on another unit (`Sn9`) or omitting a changed baseline or delivery verifier input (`Sn21`) withholds credit. | Retain baseline, attempt, and delivery views and match each review witness to the current unit revision. |
| `G9` and `G23` | Matching readback without a completion receipt stays `unknown` (`Sn22`), and an intact fold listed first never masks corruption in an unfolded capture (`Sn7`). | Reopen interrupted durable rounds without re-dispatching unconfirmed writes and verify each original capture manifest. |
| `G15`, `G26`, `G27`, and defeated `CG-ADD1` | Failed ADD gates leave the workspace graph untouched, and stale overlay notes, omitted GSN evidence, or open blockers fail handoff verification (`Sn19`). | Compare recorded graph impact against an independent interface list at `CP1` and examine the sealed inventory offline with CERT. |
| `G28` and `G29` | The overlay binds one subject and keeps the case, work records and handoffs outside it. Each V5 step declares a proof receipt and a separate exhaustive agreement receipt. | Compare the selected sources, tool pins, discovery and observed reports with the required target population. |
| `G31` and `G32` | Browser provenance and decoded package bounds are checked before serving a file or extracting a package. | Keep the listener local and verify compatibility of the selected package and toolchain. |
| `G33` | Measurement and instrumentation declarations bind the selected originals. Identical builds cannot form a probe pair. | Check the actual target, clock, probe isolation and paired results against the required environment and timing limits. |

## Check interface coverage at CP1

Start with the selected change and a list of required interfaces and targets drawn independently of the graph and its tests. For each changed criterion, record a row for every applicable interface and target. Include the criterion ID, consumer command, assertion, results on the old and delivered revisions, and the result of an unchanged control. Check that the assertion detects the fault and the control still passes. Leave missing rows and unexplained differences unresolved at `CP1`.

Follow shared evidence with `critx-workflow gsn impact assurance-case.json --target Sn19`. Reassess the regression, ADD and overlay claims together. Repeat for `Sn40` across recipes, measurements and overlays, and for `Sn51` across review, measurements and MCP requests. Count a shared fixture once when judging independence.

:::heading level=2 id=inspect-case
Inspect and verify the case locally
:::

1. Run `critx-workflow assurance-case-inspect assurance-case.json --root .` from the Workflow root. Expect exit `0`, `"ok": true`, `"complete": true`, `projection.feasible` set to `true`, and a matching SHA-256 for each solution and citation. Check the original file whenever a binding differs.
2. Run `critx-workflow gsn impact assurance-case.json --target G27` to trace dependent strategies and top goal `G1` deterministically.

## Hand over Workflow's product case to CritX CERT

1. Run `critx-workflow gsn inventory assurance-case.json --output wf-case-inventory.json` to bind `assurance-case.json` and every cited Solution file into `critx.inventory/1`. Expect exit `0`.
2. Run [CERT's standalone case examiner](https://critx.ai/cert/assurance-cases/#case-check) and focused analyzer from the inventory root without invoking Workflow:

```sh
critx-cert assurance-case-check assurance-case.json --input wf-case-inventory.json --format json
critx-cert analyze assurance-case.json --input wf-case-inventory.json --reader critx.assurance-case/2 --gsn S3 --format text
```

3. Expect exit `0` with `structure`, `evidence-binding`, and `completeness` satisfied. Record the Workflow version, enabled Cargo features, and target-specific delivery checks in your [system's own GSN argument](/workflow/assurance-driven-development/); to embed an interactive diagram of `assurance-case.json` in a manual, [project its `regen.diagram/1` book](/workflow/assurance-driven-development/#project-case) and pass `--case-book` to [`critx-regen`](/workflow/manuals/).
