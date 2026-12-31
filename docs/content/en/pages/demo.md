+++
title = "Test the spacecraft monitor"
description = "Import two requirements into a disposable project, compare host tests with the acceptance conditions and hand the original inputs to CERT."
assurance = ["critx-workflow:G3", "critx-workflow:G7", "critx-workflow:G15"]
template = "page.html"
slug = "demo"
nav = "examples"
parent_title = "Time Out of Orbit"
parent_url = "/workflow/examples/satellite/"
+++

:::lead
A spacecraft receives four new packets carrying the same old measurement. Test what the C monitor rejects, then change a limit in a separate fixture and identify which results the ground tool must discard.
:::

[Replay the incident in Time Out of Orbit](/workflow/examples/satellite/) without installing anything. Advance the sample control until the acquisition changes. Packets 8103 through 8106 carry acquisition 4102; every checksum passes.

For the local exercise, start with a Workflow source checkout. The preparation script creates its own Git baseline. You can [audit the imported inputs](#assessor) without running the C tests, or use the [argument exercise](/workflow/assurance-driven-development/#replay) to design the missing interface test.

## Trace the two paths

The tracker supplies acquisition time and sequence. The C monitor qualifies samples and requests a fallback. The flight controller owns pointing. A separate ground tool follows dependencies from a changed limit to the checks the team must repeat.

```regen-diagram
{
  "format": "regen.diagram/1", "id": "monitor-boundary", "title": "Flight and ground responsibilities",
  "interactive": false,
  "description": "The evidence reader inspects host results. Only the flight controller acts on a fallback request.",
  "root": "interfaces", "views": [{
    "id": "interfaces", "title": "Measurement and evidence paths", "size": "fit",
    "description": "Trace the acquisition to the controller, then follow the monitor revision to the ground check.",
    "layout": {"kind": "architecture", "direction": "right"},
    "nodes": [
      {"id":"tracker","label":"Star tracker"},
      {"id":"monitor","label":"Monitor","focal":true},
      {"id":"controller","label":"Controller"},
      {"id":"host","label":"Host replay"},
      {"id":"reader","label":"Ground reader"}
    ],
    "edges": [
      {"id":"sample","from":"tracker","to":"monitor","label":"Acquisition"},
      {"id":"request","from":"monitor","to":"controller","label":"Request"},
      {"id":"subject","from":"monitor","to":"host","label":"Revision"},
      {"id":"log","from":"host","to":"reader","label":"Test record"}
    ]
  }]
}
```

`SAT-R01` requires forward progress in the acquisition sequence. `SAT-R02` also limits sample age to 100 ms in the demonstrator. A new counter value can arrive too late; a recent timestamp can accompany an old counter. Test both.

The monitor assumes acquisition time and the controller clock share a time base, and that the adapter supplies the acquisition counter. Check these assumptions at the interface. An adapter that substitutes the packet number defeats the replay check before the first comparison.

## Prepare a disposable checkout

Start at the root of a fresh [Workflow source checkout](/workflow/getting-started/) with `critx-workflow`, Git, `jq` and Python 3.11 or later on your path. Keep the same shell for the exercise. The live C replay needs Bash and GCC; without them, compare the [recorded host checks](/workflow/examples/records/safety-workflows/guide/verification.md.txt). The separate assessor step uses `critx-cert`.

1. Check the installed operations with `critx-workflow capabilities`. Look for `work` and `handoff` in `result.operations`. If your build lacks a required operation, check the [feature list](/workflow/crates/) before preparing a run.
2. Verify the source and conversion inventories with `python3 -IB examples/projects/verify.py` (`py -3 -IB examples/projects/verify.py` in PowerShell). If a path differs, recover its pinned copy rather than updating the inventory to match local output.
3. Create a temporary Git repository with the satellite component, evidence reader, requirements and guidelines lock. The script commits these files as the initial baseline. Choose a new directory if the destination exists.

```sh
source_root=$PWD
trial=$(mktemp -d)
python3 -IB examples/projects/prepare.py monitor "$trial/system"
cd "$trial/system"
```

Windows PowerShell or PowerShell 7:

```powershell
$trial = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))
py -3 -IB examples/projects/prepare.py monitor "$trial/system"
if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the monitor' }
Set-Location "$trial/system"
```

The baseline contains `monitor.md`, `critx-guidelines.lock`, `satellite/` and `shared/`. If preparation failed, inspect the reported input and start again in a fresh directory. This exercise needs no agent, enrolled runner or database.

## Import two requirements

1. Read `monitor.md`. The local `REQ-SAT-1` exercises replay under `SAT-R01`. `REQ-TOOL-1` requires the ground tool to invalidate dependent records. The table does not import the full spacecraft specification.
2. Use the `change` profile for this local import. Workflow passes the table to ReGen, saves the requirement set and audits the input inventory.

```sh
critx-workflow work change monitor.md --base HEAD --work-id monitor > "$trial/selection.json"
jq '.result | {undeclared, skipped, set: .selection.requirements, audit: .examination}' "$trial/selection.json"
```

Windows PowerShell or PowerShell 7:

```powershell
$selection = critx-workflow work change monitor.md --base HEAD --work-id monitor
if ($LASTEXITCODE -ne 0) { throw ($selection -join "`n") }
$selection | jq '.result | {undeclared, skipped, set: .selection.requirements, audit: .examination}'
```

Expect both IDs in `undeclared`. Open the `set` and `audit` keys relative to the project root. The `regen.requirement-set/1` record names the source; the `critx.examination/1` record accounts for the bytes. Supply missing domain and target scope in the specification. If the work ID already exists, use a fresh project for this exercise.

## Compare the wider specification with the import

The customer’s ReqIF file describes the wider system. In the [satellite exchange](/workflow/examples/satellite/#chain), select **Model**, open **Conversion details** and compare `SAT-R01` and `SAT-R02` in the source and SysML output. Inspect the mapping and `loss.json`: this conversion excludes residue and refuses text or computed losses under the selected policy.

Open **Explore coverage**. The recorded measurement accounts for 305 of 1,030 input typed values as covered. Its loss count includes 725 typed values and ten spelling units. These are format elements, not 725 missing requirements. If a scope qualification or verification link disappears, retain the original and resolve the omission before using the model to select tests.

:::details summary="Repeat the measurement with ReGen"
Use the separate [ReGen CLI](https://github.com/CritX-AI/ReGen) with ReqIF and SysML support. Check `regen capabilities` first. If the build reports `format_feature`, use the recorded exchange above or select a build with both formats. In the POSIX shell from the baseline step, use a fresh directory so the conversion cannot replace the recorded destination.

```sh
mkdir "$trial/exchange"
cd "$trial/exchange"
exchange="$source_root/examples/projects/requirements/satellite"
cp "$exchange/satellite.reqif" "$exchange/mapping.json" "$exchange/loss.json" .
regen measure --from reqif --to sysml --input satellite.reqif --output model --destination satellite.sysml --trace --mapping mapping.json --loss loss.json
jq '.metrics[] | select(.id == "coverage.typed_values" or .id == "loss.units")' model/regen-metrics.json
cd "$trial/system"
```

Compare the local metrics and `model/regen-trace.json` with the recorded step. This example retains version 1 records. ReGen 2.2 writes version 2. Compare the output digest, coverage and loss units rather than expecting identical measurement files. From the Workflow root, `python3 -IB examples/projects/verify.py --regen /absolute/path/to/regen` checks the products and observations for all eight projects. If values differ, check the adapter version, mapping, source and loss policy.
:::

## Test the monitor on the host

Start with `accept_frame` in `satellite/monitor.c`. The monitor needs two separate checks: did the acquisition sequence advance, and is the measurement still young enough? If you change the age limit, update the tests at the limit and one millisecond beyond it. Keep the replay test separate so a change to the clock check cannot hide a sequence error.

1. Run `bash "$trial/system/satellite/run.sh"`. Compare the six C test groups and the separate descriptor model with the [recorded output](/workflow/examples/records/safety-workflows/evidence/satellite.stdout.txt.txt). Use the [trace table](/workflow/examples/records/safety-workflows/evidence/traceability.md.txt) to find both groups for `SAT-R01`.
2. Read `satellite/test_monitor.c` beside `accept_frame` in `satellite/monitor.c`. In `test_replay_failover_recovery`, repeating sequence 3 switches to the secondary channel. Three new primary samples restore the primary. In `test_boundaries_quality_order`, the secondary sample qualifies at 100 ms and the monitor requests hold at 101 ms.
3. Compare these assertions with the literal acceptance condition. The C test repeats a sequence once. It does not feed four transport packets through a real adapter. Keep the four-packet replay open until an interface test establishes what the adapter delivers.

## Check which results become stale

Run `bash "$trial/system/shared/run_tests.sh"` and find `test_changed_source_invalidates_downstream_only`. The test changes a [separate fixture](/workflow/examples/records/safety-workflows/shared/fixtures/trace_graph.json.txt) from 200 to 201 ms, not the monitor’s 100 ms limit. The [oracle](/workflow/examples/records/safety-workflows/shared/tests/test_engine.py.txt) expects the source, architecture, test and result to go stale, while the hazard and requirement stay current.

If the graph lacks a dependency, the tool cannot invalidate the missing branch. Review the edges against the interfaces before relying on the tool. These scripts run directly; they produce host observations, not Workflow stage receipts. For a planned run, [compare discovery with the member report](/workflow/evidence/) and retain both with the attempt.

:::heading level=2 id=assessor
Give the assessor the originals
:::

Use the unmodified trial to check the import independently. The [CERT CLI](https://critx.ai/cert/) comes from `critx-cert`, separate from the Workflow binaries. Run `critx-cert capabilities` and look for `critx.inventory/1` under `purposes.audit`. A recipient needs the inventory and the files at its logical keys, without a running Workflow installation.

From the trial project, run the following command in the same POSIX shell or PowerShell session. Workflow recovers the installed profile by digest along with the table, lock and imported set.

```sh
critx-workflow handoff monitor --view selection --output "$trial/handoff"
```

Expect four entries. Compare `result.inventory_sha256` with `result.selection.inputs.sha256` in the saved import result. Give the assessor the new directory, including its listed `.critx` files. Keep the expected digest and file list separately.

From inside the received directory, the assessor runs the following command.

```sh
critx-cert audit inventory.json
```

Match the `bytes` obligations to the four expected entries. If a member differs, recover its original revision before repeating the audit.

Return the `critx.examination/1` audit with the finding about the four packets. The audit checks the supplied bytes; it neither interprets the C assertions nor fills in the interface test. For a completeness check on an argument, [supply a case inventory instead](/workflow/assurance-driven-development/#case-handoff).

## Decide what the evidence permits

For this exercise, the host results support the tested sequence and age boundaries. Leave the flight claim open. An independent reviewer still needs the interface replay, a clock error budget and target evidence that fallback occurs in time to keep pointing stable.

For a real delivery, [plan the safety-related change](/workflow/workflows/), [review the exact passages](/workflow/change-review/) and [read the decision](/workflow/evidence/). The `change` import above has no frozen delivery plan. To exercise `run`, `review` and `decide` locally on a complete plan, use the [heading project](/workflow/getting-started/).
