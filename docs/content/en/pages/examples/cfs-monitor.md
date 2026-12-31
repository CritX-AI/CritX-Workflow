+++
title = "cFS monitor: when a counter wraps"
description = "A spacecraft sends a count of 2 after 65,534. Start with the 16-bit increment before flagging a telemetry fault. The recorded C tests exercise a host monitor, not NASA’s cFE or flight hardware."
assurance = ["critx-workflow:G7", "critx-workflow:G28", "critx-workflow:G29", "assurance:Recipes"]
template = "page.html"
slug = "examples/cfs-monitor"
nav = "integrations"
parent_title = "Open-source integrations"
parent_url = "/workflow/integrations/"
flagship = "cfs-monitor"
domain = "NASA core Flight System"
figure = "Housekeeping reaches the monitor through the Software Bus. Age and counter increment produce separate flags."
+++

Move the sample age from six seconds to five. At five seconds the sample is still fresh. Now compare the counts before and after the patch. For a 16-bit counter, the increment from 65,534 to 2 is four. The local monitor accepts it at a maximum of four. Freshness and a plausible increment are separate checks.

## Preserve the service requirements

NASA’s core Flight System (cFS) supplies common spacecraft services through its core Flight Executive (cFE). Search the [cFE table](../records/cfs-monitor/excerpt/docs/cFE_FunctionalRequirements.csv.txt) for `EVS` and follow a requirement into a row with a blank ID. The 596 data rows cover multiple cFE services. Of the 414 nonempty requirement IDs, 73 start with `EVS`. The remaining 182 rows have blank IDs and continue earlier requirements. Seven of the 414 identified rows pair an `FS` summary with a `cES` ID. The [read-back comparison](../records/cfs-monitor/delivery/read-back.json.txt) matched all 2,384 fields in each delivery, including blank IDs and embedded line breaks.

Group rows in source order before assigning trace credit. Start a group at each nonempty `source_id` and append consecutive blank-ID rows until the next identified row. Preserve each `ROW_NNN` as a positional locator and retain the original ID verbatim. Check the summary and ID together for the seven mismatches before assigning service ownership. Give the group credit only after checking all its rows against the requirement.

The first conversion preserves the CSV as a JSON table. To make requirement entries, the exporter numbers the rows and quotes each field as a JSON string. **Map rows** starts from that prepared input: 596 field names are excluded by the mapping and the array container differs. Those format counts measure a different population from the four fields per row. The source layer of the ReqIF trace lists 98 of 11,337 elements. Compare `totals.listed` with `totals.elements` on each layer and use the measurement for population counts.

:::project-chain id=cfs-monitor
:::

:::heading level=2 id=trace
Trace the increment to a host test
:::

The [locked selection](../records/cfs-monitor/records/selection/set.json.txt) separates seventeen service assumptions from ten [local requirements](../records/cfs-monitor/requirements.md.txt). The [monitor](../records/cfs-monitor/app/monitor.c.txt) checks age on a report request, not continuously. A valid sample refreshes the stream even if its counter looks suspect.

The [counter patch](../records/cfs-monitor/change/counter-wrap.patch.txt) computes the difference modulo 65,536. Four increments are legal when the configured maximum is four. A reset or an entire unobserved cycle can look like a small increment too.

| Requirement | Test or property | Recorded result |
| --- | --- | --- |
| REQ-MON-3: stale only past the age limit | REQ-MON-3, REQ-MON-3-refresh, Mon_Proof.assertion.1 | Passed |
| REQ-MON-4: respect a counter wrap | REQ-MON-4, Mon_Proof.assertion.2 | Failed before the patch; passed after |
| REQ-MON-9: use the watch table | REQ-MON-9 | Passed with host services |
| cSB4308: wait for a packet | No cFE service test | Not tested |

Read [all test links and the seventeen stubbed cFE service assumptions](../records/cfs-monitor/records/after/trace.tsv.txt). Strict C11 builds use `-Wall -Wextra -Werror -Wconversion`. The [earlier GCC run](../records/cfs-monitor/records/before/gcc/tests.xml.txt) passed fourteen tests and failed the wrap case.

:::project-note kind=measurement
**After the patch.** All fifteen tests passed under [GCC](../records/cfs-monitor/records/after/gcc/tests.xml.txt) and under [Clang with ASan and UBSan](../records/cfs-monitor/records/after/clang-sanitized/tests.xml.txt). [CBMC](../records/cfs-monitor/records/after/cbmc.json.txt) passed thirteen properties for one decision, not the bus loop. [gcov](../records/cfs-monitor/records/after/coverage.json.txt) counted all 80 branches taken in the two application files, excluding tests and stubs. This is branch coverage, not MC/DC. [cppcheck](../records/cfs-monitor/records/after/cppcheck.json.txt) reported six locations.
:::

:::heading level=2 id=repeat
Repeat the packaged check
:::

The [plan](../records/cfs-monitor/workflow/frozen-plan.json.txt) freezes the change and a [syntax check](../records/cfs-monitor/workflow/frozen-run.json.txt) on the [report index](../records/cfs-monitor/workflow/subject.json.txt). The package binds the earlier Python scanner. Examine its record with `check` and run the installed native scanner separately. The two attempts use the same input but different tool definitions.

1. From the Workflow root, use [the installed runner](/workflow/package/) and fresh sibling output paths. In PowerShell or a POSIX shell:

```sh
critx-runners check examples/projects/corpus/cfs-monitor/workflow/package/a1-json-syntax.json
critx-runners run json-syntax --workspace examples/projects/corpus/cfs-monitor/workflow/package --out ../monitor-recheck
```

2. Compare the syntax results. To exercise the C code, use CMake 3.20 or newer with GCC and a single-configuration generator:

```sh
cmake -S examples/projects/corpus/cfs-monitor/app -B ../monitor-build -DCMAKE_C_COMPILER=gcc
cmake --build ../monitor-build
ctest --test-dir ../monitor-build --output-on-failure
```

3. Expect fifteen passing host tests, including `REQ-MON-4`. If the wrap test fails, compare the local comparison with the patch and inspect the configured maximum. A syntax pass cannot resolve a C test failure.

:::heading level=2 id=recipe
Migrate the CMake build and repeat a single step
:::

In a scratch directory, copy `cfs-monitor/app` to `app` and the recorded `records/after/gcc/tests.xml` to `app/tests.xml`. Keep the original CMake file. Stage the report under its CTest role and examine the recipe offline.

```sh
critx-workflow --root app project migrate --target-strength V4 --output adoption
critx-workflow --root app project recipe --from adoption --output delivery --report ctest=tests.xml
critx-cert verify verification-recipe.json --reader critx.verification-recipe/1 --input app/delivery/inventory.json
```

Inspect `app/adoption/migration-plan.json` for Clang-Tidy and cppcheck gaps. The delivered CTest report satisfies `ctest/report`. CERT returns 1 for the recipe because the other required reports are absent. Compare each step’s arguments with the project before running it. For example, the CBMC step expects a harness under `proofs/`, while the local file is `proof.c`.

To exercise the CTest step independently, inspect the frozen inputs and arguments, then select your own CTest executable. Replace the path with the absolute path to the executable itself. The following command runs a tool.

```sh
critx-cert repeat verification-recipe.json --input app/delivery/inventory.json --allow-exec --step ctest --tool ctest=/opt/cmake/bin/ctest
```

The isolated copy lacks the configured `build` directory required by `--test-dir build`. Expect `IncompleteExecution` and exit 1. For a repeatable delivery, bind the required CTest configuration and test binary for the selected platform in the step inputs before restaging. Preserve the incomplete attempt separately from the fifteen recorded passes.

:::heading level=2 id=readiness
Monitor readiness
:::

:::project-note kind=judgment
**Example decision: hold flight integration.** The syntax check covers the index, not the C program. Resolve the six diagnostics and test the service assumptions on the intended platform before relying on freshness. [Read the decision](../records/cfs-monitor/workflow/decision.json.txt).
:::

CSV SHA-256 `a882610cd282660c1dc457ee8b4d128f567811767d100812987833a1e1089017`. [Source pins](../records/cfs-monitor/provenance.json.txt), [notice](../records/cfs-monitor/excerpt/NOTICE.txt.txt) and [Apache-2.0 license](../records/cfs-monitor/excerpt/LICENSE.txt). NASA does not endorse this example.
