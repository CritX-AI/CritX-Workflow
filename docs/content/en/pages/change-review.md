+++
title = "Review the delivery"
description = "Check file digests and see which judgments count toward delivery."
assurance = ["critx-workflow:G6", "critx-workflow:G8", "critx-workflow:G9", "critx-workflow:G13", "critx-workflow:G22"]
template = "page.html"
slug = "change-review"
nav = "change-review"
+++

:::lead
Check the delivered bytes before relying on a review comment. A rebase or formatting pass can move the passage at a given line number. Workflow uses Foundation’s `critx-protocol` to derive [review units](term:review-unit) from the baseline and delivered files. It saves annotations and verdicts in immutable `critx.review/1` revisions and credits independent judgments only when the host journal witnesses the planned review route.
:::

| Review task | Command | Outcome |
| --- | --- | --- |
| Annotate an individual file or GSN case without a plan | `critx-workflow review FILE` | Launches local Review Studio on `FILE` (`--draft` saves headless annotations). |
| Judge a planned delivery interactively | `critx-workflow review WORK --studio` | Opens baseline and delivered units for [work ID](term:work-id) `WORK` on loopback HTTP. |
| Derive and bind review units headlessly | `critx-workflow review WORK` | Saves a `critx.review/1` revision with derived units and zero fabricated verdicts. |

[Explore the interactive Isolette Review Studio recording](/workflow/review-example/index.html) in your browser without a local checkout: select line 60 of `lib.rs` to inspect how an equality boundary bug (`39 °C`) connects to its regression assertion ([full Isolette case](/workflow/examples/isolette/#review)).

[![Review Studio highlights line 60 of the Rust alarm and explains the effect of equality.](/workflow/review-example/selection.png)](/workflow/review-example/index.html)

## Judge delivered passages in Review Studio

1. Run `critx-workflow review WORK --studio` in the checkout that executed the plan (requires default `review` feature) and open the printed `127.0.0.1` URL. Expect the plan's criteria and byte-bound units to load; if the studio reports missing subjects, verify you are in the workspace holding `.critx/work/WORK/`.
2. Select each changed condition, requirement row, or boundary assertion, compare it against the requirement and test report, and assign a disposition (accept, reject with rationale, or link to a resolving change; plain comments leave the unit open). If repeated findings share a root cause, filter by section or origin to disposition the group coherently.
3. Click **Save** and wait for `Saved revision N: PATH` in the terminal before stopping the server with Ctrl+C. Saving leaves the `subject` files unchanged. Writing proposed edits back to disk requires `--features mutate` and an explicit **Write to file** action. For headless revisions, inspect `result.review` and [verify its SHA-256](#check-files-and-capture-enrolled-inputs).

:::heading level=2 id=check-files-and-capture-enrolled-inputs
Check files and capture enrolled inputs
:::

Before repeating a failed check, compare the delivered file with the original named in the [run record](term:run-record). A rebuild can overwrite the input that explains the failure. You can check a local file with standard operating system tools.

### Verify a local file against a bound digest

Locate the file at its workspace-relative `key` in Foundation’s `critx.inventory/1` or the CERT examination report. Measure its byte length and SHA-256. These commands use the Workflow checkout’s `examples/archive-source.txt`, whose digest appears in `examples/archive-input.json`.

```sh
# Linux
wc -c < examples/archive-source.txt
sha256sum examples/archive-source.txt

# macOS
wc -c < examples/archive-source.txt
shasum -a 256 examples/archive-source.txt
```

```powershell
# Windows PowerShell or PowerShell 7
$file = Get-Item examples/archive-source.txt
$file.Length
Get-FileHash -Algorithm SHA256 $file.FullName
```

The example file is 30 bytes. Compare the 64 hexadecimal digits with the value after `sha256:` in `examples/archive-input.json`. PowerShell displays uppercase digits by default. For an inventory entry, compare the count with `byte_len` and the lowercase digest with `sha256`.

If either differs, check for line-ending conversion (`CRLF` or `LF`) or uncommitted edits. Recover the bound original from `.critx/work/WORK/blobs/` or [verify the delivery archive](/workflow/archive/). Keep the recorded digest unchanged.

### Capture a bounded input for native execution

The Linux x86_64 `native` feature lets you capture up to 64 MiB for the file-backed execution ledger. Capture binds the format, length, and digest without executing the input or enrolling a provider.

1. Run `critx-workflow capabilities`. Look for `native` in `result.operations` and `"native": true` in `result.features`. On macOS, Windows, or Linux ARM64, check `result.unavailable.native` and inspect existing JSON records directly.
2. Save the capture in a private directory outside the repository. The JSON includes the entire Base64 payload. Use `jq` to read its binding.

```sh
trial=$(mktemp -d)
critx-workflow native capture --id sample --format text --file examples/archive-source.txt > "$trial/capture.json"
jq '.binding' "$trial/capture.json"
```

Compare `bytes` and `digest` with the measurements above. See the [native engine guide](/workflow/guides/NATIVE.md) before enrolling a provider or recovering a ledger attempt.

### Inspect enrolled databases and interrupted rounds read-only

Before retrying a database import or release round, check whether the write completed before the reply was lost.

- Run `critx-workflow dash --run ROUND_ID` in the workspace on any supported platform to inspect saved plans and local stage receipts.
- On Linux or macOS with `durable-release` and an enrolled PostgreSQL history, run `critx-workflow-release train status ROUND_ID` to read PostgreSQL history without starting a worker.

Check active holds and completed effects. [Reconcile held external writes](/workflow/other-commands/#recover-a-round) before retrying an operation whose outcome is uncertain.

:::details summary="Enrolled SQLite and PostgreSQL database extraction bounds"

On Linux x86_64 builds with `--features native-database`, `critx-workflow database sqlite-build` reports the SQLite `version` and `source_id`. Compare both with the enrolled build. SQLite source enrollment disables extension loading.

Workflow enrolls the read-only source and the fresh import target separately. It checks the captured package before import and compares peak process memory with the enrolled codec policy’s `rss_bytes` limit.

For an interrupted import, inspect the saved receipt and observation for the original plan. If the commit outcome is unknown, `critx-workflow database reconcile-import` checks the marker on the original target without replaying the import. This recovery command writes a new observation and receipt in private state.

See the [durable release guide](/workflow/guides/DURABLE-RELEASE.md) for PostgreSQL history configuration and [Lossless context management](/workflow/context/) for conversation archives.

:::

:::heading level=2 id=revise-an-assurance-argument
Revise an assurance argument
:::

Review Studio renders `critx.assurance-case/2` arguments natively and checks every Solution and Context file digest relative to the case directory; building with `--features mutate` enables interactive graph edits and Agent Client Protocol (ACP) proposals.

```sh
critx-workflow review assurance-case.json --studio
```

1. Select a goal, strategy, or relation in the **Argument** diagram or the **Element or relation** index, expanding the support summary to locate undeveloped leaves, open challenges, and defeated counter-goals. Expect broken or stale file citations to surface immediately; restore changed evidence files before editing.
2. Choose **Add element**, **Move relation**, or **Claim point** (or invoke **Ask agent** after verifying the target ACP harness in **Agent settings**) to preview a structural decomposition. Expect a live support diff before commit; if removing a branch, re-parent surviving children and challenges first or select **Remove dependent elements together**.
3. Click **Apply changes** to create an undoable draft revision and **Save** under **Source & review** to persist the checked case alongside your review notes. Applying a structural edit never fabricates a human judgment or marks an unsupported goal `supported`.

## Reconcile witnessed review routes and hand over to CERT

Run `critx-workflow decide WORK` in the checkout that dispatched the review to verify which judgments earn credit under the frozen plan.

- Person routes require the named human reviewer to judge the units live in Review Studio (never operate Studio on another person's behalf).
- Agent routes require a witnessed dispatch from the planned model family (such as an isolated cross-family run via [`delegate`](/workflow/agents/)); un-witnessed CLI/MCP file imports record findings as claims without earning route credit, and plan-critic verdicts never count as delivery reviews.

1. Run `critx-workflow decide WORK` and inspect `result.selected_routes` and `result.no_witness`. Expect each credited route to cite its admission, dispatch receipt, confirming journal, and `witnessed` unit count; if `no_witness` lists required units, reopen Review Studio with the assigned reviewer on the current revision.
2. Stage the delivery snapshot (`result.snapshot.key`) alongside `result.examined_review`, `result.requirements`, and every witnessed `--route-admission` and `--route-receipt` pair when handing independent review evidence to an assessor.
3. On the assessment host, verify `review_selection` in `critx-cert capabilities` and run `critx-cert analyze --independent` following [`examples/review-route.md`](https://github.com/CritX-AI/CritX-Workflow/blob/main/examples/review-route.md). Expect CERT to verify route independence and unit coverage offline without trusting actor display names.

:::details summary="How checkout-local and attached-session journals witness review acts"

Workflow stores dispatch indices under `$XDG_STATE_HOME/critx-workflow`. Under `checkout-local`, judgment statements are read from that state directory; under `attached-session`, an external host journal must co-sign both dispatch and judgment so local-state edits can withhold credit but cannot forge it. Waivers never block subsequent judgments on the same unit, and re-publishing always reads original `review` revisions rather than filtered `examined_review` projections.

:::
