//! Owned, closed projection of the frozen producer K0 offer vocabulary.
//! Unprefixed producer digests never pass through artifact canonicalization.
use super::{ProgressError, Result, schema};
pub use critx_wire::Sha256Hex;
use critx_wire::{JsonLimits, parse_bounded_json};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

pub const MAX_RECORD_BYTES: usize = 131_072;
pub const MAX_CHAIN_LINKS: usize = 256;
pub const MAX_CHAIN_BYTES: usize = 8_388_608;
pub const MAX_SEQUENCE: u64 = 9_007_199_254_740_991;
pub const SCHEMA_BYTES: &[u8] =
    include_bytes!("../../resources/native/progress/producer.schema.json");
pub fn limits() -> JsonLimits {
    JsonLimits {
        max_bytes: MAX_RECORD_BYTES,
        max_depth: 32,
        max_nodes: 16_384,
        // JSON Schema counts Unicode scalar values, rather than UTF-8 bytes.
        max_string_bytes: 4 * 16_384,
        max_container_entries: 16_384,
    }
}
// A nullable field is required on the wire; missing is not an alias for null.
pub(super) fn required_option<'de, D, T>(de: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(de)
}
macro_rules! literal {
    ($name:ident, $variant:ident, $wire:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            #[serde(rename = $wire)]
            $variant,
        }
    };
}
literal!(BuildPointerSchema, V1, "regen.local-build-pointer/1");
literal!(BuildProgressSchema, V1, "regen.local-build-progress/1");
literal!(BuildProgressTargetRelease, V2, "2.0.0");
literal!(
    FinalizedBuildReadiness,
    FinalizedForIntegration,
    "finalized_for_integration"
);
literal!(NotRecorded, NotRecorded, "not_recorded");
literal!(NonAuthority, NotAuthorized, "not_authorized");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryBinding {
    pub repository: String,
    pub path: String,
    pub sha256: Sha256Hex,
    pub bytes: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceBindingKind {
    Schema,
    RustSignature,
    Profile,
    Abi,
}
impl InterfaceBindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::RustSignature => "rust_signature",
            Self::Profile => "profile",
            Self::Abi => "abi",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceBinding {
    pub kind: InterfaceBindingKind,
    pub id: String,
    pub version: String,
    pub source: RepositoryBinding,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub version: String,
    pub sha256: Sha256Hex,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetBinding {
    pub target: String,
    pub toolchain: Binding,
    pub features: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationCheckDisposition {
    Passed,
    Failed,
    NotRun,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationCheck {
    pub id: String,
    pub disposition: QualificationCheckDisposition,
    pub evidence: RepositoryBinding,
    pub population: RepositoryBinding,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoveredComponent {
    pub id: String,
    pub source_build_id: String,
    pub source: RepositoryBinding,
    pub bindings: Vec<InterfaceBinding>,
    pub target: TargetBinding,
    pub artifacts: Vec<RepositoryBinding>,
    pub original_qualification: Vec<RepositoryBinding>,
    pub checks: Vec<QualificationCheck>,
    pub depends_on: Vec<String>,
    pub exclusions: Vec<String>,
    pub unavailable_targets: Vec<String>,
    pub compatibility: RepositoryBinding,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalizedBuild {
    pub readiness: FinalizedBuildReadiness,
    pub build_id: String,
    pub milestone: String,
    pub source_binding: RepositoryBinding,
    pub covered_components: Vec<CoveredComponent>,
    pub interface_bindings: Vec<InterfaceBinding>,
    pub artifact_inventory: RepositoryBinding,
    pub limitations: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfacesState {
    Draft,
    Frozen,
    Superseded,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interfaces {
    pub state: InterfacesState,
    pub frozen_bindings: Vec<InterfaceBinding>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildAttemptDisposition {
    InProgress,
    Failed,
    Qualified,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildAttempt {
    pub build_id: String,
    pub source: RepositoryBinding,
    pub disposition: BuildAttemptDisposition,
    pub evidence: Vec<RepositoryBinding>,
    #[serde(deserialize_with = "required_option")]
    pub retained_offer_build_id: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressAuthority {
    pub implementation_acceptance: NotRecorded,
    pub domain_acceptance: NotRecorded,
    pub publication: NonAuthority,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildProgress {
    pub schema: BuildProgressSchema,
    pub stream_id: String,
    pub sequence: u64,
    #[serde(deserialize_with = "required_option")]
    pub predecessor: Option<Sha256Hex>,
    pub target_release: BuildProgressTargetRelease,
    pub observed_at: String,
    pub phase: String,
    pub interfaces: Interfaces,
    #[serde(deserialize_with = "required_option")]
    pub finalized_build: Option<FinalizedBuild>,
    #[serde(deserialize_with = "required_option")]
    pub latest_attempt: Option<BuildAttempt>,
    pub authority: ProgressAuthority,
    pub notes: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPointer {
    pub schema: BuildPointerSchema,
    pub stream_id: String,
    pub sequence: u64,
    pub sha256: Sha256Hex,
    pub record: String,
}

pub fn decode_pointer(raw: &[u8]) -> Result<BuildPointer> {
    let value = parse_bounded_json(raw, limits())?;
    schema::validate_producer("BuildPointer", &value)?;
    let pointer: BuildPointer = serde_json::from_value(value)?;
    pointer.validate_semantics()?;
    Ok(pointer)
}
pub fn decode_progress(raw: &[u8]) -> Result<BuildProgress> {
    let value = parse_bounded_json(raw, limits())?;
    schema::validate_producer("BuildProgress", &value)?;
    let progress: BuildProgress = serde_json::from_value(value)?;
    progress.validate_semantics()?;
    Ok(progress)
}
impl BuildPointer {
    pub fn validate(&self) -> Result<()> {
        schema::validate_constructed("BuildPointer", self)?;
        self.validate_semantics()
    }
    fn validate_semantics(&self) -> Result<()> {
        if self.record != format!("records/{}.json", self.sha256) {
            return Err(ProgressError::Invalid("pointer path/digest equality"));
        }
        Ok(())
    }
    /// Bind a record using its original bytes, never its serialized typed value.
    pub fn verify_progress(&self, raw: &[u8]) -> Result<BuildProgress> {
        self.validate()?;
        if self.sha256 != Sha256Hex::from_bytes(raw) {
            return Err(ProgressError::Invalid("original record byte digest"));
        }
        let progress = decode_progress(raw)?;
        if progress.sequence != self.sequence || progress.stream_id != self.stream_id {
            return Err(ProgressError::Invalid("pointer stream/sequence binding"));
        }
        Ok(progress)
    }
}
impl BuildProgress {
    pub fn validate(&self) -> Result<()> {
        schema::validate_constructed("BuildProgress", self)?;
        self.validate_semantics()
    }
    fn validate_semantics(&self) -> Result<()> {
        if (self.sequence == 1) != self.predecessor.is_none() {
            return Err(ProgressError::Invalid(
                "sequence one alone has null predecessor",
            ));
        }
        ordered_bindings(&self.interfaces.frozen_bindings)?;
        if let Some(offer) = &self.finalized_build {
            if self.interfaces.state != InterfacesState::Frozen
                || self.interfaces.frozen_bindings.is_empty()
                || self.interfaces.frozen_bindings != offer.interface_bindings
            {
                return Err(ProgressError::Invalid(
                    "finalized offer requires exact ordered frozen bindings",
                ));
            }
            offer.validate_semantics()?;
        }
        if let Some(retained) = self
            .latest_attempt
            .as_ref()
            .and_then(|attempt| attempt.retained_offer_build_id.as_ref())
            && self.finalized_build.as_ref().map(|offer| &offer.build_id) != Some(retained)
        {
            return Err(ProgressError::Invalid(
                "retained offer must name current finalized build",
            ));
        }
        Ok(())
    }
}
fn strictly_ordered<T: Ord>(items: impl IntoIterator<Item = T>) -> bool {
    let mut previous = None;
    for item in items {
        if previous.as_ref().is_some_and(|prior| prior >= &item) {
            return false;
        }
        previous = Some(item);
    }
    true
}
fn binding_key(binding: &InterfaceBinding) -> (&str, &str, &str) {
    (binding.kind.as_str(), &binding.id, &binding.version)
}
fn ordered_bindings(bindings: &[InterfaceBinding]) -> Result<()> {
    if !strictly_ordered(bindings.iter().map(binding_key)) {
        return Err(ProgressError::Invalid(
            "bindings must be sorted unique by kind/id/version",
        ));
    }
    Ok(())
}
impl FinalizedBuild {
    pub fn validate(&self) -> Result<()> {
        schema::validate_constructed("FinalizedBuild", self)?;
        self.validate_semantics()
    }
    pub(crate) fn validate_semantics(&self) -> Result<()> {
        ordered_bindings(&self.interface_bindings)?;
        if !strictly_ordered(
            self.covered_components
                .iter()
                .map(|component| &component.id),
        ) {
            return Err(ProgressError::Invalid(
                "component identities must be sorted unique",
            ));
        }
        let indices: BTreeMap<&str, usize> = self
            .covered_components
            .iter()
            .enumerate()
            .map(|(index, component)| (component.id.as_str(), index))
            .collect();
        let mut indegrees = vec![0_usize; self.covered_components.len()];
        let mut dependents = vec![Vec::new(); self.covered_components.len()];
        for (index, component) in self.covered_components.iter().enumerate() {
            ordered_bindings(&component.bindings)?;
            for binding in &component.bindings {
                let found = self
                    .interface_bindings
                    .binary_search_by(|candidate| binding_key(candidate).cmp(&binding_key(binding)))
                    .ok()
                    .and_then(|position| self.interface_bindings.get(position));
                if found != Some(binding) {
                    return Err(ProgressError::Invalid(
                        "component interface must exactly match current frozen binding",
                    ));
                }
            }
            for dependency in &component.depends_on {
                let dependency_index = *indices
                    .get(dependency.as_str())
                    .ok_or(ProgressError::Invalid("missing current closure dependency"))?;
                indegrees[index] += 1;
                dependents[dependency_index].push(index);
            }
        }
        // Iterative topological walk: bounded work without a recursive graph stack.
        let mut ready: Vec<usize> = indegrees
            .iter()
            .enumerate()
            .filter_map(|(index, &count)| (count == 0).then_some(index))
            .collect();
        let mut cursor = 0;
        while cursor < ready.len() {
            let index = ready[cursor];
            cursor += 1;
            for &dependent in &dependents[index] {
                indegrees[dependent] -= 1;
                if indegrees[dependent] == 0 {
                    ready.push(dependent);
                }
            }
        }
        if ready.len() != self.covered_components.len() {
            return Err(ProgressError::Invalid("cyclic current component closure"));
        }
        Ok(())
    }
}

/// Pure historical chain verification. Records are in oldest-to-newest order;
/// the first may be a retained anchor rather than stream genesis. This does not
/// authorize a rebaseline or prove the head is current/authenticated.
pub fn decode_chain(pointer: &BuildPointer, records: &[&[u8]]) -> Result<Vec<BuildProgress>> {
    if records.is_empty() || records.len() > MAX_CHAIN_LINKS {
        return Err(ProgressError::Invalid("chain link bound"));
    }
    let total = records
        .iter()
        .try_fold(0_usize, |sum, raw| sum.checked_add(raw.len()))
        .ok_or(ProgressError::Invalid("chain byte bound"))?;
    if total > MAX_CHAIN_BYTES {
        return Err(ProgressError::Invalid("chain byte bound"));
    }
    let mut decoded: Vec<BuildProgress> = Vec::with_capacity(records.len());
    for (index, raw) in records.iter().enumerate() {
        let progress = if index + 1 == records.len() {
            pointer.verify_progress(raw)?
        } else {
            decode_progress(raw)?
        };
        if let Some(previous) = decoded.last()
            && (progress.stream_id != previous.stream_id
                || previous.sequence.checked_add(1) != Some(progress.sequence)
                || progress.predecessor.as_ref()
                    != Some(&Sha256Hex::from_bytes(records[index - 1])))
        {
            return Err(ProgressError::Invalid(
                "chain stream/sequence/original-byte predecessor",
            ));
        }
        decoded.push(progress);
    }
    Ok(decoded)
}
