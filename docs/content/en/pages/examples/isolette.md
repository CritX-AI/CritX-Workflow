+++
title = "Isolette: an alarm at the limit"
description = "An incubator cools from 40 to 39 °C. Start with the Monitor branch: clearing an active alarm at the limit would signal recovery too soon. This Rust model covers one dispatch, not clinical use."
assurance = ["critx-workflow:G6", "critx-workflow:G8", "critx-workflow:G28", "assurance:ProjectModes"]
template = "page.html"
slug = "examples/isolette"
nav = "integrations"
parent_title = "Open-source integrations"
parent_url = "/workflow/integrations/"
flagship = "isolette"
domain = "INSPECTA incubator model"
figure = "The same chamber reading feeds Monitor and Regulate. Monitor sets the alarm without reading the heater command."
+++

The [INSPECTA thermostat](https://github.com/loonwerks/INSPECTA-models/tree/f5d1f5560fa76877fef2e687f0bd7c7214fbff4e/isolette/sysml) separates heater control from alarm logic. In the single-sensor design, a bad reading can still mislead both. The [local requirements](../records/isolette/requirements.rst.txt) paraphrase Monitor and Regulate using IDs from [FAA REMH, Appendix A](https://www.faa.gov/sites/faa.gov/files/aircraft/air_cert/design_approvals/air_software/AR-08-32.pdf).

With limits of 35 and 39 °C and the alarm already on, lower the temperature from 40 to 39 °C. The alarm stays on. Lower it again to see the difference between the endpoint and an interior reading. In Normal mode a whole-degree sample at either endpoint must retain the previous command. A regression test that always starts with the alarm off can miss an early reset.

Trace `HAZ_HOT` to `REQ_MA_3`. The ten requirements, three hazards and their links go to ReqIF. The separate SysML v2 projection carries the requirements but omits hazards and control links. Two unresolved format elements are a member name and a link container, not two missing requirements.

:::project-chain id=isolette
:::

:::heading level=2 id=change
Keep the previous command at both endpoints
:::

The [baseline harness](../records/isolette/before/kani.txt.txt) found a counterexample with limits of 39 and 40 °C, a sample of 40 °C and the previous alarm on. All ten original tests passed because none returned to the upper endpoint with the alarm on. The [new assertion fails on that code](../records/isolette/regression.txt.txt).

```rust
if sample < low || sample > high {
    OnOff::On
} else if sample == low || sample == high {
    previous
} else {
    OnOff::Off
}
```

Compare the [patch](../records/isolette/change/upper-endpoint.patch.txt), the [no_std implementation](../records/isolette/crate/src/lib.rs.txt) with `#![forbid(unsafe_code)]` and the [proof harnesses](../records/isolette/crate/src/proofs.rs.txt). The dispatch proofs consider samples from −20 through 60 °C with either previous command. The constructors allow equal limits, in which case there is no interior reading.

:::project-note kind=measurement
**Recorded checks.** All ten [nextest cases](../records/isolette/delivery/nextest.xml.txt) passed after the change, [Clippy](../records/isolette/delivery/clippy.jsonl.txt) completed successfully and all three [Kani harnesses](../records/isolette/after/kani.txt.txt) passed. Two cover single dispatches; the third checks the constructors over pairs of signed 32-bit integers.
:::

The [frozen Workflow plan](../records/isolette/workflow/frozen-plan.json.txt) names the Rust changes. Its [run](../records/isolette/workflow/frozen-run.json.txt) checks JSON syntax for the [index of source and report digests](../records/isolette/workflow/subject.json.txt); the index binds the separate tool runs. Follow the [hazard-to-test trace](../records/isolette/after/trace.tsv.txt) to `req_ma_3`.

:::heading level=2 id=argument
Where the argument stops
:::

Read the [Goal Structuring Notation (GSN) case](../records/isolette/case.json.txt) from G1, the temperature warning, through strategy S1. G2 cites the monitor proof, G3 the test results and G4 Clippy. To use the component result in an incubator, you would have to justify two assumptions:

- **G5, the warning path.** A regulator fault leaves the shared reading and selected modes valid, and a caregiver can receive the alarm. Inject a regulator fault and observe the installed warning path.
- **G6, clinical suitability.** The chosen thresholds and response times protect the infant. A test of integer comparisons cannot select those limits or validate the response time.

The recorded case represents both obligations as undeveloped goals. Treating them as assumptions for this walkthrough supplies no evidence for either one. When [developing your own argument](/workflow/assurance-driven-development/), keep the system goals open until the installed path and clinical limits have support.

:::project-note kind=measurement
**CERT assessment.** Sixteen obligations passed. Completeness remains unknown because two goals are undeveloped. [Assessment record](../records/isolette/assess.json.txt), SHA-256 `67aa02dd3f295520a544f13474b4e3b43d5e49dc0f1d17a2f43268e38e37a608`.
:::

The hazards in C1 are a missed excursion, an early reset and a stale command at startup. This diagram places G5 and G6 beside S1 as assumptions. Only the software branches lead to evidence. Compare them with the [original alarm argument](../records/isolette/argument.json.txt), which examines overheating alone.

```regen-diagram
{
  "format": "regen.diagram/1",
  "id": "isolette-alarm",
  "title": "What the corrected monitor establishes",
  "description": "G5 and G6 are assumptions here. The original case records both as undeveloped goals.",
  "root": "case",
  "views": [
    {
      "id": "case",
      "title": "From software checks to an installed alarm",
      "description": "Follow G2 to the proof, G3 to the tests and G4 to the two Clippy records.",
      "size": "fit",
      "layout": {"kind": "assurance_case"},
      "nodes": [
        {"id": "G1", "label": "Protect the infant", "data": {"kind": "goal", "statement": "The incubator protects the infant against overheating and cooling without warning.", "status": "in_progress"}},
        {"id": "S1", "label": "Separate the channels", "data": {"kind": "strategy", "statement": "Separate the Monitor decision from Regulate: the alarm does not read heater commands. Examine the shared sensor, mode selection and clinical response separately."}},
        {"id": "G2", "label": "Alarm behavior", "data": {"kind": "goal", "statement": "For one Normal dispatch the monitor signals an excursion, retains its command at either limit and clears inside (REQ_MA_2 through REQ_MA_4).", "status": "supported"}},
        {"id": "C2", "label": "Model bounds", "data": {"kind": "context", "statement": "The model uses ordered limits, whole-degree samples from −20 through 60 °C and either previous command. Clinical thresholds remain open in G6."}},
        {"id": "Sn1", "label": "Dispatch proof", "data": {"kind": "solution", "statement": "The corrected monitor_dispatch harness passed under Kani 0.68.0.", "status": "supported", "evidence": {"path": "examples/projects/corpus/isolette/evidence/kani.txt", "sha256": "65fc7f1c138084e3e08f565e99547586a6b117ce96d7661f76e15952f5537634", "kind": "proof"}}},
        {"id": "G3", "label": "Regression tests", "data": {"kind": "goal", "statement": "The corrected Monitor and Regulate tests pass, including the upper-limit regression (REQ_MA_3) and both startup resets (REQ_MA_1 and REQ_MHS_1).", "status": "supported"}},
        {"id": "Sn2", "label": "Ten passing tests", "data": {"kind": "solution", "statement": "The nextest JUnit record reports ten passes, five per decision.", "status": "supported", "evidence": {"path": "examples/projects/corpus/isolette/evidence/nextest.xml", "sha256": "d7c1327fa04f5bd07b49a4b0adba3d11a836d595176c615ebdc5fd0a750a023a", "kind": "test"}}},
        {"id": "G4", "label": "Clippy completion", "data": {"kind": "goal", "statement": "Clippy finished successfully for the corrected Rust subject.", "status": "supported"}},
        {"id": "Sn3", "label": "Mapped findings", "data": {"kind": "solution", "statement": "The mapped findings record includes the Clippy completion event.", "status": "supported", "evidence": {"path": "examples/projects/corpus/isolette/evidence/findings.json", "sha256": "dd9158d8c9171a86ed7867bd8cf89857262c009f410b64cf19ce7b8aa346f4f7", "kind": "analysis"}}},
        {"id": "Sn4", "label": "Clippy stream", "data": {"kind": "solution", "statement": "The Clippy stream records successful completion with no diagnostic events.", "status": "supported", "evidence": {"path": "examples/projects/corpus/isolette/evidence/clippy.jsonl", "sha256": "bc75ed2b68b4d808428f42c83642b8f577bb9897ab55ccd7e21f11820738b29d", "kind": "analysis"}}},
        {"id": "G5", "label": "G5: warning path", "data": {"kind": "assumption", "statement": "The shared reading and selected modes remain valid under regulator faults, and the installed alarm reaches the caregiver."}},
        {"id": "G6", "label": "G6: clinical timing", "data": {"kind": "assumption", "statement": "Alarm thresholds and response times keep the infant within clinically safe limits."}}
      ],
      "edges": [
        {"id": "G1-S1", "from": "G1", "to": "S1", "relation": "supported_by"},
        {"id": "S1-G2", "from": "S1", "to": "G2", "relation": "supported_by"},
        {"id": "G2-C2", "from": "G2", "to": "C2", "relation": "in_context_of"},
        {"id": "G2-Sn1", "from": "G2", "to": "Sn1", "relation": "supported_by"},
        {"id": "S1-G3", "from": "S1", "to": "G3", "relation": "supported_by"},
        {"id": "G3-Sn2", "from": "G3", "to": "Sn2", "relation": "supported_by"},
        {"id": "S1-G4", "from": "S1", "to": "G4", "relation": "supported_by"},
        {"id": "G4-Sn3", "from": "G4", "to": "Sn3", "relation": "supported_by"},
        {"id": "G4-Sn4", "from": "G4", "to": "Sn4", "relation": "supported_by"},
        {"id": "S1-G5", "from": "S1", "to": "G5", "relation": "in_context_of"},
        {"id": "S1-G6", "from": "S1", "to": "G6", "relation": "in_context_of"}
      ]
    }
  ]
}
```

:::heading level=2 id=review
Review the change separately
:::

[Open the recorded review](/workflow/review-example/index.html) and select the upper comparison in `lib.rs`. Compare the proposed explanation with the added assertion in `tests.rs`. The [scripted review](../records/isolette/workflow/studio-review.json.txt) records the findings separately from the tests.

From the parent of a fresh `isolette` copy, trace the missing warning path and generate a receiver policy from the actual case.

```sh
critx-workflow --root isolette gsn impact case.json --target G5
critx-workflow --root isolette add policy --case case.json --output receiver
critx-cert assess case.json --reader critx.assurance-case/2 --input isolette/receiver/inventory.json --policy policy.json
```

The impact reaches G1. The generated policy checks the cited files and the argument. Expect exit 1 with completeness unknown while G5 and G6 remain undeveloped.

To examine the patch in a fresh Workflow trial on Linux x86_64, run the preparation script from the Workflow source root with Python 3, Git and the installed CLI. It reconstructs the baseline, freezes the reviewed plan, applies the patch, checks the report index and saves an unjudged review.

```sh
python3 -IB examples/projects/prepare.py isolette ../isolette-trial
cd ../isolette-trial
critx-workflow review isolette
critx-workflow decide isolette
```

Match the changed comparison and the new assertion to their own review units. An unjudged unit still needs a reviewer. Keep the syntax result separate from the recorded Kani and nextest runs.

:::project-note kind=judgment
**Example decision: hold the system claim.** The patch fixes the early reset. The receiver still needs to know whether a valid reading reaches the controller and an alarm reaches the caregiver. [Read the decision](../records/isolette/workflow/decision.json.txt).
:::

[Six pinned SysML references](../records/isolette/provenance.json.txt) and [BSD-3-Clause notice](../records/isolette/NOTICE.txt). The local Rust model is not an INSPECTA component or an assessment of IEC 62304 or ISO 14971 conformity.
