//! Workflow-owned assurance kernel consumer; bodies remain in maintained source.
//! Protocol validation and review coverage proofs belong to Workflow's critx-protocol.
//! Decoders, filesystem adapters, renderers, native hosts and whole-program correctness
//! are outside this target. See README.md for unexecuted sentinel/proof conditions.

#[path = "../../src/assertion_admission.rs"]
mod assertion_admission;

#[path = "../../src/decisions.rs"]
mod decisions;
