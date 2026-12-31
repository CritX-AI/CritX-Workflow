# Workflow assertion admission

This proof workspace compiles [assertion admission](../../src/assertion_admission.rs) and [decision predicates](../../src/decisions.rs) from the Workflow crate. The [Kani results](../results.json) record four verified harnesses covering typed support for assertions, worktree ordering, incremental receipts and write fences. The isolated proof toolchain differs from the production compiler.

Three more harnesses ran in the production crates. The [Workflow record](../production.json) covers the permission bits that exclude group and other access. The [Duroxide record](../../../critx-duroxide/proofs/production.json) covers distinct observation ordinals for unknown outcomes and the rule that an uncertain outbox cannot authorize a start. Each record lists its inputs and bounds.

The [Review harness](../../../critx-review/proofs/kani/) checks whether units with different labels share touched support. Its [result](../../../critx-review/proofs/results.json) remains open because Kani stopped at an unwinding assertion at unwind 1. See the [proof guide](../../../../docs/content/en/pages/reference/proofs.md) for the scope of each record.
