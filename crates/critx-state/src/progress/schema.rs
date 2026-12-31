use super::{GateReceipt, ProgressError, ReceiverState, Result, STORE_FORMAT, producer};
use crate::{
    native::StructurallyValidatedNative,
    records::{Record, StoreManifest},
    runtime::ArtifactBinding,
};
use critx_wire::{
    Digest, NativeRecordSpec, ReleaseBinding, SchemaBinding, Sha256Hex, canonical_json_bytes,
    decode_native_envelope, parse_bounded_json, sha256_hex,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressRecordKind {
    GateReceipt,
    ReceiverState,
    Store,
}
impl ProgressRecordKind {
    pub const ALL: [Self; 3] = [Self::GateReceipt, Self::ReceiverState, Self::Store];
    fn index(self) -> usize {
        self as usize
    }
    pub fn format(self) -> &'static str {
        match self {
            Self::GateReceipt => GateReceipt::FORMAT,
            Self::ReceiverState => ReceiverState::FORMAT,
            Self::Store => STORE_FORMAT,
        }
    }
    pub fn id(self) -> &'static str {
        self.format()
    }
    pub fn native_kind(self) -> &'static str {
        match self {
            Self::GateReceipt => "gate_receipt",
            Self::ReceiverState => "progress_state",
            Self::Store => "progress_store",
        }
    }
    pub fn kind(self) -> &'static str {
        self.native_kind()
    }
    pub fn for_format(format: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.format() == format)
    }
    /// Complete source-owned offline schemas, composed before compilation.
    pub fn schema_bytes(self) -> &'static [u8] {
        match self {
            Self::GateReceipt => {
                include_bytes!("../../resources/native/progress/gate-receipt.schema.json")
            }
            Self::ReceiverState => {
                include_bytes!("../../resources/native/progress/receiver-state.schema.json")
            }
            Self::Store => {
                include_bytes!("../../resources/native/progress/progress-store.schema.json")
            }
        }
    }
    pub fn bytes(self) -> &'static [u8] {
        self.schema_bytes()
    }
    pub fn schema_sha256(self) -> &'static Sha256Hex {
        &IDENTITIES[self.index()].sha256
    }
    pub fn sha256(self) -> Sha256Hex {
        self.schema_sha256().clone()
    }
    pub fn schema_binding(self) -> SchemaBinding {
        SchemaBinding {
            id: self.format().into(),
            sha256: self.sha256(),
        }
    }
    pub fn artifact_schema_binding(self) -> &'static ArtifactBinding {
        &IDENTITIES[self.index()].artifact
    }
    pub(super) fn validate_shape(self, value: &Value) -> Result<()> {
        match self {
            Self::GateReceipt => crate::native_shape::gate_receipt_record(value),
            Self::ReceiverState => crate::native_shape::receiver_state_record(value),
            Self::Store => crate::native_shape::progress_store_record(value),
        }
        .map_err(ProgressError::Schema)
    }
    /// Structural evidence only; this does not authenticate native events.
    pub fn validate_payload(self, value: &Value) -> Result<()> {
        self.validate_shape(value)?;
        match self {
            Self::GateReceipt => {
                let record: GateReceipt = serde::Deserialize::deserialize(value)?;
                record.validate_semantics()
            }
            Self::ReceiverState => {
                let record: ReceiverState = serde::Deserialize::deserialize(value)?;
                record.validate_semantics()
            }
            Self::Store => {
                let record: StoreManifest = serde::Deserialize::deserialize(value)?;
                record.validate()?;
                Ok(())
            }
        }
    }
}
struct SchemaIdentity {
    sha256: Sha256Hex,
    artifact: ArtifactBinding,
}
static IDENTITIES: LazyLock<[SchemaIdentity; 3]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let kind = ProgressRecordKind::ALL[index];
        let sha256 = sha256_hex(kind.schema_bytes());
        SchemaIdentity {
            artifact: ArtifactBinding {
                id: kind.format().into(),
                format: "json-schema/2020-12".into(),
                digest: sha256.to_artifact_digest(),
                bytes: kind.schema_bytes().len() as u64,
            },
            sha256,
        }
    })
});
pub(super) fn validate_producer(name: &str, value: &Value) -> Result<()> {
    match name {
        "BuildPointer" => crate::native_shape::build_pointer(value),
        "BuildProgress" => crate::native_shape::build_progress(value),
        "FinalizedBuild" => crate::native_shape::finalized_build_2(value),
        _ => return Err(ProgressError::Invalid("unknown producer record")),
    }
    .map_err(ProgressError::Schema)
}
pub(super) fn validate_constructed<T: Serialize>(name: &str, record: &T) -> Result<()> {
    let bytes = canonical_json_bytes(record)?;
    let value = parse_bounded_json(&bytes, producer::limits())?;
    validate_producer(name, &value)
}
pub(super) fn validate_constructed_native<T: Serialize>(
    kind: ProgressRecordKind,
    record: &T,
) -> Result<()> {
    let bytes = canonical_json_bytes(record)?;
    let value = parse_bounded_json(&bytes, super::limits())?;
    kind.validate_shape(&value)
}
pub fn validate_progress_record(
    kind: ProgressRecordKind,
    raw: &[u8],
    capabilities: &[&str],
) -> Result<StructurallyValidatedNative> {
    let mut limits = super::limits();
    limits.max_bytes += critx_wire::MAX_NATIVE_HEADER_BYTES;
    let envelope = decode_native_envelope(
        raw,
        limits,
        NativeRecordSpec {
            kind: kind.native_kind(),
            schema_id: kind.format(),
            schema_sha256: kind.schema_sha256(),
            release: ReleaseBinding::Named("Hephaestus"),
            supported_capabilities: capabilities,
            max_payload_bytes: super::MAX_RECORD_BYTES,
        },
    )?;
    let identity = match kind {
        ProgressRecordKind::GateReceipt => "id",
        _ => "store",
    };
    if envelope.payload.get(identity).and_then(Value::as_str) != Some(envelope.record_id.as_str()) {
        return Err(ProgressError::Invalid("native envelope record identity"));
    }
    kind.validate_payload(&envelope.payload)?;
    Ok(StructurallyValidatedNative {
        envelope,
        raw_sha256: Digest::from_bytes(raw),
    })
}
