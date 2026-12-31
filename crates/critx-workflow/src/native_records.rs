//! The closed readers of native records (`critx-native/2` envelopes), reached
//! by the `native-validate` command and the `critx_native_validate` tool
//! through one function. Structural validation only: no producer is
//! authenticated and no capability is granted; the support policy is empty
//! and no input can enlarge it.

use crate::agents::records as agents;
use critx_state::{progress, records as state};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ToolingError;

/// Largest envelope either frontend admits.
pub const MAX_RECORD_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars", inline))]
#[serde(rename_all = "snake_case")]
pub enum NativeKind {
    NativeDispatch,
    MissionState,
    KnowledgeSnapshot,
    StateReceipt,
    KnowledgeEntry,
    KnowledgeAttachment,
    NativeReviewState,
    StateStore,
    KnowledgeArchive,
    ExecutionLedger,
    ExecutionStore,
    EffectObservation,
    AgentConfig,
    AgentRole,
    AgentResolution,
    ProofReceipt,
    GateReceipt,
    ProgressState,
    ProgressStore,
}

impl NativeKind {
    /// Every kind, in the order frontends list them.
    pub const ALL: [Self; 19] = [
        Self::NativeDispatch,
        Self::MissionState,
        Self::KnowledgeSnapshot,
        Self::StateReceipt,
        Self::KnowledgeEntry,
        Self::KnowledgeAttachment,
        Self::NativeReviewState,
        Self::StateStore,
        Self::KnowledgeArchive,
        Self::ExecutionLedger,
        Self::ExecutionStore,
        Self::EffectObservation,
        Self::AgentConfig,
        Self::AgentRole,
        Self::AgentResolution,
        Self::ProofReceipt,
        Self::GateReceipt,
        Self::ProgressState,
        Self::ProgressStore,
    ];

    /// The snake_case name both frontends use.
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// Parse the name a command line gives.
    pub fn parse(name: &str) -> Option<Self> {
        serde_json::from_value(Value::String(name.to_owned())).ok()
    }
}

/// Validate exact envelope bytes against the selected pinned reader and
/// return the record every frontend prints. A refusal names no part of the
/// rejected bytes.
pub fn validate(kind: NativeKind, bytes: &[u8]) -> Result<Value, ToolingError> {
    let refused = || ToolingError::InvalidDocument {
        path: "native_record".into(),
        reason: "envelope does not satisfy the selected pinned reader",
    };
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(ToolingError::InvalidDocument {
            path: "native_record".into(),
            reason: "envelope exceeds 4 MiB",
        });
    }
    // The empty support set cannot be enlarged by supplied JSON.
    macro_rules! read {
        ($module:ident, $function:ident, $kind:ident, $variant:ident) => {
            $module::$function($module::$kind::$variant, bytes, &[])
                .map(|r| {
                    (
                        json!(r.envelope.kind),
                        json!(r.envelope.schema.id),
                        json!(r.envelope.schema.sha256),
                    )
                })
                .map_err(|_| ())
        };
    }
    let result = match kind {
        NativeKind::MissionState => read!(state, validate_state_record, StateRecordKind, Mission),
        NativeKind::KnowledgeSnapshot => {
            read!(state, validate_state_record, StateRecordKind, Knowledge)
        }
        NativeKind::StateReceipt => read!(state, validate_state_record, StateRecordKind, Receipt),
        NativeKind::KnowledgeEntry => read!(state, validate_state_record, StateRecordKind, Entry),
        NativeKind::KnowledgeAttachment => {
            read!(state, validate_state_record, StateRecordKind, Attachment)
        }
        NativeKind::NativeReviewState => {
            read!(state, validate_state_record, StateRecordKind, Review)
        }
        NativeKind::StateStore => read!(state, validate_state_record, StateRecordKind, Manifest),
        NativeKind::KnowledgeArchive => {
            read!(state, validate_state_record, StateRecordKind, Archive)
        }
        NativeKind::ExecutionLedger => {
            read!(state, validate_state_record, StateRecordKind, Execution)
        }
        NativeKind::ExecutionStore => read!(
            state,
            validate_state_record,
            StateRecordKind,
            ExecutionManifest
        ),
        NativeKind::EffectObservation => read!(
            state,
            validate_state_record,
            StateRecordKind,
            EffectObservation
        ),
        NativeKind::AgentConfig => read!(agents, validate_agent_record, AgentRecordKind, Config),
        NativeKind::AgentRole => read!(agents, validate_agent_record, AgentRecordKind, Role),
        NativeKind::AgentResolution => {
            read!(agents, validate_agent_record, AgentRecordKind, Resolution)
        }
        NativeKind::ProofReceipt => {
            critx_protocol::checks::ProofReceipt::decode_native(
                bytes,
                &Default::default(),
                critx_wire::ReleaseBinding::Independent,
                &[],
            )
            .map_err(|_| refused())?;
            let v =
                critx_wire::parse_bounded_json(bytes, Default::default()).map_err(|_| refused())?;
            Ok((
                v["kind"].clone(),
                v["schema"]["id"].clone(),
                v["schema"]["sha256"].clone(),
            ))
        }
        NativeKind::NativeDispatch => {
            read!(state, validate_state_record, StateRecordKind, Dispatch)
        }
        NativeKind::GateReceipt => read!(
            progress,
            validate_progress_record,
            ProgressRecordKind,
            GateReceipt
        ),
        NativeKind::ProgressState => read!(
            progress,
            validate_progress_record,
            ProgressRecordKind,
            ReceiverState
        ),
        NativeKind::ProgressStore => read!(
            progress,
            validate_progress_record,
            ProgressRecordKind,
            Store
        ),
    };
    let (kind, schema, digest) = result.map_err(|()| refused())?;
    Ok(json!({
        "kind": kind,
        "schema_id": schema,
        "schema_sha256": digest,
        "input_kind": "envelope",
        "raw_sha256": critx_wire::Digest::from_bytes(bytes),
        "validation": "structural_only",
        "cross_record_semantics": "not_checked",
        "authentication": "not_established",
        "domain_acceptance": "not_established",
        "authority": "not_established"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_one_name_and_a_refusal_repeats_nothing() {
        let mut names: Vec<String> = NativeKind::ALL.iter().map(|kind| kind.name()).collect();
        assert!(
            names
                .iter()
                .all(|name| NativeKind::parse(name).is_some_and(|kind| kind.name() == *name))
        );
        names.sort();
        names.dedup();
        assert_eq!(names.len(), NativeKind::ALL.len());
        assert_eq!(NativeKind::parse("ReviewGraph"), None);
        let marker = br#"{"marker":"UNIQUE-MARKER-7f3a"}"#;
        for kind in NativeKind::ALL {
            let refused = validate(kind, marker)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(
                refused.contains("pinned reader") && !refused.contains("UNIQUE-MARKER"),
                "{refused}"
            );
        }
    }
}
