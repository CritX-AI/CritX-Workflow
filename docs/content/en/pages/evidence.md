+++
title = "Examine runs and delivery decisions"
description = "Identify missing tests and trace each decision to its receipts."
assurance = ["critx-workflow:G4", "critx-workflow:G6", "critx-workflow:G7", "critx-workflow:G8"]
template = "page.html"
slug = "evidence"
nav = "evidence"
+++

:::lead
Compare the tests you expected with the tests the runner discovered and the results it recorded. A feature flag or a narrow filter can omit an entire suite while the selected tests still exit successfully.
:::

Workflow records every stage attempt as an immutable `critx.run/1` receipt bound to its input [selection](term:selection), tool digest, containment observations, discovery list, and member report; `critx-workflow decide WORK` then invokes CERT's examination engine against those exact files to determine criterion fulfillment.

```sh
jq '.result.detail.cells[].report.detail.attempted_stages[]' run.json
critx-workflow dash --run WORK
critx-workflow decide WORK
```

## Reconcile expected test populations against stage receipts

Match `selection.expected_members` to `nextest` discovery and JUnit member outcomes from the same attempt. For a [portable MRI gate](/workflow/examples/medical/#host-tests), the four C clock checks and nine Rust gate tests cover different interfaces. Each needs its own observation.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"run-evidence", "title":"Test outcomes for one attempt",
  "description":"Match each test by suite, binary and case. A missing result leaves the test unexamined, even when the process exits successfully.",
  "interactive": false,
  "root":"cell", "views":[{
    "id":"cell", "title":"Test outcomes for one attempt", "size":"fit",
    "description":"Match each test by suite, binary and case. A missing result leaves the test unexamined, even when the process exits successfully.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"selection","label":"Stage selection","technical":"Target and inputs","data":{"kind":"component","role":"input"}},
      {"id":"expected","label":"Expected members","technical":"selection.expected_members"},
      {"id":"attempt","label":"Stage run","technical":"critx-runners"},
      {"id":"discovery","label":"Discovery list","technical":"nextest","data":{"kind":"component","role":"store"}},
      {"id":"reported","label":"Member report","technical":"JUnit","data":{"kind":"component","role":"store"}},
      {"id":"compare","label":"Compare test IDs","technical":"Same attempt","focal":true},
      {"id":"gap","label":"Missing result"},
      {"id":"outcome","label":"Reported result"},
      {"id":"decision","label":"Evaluate criterion","technical":"critx-workflow decide"}
    ],
    "edges":[
      {"id":"selection-expected","from":"selection","to":"expected"},
      {"id":"selection-attempt","from":"selection","to":"attempt"},
      {"id":"expected-discovery","from":"expected","to":"discovery","label":"Cites"},
      {"id":"attempt-reported","from":"attempt","to":"reported","label":"Records"},
      {"id":"discovery-compare","from":"discovery","to":"compare","label":"Expected"},
      {"id":"reported-compare","from":"reported","to":"compare","label":"Observed"},
      {"id":"compare-gap","from":"compare","to":"gap"},
      {"id":"compare-outcome","from":"compare","to":"outcome"},
      {"id":"gap-decision","from":"gap","to":"decision"},
      {"id":"outcome-decision","from":"outcome","to":"decision"}
    ]
  }]
}
```

1. Launch `critx-workflow dash` in the originating checkout (or inspect saved `run.json` with `jq`) and locate the planned cell for your target and feature set. Expect every required stage ID to appear under `attempted_stages`; if `result.detail.unavailable_checks` lists an unmapped check (`exit 2`), compare against `critx-runners capabilities` on a [provisioned runner cell](/workflow/infrastructure/) before retrying.
2. Follow `selection.expected_members` in `nextest` stages to the discovery list and verify every binary ID and test case appears in the JUnit output of that same attempt. Expect a 1-to-1 member match; results from an earlier attempt or another target cell never fill a missing member.
3. In [Review Studio](/workflow/change-review/), compare the assertions with the [pass condition](/workflow/workflows/#evidence). Check that execution reaches each assertion. An early `return` can leave a passing test with no observation, as in [F Prime Health](/workflow/examples/fprime-health/#trace).

## Evaluate delivery criteria and close assessor findings

CI and promotion scripts must check `.result.state == "fulfilled"` because `critx-workflow decide` exits `0` for any valid decision, even when the state is `"unfulfilled"`.

1. Run `critx-workflow decide WORK` in the checkout that froze the plan. Expect per-criterion statuses alongside the overall delivery state (`fulfilled`, `awaiting_acceptance` when only a native owner judgment remains, `blocked` when a required check is unavailable, or `unfulfilled`); verify `classification_anchors` and [`target_file_sha256`](/workflow/change-review/#check-files-and-capture-enrolled-inputs) to confirm which policy commit governed classification.
2. When an external recipient returns a `critx.examination/1` report after an [offline handoff](/workflow/handoff/#compare), match its inventory SHA-256 and disputed obligation ID to your retained snapshot: restore missing originals on byte mismatches, add and run discriminating tests on coverage gaps, or record passage dispositions in Review Studio.
3. Re-run `critx-workflow decide WORK` on the updated evidence in the originating checkout. Reserved [domain acceptance](term:domain-acceptance) remains a human act in an admitted native session, and even a `fulfilled` decision requires separate [release authorization](term:release-authorization) before external publication (`AoU-5`).

:::details summary="External Cargo config bindings and OS containment limits"

- Cargo stages build inside an isolated directory under `XDG_RUNTIME_DIR` or system temp space and hash any `.cargo/config.toml` files found above the workspace or in `CARGO_HOME` without copying private credentials; if an external Cargo config changes mid-run or uses unsupported includes, the stage outcome becomes `unknown` rather than falsely passing.
- Read `containment` in each stage receipt to verify what the OS enforced: Linux cgroups/systemd scopes and Windows job objects enforce both memory ceilings and wall-clock deadlines, whereas macOS (and Linux hosts without cgroup delegation) enforces wall-clock deadlines only.

:::
