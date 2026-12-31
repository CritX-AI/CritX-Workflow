//! Closed portable agent preferences. These records carry no native authority.
use critx_wire::{
    Digest, JsonLimits, canonical_json_bytes, parse_bounded_json, validate_identifier,
    validate_reference,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::collections::BTreeMap;

pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 256;
pub const CONFIG_FORMAT: &str = "critx-agent-config/1";
pub const RESOLUTION_FORMAT: &str = "critx-agent-resolution/1";

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Wire(#[from] critx_wire::WireError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid agent configuration: {0}")]
    Invalid(&'static str),
    #[error("unknown agent reference: {0}")]
    Unknown(String),
    #[error("agent policy violation: {0}")]
    Policy(&'static str),
    #[error("unsupported agent isolation: {0}")]
    Isolation(&'static str),
    #[error("agent configuration conflict")]
    Conflict,
    #[error("agent authorization failed: {0}")]
    Authorization(String),
    #[error("agent configuration store failed: {0}")]
    Store(#[from] std::io::Error),
    #[error(
        "agent configuration publication is uncertain; inspect the exact target before retrying"
    )]
    UncertainSave { desired: Digest },
}
pub type Result<T, E = AgentError> = std::result::Result<T, E>;

/// Absence inherits; Delete masks; null is rejected, never inheritance.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Field<T> {
    #[default]
    Missing,
    Delete,
    Set(T),
}
impl<T> Field<T> {
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }
}
impl<T: Serialize> Serialize for Field<T> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Missing => Err(serde::ser::Error::custom("missing fields must be omitted")),
            Self::Delete => {
                #[derive(Serialize)]
                struct Tombstone {
                    #[serde(rename = "$delete")]
                    delete: bool,
                }
                Tombstone { delete: true }.serialize(s)
            }
            Self::Set(v) => v.serialize(s),
        }
    }
}
impl<'de, T: de::DeserializeOwned> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        if value.is_null() {
            return Err(de::Error::custom("null is not inheritance"));
        }
        if value.get("$delete").is_some() {
            if value.as_object().is_some_and(|m| m.len() == 1) && value["$delete"] == true {
                return Ok(Self::Delete);
            }
            return Err(de::Error::custom("invalid deletion mask"));
        }
        serde_json::from_value(value)
            .map(Self::Set)
            .map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct RawRef {
    pub path: String,
    pub sha256: Digest,
    pub bytes: u64,
}
impl RawRef {
    pub fn validate(&self) -> Result<()> {
        validate_reference(&self.path, "raw reference")?;
        if self.bytes == 0 {
            return Err(AgentError::Invalid("empty raw reference"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    InProcess,
    SeparateSession,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Capture {
    None,
    Evidence,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    ReadWrite,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub binding: String,
    pub snapshot: RawRef,
    pub access: Access,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Memory {
    None,
    Attached { attachments: Vec<Attachment> },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    pub context_tokens: u64,
    pub output_tokens: u64,
    pub wall_seconds: u64,
    pub memory_bytes: u64,
}
impl Resources {
    pub fn within(&self, max: &Self) -> bool {
        self.context_tokens > 0
            && self.output_tokens > 0
            && self.wall_seconds > 0
            && self.memory_bytes > 0
            && self.context_tokens <= max.context_tokens
            && self.output_tokens <= max.output_tokens
            && self.wall_seconds <= max.wall_seconds
            && self.memory_bytes <= max.memory_bytes
            && self.output_tokens <= self.context_tokens
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Inference {
    pub temperature: f64,
    pub top_p: f64,
    pub max_output_tokens: u64,
    pub reasoning: String,
}
impl Inference {
    pub fn validate(&self) -> Result<()> {
        if !self.temperature.is_finite()
            || !(0.0..=2.0).contains(&self.temperature)
            || !self.top_p.is_finite()
            || !(0.0..=1.0).contains(&self.top_p)
            || self.max_output_tokens == 0
        {
            return Err(AgentError::Invalid("inference bounds"));
        }
        validate_identifier(&self.reasoning, "reasoning")?;
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub provider: String,
    pub model: String,
    pub requested_revision: String,
    pub adapter: String,
    pub tokenizer: String,
    pub budget_policy: String,
    pub fallback_models: Vec<String>,
    pub inference: Inference,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub runtime: String,
    pub tools: Vec<String>,
    pub environment: String,
    pub memory: Memory,
    pub read_scopes: Vec<String>,
    pub write_scopes: Vec<String>,
    pub retention: String,
    pub export_policy: String,
    pub sensitivity: String,
    pub isolation: Isolation,
    pub evidence_capture: Capture,
    pub resources: Resources,
    pub capabilities: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RoleDefinition {
    pub format: String,
    pub id: String,
    pub class: String,
    pub purpose: String,
    pub instructions: RawRef,
    pub input: RawRef,
    pub output: RawRef,
    pub required_capabilities: Vec<String>,
    pub isolation: Isolation,
    pub memory_off: bool,
}
impl RoleDefinition {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = parse_bounded_json(bytes, config_limits())?;
        AgentRecordKind::Role.validate_payload(&value)?;
        let v: Self = serde_json::from_value(value)?;
        if v.format != "critx-agent-role/1" || v.purpose.is_empty() || v.purpose.len() > 4096 {
            return Err(AgentError::Invalid("role definition"));
        }
        validate_identifier(&v.id, "role")?;
        validate_identifier(&v.class, "role class")?;
        v.instructions.validate()?;
        v.input.validate()?;
        v.output.validate()?;
        ids(&v.required_capabilities)?;
        Ok(v)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub model_ref: String,
    pub context_ref: String,
    pub inference: Inference,
}

macro_rules! patch {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $(#[serde(default, skip_serializing_if="Field::is_missing")] pub $field: Field<$ty>),* }
    };
}
patch!(InferencePatch {
    temperature: f64,
    top_p: f64,
    max_output_tokens: u64,
    reasoning: String
});
patch!(ResourcesPatch {
    context_tokens: u64,
    output_tokens: u64,
    wall_seconds: u64,
    memory_bytes: u64
});
patch!(ModelPatch { provider: String, model: String, requested_revision: String, adapter: String, tokenizer: String, budget_policy: String, fallback_models: Vec<String>, inference: InferencePatch });
patch!(ContextPatch { runtime: String, tools: Vec<String>, environment: String, memory: Memory, read_scopes: Vec<String>, write_scopes: Vec<String>, retention: String, export_policy: String, sensitivity: String, isolation: Isolation, evidence_capture: Capture, resources: ResourcesPatch, capabilities: Vec<String> });
patch!(AssignmentPatch {
    model_ref: String,
    context_ref: String,
    inference: InferencePatch
});

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub format: String,
    pub revision: u64,
    pub roles: BTreeMap<String, Field<RawRef>>,
    pub profiles: BTreeMap<String, Field<BTreeMap<String, Field<AssignmentPatch>>>>,
    pub models: BTreeMap<String, Field<ModelPatch>>,
    pub contexts: BTreeMap<String, Field<ContextPatch>>,
    pub role_overrides: BTreeMap<String, Field<AssignmentPatch>>,
    #[serde(default, skip_serializing_if = "Field::is_missing")]
    pub selection: Field<String>,
}
impl Config {
    pub fn empty() -> Self {
        Self {
            format: CONFIG_FORMAT.into(),
            revision: 1,
            roles: BTreeMap::new(),
            profiles: BTreeMap::new(),
            models: BTreeMap::new(),
            contexts: BTreeMap::new(),
            role_overrides: BTreeMap::new(),
            selection: Field::Missing,
        }
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = parse_bounded_json(bytes, config_limits())?;
        AgentRecordKind::Config.validate_payload(&value)?;
        let v: Self = serde_json::from_value(value)?;
        if v.format != CONFIG_FORMAT
            || v.revision == 0
            || v.roles.len() > MAX_ENTRIES
            || v.profiles.len() > MAX_ENTRIES
            || v.models.len() > MAX_ENTRIES
            || v.contexts.len() > MAX_ENTRIES
            || v.role_overrides.len() > 64
        {
            return Err(AgentError::Invalid(
                "config format/revision/inventory bound",
            ));
        }
        for k in v
            .roles
            .keys()
            .chain(v.profiles.keys())
            .chain(v.models.keys())
            .chain(v.contexts.keys())
            .chain(v.role_overrides.keys())
        {
            validate_identifier(k, "config ID")?;
        }
        if let Field::Set(name) = &v.selection {
            validate_identifier(name, "selection")?;
        }
        for p in v.profiles.values() {
            if let Field::Set(p) = p {
                if p.len() > MAX_ENTRIES {
                    return Err(AgentError::Invalid("profile role bound"));
                }
                for k in p.keys() {
                    validate_identifier(k, "profile role")?;
                }
            }
        }
        for r in v.roles.values() {
            if let Field::Set(r) = r {
                r.validate()?;
            }
        }
        Ok(v)
    }
    /// Canonical preference bytes, not the original source bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let b = canonical_json_bytes(self)?;
        Self::parse(&b)?;
        Ok(b)
    }
}
pub fn config_limits() -> JsonLimits {
    JsonLimits {
        max_bytes: MAX_CONFIG_BYTES,
        max_depth: 32,
        max_nodes: 200_000,
        max_string_bytes: 16_384,
        max_container_entries: 4096,
    }
}
pub fn ids(values: &[String]) -> Result<()> {
    if values.len() > MAX_ENTRIES {
        return Err(AgentError::Invalid("list bound"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for v in values {
        validate_identifier(v, "registered ID")?;
        if !seen.insert(v) {
            return Err(AgentError::Invalid("duplicate ID"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Installation,
    Repository,
    Mission,
    User,
    Session,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub layer: LayerKind,
    pub path: String,
    pub revision: u64,
    pub sha256: Digest,
    pub bytes: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub source: usize,
    pub pointer: String,
    /// Present for fields read from the separately hash-bound role definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<RawRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResolvedRole {
    pub definition_ref: RawRef,
    pub definition: RoleDefinition,
    pub assignment: Assignment,
    pub model: Model,
    pub context: Context,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub format: String,
    pub selected_profile: String,
    pub sources: Vec<Source>,
    pub origins: BTreeMap<String, Origin>,
    pub masks: BTreeMap<String, Origin>,
    pub roles: BTreeMap<String, ResolvedRole>,
    pub policy_bindings: Vec<RawRef>,
    pub admitted_policy_digest: Digest,
    pub diagnostics: Vec<String>,
    pub effective_digest: Digest,
}
impl Resolution {
    /// Digest excludes only the digest field itself, and binds origins/policy/sources.
    pub fn recompute_digest(&self) -> Result<Digest> {
        let mut value = serde_json::to_value(self)?;
        value
            .as_object_mut()
            .ok_or(AgentError::Invalid("resolution object"))?
            .remove("effective_digest");
        let bytes = critx_wire::canonical_value_bytes(&value)?;
        // Restore the omitted member's exact canonical byte cost for the limit.
        let digest_member =
            "\"effective_digest\":\"\"".len() + self.effective_digest.as_str().len() + 1;
        if bytes.len() + digest_member > MAX_SNAPSHOT_BYTES {
            return Err(AgentError::Invalid("snapshot byte bound"));
        }
        Ok(Digest::from_bytes(&bytes))
    }
}

/// Pinned source-owned schema bytes; no network schema lookup or authority.
pub const CONFIG_SCHEMA: &[u8] = include_bytes!("../../resources/native/agents/config.schema.json");
pub const ROLE_SCHEMA: &[u8] = include_bytes!("../../resources/native/agents/role.schema.json");
pub const RESOLUTION_SCHEMA: &[u8] =
    include_bytes!("../../resources/native/agents/resolution.schema.json");
pub fn schema_bindings() -> [(&'static str, Digest); 3] {
    [
        (CONFIG_FORMAT, Digest::from_bytes(CONFIG_SCHEMA)),
        ("critx-agent-role/1", Digest::from_bytes(ROLE_SCHEMA)),
        (RESOLUTION_FORMAT, Digest::from_bytes(RESOLUTION_SCHEMA)),
    ]
}

#[derive(Debug, Clone, Copy)]
pub enum AgentRecordKind {
    Config,
    Role,
    Resolution,
}
static NATIVE_SCHEMA_HASHES: std::sync::LazyLock<[critx_wire::Sha256Hex; 3]> =
    std::sync::LazyLock::new(|| {
        [
            critx_wire::sha256_hex(CONFIG_SCHEMA),
            critx_wire::sha256_hex(ROLE_SCHEMA),
            critx_wire::sha256_hex(RESOLUTION_SCHEMA),
        ]
    });
impl AgentRecordKind {
    pub fn schema(self) -> (&'static str, &'static [u8], Digest) {
        let (id, bytes) = match self {
            Self::Config => (CONFIG_FORMAT, CONFIG_SCHEMA),
            Self::Role => ("critx-agent-role/1", ROLE_SCHEMA),
            Self::Resolution => (RESOLUTION_FORMAT, RESOLUTION_SCHEMA),
        };
        (id, bytes, Digest::from_bytes(bytes))
    }
    pub fn native_spec<'a>(self, capabilities: &'a [&'a str]) -> critx_wire::NativeRecordSpec<'a> {
        let (index, kind, id, max_payload_bytes) = match self {
            Self::Config => (0, "agent_config", CONFIG_FORMAT, MAX_CONFIG_BYTES),
            Self::Role => (1, "agent_role", "critx-agent-role/1", MAX_CONFIG_BYTES),
            Self::Resolution => (2, "agent_resolution", RESOLUTION_FORMAT, MAX_SNAPSHOT_BYTES),
        };
        critx_wire::NativeRecordSpec {
            kind,
            schema_id: id,
            schema_sha256: &NATIVE_SCHEMA_HASHES[index],
            release: critx_wire::ReleaseBinding::Named("Hephaestus"),
            supported_capabilities: capabilities,
            max_payload_bytes,
        }
    }
    pub fn validate_payload(self, value: &serde_json::Value) -> Result<()> {
        let shape = match self {
            Self::Config => super::shapes::config_record,
            Self::Role => super::shapes::role_record,
            Self::Resolution => super::shapes::resolution_record,
        };
        if shape(value) {
            Ok(())
        } else {
            Err(AgentError::Invalid("closed agent shape violation"))
        }
    }
}

/// Structural native-v2 declaration reader, never native policy/authentication.
/// The caller chooses the kind/capabilities; input bytes cannot select a validator.
pub fn validate_agent_record(
    kind: AgentRecordKind,
    input: &[u8],
    capabilities: &[&str],
) -> Result<StructurallyValidatedNative> {
    let spec = kind.native_spec(capabilities);
    let limits = JsonLimits {
        max_bytes: spec.max_payload_bytes + critx_wire::MAX_NATIVE_HEADER_BYTES,
        max_depth: 34,
        max_nodes: 2_000_000,
        max_string_bytes: 16_384,
        max_container_entries: 100_000,
    };
    let envelope = critx_wire::decode_native_envelope(input, limits, spec)?;
    kind.validate_payload(&envelope.payload)?;
    if matches!(kind, AgentRecordKind::Resolution) {
        let declaration: Resolution = serde_json::from_value(envelope.payload.clone())?;
        if declaration.effective_digest != declaration.recompute_digest()? {
            return Err(AgentError::Invalid("resolution effective digest mismatch"));
        }
    }
    Ok(StructurallyValidatedNative {
        envelope,
        raw_sha256: Digest::from_bytes(input),
    })
}

#[derive(Debug)]
pub struct StructurallyValidatedNative {
    pub envelope: critx_wire::NativeEnvelope,
    pub raw_sha256: Digest,
}
