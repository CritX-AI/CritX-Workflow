+++
title = "Check a candidate and recover a release"
description = "Inspect a release round and reconcile interrupted writes."
assurance = ["critx-workflow:G6", "critx-workflow:G9"]
template = "page.html"
slug = "other-commands"
nav = "other-commands"
+++

:::lead
Assess a combined candidate against its pinned inputs. If a release has already started, [inspect the existing round](#recover-a-round) before attaching another worker. A lost reply can follow a completed write.
:::

For a GSN argument, use [Assurance-driven development and case commands](/workflow/assurance-driven-development/#case-commands).

## Check a combined candidate

From the Workflow checkout, create disposable sibling repositories with Git and Python 3.11+, with the `cli` build on `PATH`:

```sh
python3 crates/critx-workflow/tests/fixtures/train/create.py /tmp/train-example
cd /tmp/train-example
TRAIN=$(critx-workflow-release train prepare --plan plan.json)
critx-workflow-release train assess "$TRAIN"
```

`prepare` writes one content-addressed file, and `assess` reports the fixture's Linux and Windows cells (both unsupported until native results arrive). For judged work, `critx-workflow-release train check "$TRAIN" --decision "$DECISION" --out out` verifies the outgoing directory against the inventory in that exact decision (the fixture alone has no fulfilled decision); see the [release guide](/workflow/guides/DURABLE-RELEASE.md) for checkout commands and prerequisites.

Each consumer's committed lock selects its sibling overrides. For a plan without a release description, `prepare` and `check` validate patch paths in a Cargo configuration supplied with `--config PATH` or located in the checkout or common parent without applying that configuration; omit `--config` for a description-bound plan.

`work release --promote WORK` freezes the release successor. Train operations are local CLI commands and have no MCP route.

Read the round command’s JSON on stdout. Exit 2 indicates a refusal or incorrect invocation. Exit 3 means provider history is pending: keep the original enrollment and round ID, then inspect `train status ROUND`. Exit 1 indicates an operational failure such as undeliverable output. A completed command (exit 0) reports the requested observation or action; it grants no release permission.

:::heading level=2 id=recover-a-round
Recover a Duroxide release round
:::

Resume an interrupted release from its original PostgreSQL history. Duroxide lets a replacement worker reconcile the same claims when a write may have reached its destination before the reply was recorded.

Before enrollment on Linux or macOS, build `critx-workflow-release` and `critx-workflow` with `cargo build --locked --release -p critx-workflow --features durable-release --bins`. For recovery, use the original [enrolled executable](/workflow/guides/DURABLE-RELEASE.md), private state directory, database, and round ID. The default CLI can prepare and assess a train without this backend.

Before running the commands below, set `CRITX_RELEASE_STATE_DIR` to the absolute path of the original private state directory and `CRITX_RELEASE_DATABASE_URL_FILE` to the absolute path of the file containing the enrolled database URL. To select them on the command line instead, put both options before `train`: `critx-workflow-release --state-dir DIR --database-url-file FILE train status ROUND`. Use the same selection for `resume` and `verify`.

1. Run `critx-workflow-release train status ROUND` to read the journal without starting a worker. Compare the head, active claims and held writes with the round you intended. If the round is absent, check the enrollment and ID.
2. Run `critx-workflow dash --run ROUND` to inspect the live attachment. An unavailable attachment says nothing about whether a write arrived. Stop the dashboard with Ctrl+C.
3. To continue authorized work, run `critx-workflow-release train resume ROUND`. This can perform external writes. It wakes the original instance and reconciles expired claims. Inspect held effects before considering another attempt.
4. Once delivery has settled, `critx-workflow-release train verify ROUND` runs the declared probes and reads destinations. A failed probe stops comparison. Use `status` for inspection alone; `verify` can record completion and release reservations.

## Choose a train operation

Use a build with `durable-release` or `durable-sqlite` on Linux or macOS. The private file selected by `--database-url-file` contains a PostgreSQL URL or a workstation URL of the form `sqlite:///absolute/path.db`. For SQLite, select a new database in an owner-only directory at bootstrap. Keep the original URL file, database and state directory together for recovery. A single worker owns the workstation history. Single-file promotion uses PostgreSQL.

The durable `critx-workflow-release train` commands share the enrolled history. `start` verifies that a checkout resolver, the authority, and an adapter for every step are installed before reserving anything, naming every missing component on refusal. To [recover a scan and export the evidence](/workflow/guides/DURABLE-HANDOFF.md), inspect the original round before attaching a worker.

| Action | Result |
| --- | --- |
| `start DESCRIPTION --pins PINS --bindings NAME --round ROUND [--wait-seconds N]` | Freeze one release and reserve its destinations, or attach to the same inputs. |
| `resume ROUND [--wait-seconds N]` | Reconcile claims whose lease has ended and wake the original instance. A write is sent again only as described below. |
| `rebind ROUND --from HEAD --pins PINS --change CHANGE` | Freeze a reviewed correction after a failed revision, retaining the original receipts. |
| `retire ROUND` | Close a round once every claim has an observation recorded. Release its destinations, even where an earlier request may still arrive, and name those writes in the result; release its version only if no send of it was ever made. |
| `status ROUND` | Read the journal and enqueue fence, then sample the original Duroxide instance. A fenced `not_found` is unresolved. |
| `handoff ROUND --out DIR` | Write one private snapshot to a new directory. Inspect it offline with `critx-cert audit DIR/inventory.json`. Neither `status` nor `handoff` starts a worker or installs adapters. |
| `verify ROUND` | Run the declared probes first, then read the bound destinations and compare them with the expected bytes; a failing probe ends verification before any destination is compared. Record the probes' evidence and the time of verification and release the destinations in one transaction. The destination readings are compared, not stored. Repeated on a verified round, it returns that record and its time. |

A write whose outcome is uncertain, for example after a lost reply, is held with everything that depends on it. Each kind of step declares whether a second arrival of the same bytes is harmless, which holds only where the destination can never return to the state the write started from: a crate version, which a registry neither replaces nor deletes. After the claim's lease has ended by the ledger's clock, a held crate upload is sent again when its destination still shows the expected starting state, while the owner's answer still covers it. A held write of any other kind waits for the destination to show the write, for the owner to release the held row on the sheet, or for the round to be retired. A release lets the round attempt the same write once more. A later reading that fails or shows anything other than the expected starting state cancels it, and nothing is sent unless the reading at the hand-over shows that state again. A provider's refusal before it took the request allows a new attempt after the provider's wait. Nothing is sent again on a timeout alone.

To examine the retained handoff without the worker, run `critx-cert verify status.json --input DIR/inventory.json --reader critx.durable-handoff/1 --format json`. Compare journal consistency with recorded completion. A valid scan with no verified closure leaves completion unknown. See the [independent examination](https://critx.ai/cert/reference/#verify-a-durable-handoff).

## Answer a release sheet

A round's sheet lists every write it makes outside this machine. Proposed writes appear in the suggested batches or in `other` if no batch lists them. Writes that may or may not have arrived appear in `held`. **Already delivered** lists settled writes with their original decision, sealed files and settling reading; it is not part of an answer. A row shows what changes, the destination, each file with its size and full checksum, an image's manifest digest, and its status. The sheet states shared details once within each group. Its head names the product and version, the environment, and the work and decision the answer rests on. The source revisions are the round's pins; when the decision is for other revisions, the command refuses and names both. A description that names a batch `held`, `all` or `other` is refused.

The sheet has a number, a checksum and a check code. The code is taken from the checksum and from what each held row says about its destination: whether it can be sent again, what the last successful reading found, and whether a reading failed. Every command on the sheet names the number and the code, for example `--batch source@1-ebd2bde0`. A new reading of a destination with the same finding leaves them as they are; a different decision, row, file, pin or finding changes the code. Run the command in the workspace whose judged decision the round was prepared from; a decision does not release anything. Select the enrollment as for the train actions (`--state-dir` and `--database-url-file`, or the same variables).

| Command | Result |
| --- | --- |
| `critx-workflow authorize ROUND` | Show the current sheet. Nothing is recorded. |
| `critx-workflow authorize ROUND --batch NAME@SHEET-CODE --allow` | Record your allow for one group the sheet shows, or `all` for every proposed row (neither held nor already delivered). Use `--deny` to deny. |
| `critx-workflow authorize ROUND --effect STEP@SHEET-CODE --effect STEP@SHEET-CODE --deny` | Answer single proposed or held rows. Naming an already delivered row refuses the whole answer, even alongside a row you can answer. |
| `--corrections listed` | Also allow the fixes the sheet lists for the selected rows. Refused when they list none, and with any held row. |
| `--expires TIME` | After this UTC time the answer covers nothing it has not handed over. |
| `--word-stdin --said-at TIME` | Record the person's own message, read unchanged from standard input, and the time they gave it. |

The command builds the current sheet again and records your answer only when the number and check code you named are current. If a row settles before the answer is recorded, the whole answer is refused even when the round head has not changed. Nothing is recorded, and the command shows the current sheet. There is no second question. Answering sends nothing by itself: the rows you allow run when their turn comes. A denial stops what has not been handed over yet; it covers only its rows, and a later allow on a new answer covers them again. Answers count in the order the person gave them, so an answer given before a later one for the same row is refused whole.

A held write is a row of its own. It says that the write may or may not have arrived, what the destination showed and when, and what a second send can cause. Only a row whose destination was last read as it was before the write can be sent once more. It is released only by naming it: `--batch held@SHEET-CODE` for the held group, or `--effect STEP@SHEET-CODE` for one row. An allow releases at most one new attempt per row. If the current decision judges different bytes for a releasable row, an allow that includes it records nothing. Decide again with the sealed bytes on the same prepared plan and pins, or retire the round. If the work now uses a different plan, retire the round. For each held row a recorded answer covers, the result says whether it released an attempt or why it released nothing. A row that became held after the sheet was shown is reported as not covered, and a fix allowed for it is not applied.

If recording does not return, the command looks your exact answer up before it says anything: recorded, with the same result as a normal reply; another answer under the same identifier, so answer again; or not recorded, with the current sheet. It never sends the old answer again.

The command records only what the person answers; imported files, earlier single-operation grants, one-file promotion approvals, and MCP requests refuse and record nothing. `work release --work-id WORK --critic` attaches the admitted critic's approving verdict on the exact current release revision, or dispatches the critic where the host registers one, naming what is missing otherwise.

To record an answer, use `critx-workflow` built with `durable-release` on the enrolled Linux or macOS host.

## Resume engineering work on a workstation

Use `critx-workflow mission --sqlite /absolute/path.db` with a durable build and a private directory. Run `bootstrap` once for a new history. Keep the adjacent `.history` file with the database. Submit a plan with `submit --request ID --plan FILE`. Reusing the ID with identical inputs returns the same handle.

A `critx.duroxide.mission/1` plan has `capture`, `projection` and `worktree` SHA-256 digests with the `sha256:` prefix and an ordered `steps` array. Each step has one key, `VerifyCampaign`, `DelegatedWork`, `ContextCompact` or `Wait`. For a single activity, use the corresponding `critx.duroxide.verify-campaign/1`, `critx.duroxide.delegated-work/1` or `critx.duroxide.context-compact/1` format with its body in `step`.

Run `worker --registry FILE` to process the queue or add `--until ID` to stop at a terminal or uncertain result. The operator’s local JSON registry selects the resources available to the worker.

| Registry field | Registration and step body |
| --- | --- |
| `verification` | Select `workspace`, `output`, a `source` digest and allowed `suites`. Use the stage’s `source` from the generated campaign. The worker checks the current workspace and Cargo providers against this digest before execution. The step maps each catalog stage name to its `suite`, native `target`, `source` and prerequisite names in `needs`. |
| `delegation` | On Linux, supply absolute `worktree`, `brief` and `config` paths and a `role`. Obtain the worktree digest with `mission worktree PATH`. The step supplies the brief digest and `timeout_ms`. |
| `context` | Supply native session options in `args`, the `capture` manifest digest, a `boundary` digest and token `capacity`. The step selects that boundary and one to three `tiers`. Extractive summaries need at least one, two or four messages respectively. |

Use `status ID`, `wait ID` or `watch ID --after CURSOR` to observe the history and `receipt ID DIGEST` to read a saved result. Use `branch ID --checkpoint DIGEST --new-request NEW --worktree PATH` for a continuation in a fresh linked worktree. Apply a direction with `steer ID --direction DIGEST`, wake a matching wait with `wake ID --key DIGEST --revision N` or request cancellation with `cancel ID`.

For an interrupted submission, run `reconcile ID`. If an attempt remains uncertain, supply its original `--fence DIGEST --receipt FILE` to reconcile the observed result. For a verification stage, Workflow reopens the registered runner receipt, run and examination. Keep the private stage records beside the database and retain the runner’s output directory. A new request can repeat a side effect.

## Inspect and prepare records

Run `critx-workflow capabilities` to check the operations available in this build. Use `critx-workflow COMMAND --help` for the selected command’s inputs.

| Command | Use |
| --- | --- |
| `privacy POLICY --output PUBLIC --restricted PRIVATE` | Select `email`, `home_path`, `private_ip`, `local_host`, `mac_address` or `secret_token` in the policy to redact disclosure copies. The separate accountability map requires Unix owner-only permissions, so Windows refuses before writing either output. |
| `critx-workflow privacy --scan` | Check tracked files with all six detectors without writing copies, or scan the directory if Git cannot list tracked files. The JSON report gives locations and digests for up to 1,000 matches and counts skipped binary and oversized files (exit `0` for no findings, `1` for findings, `2` for refusal). |
| `evaluate` | Evaluate supplied observations against declared criteria. |
| `assurance-check` | Check bindings and argument in an assurance dossier. |
| `dossier-review` | Produce a readable review of a checked dossier. |
| `packet-adapt` | Adapt bound source records into packet data. |
| `packet-disclose` | Write the selected disclosure from a packet. |
| `packet-project` | Project packet relationships to graph data and views. |
| `native-validate` | Check a native record against the selected record kind without executing it. |
| `serve` | Preview a static entry page on loopback. |
| `context` | [Inspect supplied messages](/workflow/context/) with `portable`. On Linux, capture, fold, peek, verify and resume journal pages with `checkpoint`. |
| `memory` | On Linux, [initialize a private session](/workflow/context/#open-a-private-session) or inspect registered knowledge. |
| `delegate` | [Resolve worker roles](/workflow/agents/) from a trusted table and inspect local dispatch records. |
