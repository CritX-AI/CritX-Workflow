+++
title = "A Scanner, Darkly"
description = "Nora Linden watches a portable MRI scanner assemble a plausible bedside image after a restart assigns new frames an old acquisition identity."
assurance = ["critx-workflow:G7", "critx-workflow:G22", "critx-workflow:G33"]
template = "page.html"
slug = "examples/medical"
nav = "examples"
parent_title = "Engineering projects"
parent_url = "/workflow/examples/"
flagship = "medical"
figure = "The acquisition gate sits between a portable scanner and the display. Physical exposure protection has a separate path."
+++

## Test the restart boundary

Choose **Scan 42 Epoch 8**, then **Scan 42 Epoch 7**. The abort stays latched even though the second frame has the expected identity. Choose **New acquisition** and try epoch 7 again to see the gate accept frame 0.

## Keep a rejected acquisition out of review

Before reconstruction, the [Rust gate](../records/safety-workflows/medical/src/lib.rs.txt) rejects future timestamps and frames older than 2,000 microseconds under `MED-SW-001`. `MED-SW-002` requires both the current scan identifier and acquisition epoch. Under `MED-SW-008`, clearing a rejection requires a new acquisition even if a later frame is valid.

A reviewer needs to trace the abort all the way to the display. Even a correct gate cannot prevent another component from presenting a partial volume as complete. The [clinical scenario](../records/safety-workflows/medical/scenario.md.txt) separates that integration question from the physical exposure controls.

## Separate the recorded checks from the simulation

The [recorded run](../records/safety-workflows/evidence/medical.stdout.txt.txt) passed **13/13 host checks** and exited 0. Four C11 checks cover the [POSIX clock adapter](../records/safety-workflows/medical/posix/clock_adapter.c.txt). Nine Rust tests cover the `#![no_std]` crate `scanner_quality_gate`, including `identity_and_epoch` and `failure_is_latched`. The offline release build also passed.

:::project-note kind=judgment
**Device release remains blocked.** The [verification record](../records/safety-workflows/medical/verification-status.json.txt) leaves target timing and clinical validation open. Test the integrated display and export paths after an abort, including cached previews.
:::

:::details summary="What does the clock adapter establish?"
Compare `clock_units_and_floor` and `clock_overflow_preserves_output` in the [C tests](../records/safety-workflows/medical/tests/test_clock.c.txt). These cover conversion to integer microseconds and the caller’s output on failure. They cannot establish that the acquisition sequencer and receiver share a time base across a restart. Review the [source register](../records/safety-workflows/medical/sources.json.txt) alongside the intended use.
:::

## Trace the abort through the integrated scanner

Prepare a mission plan with separate C and Rust cells and a GSN case that assigns partial-volume suppression to G3. Keep the expected tests independent of runner output, and replace `WORK` with the returned work ID.

1. Freeze four C clock cases and nine Rust gate cases with `critx-workflow work mission plan.json`. Trace `src/lib.rs` with `critx-workflow repo-graph impact --changed src/lib.rs` and compare the result with `MED-SW-001` through `MED-SW-009`.
2. Run `critx-workflow gsn challenge case.json --target G3 --id CG-DISPLAY --statement "The display can present a partial volume after abort." --output challenged.json`. After [plan approval](/workflow/agents/), run `critx-workflow run WORK`. Compare all 13 named results with the frozen population. A passing latch test cannot answer the display challenge.
3. Once `critx-workflow add check --auto-graph` passes, supply the review of the current delivery with `critx-workflow add bundle --auto-graph --review review.json --output bundle`. Run `critx-workflow add status --bundle bundle` before [offline CERT examination](/workflow/handoff/). Supply the independent discovery list and the raw reports from the same attempt.

:::heading level=2 id=probe-pair
Separate restart timing from probe effects
:::

Capture the RTOS clock across a restart on a hardware-in-the-loop (HIL) bench. Bind the exact image, restart stimulus and frame ages with [project measurement](/workflow/verification-routes/#measurement) (`critx.target-measurement/1`). The 2,000 µs limit applies to frame age. Establish the restart budget independently and check continuity of the clock domain before interpreting the samples.

If tracing changes the image, replay the same restart sequence on both builds. Use [project equivalence](/workflow/verification-routes/#equivalence) (`critx.instrumentation-equivalence/1`) to supply both binaries and traces. Compare the abort decision, latched state and elapsed time per stimulus. Clinical sign-off still requires validation of the assembled device in its intended use.

For a new HIL campaign, supply both scanner images and the ordered JSON Lines traces for the same restart stimuli. Use the ring-buffer declaration only after checking that probes neither share mutable control state nor allocate in the control loop.

```sh
critx-workflow project equivalence --id restart --environment hil_bench --required-environment hil_bench --instrumentation-kind tracing --probe-sink ring_buffer --uninstrumented-artifact gate.bin --instrumented-artifact traced.bin --stimulus-corpus restart.jsonl --uninstrumented-trace gate.jsonl --instrumented-trace traced.jsonl --requirement-id MED-SW-002 --requirement-id MED-SW-008 --output restart-pair
critx-cert verify instrumentation-equivalence.json --reader critx.instrumentation-equivalence/1 --input restart-pair/inventory.json
```

This comparison covers behavior alone. A traced build that clears the latch on the next valid frame disagrees even if the first rejection matches. For timing, supply the justified deadline and overhead budget together. The example’s 100 µs gate and transport allocation has no measured target result.

## Follow the proposed requirements

The Sphinx-Needs and ReqIF records preserve the earlier four-check run. Compare their requirement IDs with the SysML v2 gate and use the newer host trace above for the 13 observations. The requirements retain their `proposed` status.

:::project-chain id=medical
:::
