+++
title = "S-CORE delivery: a missing setting"
description = "A supplier adds a default for a missing key. Trace the revised requirement to the receiver’s opening policy in a simulated Eclipse S-CORE exchange."
assurance = ["critx-workflow:G6", "critx-workflow:G8", "critx-workflow:G27", "assurance:ADD"]
template = "page.html"
slug = "examples/score-delivery"
nav = "integrations"
parent_title = "Open-source integrations"
parent_url = "/workflow/integrations/"
flagship = "score-delivery"
domain = "Eclipse S-CORE automotive software"
figure = "The supplier exports SUP_DEFAULT to ReqIF and packs it. The receiver checks the packet with CERT before a separate integration decision."
+++

Compare a written zero with a missing key. Then distinguish a default defined by the supplier from one actually loaded by the receiver. The example uses a local Rust lookup and an upstream C++ interface, not a production integration.

The supplier selects two [Eclipse S-CORE persistency requirements](../records/score-delivery/excerpt/score/docs/features/persistency/requirements/index.rst.txt) and adds one local refinement before measurement. `:safety: ASIL_B` belongs to the upstream entries. `derived_from` and `satisfied_by` travel as strings because their external targets are not in the delivery.

The [patch](../records/score-delivery/change/lookup.patch.txt) changes one requirement and one Rust lookup. `written.or(default)` preserves a written zero, returns the predefined value when the key is absent and returns no value if neither exists. The [frozen plan](../records/score-delivery/workflow/frozen-plan.json.txt) and [run](../records/score-delivery/workflow/frozen-run.json.txt) cover the change and the syntax of its [report index](../records/score-delivery/workflow/subject.json.txt).

:::project-note kind=measurement
**Supplier checks.** All three [Rust tests](../records/score-delivery/delivery/after/tests.txt.txt) passed. [Clippy](../records/score-delivery/delivery/after/clippy.jsonl.txt) completed and [Kani](../records/score-delivery/lookup-kani.txt.txt) verified one priority harness. The adapter models values after loading, not storage integrity.
:::

The supplier exports Sphinx-Needs with a [declared loss policy](../records/score-delivery/loss.json.txt). On the return to Sphinx-Needs, the receiver excludes 204 ReqIF format elements, including exchange metadata. The 104 carried values describe all three selected items.

:::project-chain id=score-delivery
:::

:::heading level=2 id=packet
Examine the wire packet
:::

The receiver uses [its own pins](../records/score-delivery/pins.json.txt) and [policy](../records/score-delivery/policy.json.txt), not the supplier’s inventory, to examine the [packet](../records/score-delivery/packet.json.txt). The packet binds the baseline, delivered ReqIF, measurements and check receipts. Its SHA-256 is `4df897eda2df5d1f7861575a5c529da7aeb7ac49b445c91ec3b13a357b2bc291`.

:::project-note kind=measurement
**CERT technical result.** Of 96 obligations, 94 passed. Two were not checked: the declaration lacks a signature receipt and the plan lacks an independently selected content reader. [Examination](../records/score-delivery/examination.json.txt), SHA-256 `6b5bba627afad472555c8b3d3418851d8e1bdbaa19e3c31804e489014fe80cc9`.
:::

:::heading level=2 id=receiver-check
Reproduce the receiver’s packet examination
:::

Run from `examples/projects/corpus/score-delivery`. The plan digest below comes from the receiver’s `policy.json`. The example pins and evaluation time reproduce this exchange. Use your own trusted inputs for a new delivery.

```sh
critx-cert analyze packet.json --input inventory.json --reader critx-wire.packet/1 --pins pins.json --packet-plan-sha256 d0c29ede0909294b7213c7e13c320548936f7e98453bf9c5335dd9cf0d0ab1df --packet-level content --carrier declaration.json=critx-wire.attestation/1 --as-of 1797076800000
```

Expect exit 1. Find the two `not_checked` outcomes for `declaration` and `plan` before using the technical result in a decision.

For a new supplier candidate, use a [prepared ADD checkout](/workflow/assurance-driven-development/#add) with the lookup implementation, traced tests, policy lock, reviewed case and conversion records. Preserve the receiver’s packet as a separate input.

```sh
critx-workflow add check --auto-graph
critx-workflow add bundle --auto-graph --review review.json --output lookup-bundle
critx-workflow add status --bundle lookup-bundle
critx-cert verify add-bundle.json --reader critx.add-bundle/2 --input lookup-bundle/inventory.json
```

Supply the delivery review as `review.json`. Resolve stale evidence or a missing implementation link for `SUP_DEFAULT` before sealing. A verified ADD bundle cannot supply the packet’s missing signature receipt.

:::heading level=2 id=impact
Compare what the receiver reads
:::

The [receiver delta](../records/score-delivery/delivery/delta.json.txt) preserves both upstream items. Compare [the baseline](../records/score-delivery/delivery/before/received.rst.txt) with [the received revision](../records/score-delivery/delivery/after/received.rst.txt): only `SUP_DEFAULT` changes. It used to specify the present-key case alone. It now distinguishes a missing key with a default from a missing key without one.

The [C++ API](../records/score-delivery/excerpt/persistency/score/kvs/kvs.h.txt) declares `GetDefaultValue`, but the [opening policy](../records/score-delivery/excerpt/persistency/score/kvs/kvs_types.h.txt) can ignore defaults. A correct Rust priority rule cannot make an unloaded default available.

:::heading level=2 id=decision
Decide whether to adopt the delivery
:::

:::project-note kind=judgment
**Receiver decision: hold.** Confirm the opening policy and establish the sender before integrating. The [illustrative Workflow decision](../records/score-delivery/workflow/decision.json.txt) cites the examination digest. CERT did not make this decision.
:::

:::heading level=2 id=refusals
What the receiver refuses
:::

| Changed input | Recorded result | Consequence |
| --- | --- | --- |
| Wrong baseline | Binding mismatch | The comparison has no verified baseline. |
| Incomplete transfer | Test occurrence unknown; closure failed | A missing report is not a failed test. |
| Changed unit | Delivery digest mismatch | The previous declaration no longer covers the bytes. |
| Stale acceptance | Declared subject digests differ | The packaging rule is unmet. |
| Active payload substituted for tests | Binding mismatch | The reader treats the payload as data. This does not detect malicious content in matching bytes. |

[Five recorded cases](../records/score-delivery/attacks.json.txt), [source pins](../records/score-delivery/provenance.json.txt), [S-CORE notice](../records/score-delivery/excerpt/score/NOTICE.txt) and [persistency notice](../records/score-delivery/excerpt/persistency/NOTICE.txt). See also the [platform analysis](https://eclipse-score.github.io/score/main/safety/platform_dfa.html) and [safety manual](https://eclipse-score.github.io/score/main/safety/platform_safety_manual.html).
