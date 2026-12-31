+++
title = "Time Out of Orbit"
description = "Four months into service, a satellite loses pointing accuracy at eclipse entry. Mara Vale sees timely packets and a steady star tracker while the gyros report spacecraft motion."
assurance = ["critx-workflow:G26", "critx-workflow:G27", "critx-workflow:G28", "assurance:RepoGraph"]
template = "page.html"
slug = "examples/satellite"
nav = "examples"
parent_title = "Engineering projects"
parent_url = "/workflow/examples/"
flagship = "satellite"
figure = "Two star trackers observe the sky while the satellite maintains its link to Earth."
+++

## Compare packet and acquisition counters

Advance the telemetry slider one sample. Tracker B moves to 8 millidegrees while acquisition 4102 repeats. Move to the final sample to find a new acquisition, then trace the intervening readings in the original data.

In the [ten telemetry samples](../records/safety-workflows/satellite/telemetry.csv.txt), packets 8103 through 8106 all pass their integrity checks. Each carries acquisition 4102 and an angle of 2 millidegrees. The second tracker advances from 5 to 14 millidegrees. Resetting the primary now could destroy the evidence that distinguishes a sensor fault from a stale buffer.

`SAT-R01` requires the [monitor](../records/safety-workflows/satellite/monitor.c.txt) to reject repeated or backward acquisitions even when the packet is intact. `SAT-R03` requires three consecutive accepted primary frames before recovery. If neither source qualifies, `SAT-R04` limits continuous hold to 500 ms before a latched request for safe mode.

:::details summary="Could a buffer race explain the replay?"
The [executable Python host model](../records/safety-workflows/satellite/dma_model.py.txt) lets a poll occur between a request and its completion. In that schedule, reusing a descriptor exposes an old sample. Explicit ownership prevents this replay in the model. The flight driver and its interrupt schedule are absent; collect both before attributing the incident to that race.
:::

## Check the mitigation separately from the cause

Compare `test_replay_failover_recovery` and `test_wrap_and_latched_safe` in the [C tests](../records/safety-workflows/satellite/test_monitor.c.txt) with the [recorded output](../records/safety-workflows/evidence/satellite.stdout.txt.txt). Six C groups and one Python group passed. A flight team would still need to bound clock error and prove that inertial hold preserves pointing through the requested handover.

[Set up the monitor and its evidence reader](/workflow/demo/) or examine the [mission scenario](../records/safety-workflows/satellite/scenario.md.txt) and [standards register](../records/safety-workflows/satellite/sources.json.txt).

:::heading level=2 id=overlay
Inspect the monitor without writing to the flight tree
:::

From the parent of a copy of `safety-workflows/satellite`, attach an external state directory. Keep the monitor, C tests and Python model together.

```sh
critx-workflow --root satellite project attach --overlay analysis --domain safety-critical --strength V4
critx-workflow --root satellite --overlay analysis repo-graph build
critx-workflow --root satellite --overlay analysis repo-graph impact --changed monitor.c
critx-workflow --root satellite --overlay analysis project recipe --output baseline
```

The graph identifies `mod:monitor.c` but recommends no tests in this unannotated source. Compare that empty list with the six C groups and the DMA model before freezing the plan. Inspect `analysis/baseline/inventory.json` for the staged inputs and `analysis/project.json` for missing steps.

## Challenge descriptor ownership before uplink

Use a [prepared checkout](/workflow/getting-started/) with the monitor, a mission plan and a [GSN case](/workflow/assurance-driven-development/) that assigns flight driver ownership to G4. Use the returned work ID in place of `WORK`.

1. Freeze the freshness claim and its falsifier with `critx-workflow work mission plan.json`. Run `critx-workflow repo-graph impact --changed monitor.c` and compare the affected tests with the ReGen trace from ReqIF to SysML v2 for `SAT-R01` through `SAT-R09`.
2. Run `critx-workflow gsn challenge case.json --target G4 --id CG-DMA --statement "The ISR can reuse a pending DMA descriptor." --output challenged.json`. Request a [plan critic](/workflow/agents/) with `critx-workflow work --work-id WORK --critic`. After approval, run `critx-workflow run WORK` and compare the six C groups with the Python model and the flight interrupt schedule.
3. Keep the uplink on hold until G4 and G5 have evidence for descriptor ownership and pointing margin. Once `critx-workflow add check --auto-graph` passes, supply the review of the current delivery with `critx-workflow add bundle --auto-graph --review review.json --output bundle`. Run `critx-workflow add status --bundle bundle` before the [offline CERT handoff](/workflow/handoff/). A verified bundle does not authorize an uplink.

## Follow SAT-R01 into the model

Choose **Model** to compare the ReqIF input with SysML v2. The other branch produces a Sphinx-Needs document from the same input. A preserved identifier helps locate the requirement; the replay test supplies the behavior check.

:::project-chain id=satellite
:::
