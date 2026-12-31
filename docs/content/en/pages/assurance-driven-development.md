+++
title = "Assurance-driven development"
description = "Challenge a GSN argument and design checks for gaps in its evidence."
assurance = ["critx-workflow:G14", "critx-workflow:G26", "critx-workflow:G27", "assurance:ADD", "assurance:AddLoop"]
template = "page.html"
slug = "assurance-driven-development"
nav = "assurance-driven-development"
+++

:::lead
Before changing a safety or security boundary, write down the claim a reviewer must be able to challenge. Choose an observation that would overturn it. Workflow checks the argument and its evidence against the current checkout, then freezes the originals for offline examination.
:::

Use Dialectical Goal Structuring Notation (GSN) to record the claim, assumptions, and counterexamples. Edit the argument with `critx-workflow gsn` or [Review Studio](/workflow/change-review/#revise-an-assurance-argument). ReGen produces deterministic views and transformation records. [CritX CERT](https://critx.ai/cert/) examines the supplied bytes independently.

## Connect each claim to the verification route

For a parser that must refuse a truncated frame before reading its payload, specify the rejection result and the last permitted memory access. A passing example can miss an out-of-bounds read that occurs before rejection. Add that counterexample to the argument and select a [test, analysis or proof](/workflow/verification-routes/#strength) capable of detecting it.

Record the requirement IDs, production files and bounds next to the recipe step. Compare the discovery list with the reports and retain the checker output before citing it as evidence. When the contract relies on a separate model, make the exhaustive agreement harness a distinct obligation under `CX-VERIFY-TIE`. An unexecuted gap remains open in the argument.

:::heading level=2 id=add
Check a candidate and seal the handoff
:::

Run Workflow 0.2.0 at the workspace root with a Guidelines 1.3.0 or later lock, a supported [case](#draft-case), and at least one traced requirement. This example uses a GSN projection and a resolved counter-goal. For a [linked set](#linked-cases), put `set.json` at the workspace root and use member keys such as `arguments/assurance-case.json`.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"add-gates", "title":"Candidate checks and the sealed handoff",
  "interactive": false,
  "description":"A candidate depends on the current graph, case, policy lock and evidence. A separate CERT policy selects assessment criteria.",
  "root":"overview", "views":[{
    "id":"overview", "title":"Candidate checks and the sealed handoff", "size":"fit",
    "description":"A candidate depends on the current graph, case, policy lock and evidence. A separate CERT policy selects assessment criteria.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"graph","label":"Affected sources","technical":"repo-graph impact"},
      {"id":"case","label":"Argument and evidence","technical":"gsn impact"},
      {"id":"inputs","label":"Policy and reviews","technical":"Guidelines lock"},
      {"id":"policy","label":"Assessment criteria","technical":"add policy --case"},
      {"id":"check","label":"Check readiness","technical":"add check --auto-graph","focal":true},
      {"id":"blocked","label":"Resolve findings","technical":"Unmet gate"},
      {"id":"bundle","label":"Seal originals","technical":"add bundle --auto-graph","focal":true},
      {"id":"entry","label":"Frozen candidate","technical":"critx.add-bundle"},
      {"id":"cert","label":"Offline CERT","technical":"verify or assess"}
    ],
    "edges":[
      {"id":"graph-check","from":"graph","to":"check"},
      {"id":"case-check","from":"case","to":"check"},
      {"id":"inputs-check","from":"inputs","to":"check"},
      {"id":"case-policy","from":"case","to":"policy"},
      {"id":"check-blocked","from":"check","to":"blocked","label":"Open"},
      {"id":"check-bundle","from":"check","to":"bundle","label":"Ready"},
      {"id":"bundle-entry","from":"bundle","to":"entry"},
      {"id":"entry-cert","from":"entry","to":"cert","label":"Verify"},
      {"id":"policy-cert","from":"policy","to":"cert","label":"Assess"}
    ]
  }]
}
```

1. Run `critx-workflow assurance-case-project assurance-case.json --output projection.json` to save a new workspace file. Omit `--output` for stdout alone. Expect exit `0` and a JSON projection with a `book` field. If projection fails, repair the cited files or split the oversized argument before regenerating it.
2. Run `critx-workflow add check --auto-graph --review review.json` with the delivery review. Check `readiness_scope` and `review_coverage` alongside the six gates. On exit `1`, follow the notes on unmet gates and repeat the check.
3. Run `critx-workflow add bundle --auto-graph --review review.json --id candidate-1 --output out/candidate-1`. Expect exit `0` and paths and digests for `add-bundle.json` and `inventory.json`. If Workflow refuses the destination, choose a new or empty directory outside the indexed source paths.
4. Run `critx-workflow add status --bundle out/candidate-1`. Expect exit `0` and `"verified": true`. On exit `1`, compare the frozen files with their bindings and seal a new candidate from corrected originals.

A resolved counter-goal or plan critique can support a design check. To seal that evidence without delivery review, use `add bundle --auto-graph --allow-design-only --output out/design`. The result reports `design_only` and `candidate_review_satisfied: false`. ADD selects the case and its bound originals, the Guidelines lock and the graph’s implementation, verification and policy sources. Without a separate comparison baseline, each selected file contributes one whole-file review unit. Candidate delivery requires a current clean judgment on every unit and closed blockers. `review_coverage` reports required and covered counts and lists up to 20 missing subjects. Neither scope grants domain acceptance or release authority.

Exit `2` signals a refusal. Check `error.where` and follow `error.next` before retrying. Use `critx-workflow add status` for the workspace summary and [the CLI and MCP reference](/workflow/cli-and-mcp/) for path overrides.

| Guidelines rule | What to check before handoff |
| --- | --- |
| `CX-ADD-CLAIM-FIRST` | Require a complete argument with a supported root, Context and Assumption. Check confidence dependencies and every Solution and Context citation. Record the falsifier in the plan before dispatch. |
| `CX-ADD-CHALLENGE` | Record a counter-goal, counter-solution, approving critic verdict, or saved review with at least one judgment and all judgments clean. Close every blocking finding with its original witnesses. For consequential work, retain [independent criticism](/workflow/agents/) of the exact revision. |
| `CX-ADD-GRAPH-IMPACT` | Use [graph impact](/workflow/repo-graph/) to select checks. Inspect stale notes and require implementation and verification edges for every requirement node. Compare coverage with an independent list of affected interfaces. |
| `CX-ADD-TRANSFORM` | Regenerate projections with ReGen. Bind the project and files, transformation receipt, exact GSN projection, or verified infrastructure. Inspect source spans and measured losses separately. |
| `CX-ADD-SEPARATION` | Check the policy version, commit, policy and inventory digests, and any supplied [infrastructure inventory](/workflow/infrastructure/) offline. Workflow reads the files without provisioning containers. |
| `CX-ADD-BUNDLE-GATE` | Clear the preceding five gates and validate the declaration and inventory before writing the candidate. |

For an attached checkout, pass `--root firmware --overlay assessment` to each Workflow command. Workflow writes the GSN case, Guidelines lock, verification recipes and repository graph to the overlay (`assessment`). Cited source files stay unchanged in the subject (`firmware`). Workflow reads each relative key from the overlay first, then from the subject if absent. A relative `--output out/candidate-1` writes to `assessment/out/candidate-1`. Stage a [verification recipe](/workflow/verification-routes/#stage) separately when the recipient also needs to compare or repeat tool steps.

With `--auto-graph`, `check` scans in memory and `bundle` publishes a refreshed graph only after staging the handoff. A failed gate leaves the workspace graph unchanged. Review the changed invariant before rebinding a stale overlay note.

If no transformation applies, pass `--defer-transform "J-DEFERRED: This change has no derived formats or deployment topology."` to both commands. Workflow can seal that handoff with exit `0`. A deferral cannot excuse a missing output from a discovered project.

Inspect the inventory before transferring the directory. It includes the policy lock, case or set and members, citations, repository graph and bound sources, any architectural overlay, transformations, infrastructure, and selected review records. Keep private records out of public packages. Compare the inventory digest with the one supplied through the agreed handoff channel.

In the assessment environment, use a CERT build with the `critx.add-bundle/2` reader. The entry is a logical key relative to the inventory directory.

1. Run `critx-cert verify add-bundle.json --reader critx.add-bundle/2 --input out/candidate-1/inventory.json --format json`. For a fully supported candidate, expect exit `0` and seven passing ADD obligations. On exit `1`, inspect the failing or unknown obligations before making a decision.

A deferred transformation gives CERT exit `1` and `add-gates-complete: unknown`. Resolve the gate in a new bundle or record a waiver outside the bundle before proceeding. An external waiver leaves the original examination unchanged.

Workflow records `domain_acceptance: false` and `release_authorized: false`, leaving domain acceptance to accountable engineers and release authorization to the system owner under AoU-5.

:::heading level=3 id=generate-policy
Automate CERT policies and enrich trace evidence
:::

Use `critx-workflow add policy` to derive a `critx-cert-policy/1` assessment from requirements, a deployment manifest or a GSN case. Workflow stages the originals, checks the policy in memory with CERT and writes `policy.json` beside its own `inventory.json`. Keep that directory separate from the ADD bundle.

```sh
critx-workflow add policy --requirements lock.sysml --from sysml --output out/req-policy
critx-workflow add policy --deployment compose.yaml --from compose --output out/deploy-policy
critx-workflow add policy --case assurance-case.json --output out/case-policy
critx-cert assess assurance-case.json --input out/case-policy/inventory.json --policy policy.json
```

`--requirements` accepts `critx-plan/1`, `regen.requirement-set/1`, or ReGen-converted `rst-needs`, `reqif`, `needs-json`, `sysml`, and `sysml-json` sources, refusing unstructured prose that lacks explicit verification bindings. `--deployment` normalizes any supported ReGen deployment format into `workload.json` (`critx.workload-spec/2`), refusing mutable `:latest` or digest-less images while pinning SHA-256 image digests, `read_only_rootfs` flags, and published ports. `--case` emits `artifact_valid`, `assurance_case_structure`, `assurance_case_evidence_binding`, and `assurance_case_completeness` checks plus `binding_matches` rows for every bound `Sn*` solution file.

When `critx.test-discovery/1` or `critx.examination/1` records are available, pass `--discovery FILE` and `--examination FILE` to `repo-graph overview`, `add check`, or `add status` (or cite them inside a sealed ADD bundle for automatic detection during `add status --bundle`). Workflow summarizes listed versus skipped or unavailable test suites and pass, unknown, and fail obligation counts right beside the requirement-to-test trace graph; this forms the bridge from Step 1 local graph queries and Step 2 CI policy gates to Step 3 `critx.add-bundle/2` and linked GSN `/2` assurance sets.

:::heading level=3 id=working-tree
Lock a policy under development
:::

The default updater reads committed Git objects. To test local policy edits, use a Guidelines checkout with an existing HEAD and regular files for every indexed path.

1. Run `critx-workflow guidelines update --from ../critx-guidelines --working-tree`. Expect exit `0`, a lock with `working_tree` set to `true`, and updated Cargo lints where applicable. If the source is unavailable, check the directory, its Git HEAD, and the indexed paths for missing files or symbolic links.
2. Run `critx-workflow guidelines update --from ../critx-guidelines --working-tree --check`. Expect exit `0` and `"ok": true` without changes. If the lock or lints differ, review the edits and repeat the update with the intended working files.

The lock records HEAD in `commit`. The two digests bind the normative files and full indexed inventory respectively. An uncommitted chapter edit can change the inventory alone. Keep the exact working bytes available for validation. To return to a committed baseline, repeat both steps without `--working-tree`.

## Frame a falsifiable top goal and decomposition strategy

1. Identify the operator or system decision, the system boundary, the operating environment, and the concrete hazard or security failure to prevent.
2. Author top goal `G1` as a checkable predicate stating what must hold, under which operating conditions, and within which timing or resource bound.
3. Attach explicit **Context** and **Assumption** nodes for environmental preconditions, decompose via a **Strategy** explaining why child goals jointly establish the parent, and leave unproved leaves `"undeveloped": true` until bound **Solutions** cite exact evidence digests.

:::heading level=3 id=draft-case
Draft a case without a repository
:::

Drafting, structural inspection, and condition planning operate in any writable directory without Git history or runner enrollment.

1. Run `gsn new`, `assurance-case-inspect`, and `assurance-case-plan` with your case identifier and claim (`POSIX` or `PowerShell`). Expect exit `0` on all three commands, creating revision `1` with undeveloped design goal `G1`; if `--output` already exists, pick a fresh filename so prior revisions remain intact.

```sh
critx-workflow gsn new --id ID --title "TITLE" --subject "SUBJECT" --goal "CLAIM" --output case.json
critx-workflow assurance-case-inspect case.json
critx-workflow assurance-case-plan case.json
```

## Attack inferences dialectically before coding

Hand an independent reviewer (or an isolated cross-family critic via [`critx-workflow delegate`](/workflow/agents/) loaded with `skills/critx-assurance/SKILL.md`) the exact case revision, SHA-256, requirements, and cited artifacts, working from leaves up to `G1`.

| Dialectical attack | How to challenge the argument | `challenges` target |
| --- | --- | --- |
| Undermine a premise | Test whether the probe, fixture, or model actually captures the stated physical or protocol condition. | The premise, Assumption, or Solution citation. |
| Undercut an inference | Grant every child goal; construct an interface or timing scenario where the parent goal still fails. | The Strategy node (joint inference) or `supported_by` link. |
| Rebut a claim | Exhibit a scenario or observation contradicting the goal within its declared Context. | The Goal node itself. |

Record open objections with `critx-workflow gsn challenge` (an open challenge blocks support without claiming falsification; a defeated challenge retains `"defeated": true` and its counter-evidence in the revision history). Mark human confidence judgments explicitly at claim points rather than disguising judgment calls as automated checks.

## Design discriminating checks and reassess after edits

1. Construct both a plausible defective variant (such as forwarding transport packet numbers instead of sensor acquisition counters) and a positive control before implementing the fix, choosing a [verification strength](/workflow/workflows/#strength) (`V1` through `V5`) matching the fault class.
2. Run the same consumer command on the old and delivered revisions. Record the interface, target and assertion that fails on the defective variant and passes on the fix. Run an unchanged control on both revisions. Check each changed criterion against the [independent interface list](/workflow/product-case/) and run `critx-workflow gsn impact case.json --target ID` for each affected goal, assumption or interface.
3. Bind verified outputs into a successor revision via [`assurance-case-fold`](#fold-evidence) (and [`assurance-set-refresh`](#linked-cases) for modular cases), inspecting `reassess` because an interface change can invalidate a parent strategy even when leaf component tests still pass.

:::heading level=2 id=case-handoff
Deliver the argument and its originals
:::

1. Run `critx-workflow gsn inventory case.json --output inventory.json` at the workspace root to generate a sorted `critx.inventory/1` binding the case and every cited Solution and Context file. Expect exit `0`; reconcile the entry list against your expected population so omitted files cannot hide behind a self-consistent manifest.
2. Transfer `inventory.json`, `case.json`, and all cited files at their relative keys to the assessment environment, then run CERT's standalone examiner offline:

```sh
critx-cert assurance-case-check case.json --input inventory.json
```

3. Interpret CERT's exit code and `critx.examination/1` output: exit `0` requires a structurally valid, byte-verified, and complete argument (`critx.assurance-case/2` only); exit `1` reports undeveloped goals, open challenges, or unmet obligations (add `--gsn ID` to trace a specific branch); exit `2` reports a malformed input or stale digest requiring repair before interpretation.

:::heading level=2 id=replay
Worked example: a repeated acquisition
:::

In the [Time Out of Orbit](/workflow/examples/satellite/) spacecraft telemetry ([`telemetry.csv`](/workflow/examples/records/safety-workflows/satellite/telemetry.csv.txt)), packet `8102` delivers star-tracker acquisition `4102`, and packets `8103` through `8106` repeat acquisition `4102` with valid CRCs. While the secondary tracker controls attitude, **each of the four repeated acquisitions must keep `primary_streak` at zero**; advancing the recovery streak on a replay would re-admit a frozen tracker prematurely.

Inspect strategy `S1` in the draft GSN diagram below: even if packet CRCs pass (`G2`) and the C monitor (`monitor.c`) resets `primary_streak` whenever its input `SatFrame.sequence` repeats (`G3`), can `G1` still fail? Switch between **Diagram** and **Outline** to trace counter-goal `CG1`.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"replay-argument", "title":"Does the monitor see a repeat?",
  "description":"Illustrative first draft. The component receives a sequence number, but the argument omits its source.",
  "root":"replay", "views":[{
    "id":"replay", "title":"The missing premise", "size":"fit",
    "description":"Follow the challenge to the strategy. Neither child tells us which field reached the monitor.",
    "layout":{"kind":"assurance_case"},
    "nodes":[
      {"id":"G1","label":"No repeat counts toward recovery","focal":true,"data":{"kind":"goal","statement":"After acquisition 4102 qualifies, each of packets 8103 through 8106 leaves the primary recovery streak at zero.","status":"in_progress"}},
      {"id":"S1","label":"Combine integrity and duplicate checks","data":{"kind":"strategy","statement":"Infer rejection from intact packets and the monitor’s duplicate check.","status":"challenged"}},
      {"id":"G2","label":"Packet integrity checks pass","data":{"kind":"goal","statement":"The telemetry marks each of the four packets as intact.","undeveloped":true}},
      {"id":"G3","label":"The monitor rejects a repeated sequence","data":{"kind":"goal","statement":"A repeated input sequence resets the primary streak in the monitor.","undeveloped":true}},
      {"id":"CG1","label":"Packet numbers can hide a repeated acquisition","data":{"kind":"goal","statement":"An adapter that forwards the transport sequence makes every repeat look new to the duplicate check.","status":"planned","undeveloped":true}}
    ],
    "edges":[
      {"id":"basis","from":"G1","to":"S1","relation":"supported_by"},
      {"id":"integrity","from":"S1","to":"G2","relation":"supported_by"},
      {"id":"duplicate","from":"S1","to":"G3","relation":"supported_by"},
      {"id":"gap","from":"CG1","to":"S1","relation":"challenges"}
    ]
  }]
}
```

### Undercut the component-only strategy and design the interface check

`test_replay_failover_recovery` in [`test_monitor.c`](/workflow/examples/records/safety-workflows/satellite/test_monitor.c.txt) feeds `SatFrame` structs directly to the monitor, bypassing the packet-to-frame adapter. If the adapter maps advancing transport packet counter `8103..8106` into `SatFrame.sequence` instead of acquisition counter `4102`, `G2` and `G3` both hold while `G1` fails (`CG1` undercuts `S1`).

1. Feed packets `8103..8109` through the adapter within the 100 ms freshness window so age checks cannot mask sequence handling, logging packet ID, decoded acquisition counter, `SatFrame.sequence`, `primary_streak`, and active channel at the monitor boundary:

```text
Packet  Sequence  Streak  Channel
8103    4102      0       Secondary
8104    4102      0       Secondary
8105    4102      0       Secondary
8106    4102      0       Secondary
8107    4103      1       Secondary
8108    4104      2       Secondary
8109    4105      3       Primary
```

2. Verify the defective transport-sequence adapter fails on packet `8103` (`Streak == 1`) while the acquisition-counter adapter matches all seven rows, leaving fresh packets `8107..8109` as the positive recovery control.

### Reproduce the GSN challenge and CERT examination from the CLI

1. Create revision `1` (`goal.json`) in an empty scratch directory:

```sh
critx-workflow gsn new --id replay --title "Tracker replay" --subject "Adapter and monitor" --goal "After accepting acquisition 4102, the primary recovery streak stays at zero through packets 8103 to 8106." --output goal.json
```

2. Save `changes.json` with strategy `S1` and premises `G2` and `G3`, apply the edit (`draft.json`), attach counter-goal `CG1` (`replay.json`), and trace impact:

```json
[
  {"op":"add","kind":"strategy","id":"S1","parent":"G1","link":"basis","statement":"Infer rejection from intact packets and the monitor's duplicate check."},
  {"op":"add","kind":"goal","id":"G2","parent":"S1","link":"integrity","claim_kind":"observed","statement":"The integrity check passes for packets 8103 through 8106."},
  {"op":"add","kind":"goal","id":"G3","parent":"S1","link":"duplicate","claim_kind":"observed","statement":"A repeated input sequence resets the primary recovery streak."}
]
```

```sh
critx-workflow gsn edit goal.json --changes changes.json --output draft.json
critx-workflow gsn challenge draft.json --target S1 --id CG1 --statement "The component test still passes when the adapter forwards packet numbers and the first repeat advances the streak." --output replay.json
critx-workflow assurance-case-inspect replay.json
critx-workflow gsn impact replay.json --target S1
critx-workflow assurance-case-plan replay.json
```

3. Generate `inventory.json` and run `critx-cert` to confirm open challenges and undeveloped premises withhold completion (`exit 1`):

```sh
critx-workflow gsn inventory replay.json --output inventory.json
critx-cert assurance-case-check replay.json --input inventory.json --format json
critx-cert analyze replay.json --input inventory.json --reader critx.assurance-case/2 --gsn S1 --format text
```

:::details summary="Refactor the decomposition branch with gsn edit (mapping.json)"

Save `mapping.json` beside `draft.json` to add adapter premise `G4` and clock context `C1`:

```json
[
  {"op":"update","id":"S1","statement":"Check which sequence reaches the monitor and how it handles repeats in intact packets."},
  {"op":"add","kind":"goal","id":"G4","parent":"S1","link":"mapping","claim_kind":"observed","statement":"The adapter supplies acquisition 4102 as SatFrame.sequence for packets 8103 through 8106."},
  {"op":"add","kind":"context","id":"C1","parent":"G1","link":"clock","statement":"The adapter and monitor share a test clock."},
  {"op":"connect","id":"shared","kind":"in_context_of","from":"G2","to":"C1"},
  {"op":"move","id":"clock","from":"S1","to":"C1"},
  {"op":"remove","id":"shared"}
]
```

```sh
critx-workflow gsn edit draft.json --changes mapping.json --output mapped.json
critx-workflow gsn inventory mapped.json --output mapped-inventory.json
critx-cert analyze mapped.json --input mapped-inventory.json --reader critx.assurance-case/2 --gsn G4 --format text
```

:::

:::heading level=2 id=case-commands
Case commands and inputs
:::

Run all commands below as `critx-workflow <subcommand>` (exit `0` when the data operation succeeds, exit `2` on invalid input or stale evidence digest; check `complete` separately from `ok`):

- `gsn new --id ID --title TITLE --subject SUBJECT --goal TEXT --output FILE`: creates revision `1` (`critx.assurance-case/2`).
- `gsn edit CASE --changes FILE --output NEXT [--expected-sha256 HEX]`: applies `1..=16` structural operations (`add`, `update`, `connect`, `move`, `remove`) without reassigning bound evidence or fabricating support.
- `gsn challenge CASE --target ID --id FRESH --statement TEXT --output NEXT`: attaches an open counter-goal and `challenges` edge.
- `gsn impact CASE --target ID` (or `gsn impact SET --case OWNER --target ID`): lists direct and transitive dependent goals without writing files.
- `assurance-case-inspect CASE`, `assurance-case-plan CASE`, `assurance-case-project CASE [--output FILE]`, and `gsn inventory CASE --output INVENTORY`: validate bindings and diagram projection feasibility, list open work, emit a `regen.diagram/1` book, or write `critx.inventory/1`.

Inspection reports `projection.feasible` separately from structural validity. When a level exceeds six elements, inspect `projection.error` and use `gsn edit` to split the argument. `assurance-case-project` still requires a renderable book.

:::heading level=2 id=fold-evidence
Fold evidence into a successor
:::

Author a `critx.assurance-case-fold/1` request (`fold.json`) binding verified artifact paths relative to the request directory (`technical_check`, `human_review`, or `design_record` across dimensions `schema_validated`, `evidence_linked`, `formally_proved`, `observed_execution`, or `independently_reviewed`).

```json
{
  "format":"critx.assurance-case-fold/1",
  "case":"mapped.json",
  "evidence":[{
    "goal":"G4", "path":"interface-trace.json",
    "kind":"observed", "dimension":"observed_execution",
    "class":"technical_check",
    "property":"The monitor receives sequence 4102 on each repeat.",
    "statement":"The interface trace records the input at the monitor call."
  }]
}
```

1. Run `critx-workflow assurance-case-fold fold.json > result.json` and inspect `folded`, `skipped`, and `supported_goals`. Expect bound files to be hashed without executing them; if nothing folded, keep the current revision.
2. Extract `case_json` verbatim without reformatting (`jq -e -j '.case_json' result.json > next.json`) and verify with `critx-workflow assurance-case-inspect next.json`.

:::heading level=2 id=linked-cases
Plan and refresh linked cases
:::

Modular arguments link independent `critx.assurance-case/2` files through a `critx.assurance-set/1` descriptor (`1..=32` cases bound by `id`, `key`, `byte_len`, and `sha256`).

1. Run `critx-workflow assurance-set-plan set.json` to order `ready` leaf steps ahead of cross-case imports, resolving any `stale_evidence` or `cyclic_dependencies` first.
2. Trace cross-module edits with `critx-workflow gsn impact set.json --case MODULE --target G1`, then advance reviewed member revisions together via `critx-workflow assurance-set-refresh refresh.json` (`critx.assurance-set-refresh/1`), saving `set_json` verbatim and verifying closure with `critx-workflow assurance-set-check next-set.json` (and `critx-cert analyze next-set.json --input set-inputs.json --reader critx.assurance-set/1 --gsn MODULE:G1`).

:::heading level=2 id=project-case
Inspect in Studio and project a case
:::

1. Run `critx-workflow assurance-case-inspect examples/assurance-case/case.json` (from the [incubator temperature control case](/workflow/examples/isolette/#argument), where 3 of 6 goals are `supported` and `G5`/`G6` remain open) or open it visually with `critx-workflow review examples/assurance-case/case.json --studio`.
2. Project [Workflow's own product case](/workflow/product-case/) to a standalone interactive HTML diagram book using `regen diagram`:

```sh
critx-workflow assurance-case-project assurance-case.json > projection.json
jq -e '.book' projection.json > book.json
regen diagram --input book.json --output ../case-view
```

:::details summary="Bounds, path ceilings, and stdio MCP equivalents"

- Each case, set descriptor, or fold/refresh request admits up to `1 MiB` (`1,024` nodes and `1,024` links per case; `4,096` nodes/links and `16 MiB` across a set; `8 MiB` per cited evidence file; portable paths without symlinks or workspace escapes).
- For a standalone case in an ADD handoff, the CERT reader limits each JSON container to 256 entries. For a larger modular argument, select the root descriptor with `--case set.json` and supply every member and citation.
- Over stdio MCP (`--features mcp`), call `critx_workflow_gsn` with an `action` of `new`, `challenge`, `edit`, `impact`, or `inventory` and the fields for that action. For example, `{"action":"impact","input":"case.json","target":"G1"}` traces the root goal.
- Call `critx_workflow_assurance_case_inspect`, `critx_workflow_assurance_case_plan`, `critx_workflow_assurance_case_fold`, `critx_workflow_assurance_set_plan`, `critx_workflow_assurance_set_refresh`, and `critx_workflow_assurance_set_check` with `{"input":"workspace-relative-path"}`.

:::
