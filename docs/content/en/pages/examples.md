+++
title = "Engineering projects"
description = "Trace four engineering incidents from requirements to host tests."
assurance = ["critx-workflow:G7", "critx-workflow:G22", "critx-workflow:G33", "assurance:ProjectModes"]
template = "page.html"
slug = "examples"
nav = "examples"
+++

:::lead
Each engineering workbench pairs a realistic cyber-physical incident with an executable host model, interactive fault controls, source traces, and requirement conversions. Compare what host tests establish on each controller against the target timing, hardware integration, or site observations that remain open.
:::

## Choose a controller

Step through the **Story** walkthrough and live ADD ledger, or choose **Full text** to read every act together. The controls illustrate the rules without running the tests.

:::native-projects engineering=true
:::

## Compare the model with the recorded checks

1. Open any project’s source trace to follow a named requirement from specification to implementation, test assertion, and host output. Choose **Show all sources** to place the excerpts in reading order; each file link opens the original text, and the JSON download records exact line ranges and whole-file digests.
2. Expand **Trace** beneath the interactive scene to inspect every requirement link against the [execution manifest](records/safety-workflows/evidence/manifest.json.txt) and the [cross-project trace](records/safety-workflows/evidence/traceability.md.txt), keeping host pass counts separate from target hardware and system-level obligations.
3. Use **Conversion details** in the ReGen map to compare requirement files and their digests, and open **Explore coverage** to inspect which elements survived an exchange; preserving an identifier verifies exchange fidelity rather than test reachability.

Compare upstream designs, local patches and test reports in [Open-source integrations](/workflow/integrations/).

## Choose a release task

Use a working copy of the named project under `examples/projects/corpus`. Keep output directories fresh and preserve the shipped files for comparison. Each exercise distinguishes the supplied records from new evidence you would collect for a release.

| Engineering decision | Workflow exercise |
| --- | --- |
| [Spacecraft monitor](/workflow/examples/satellite/#overlay) | Attach an external overlay and compare graph impact with a frozen test population. |
| [Motorway gateway](/workflow/examples/automotive/#gateway) | Initialize a C project, verify the runner bundle and measure the authentication queue under load. |
| [Portable MRI](/workflow/examples/medical/#probe-pair) | Compare traced and untraced control decisions across a restart. |
| [Factory robot](/workflow/examples/amr/#floor-record) | Recover a changed floor assumption from folded context and reassess the affected route. |
| [Incubator alarm](/workflow/examples/isolette/#review) | Generate a case policy and compare open goals with a review and decision. |
| [Flight monitor](/workflow/examples/cfs-monitor/#recipe) | Migrate a CMake project, stage the original CTest report and attempt an independent repeat. |
| [Flight watchdog](/workflow/examples/fprime-health/#critic) | Delegate a read-only check of the evidence behind a passing test. |
| [Automotive settings](/workflow/examples/score-delivery/#receiver-check) | Examine a packet offline against receiver pins and check the ADD handoff separately. |

:::details summary="Corpus provenance and licensing"

Jan Toennemann authored the [four engineering projects](records/safety-workflows/guide/overview.md.txt), interactive stories, and scene illustrations for CritX Workflow under the [Sustainable Use License (`SUL-1.0`)](records/LICENSE.txt), originally published at Workflow revision `b73bd5270534855437cc01eaddd8447ada126ae2`. See the current [`SHA256SUMS.json`](records/SHA256SUMS.json.txt) and [scope assessment](records/safety-workflows/evidence/ASSESSMENT.md.txt) for the later MRI run. The companion [open-source integrations](/workflow/integrations/) cite their upstream notices and Apache-2.0 ReGen measurement fixtures ([`LICENSE-APACHE.txt`](records/LICENSE-APACHE.txt)).

:::
