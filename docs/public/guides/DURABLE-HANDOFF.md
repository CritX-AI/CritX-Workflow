# Recover a history scan and hand the evidence to an assessor

A controller exited after it submitted a release round. Did the worker scan the pinned Git history? Inspect the original round before starting another worker. You can export the evidence even while the round is waiting for an answer.

```sh
critx-workflow-release train status atlas-14
critx-workflow-release train handoff atlas-14 --out audit
```

On Linux or macOS, use the original `durable-release` binary, its private enrollment, and the enrolled PostgreSQL history for both commands. Set `CRITX_RELEASE_STATE_DIR` and `CRITX_RELEASE_DATABASE_URL_FILE` to the absolute paths of the enrollment directory and credential file. Neither command initializes a database, loads adapter programs, sends a wake or checks a live destination. Ordinary local work needs no database.

## Submit a planned scan

For a new round, use the [release operator guide](DURABLE-RELEASE.md) to enroll an isolated history and bind the workspace, work, critic journal, Git transport, projection, scan list and staging directories. The promoted release plan must bind the canonical description and have its approving critic verdict on record. Use a description with `history.project`, `history.scan` and a dependent `git.push`. Here the source is `atlas`, the scan step is `scan`, the binding set is `lab` and no write has an owner's answer.

```sh
critx-workflow-release train start release.json --pins pins.json \
  --bindings lab --round atlas-14 --wait-seconds 0
```

`pins.json` maps each source name to its full commit ID. Starting reserves the destinations, records preparation and submits the round. Zero seconds leaves execution to an attached worker. `submitted` describes the request, not a completed scan.

## Reopen the original instance

Check `result.membership.history`, `instance`, `genesis`, `head` and `sequence` in the status result. The genesis identifies the initial admission. A correction changes the revision head; a new observation advances the journal sequence without changing that head. `enqueue_fenced: true` with `orchestration: not_found` means the start may still be queued. A missing history after an uncertain send does not justify resubmission.

To continue execution on this enrollment, run:

```sh
critx-workflow-release train resume atlas-14 --wait-seconds 10
critx-workflow-release train status atlas-14
```

Resume can reconcile outstanding claims and execute work already authorized on the enrollment. For observation alone, use `status` or `handoff`. If resume reports `provider_history_pending` (exit 3), retain the original round and inspect its queue, history and backups. Restore missing originals rather than changing the enrollment or starting a replacement round.

Read `steps.scan.observed` for the outcome and evidence. A claim alone proves no execution. A successful scan covers the selected projection and scan list. It does not settle a push, fulfill the work's decision criteria or grant permission to publish. `answers` records the round's coverage; `held` identifies uncertain writes. `closure` distinguishes verification from retirement.

## Examine the copy offline

Choose a new directory under an existing parent outside the enrollment and local target. Keep the `result.inventory` length and SHA-256 separately for comparison with the received `inventory.json`. Transfer the complete directory privately: it can contain source material, provider evidence and the exact text of recorded answers. The database URL file and operator environment are not package members.

On the assessor's machine, with CERT and optionally `jq`:

```sh
critx-cert audit audit/inventory.json --format text
jq '{instance, genesis, head, sequence, orchestration, scan: .steps.scan.observed}' audit/status.json
scan=$(jq -er '.steps.scan.observed.evidence[0].sha256' audit/status.json)
jq '{tip, list, exposure, hits}' "audit/objects/$scan"
```

Only open the scan object when the observation lists it. `status.json` describes the captured sequence and a separate, later sample of Duroxide status. Each line in `journal.jsonl` is an original stored journal record followed by LF. Follow a reference's `sha256` to `objects/<sha256>`; distinct revisions can reuse a logical key.

The package includes the frozen description, nonsecret bindings, each admission's pins and correction, successful preparations with their plans and verdicts, and the evidence of observations, readings and probes. It also includes decisions cited on answered sheets and sealed inputs of claimed steps.

If `handoff` reports `work_busy`, retry when the other Workflow command finishes. For `restore_required`, restore the missing or changed original in the work, enrollment or adapter store and export again. Neither refusal publishes a partial directory.

Check the relationship between the retained journal and the status projection separately:

```sh
critx-cert verify status.json --reader critx.durable-handoff/1 --input audit/inventory.json --format json
```

A scan can finish before the round stops. In that case `durable-journal-status` can pass while `durable-recorded-completion` remains unknown. Keep both rows and the examination even when the command exits `1`. A missing acknowledgment requires reconciliation on the original instance, not a second start.

The journal holds at most 65,536 entries and 64 MiB of record bodies. The inventory limits are 65,536 members, 256 MiB per member and 4 GiB total. `critx-cert audit` checks the listed lengths and digests without Workflow, PostgreSQL or a running producer. The audit does not replay the journal or authenticate a reviewer. Supply the decision snapshot and its lifecycle views separately to examine technical readiness. A matching inventory does not establish a human decision or external permission.
