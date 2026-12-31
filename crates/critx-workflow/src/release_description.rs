//! Release intent for an operator-bound destination. Reading a description has no effects.
use critx_wire::Sha256Hex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Workflow release format status. Recognition alone does not install a producer.
pub const RELEASE_FORMATS: &[(&str, &str, &str)] = &[
    (ReleaseDescription::FORMAT, "critx-workflow", "read"),
    ("critx.release-train/1", "critx-workflow", "prepare"),
    ("critx.release-train/2", "critx-workflow", "known_only"),
    (
        critx_protocol::ReleaseAuthorizationV2::FORMAT,
        "critx-protocol",
        AUTHORIZATION_STATUS,
    ),
];
/// What this build does with an owner's answer: a build with the durable release round records
/// it (`critx-workflow authorize ROUND --batch NAME@N-CODE`); any other build produces none.
#[cfg(all(feature = "durable-release", unix))]
const AUTHORIZATION_STATUS: &str = "record";
#[cfg(not(all(feature = "durable-release", unix)))]
const AUTHORIZATION_STATUS: &str = "no_workflow_producer";

/// The validated author record and its dependency graph. Derived edges are not author bytes.
#[derive(Debug)]
pub struct ReleaseDescription {
    pub(crate) intent: Value,
    pub(crate) canonical: Vec<u8>,
    pub(crate) digest: Sha256Hex,
    pub(crate) needs: BTreeMap<String, BTreeSet<String>>,
    pub(crate) derived: Vec<DerivedEdge>,
}

/// A prerequisite added because its kind was the only match in the declared scope.
#[derive(Debug, PartialEq, Eq)]
pub struct DerivedEdge {
    pub step: String,
    pub predecessor: String,
    pub required_kind: &'static str,
    pub scope: String,
}

/// JSON Pointer into the author record (or into the supplied train reference).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{code} at {pointer}: {next} {detail}")]
pub struct Refusal {
    pub code: &'static str,
    pub pointer: String,
    pub next: &'static str,
    /// Parser position or the steps and rule involved in a graph refusal.
    pub detail: String,
}

impl ReleaseDescription {
    pub const FORMAT: &'static str = "critx.release-description/1";

    #[must_use]
    pub fn intent(&self) -> &Value {
        &self.intent
    }

    #[must_use]
    pub fn canonical(&self) -> &[u8] {
        &self.canonical
    }

    #[must_use]
    pub fn digest(&self) -> &Sha256Hex {
        &self.digest
    }

    /// Includes author dependencies, input producers and required ordering by kind.
    #[must_use]
    pub fn needs(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.needs
    }

    #[must_use]
    pub fn derived(&self) -> &[DerivedEdge] {
        &self.derived
    }
}
