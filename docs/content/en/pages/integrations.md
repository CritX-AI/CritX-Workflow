+++
title = "Open-source integrations"
description = "Check what tests and proofs cover at four software interfaces."
assurance = ["critx-workflow:G6", "critx-workflow:G7", "critx-workflow:G22"]
template = "page.html"
slug = "integrations"
nav = "integrations"
+++

:::lead
Integrating an upstream open-source component or supplier delivery requires separating what local unit tests and bounded proofs establish from what surrounding executive services, port schedulers, or receiver storage policies can still violate. These four worked integrations bind pinned public revisions of INSPECTA Isolette, NASA cFS, NASA F Prime, and Eclipse S-CORE to offline traces, Review Studio recordings, ReGen conversion chains, and CERT examination receipts.
:::

:::heading level=2 id=choose-an-interface
Choose an interface
:::

:::native-projects integrations=true
:::

## Locate the change and its limits

- **[Isolette](/workflow/examples/isolette/#alarm-trace) (INSPECTA incubator thermostat in Rust).** Trace the `39 °C` upper-limit boundary where an active alarm previously cleared early, compare the local Rust regression before and after the patch alongside bounded Kani proofs (`V4`), and inspect the [recorded Review Studio session](/workflow/review-example/index.html).
- **[cFS monitor](/workflow/examples/cfs-monitor/#wrap-trace) (NASA core Flight System in C).** Compare the failed CTest assertion on 16-bit counter rollover (`65,534` to `2`) with the patch and passing run, keeping 17 stubbed cFE Software Bus and Event Services assumptions separate from the local monitor results.
- **[F Prime Health](/workflow/examples/fprime-health/#warning-trace-5) (NASA flight software framework in C++).** Follow explicit human-curated correspondences (`HTH-002` to `ISF-HTH-002`) from the GoogleTest XML wrapper into the pinned upstream C++ tester, where `WarningTlm` returns at line 181 before reaching its warning assertions.
- **[S-CORE delivery](/workflow/examples/score-delivery/#default-trace) (Eclipse S-CORE persistency exchange in Rust and C++).** Compare the supplier’s Rust lookup for `SUP_DEFAULT` — where a written zero overrides a default — against the upstream C++ `kvs_types.h` opening policy that lets a receiver skip loading defaults entirely.

Choose **Show all sources** to compare excerpts. With scripts disabled, the page already shows every step. Each file link opens the original text. Download the source trace for the line ranges, file digests and separate interpretations.

## Check your own integration

Pin upstream revisions and record which requirements you refined locally. Use [Review Studio](/workflow/change-review/) to inspect the assertion and any earlier return. If a test substitutes a service, [keep the service claim open](/workflow/assurance-driven-development/#draft-case) until you have a check of that service on the intended system.

:::details summary="Upstream provenance and licenses"

Isolette, cFS monitor, and F Prime Health incorporate ReGen measurement fixtures from commit `7c21fb5aa30f95101150910598b5f68ea7a7371c` under [Apache-2.0](/workflow/examples/records/LICENSE-APACHE.txt); all four cases inspect pinned excerpts offline without executing upstream flight or vehicle firmware and link their upstream notices directly on each project page. See [Engineering projects](/workflow/examples/) for interactive full-system incident reconstructions.

:::
