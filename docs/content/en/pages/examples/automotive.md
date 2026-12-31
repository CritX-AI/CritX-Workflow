+++
title = "The Minority Retort"
description = "During an update rehearsal, a motorway driving function follows an old trajectory. Evan Pell has two authenticated accounts of the road and no time to ask the driver to settle the dispute."
assurance = ["critx-workflow:G25", "critx-workflow:G33", "assurance:Infra"]
template = "page.html"
slug = "examples/automotive"
nav = "examples"
parent_title = "Engineering projects"
parent_url = "/workflow/examples/"
flagship = "automotive"
figure = "A primary planner and a fallback channel describe the same moving traffic to the supervisor."
+++

## Compare two orders of failure

Choose **Lose B**, then **Restore B**. The maneuver on A stays latched. Choose **Age A to 90 ms** and compare the emergency request with a new run in which you age A first.

## Age the observation, not the message

Packets arrive every 10 ms, but the observation behind the trajectory is already 90 ms old. Middleware refreshed the transport timestamp. `AUTO-SW-002` requires the [supervisor](../records/safety-workflows/automotive/supervisor.c.txt) to accept a capture age of 30 ms and reject 31 ms without advancing its replay state.

The first failed channel determines which path can still bring the vehicle to a stop. Under `AUTO-SW-007`, losing the fallback while the primary is healthy starts a minimum-risk maneuver on the primary. A later loss of that survivor requires an emergency request. A fresh packet alone cannot resume automated driving.

:::details summary="Where did the timing margin go?"
The example allocates 30 ms to source age, 10 ms to polling, 10 ms to arbitration and 30 ms to actuator response. That leaves 20 ms of a 100 ms fault-tolerant interval. Another 21 ms in an authentication queue would exceed it. In the [supplier contracts](../records/safety-workflows/automotive/integration_contracts.json.txt), `HSM-SM-02` assumes a 3 ms verification bound under load. Measure it with competing gateway traffic on the target before relying on it.
:::

## Review the survivor path

Find `fallback_loss_with_good_primary` in the [host tests](../records/safety-workflows/automotive/test_supervisor.c.txt). The [recorded run](../records/safety-workflows/evidence/automotive.stdout.txt.txt) passed eight groups, including a sweep of 1,024 histories that checks rejection and replay state. To establish channel independence, verify power, clock and scheduling dependencies at vehicle level.

Read the [integration scenario](../records/safety-workflows/automotive/scenario.md.txt) and [source register](../records/safety-workflows/automotive/sources.json.txt).

:::heading level=2 id=gateway
Prepare a gateway runner and measure the queue
:::

Start a new C integration project beside a copy of the supervisor. Add the supervisor and its tests to the generated build before running a cell. With `regen` on the host path, stage a validator and inspect the startup and shutdown order.

```sh
critx-workflow --root gateway project init --lang c --domain safety-critical --strength V4
critx-workflow infra init --output verify-src --format compose --cell gateway --with-validators
critx-workflow infra setup --input verify-src/compose.yaml --from compose --to compose,k8s --cell gateway --output verify-bundle
critx-workflow infra verify --bundle verify-bundle
critx-workflow infra teardown --bundle verify-bundle
```

Expect `applied: false`. Inspect the two waves in `verify-bundle/rollout.json` and their reverse order in the teardown plan. [Applying a cell](/workflow/infrastructure/) is a separate host operation.

For a new target campaign, place the gateway image, traffic corpus and hardware timestamps in `gateway`. Record `seq,timestamp_us,queue_us` for the entire load sweep. The command below illustrates a two-sample minimum. Set the required population from the traffic plan before collection.

```sh
critx-workflow --root gateway project measurement --id hsm-load --environment embedded_target --required-environment embedded_target --target-id gateway-1 --clock-domain monotonic_us --artifact gateway.bin --stimulus traffic.jsonl --samples queue.csv --channel auth:queue_us:us:1:2:0..3000:HSM-SM-02 --output timing
critx-cert verify target-measurement.json --reader critx.target-measurement/1 --input gateway/timing/inventory.json
```

Use a CERT build with the [measurement reader](/workflow/verification-routes/#measurement). A result above 3,000 µs breaks the allocation. The shipped host histories contain no such target measurements.

## Challenge the survivor path under competing traffic

Use a prepared checkout with the supervisor, a mission plan and a GSN case that assigns the authentication deadline to G4. Set a `severe` risk floor for the shared safety and security decision, and substitute the returned work ID for `WORK`.

1. Freeze the 30 ms capture limit and the 3 ms `HSM-SM-02` queue bound with `critx-workflow work mission plan.json`. Run `critx-workflow repo-graph impact --changed supervisor.c` and compare the replay rule in the ReqIF, Sphinx-Needs and SysML v2 records.
2. Run `critx-workflow gsn challenge case.json --target G4 --id CG-HSM --statement "A shared queue can stall both paths beyond 3 ms." --output challenged.json`. Dispatch the [isolated cross-family critic](/workflow/agents/) with `critx-workflow work --work-id WORK --critic`. After approval, run `critx-workflow run WORK` for the 1,024 histories. The assigned human reviewer can inspect the survivor path with `critx-workflow review WORK --studio`.
3. Hold promotion until target gateway tests establish the queue bound under competing traffic. After `critx-workflow add check --auto-graph` passes, supply the review of the current delivery with `critx-workflow add bundle --auto-graph --review review.json --output bundle`. Run `critx-workflow add status --bundle bundle` before sending the inventory, discovery list and review records to [CERT](/workflow/handoff/) for offline examination.

## Trace the supplier exchange

Follow `AUTO-SW-002` from the incoming ReqIF exchange into Sphinx-Needs, then compare the response and SysML model. Check that the rejection rule still mentions replay state as well as age.

:::project-chain id=automotive
:::
