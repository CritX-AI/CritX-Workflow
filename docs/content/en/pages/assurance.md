+++
title = "Choose evidence for a claim"
description = "Match a claim to the checks and test population it requires."
assurance = ["critx-workflow:G7", "critx-workflow:G22", "critx-workflow:G29", "assurance:ADD"]
template = "page.html"
slug = "assurance"
nav = "assurance"
+++

:::lead
A test suite with hundreds of passing examples can still miss an integer wraparound or a bypassed interface adapter if no check was designed to falsify that specific fault. Before writing code or dispatching a runner, state the exact observation that would force you to reject the implementation, select a verification strength capable of exposing the failure mode, and fix the expected check population independently of what the runner discovers.
:::

Across the CritX toolchain, **Guidelines** defines verification strengths (`V1` through `V5`) and rigor levels, **ReGen** measures whether requirement limits survived format conversion intact, **Workflow** binds expected [cells](term:cell) and populations in `critx.plan/1`, and **[CritX CERT](https://critx.ai/cert/)** reconciles delivered reports against those obligations offline.

## Specify a discriminating pass condition

1. Select a concrete claim from your requirement table or [GSN argument](/workflow/assurance-driven-development/) and write its pass condition, input domain, acceptable error, and target platform independently of the implementation. Expect a falsifiable predicate; if no observable output could refute the claim, narrow or decompose the goal before choosing a tool.
2. Pair at least one fault-injection or boundary stimulus that must fail on a defective implementation with a positive control that must pass. Expect the positive control to catch a degenerate implementation that rejects all inputs.
3. Freeze the required test binary IDs, case names, outputs, and target cells in a proportionate [work profile](/workflow/workflows/) (`change`, `mission`, or `release`) prior to running checks so an unbuilt target or filtered test binary surfaces as a missing member rather than shrinking the denominator.

Rigor levels govern what a passing run supports: `exploratory`, `scope_limited`, and `prototype` describe bounded observations; `engineered` requires an explicit population and pass criterion; `release_grade` and `critical` reconcile every required output across every declared target cell.

## Match verification strength to the failure mode

High example counts (`V2`) do not substitute for systematic boundary coverage (`V3`) or formal state-space proofs (`V4` and `V5`), and bounded proofs require complementary runtime checks of their environmental assumptions.

| Strength | Engineering question answered | Mandatory boundary to record |
| --- | --- | --- |
| `V1` (independent review) | Does the design select the right physical clock or counter? | Exact reviewed byte digest, reviewer route witness, findings, and dispositions. |
| `V2` (worked examples) | Does the replay fixture trigger failover as specified? | Executed test identifiers and observed assertions on the target revision. |
| `V3` (systematic testing) | How does the component behave at limits, across partitions, and on target hardware? | Boundary matrices, property/fuzz budgets, native target cells, and ReGen conversion loss metrics. |
| `V4` (bounded proof) | Can the arithmetic or dispatch helper violate its invariant within modeled bounds? | Kani or CBMC harness digest, reachability, unwind assertions and stub assumptions. |
| `V5` (tied model proof) | Do state transitions preserve availability or safety across arbitrary schedules? | Proved contract, preconditions and source link, including exhaustive agreement for separate models. |

Choose a [language-specific route](/workflow/verification-routes/#strength) for each obligation. For example, a compiler's range check can use a Kani or CBMC harness over the admitted integer widths. A safety-critical controller also needs evidence that the hardware interface supplies values in that range.

`CX-VERIFY-TIE` requires exhaustive mechanical agreement to transfer a separate theorem to shipped code. Include encodings, rejection paths and side effects in the comparison. A sampled comparison supports V2, or V3 for systematic class coverage. An untied model documents the intended behavior. For Frama-C WP or source-derived SMT obligations, retain the exact contracts, generated goals, tool pins and unresolved obligations.

Consult [recorded proof digests](/workflow/reference/proofs/) when citing `V4` harnesses in this workspace.

## Reconcile attempts, reuse bounds, and open gaps

1. Trace each requirement ID from `Implements:` and `Verifies:` tags to its [recorded attempt](/workflow/evidence/), comparing your planned population against `nextest` discovery and comparing discovery against executed JUnit member outcomes. If a required test is absent, skipped (such as exit `77`), or stale, keep the criterion unmet.
2. Retain any initial failure followed by a pass on identical input bytes as an open nondeterminism discrepancy; after a code fix, cite the new attempt alongside the earlier failure so reviewers can verify the fix discriminated the fault.
3. Rerun affected checks after every edit and reuse prior evidence across revisions only when property, domain, target, tool digest, feature flags, Cargo lock, and subject bytes all match. Report requirement, target-platform, ReGen format-transformation, and line/branch coverage with separate denominators.

Carry unresolved assumptions or tool limits explicitly as undeveloped GSN goals (or owner-referenced candidate deferrals with reopening triggers) into [`critx-workflow decide WORK`](/workflow/evidence/) and your [assessor handoff](/workflow/assurance-driven-development/#case-handoff). Compare your obligations against the [CritX guidelines](https://critx.ai/guidelines/), [verification rules](https://critx.ai/guidelines/verification/), and [automated check gaps](https://critx.ai/guidelines/gaps/).
