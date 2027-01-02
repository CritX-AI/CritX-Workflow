# Workflow assertion admission

This proof workspace compiles [assertion admission](../../src/assertion_admission.rs) and [decision predicates](../../src/decisions.rs) from the Workflow crate. The [Kani results](../results.json) record four verified harnesses covering typed support for assertions, worktree ordering, incremental receipts and write fences. The isolated proof toolchain differs from the production compiler.

Three more harnesses ran in the production crates. The [Workflow record](../production.json) covers the permission bits that exclude group and other access. The [Duroxide record](../../../critx-duroxide/proofs/production.json) covers distinct observation ordinals for unknown outcomes and the rule that an uncertain outbox cannot authorize a start. Each record lists its inputs and bounds.

Kani verified the eighth harness in the [Review proof workspace](../../../critx-review/proofs/kani/) at unwind 5. The [result](../../../critx-review/proofs/results.json) establishes that differently labeled items have disjoint touched support under an admissible labeling. The cover witness reaches two such items, each with a distinct touched occurrence. Packet decisions and judgment selection fall outside [`reduction.rs`](../../../critx-review/src/reduction.rs). See the [proof guide](../../../../docs/content/en/pages/reference/proofs.md) for the bounds.
