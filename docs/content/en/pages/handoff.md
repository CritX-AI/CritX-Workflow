+++
title = "Hand over evidence across tools"
description = "Stage original files and an inventory for offline CERT examination."
assurance = ["critx-workflow:G6", "critx-workflow:G27", "critx-workflow:G29", "assurance:AddLoop"]
template = "page.html"
slug = "handoff"
nav = "handoff"
+++

:::lead
Sharing live working trees or CI console logs forces an assessor to guess whether files changed after the test run finished and exposes private local journals. Workflow's `handoff` command materializes one frozen `critx.inventory/1` view strictly from content-addressed blobs — without reading live working-tree files — so recipients examine exact byte bindings offline with [CritX CERT](https://critx.ai/cert/) without installing Workflow, ReGen, or supplier build toolchains.
:::

```sh
critx-workflow handoff WORK --output ../handoff
critx-cert audit '../handoff/inventory.json'
```

## Hand over tool inputs and recorded results

To let a recipient examine a CTest report and its inputs, start from an [attached or migrated project](/workflow/verification-routes/#choose). Put the report from the selected build in `assessment/report.xml`.

```sh
critx-workflow --root firmware --overlay assessment project recipe --output delivery --record-output ctest=report.xml
cd assessment/delivery
critx-cert audit inventory.json
critx-cert verify verification-recipe.json --reader critx.verification-recipe/1 --input inventory.json
```

Use a CERT build with the recipe reader. Transfer the entire delivery directory, including `supplier/`. Check the digest of the recipe through the agreed handoff channel. The recipe binds the inventory, which in turn binds the original inputs and reports. The audit checks listed bytes. The verification result addresses the recipient's selected obligations. For [independent repetition](/workflow/verification-routes/#stage), supply the recipient's own tools and execution settings.

:::heading level=2 id=select
Select the originals for the question
:::

Baseline, per-attempt, and final delivery snapshots often bind distinct versions of the same file path under one [work ID](term:work-id). Choose the handoff view that answers the recipient's specific verification question while letting the recipient define expected keys, policies, and pins independently (`AoU-6`).

| Assessor question | Handoff view and required contents |
| --- | --- |
| What requirements did ReGen import? | `--view selection`: specification source, mapping/config sidecars, and `regen.requirement-set/1` (`result.selection.inputs`). |
| Which checks ran on a specific attempt? | `--view attempt --attempt ATTEMPT_ID`: input inventory, `critx.run/1` stage receipt, `nextest` discovery, and raw JUnit/SARIF reports. |
| Which exact passage did the reviewer judge? | `--view delivery` plus witnessed route admissions and receipts from `decide WORK` ([Review the delivery](/workflow/change-review/)). |
| Is the GSN assurance argument complete? | `critx-workflow gsn inventory CASE --output inventory.json` plus cited Solution and Context originals ([Case handoff](/workflow/assurance-driven-development/#case-handoff)). |
| Are transformed runner manifests intact? | `critx-workflow infra setup` bundle containing `setup.json`, `rollout.json`, targets, and `inventory.json` ([Provision infrastructure](/workflow/infrastructure/)). |

:::heading level=2 id=transfer
Transfer an inventory and its files
:::

1. Run `critx-workflow handoff WORK --output ../handoff` from the originating checkout (appending `--view selection`, `--view baseline`, `--view delivery`, or `--view attempt --attempt ATTEMPT_ID` when selecting a non-default snapshot). Expect exit `0` with `result.inventory_sha256`, `result.entries`, and `result.audit_command`; if the destination already exists, lies inside `.critx`, or lacks a retained blob, Workflow aborts before publishing partial files.
2. Verify `result.inventory_sha256` and `result.entries` against the frozen plan or decision record, then transfer `../handoff` (or compress it into a verified [delivery archive](/workflow/archive/)) while keeping `.critx/work/WORK/` and user-state journals private. If the recipient needs to re-execute checks rather than examine reports offline, export a [verification package](/workflow/package/) instead.

:::heading level=2 id=compare
Compare the delivery as the recipient
:::

1. Reconcile `inventory.json` against your independently pinned revision, expected file keys, and required check population before opening payload reports (`AoU-6`: supplied files never choose the reader, executable, or policy).
2. Run `critx-cert audit inventory.json` from the received directory using the standalone CERT CLI. Expect exit `0` when every listed file matches its `byte_len` and `sha256` obligation in `critx.examination/1`; on exit `1` or `2`, request the missing or mismatched original from the sender before evaluating test or GSN claims.
3. Run purpose-specific CERT checks (`critx-cert test`, `critx-cert verify`, or [`critx-cert assurance-case-check`](https://critx.ai/cert/assurance-cases/#case-check)) against `inventory.json`, then [return any unmet obligation](/workflow/evidence/) with its inventory digest so development can address the gap on a new revision. Passing CERT examinations never confer domain acceptance or release authorization.
