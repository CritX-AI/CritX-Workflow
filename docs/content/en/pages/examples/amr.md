+++
title = "A Maze of Shifting Floors"
description = "Mira Dane’s factory robot carries sealed totes between two cells. A new cleaning process has changed the floor on a familiar route, and a brake inspection is overdue."
assurance = ["critx-workflow:G23", "critx-workflow:G26", "critx-workflow:G27", "assurance:AddLoop"]
template = "page.html"
slug = "examples/amr"
nav = "examples"
parent_title = "Engineering projects"
parent_url = "/workflow/examples/"
flagship = "amr"
figure = "A tote robot follows a marked factory lane between a transfer cell and a service dock."
+++

## Separate a speed command from measured motion

Lower the requested speed to its minimum and watch the required distance stay at 2,790 mm. Lower the measured speed too. The distance drops to 540 mm while the overdue brake inspection still blocks motion.

A loaded brake trial in the [factory scenario](../records/safety-workflows/amr/scenario.md.txt) exceeds the stopping envelope on the new surface. Filtering out the repeated stops would hide the loss of traction. Suspend the route until the site can substantiate its floor and braking assumptions again.

`AMR-R03` bases clearance on the greater of measured and requested speed. `AMR-R06` inhibits motion and reset when maintenance is overdue. The [executable Python reference model](../records/safety-workflows/amr/envelope.py.txt) runs on the host. It checks these inputs; it cannot measure friction or establish that a technician inspected the brake.

:::details summary="How does the model arrive at 2.79 meters?"
At 1 m/s the robot travels 0.15 m during the assumed reaction interval and 0.50 m under braking. A person approaching at 1.6 m/s travels 1.84 m in the same 1.15 seconds. The example adds 0.30 m for uncertainty. Replace these assumptions with site measurements and applicable protective-field requirements before choosing a field size.
:::

## Distinguish tests from fleet statistics

The [host output](../records/safety-workflows/evidence/amr.stdout.txt.txt) records 18 passing tests. Compare `test_distance_boundary` with `test_actual_speed_dominates_command` in the [test source](../records/safety-workflows/amr/test_envelope.py.txt). The first checks the clearance boundary; the second prevents a lower command from concealing actual speed.

The [monthly report](../records/safety-workflows/amr/public_metrics.json.txt) comes from a separate [synthetic ledger](../records/safety-workflows/amr/public_events.json.txt). All twelve items have evidence links, but only ten have passing verification. Look at [the calculation](../records/safety-workflows/amr/metrics.py.txt) before interpreting a missing exposure denominator as zero incidents.

:::heading level=2 id=floor-record
Recover the premise behind a stopping distance
:::

In a [private context session](/workflow/context/#open-a-private-session) on Linux or macOS, reuse the Bash `options` array and `private` directory. Capture a synthetic shift handover before folding. Keep site identifiers and actual service records out of the example.

```bash
critx-workflow context capture "${options[@]}" > "$private/shift.json" <<'JSON'
[
  {"role":"user","content":"AMR-R03 uses the greater speed."},
  {"role":"user","content":"C1 assumes a dry floor. What changed?"},
  {"role":"assistant","stopReason":"stop","content":[
    {"type":"text","text":"Cleaning changed before the loaded trial."}
  ]},
  {"role":"user","content":"AMR-R06 brake inspection overdue."},
  {"role":"user","content":"Hold the lane."}
]
JSON
capture=$(jq -er '.value.capture.manifest' "$private/shift.json")
critx-workflow context fold "$capture" 4096 --force "${options[@]}" > "$private/shift-view.json"
fold=$(jq -er '.value.messages[1].details.fold_id' "$private/shift-view.json")
critx-workflow context peek "$fold" 0 16384 "${options[@]}" | jq '.value.bytes | implode | fromjson'
critx-workflow context verify "$capture" "${options[@]}"
critx-workflow context verify --archive "${options[@]}"
```

The fold contains the completed question and response about the dry floor. The overdue inspection stays visible in the recent turns. Verify the original trial and maintenance records separately. A verified conversation establishes what the team recorded about the floor.

## Reassess the route before restart

Bind the dry-floor trial and brake inspection to their file digests in a GSN case with site context `C1`. Prepare a mission plan for the route and replace `WORK` with the returned work ID.

1. Freeze the clearance and maintenance criteria in `AMR-R03` and `AMR-R06` with `critx-workflow work mission plan.json`. Compare `critx-workflow repo-graph impact --changed envelope.py` with the measured ReqIF export and return conversion.
2. Mark the changed cleaning process in `C1` and run [`critx-workflow gsn impact case.json --target C1`](/workflow/assurance-driven-development/). Check the listed dependents against the route register because missing links hide affected claims. After plan approval, run `critx-workflow run WORK`. The 18 host checks leave the loaded wet-floor trial and current brake inspection open.
3. Keep the lane closed until the site resolves G3 through G5, including restart behavior. Once `critx-workflow add check --auto-graph` passes, supply the review of the current delivery with `critx-workflow add bundle --auto-graph --review review.json --output bundle`. Run `critx-workflow add status --bundle bundle` before sending the bundle, conversion reports and requirement trace plan to [CERT](/workflow/handoff/) for offline examination.

## Follow the motion rule through the exchange

Trace `AMR-R03` into ReqIF and back to Sphinx-Needs. Compare the returned requirement with the separate model projection and the [site obligations](../records/safety-workflows/amr/sources.json.txt).

:::project-chain id=amr
:::
