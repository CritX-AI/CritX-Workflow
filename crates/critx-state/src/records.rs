//! Bounded native state data. Deserialization never authenticates a principal.
use critx_wire::{
    Digest, JsonLimits, Sha256Hex, WireError, canonical_json_bytes, parse_bounded_json, sha256_hex,
    validate_identifier, validate_reference,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_RECORD_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ENTITIES: usize = 4096;
pub const MAX_CONTENT_BYTES: usize = 1024 * 1024;
pub const STATE_SCHEMA_ID: &str = "critx-state/1";
pub const KNOWLEDGE_SCHEMA_ID: &str = "critx-knowledge/1";
pub const RECEIPT_SCHEMA_ID: &str = "critx-state-receipt/1";
pub const DISPATCH_SCHEMA_ID: &str = "critx-native-dispatch/1";
/// Exact carrier schema for the selected native review-model store, not another
/// reducer or an authority-bearing serialized capability.
pub const REVIEW_MODEL_SCHEMA: &[u8] =
    include_bytes!("../resources/native/review-model.schema.json");

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("record decoding: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("state payload shape at {0}")]
    Schema(String),
    #[error("invalid state: {0}")]
    Invalid(&'static str),
    #[error("requires_feature:multi-user")]
    RequiresMultiUser,
}
pub type Result<T> = std::result::Result<T, StateError>;

pub trait Record: Serialize + DeserializeOwned {
    fn validate(&self) -> Result<()>;
}
pub fn limits() -> JsonLimits {
    JsonLimits {
        max_bytes: MAX_RECORD_BYTES,
        max_depth: 32,
        max_nodes: 300_000,
        max_string_bytes: MAX_CONTENT_BYTES,
        max_container_entries: MAX_ENTITIES,
    }
}
pub fn decode<T: Record>(bytes: &[u8]) -> Result<T> {
    let value = parse_bounded_json(bytes, limits())?;
    reject_duplicate_sets(&value)?;
    let record: T = serde_json::from_value(value)?;
    record.validate()?;
    Ok(record)
}
pub fn encode<T: Record>(record: &T) -> Result<Vec<u8>> {
    record.validate()?;
    let bytes = canonical_json_bytes(record)?;
    // Apply the same aggregate ceilings on constructed and decoded records.
    parse_bounded_json(&bytes, limits())?;
    Ok(bytes)
}
pub fn binding<T: Record>(record: &T) -> Result<Digest> {
    Ok(Digest::from_bytes(&encode(record)?))
}
fn reject_duplicate_sets(value: &serde_json::Value) -> Result<()> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map {
                if matches!(key.as_str(), "roles" | "owners" | "allowed_entries")
                    && let Some(a) = v.as_array()
                {
                    let mut seen = BTreeSet::new();
                    for item in a {
                        if !seen.insert(canonical_json_bytes(item)?) {
                            return Err(StateError::Invalid("duplicate set member"));
                        }
                    }
                }
                reject_duplicate_sets(v)?;
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                reject_duplicate_sets(v)?;
            }
        }
        _ => (),
    }
    Ok(())
}
pub fn id(value: &str) -> Result<()> {
    validate_identifier(value, "state identifier")?;
    if value == "." || value == ".." {
        return Err(StateError::Invalid("unsafe identifier"));
    }
    Ok(())
}
pub fn text(value: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max || value.contains('\0') {
        return Err(StateError::Invalid("text bound"));
    }
    Ok(())
}
fn bounded(n: usize) -> Result<()> {
    if n > MAX_ENTITIES {
        Err(StateError::Invalid("entity bound"))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Human,
    Agent,
    Service,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    pub id: String,
    pub kind: PrincipalKind,
    /// Trusted enrollment correlation, not an account name. Native host verifies it.
    pub human: Option<String>,
    pub active: bool,
    pub generation: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Validity {
    pub not_before: u64,
    pub expires: u64,
    pub revoked: bool,
}
impl Validity {
    pub fn current(&self, now: u64) -> bool {
        !self.revoked && self.not_before <= now && now < self.expires
    }
    pub fn validate(&self) -> Result<()> {
        if self.not_before >= self.expires {
            Err(StateError::Invalid("validity window"))
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    pub principal: String,
    pub roles: BTreeSet<String>,
    pub validity: Validity,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub id: String,
    pub generation: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Subject {
    Principal(String),
    Role(String),
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Read,
    ArchiveRead,
    Curate,
    Purge,
    Restore,
    Review,
    DomainAccept,
    RequestExecution,
    ExternalOperation,
    Govern,
    Disclose,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Allow,
    Deny,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub mission: String,
    pub resource: String,
    pub action: Action,
    pub destination: Option<String>,
    pub artifact: Option<Digest>,
}
impl Scope {
    pub fn validate(&self) -> Result<()> {
        id(&self.mission)?;
        validate_reference(&self.resource, "resource")?;
        if let Some(s) = &self.destination {
            validate_reference(s, "destination")?;
        }
        if self.action == Action::ExternalOperation
            && (self.destination.is_none() || self.artifact.is_none())
        {
            return Err(StateError::Invalid(
                "external scope must bind destination and artifact",
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: String,
    pub issuer: String,
    pub subject: Subject,
    pub scope: Scope,
    pub effect: Effect,
    pub validity: Validity,
    pub policy_generation: u64,
    pub entity_generation: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DecisionBinding {
    pub mission_revision: u64,
    pub artifact: Digest,
    pub action: Action,
    pub destination: Option<String>,
    pub policy_generation: u64,
    pub entity_generation: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selector {
    Principal { id: String },
    Role { id: String, distinct_humans: u16 },
    All { clauses: Vec<Selector> },
    Any { clauses: Vec<Selector> },
}
impl Selector {
    pub fn validate(&self, team: bool, depth: usize) -> Result<()> {
        if depth > 8 {
            return Err(StateError::Invalid("gate depth"));
        }
        match self {
            Self::Principal { id: value } => id(value),
            Self::Role {
                id: value,
                distinct_humans,
            } => {
                if !team {
                    return Err(StateError::RequiresMultiUser);
                }
                id(value)?;
                if *distinct_humans == 0 {
                    return Err(StateError::Invalid("zero quorum"));
                }
                Ok(())
            }
            Self::All { clauses } | Self::Any { clauses } => {
                if !team {
                    return Err(StateError::RequiresMultiUser);
                }
                if clauses.is_empty() || clauses.len() > 32 {
                    return Err(StateError::Invalid("gate clauses"));
                }
                for c in clauses {
                    c.validate(team, depth + 1)?;
                }
                Ok(())
            }
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub id: String,
    pub selector: Selector,
    pub binding: DecisionBinding,
    pub author: String,
    pub separate_author: bool,
    pub require_ai_evidence: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Vote {
    pub principal: String,
    pub binding: DecisionBinding,
    pub validity: Validity,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Mission {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub team: bool,
    pub policy_generation: u64,
    pub entity_generation: u64,
    pub principals: BTreeMap<String, Principal>,
    pub roles: BTreeMap<String, Role>,
    pub memberships: BTreeMap<String, Membership>,
    pub grants: BTreeMap<String, Grant>,
    pub gates: BTreeMap<String, Gate>,
}
impl Mission {
    pub fn owners(&self, now: u64) -> impl Iterator<Item = &Principal> {
        self.principals.values().filter(move |p| {
            p.active
                && p.kind == PrincipalKind::Human
                && p.human.is_some()
                && self
                    .memberships
                    .get(&p.id)
                    .is_some_and(|m| m.validity.current(now) && m.roles.contains("owner"))
        })
    }
    pub fn validate_at(&self, now: u64, multi_user: bool) -> Result<()> {
        self.validate()?;
        if self.team && !multi_user {
            return Err(StateError::RequiresMultiUser);
        }
        let owners = self.owners(now).count();
        if !self
            .owners(now)
            .any(|p| self.memberships[&p.id].validity.expires == u64::MAX)
        {
            return Err(StateError::Invalid("last durable human owner"));
        }
        if !self.team
            && (owners != 1
                || self
                    .principals
                    .values()
                    .filter(|p| p.active && p.kind == PrincipalKind::Human)
                    .count()
                    != 1
                || self.roles.len() != 1
                || !self.roles.contains_key("owner"))
        {
            return Err(StateError::RequiresMultiUser);
        }
        Ok(())
    }
}
impl Record for Mission {
    fn validate(&self) -> Result<()> {
        if self.format != STATE_SCHEMA_ID || self.revision == 0 {
            return Err(StateError::Invalid("state format/revision"));
        }
        id(&self.id)?;
        for n in [
            self.principals.len(),
            self.roles.len(),
            self.memberships.len(),
            self.grants.len(),
            self.gates.len(),
        ] {
            bounded(n)?;
        }
        for (k, p) in &self.principals {
            id(k)?;
            if k != &p.id {
                return Err(StateError::Invalid("principal key"));
            }
            if let Some(h) = &p.human {
                id(h)?;
            }
            if (p.kind == PrincipalKind::Human) != p.human.is_some() {
                return Err(StateError::Invalid("human enrollment correlation"));
            }
        }
        for (k, r) in &self.roles {
            id(k)?;
            if k != &r.id {
                return Err(StateError::Invalid("role key"));
            }
        }
        for (k, m) in &self.memberships {
            if k != &m.principal || !self.principals.contains_key(k) {
                return Err(StateError::Invalid("membership principal"));
            }
            m.validity.validate()?;
            bounded(m.roles.len())?;
            for role in &m.roles {
                if !self.roles.contains_key(role) {
                    return Err(StateError::Invalid("unknown role"));
                }
            }
            if self.principals[k].kind != PrincipalKind::Human && !m.roles.is_empty() {
                return Err(StateError::Invalid("delegates cannot hold human roles"));
            }
        }
        let owners = self
            .principals
            .values()
            .filter(|p| {
                p.active
                    && p.kind == PrincipalKind::Human
                    && self.memberships.get(&p.id).is_some_and(|m| {
                        !m.validity.revoked
                            && m.validity.expires == u64::MAX
                            && m.roles.contains("owner")
                    })
            })
            .count();
        if owners == 0 {
            return Err(StateError::Invalid("last human owner"));
        }
        if !self.team
            && (owners != 1
                || self
                    .principals
                    .values()
                    .filter(|p| p.active && p.kind == PrincipalKind::Human)
                    .count()
                    != 1
                || self.roles.len() != 1
                || !self.roles.contains_key("owner"))
        {
            return Err(StateError::RequiresMultiUser);
        }
        for (k, g) in &self.grants {
            id(k)?;
            if k != &g.id || !self.principals.contains_key(&g.issuer) {
                return Err(StateError::Invalid("grant identity"));
            }
            match &g.subject {
                Subject::Principal(p) => {
                    if !self.principals.contains_key(p) {
                        return Err(StateError::Invalid("grant principal"));
                    }
                }
                Subject::Role(r) => {
                    if !self.team || !self.roles.contains_key(r) {
                        return Err(StateError::RequiresMultiUser);
                    }
                }
            }
            g.validity.validate()?;
            g.scope.validate()?;
            if g.scope.mission != self.id {
                return Err(StateError::Invalid("grant mission"));
            }
        }
        fn known(s: &Selector, m: &Mission) -> bool {
            match s {
                Selector::Principal { id } => m
                    .principals
                    .get(id)
                    .is_some_and(|p| p.kind == PrincipalKind::Human),
                Selector::Role { id, .. } => m.roles.contains_key(id),
                Selector::All { clauses } | Selector::Any { clauses } => {
                    clauses.iter().all(|s| known(s, m))
                }
            }
        }
        for (k, g) in &self.gates {
            id(k)?;
            g.selector.validate(self.team, 0)?;
            if k != &g.id
                || !self.principals.contains_key(&g.author)
                || !known(&g.selector, self)
                || g.binding.mission_revision > self.revision
                || g.binding.policy_generation > self.policy_generation
                || g.binding.entity_generation > self.entity_generation
            {
                return Err(StateError::Invalid("gate identity/binding"));
            }
            if let Some(destination) = &g.binding.destination {
                validate_reference(destination, "gate destination")?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeKind {
    Observation,
    Convention,
    Question,
    DecisionReference,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    Repository,
    Restricted,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    Held { digest: Digest },
    External { reference: String, digest: Digest },
}
impl Body {
    pub fn digest(&self) -> &Digest {
        match self {
            Self::Held { digest } | Self::External { digest, .. } => digest,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub reference: String,
    pub digest: Digest,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub revision: u64,
    pub parents: Vec<Digest>,
    pub kind: KnowledgeKind,
    pub title: String,
    pub author: String,
    pub created: u64,
    pub changed: u64,
    pub sources: Vec<Source>,
    pub sensitivity: Sensitivity,
    pub validity: Validity,
    pub body: Body,
    pub supersedes: Option<Digest>,
    pub restored_from: Option<Digest>,
}
impl Record for Entry {
    fn validate(&self) -> Result<()> {
        id(&self.id)?;
        id(&self.author)?;
        text(&self.title, 512)?;
        if self.revision == 0
            || self.created > self.changed
            || self.parents.len() > 8
            || self.sources.len() > 256
        {
            return Err(StateError::Invalid("entry bounds"));
        }
        if self.parents.iter().collect::<BTreeSet<_>>().len() != self.parents.len() {
            return Err(StateError::Invalid("duplicate revision parent"));
        }
        self.validity.validate()?;
        for s in &self.sources {
            validate_reference(&s.reference, "source")?;
        }
        if let Body::External { reference, .. } = &self.body {
            validate_reference(reference, "external reference")?;
        }
        if self.sensitivity == Sensitivity::Restricted && matches!(self.body, Body::Held { .. }) {
            return Err(StateError::Invalid(
                "restricted originals must remain external",
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tombstone {
    pub entry: String,
    pub revision: u64,
    pub prior: Digest,
    pub archive: Digest,
    pub actor: String,
    pub reason: String,
    pub time: u64,
    pub policy_generation: u64,
    pub request: String,
}
impl Record for Tombstone {
    fn validate(&self) -> Result<()> {
        id(&self.entry)?;
        id(&self.actor)?;
        id(&self.request)?;
        text(&self.reason, 2048)?;
        if self.revision == 0 {
            return Err(StateError::Invalid("tombstone revision"));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeSnapshot {
    pub format: String,
    pub store: String,
    pub mission: String,
    pub revision: u64,
    pub parent: Option<Digest>,
    pub owners: BTreeSet<String>,
    pub policy_generation: u64,
    pub tombstone_generation: u64,
    pub active: BTreeMap<String, Digest>,
    pub tombstones: BTreeMap<String, Tombstone>,
    pub restored: BTreeMap<String, Digest>,
    pub indexed: bool,
    pub readonly_history: bool,
}
impl Record for KnowledgeSnapshot {
    fn validate(&self) -> Result<()> {
        if self.format != KNOWLEDGE_SCHEMA_ID || self.revision == 0 || self.owners.is_empty() {
            return Err(StateError::Invalid("knowledge format/owner/revision"));
        }
        id(&self.store)?;
        id(&self.mission)?;
        for o in &self.owners {
            id(o)?;
        }
        bounded(self.active.len())?;
        bounded(self.tombstones.len())?;
        bounded(self.restored.len())?;
        for k in self.active.keys() {
            id(k)?;
            if let Some(t) = self.tombstones.get(k)
                && self.restored.get(k) != Some(&binding(t)?)
            {
                return Err(StateError::Invalid(
                    "tombstone suppresses stale active entry",
                ));
            }
        }
        for (k, t) in &self.tombstones {
            if k != &t.entry {
                return Err(StateError::Invalid("tombstone key"));
            }
            t.validate()?;
        }
        if (self.revision == 1) != self.parent.is_none() {
            return Err(StateError::Invalid("snapshot parent lineage"));
        }
        for (k, d) in &self.restored {
            if !self.active.contains_key(k)
                || self.tombstones.get(k).map(binding).transpose()?.as_ref() != Some(d)
            {
                return Err(StateError::Invalid("restore receipt binding"));
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub revision: u64,
    pub digest: Digest,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub format: String,
    pub store: String,
    pub request: String,
    pub binding: Digest,
    pub previous: Option<Head>,
    pub head: Head,
}
impl Record for Receipt {
    fn validate(&self) -> Result<()> {
        let expected = match &self.previous {
            None => Some(1),
            Some(h) => h.revision.checked_add(1),
        };
        if self.format != RECEIPT_SCHEMA_ID || Some(self.head.revision) != expected {
            return Err(StateError::Invalid("receipt lineage"));
        }
        id(&self.store)?;
        id(&self.request)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum AttachmentMode {
    Pinned { snapshot: Digest },
    Live,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub store: String,
    pub owner: String,
    pub mode: AttachmentMode,
    pub required: bool,
    pub allowed_entries: BTreeSet<String>,
    pub read: bool,
    pub write: bool,
    pub disclose: bool,
}
impl Record for Attachment {
    fn validate(&self) -> Result<()> {
        id(&self.store)?;
        id(&self.owner)?;
        bounded(self.allowed_entries.len())?;
        for e in &self.allowed_entries {
            id(e)?;
        }
        Ok(())
    }
}
impl Attachment {
    /// Session selection can narrow a host/mission attachment, never widen it.
    pub fn constrain_to(&self, ceiling: &Self) -> Result<()> {
        self.validate()?;
        ceiling.validate()?;
        let mode = match (&self.mode, &ceiling.mode) {
            (_, AttachmentMode::Live) => true,
            (AttachmentMode::Pinned { snapshot: a }, AttachmentMode::Pinned { snapshot: b }) => {
                a == b
            }
            _ => false,
        };
        if self.store != ceiling.store
            || self.owner != ceiling.owner
            || !mode
            || !self.allowed_entries.is_subset(&ceiling.allowed_entries)
            || (self.read && !ceiling.read)
            || (self.write && !ceiling.write)
            || (self.disclose && !ceiling.disclose)
            || (ceiling.required && !self.required)
        {
            return Err(StateError::Invalid(
                "attachment exceeds host/mission ceiling",
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy)]
pub enum StateRecordKind {
    Mission,
    Knowledge,
    Receipt,
    Entry,
    Attachment,
    Review,
    Manifest,
    Archive,
    Execution,
    ExecutionManifest,
    EffectObservation,
    Dispatch,
}
impl StateRecordKind {
    pub const ALL: [Self; 12] = [
        Self::Mission,
        Self::Knowledge,
        Self::Receipt,
        Self::Entry,
        Self::Attachment,
        Self::Review,
        Self::Manifest,
        Self::Archive,
        Self::Execution,
        Self::ExecutionManifest,
        Self::EffectObservation,
        Self::Dispatch,
    ];
    pub fn index(self) -> usize {
        match self {
            Self::Mission => 0,
            Self::Knowledge => 1,
            Self::Receipt => 2,
            Self::Entry => 3,
            Self::Attachment => 4,
            Self::Review => 5,
            Self::Manifest => 6,
            Self::Archive => 7,
            Self::Execution => 8,
            Self::ExecutionManifest => 9,
            Self::EffectObservation => 10,
            Self::Dispatch => 11,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Mission => STATE_SCHEMA_ID,
            Self::Knowledge => KNOWLEDGE_SCHEMA_ID,
            Self::Receipt => RECEIPT_SCHEMA_ID,
            Self::Entry => "critx-knowledge-entry/1",
            Self::Attachment => "critx-knowledge-attachment/1",
            Self::Review => "critx-native-review-state/2",
            Self::Manifest => "critx-state-store/2",
            Self::Archive => "critx-knowledge-archive/1",
            Self::Execution => crate::ledger::FORMAT,
            Self::ExecutionManifest => "critx-execution-store/2",
            Self::EffectObservation => crate::ledger::effect::FORMAT,
            Self::Dispatch => DISPATCH_SCHEMA_ID,
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Self::Mission => "mission_state",
            Self::Knowledge => "knowledge_snapshot",
            Self::Receipt => "state_receipt",
            Self::Entry => "knowledge_entry",
            Self::Attachment => "knowledge_attachment",
            Self::Review => "native_review_state",
            Self::Manifest => "state_store",
            Self::Archive => "knowledge_archive",
            Self::Execution => "execution_ledger",
            Self::ExecutionManifest => "execution_store",
            Self::EffectObservation => "effect_observation",
            Self::Dispatch => "native_dispatch",
        }
    }
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Mission => include_bytes!("../resources/native/state/mission.schema.json"),
            Self::Knowledge => include_bytes!("../resources/native/state/knowledge.schema.json"),
            Self::Receipt => include_bytes!("../resources/native/state/receipt.schema.json"),
            Self::Entry => include_bytes!("../resources/native/state/entry.schema.json"),
            Self::Attachment => include_bytes!("../resources/native/state/attachment.schema.json"),
            Self::Review => include_bytes!("../resources/native/state/review.schema.json"),
            Self::Manifest => include_bytes!("../resources/native/state/manifest.schema.json"),
            Self::Archive => include_bytes!("../resources/native/state/archive.schema.json"),
            Self::Execution => include_bytes!("../resources/native/state/execution.schema.json"),
            Self::ExecutionManifest => {
                include_bytes!("../resources/native/state/execution-manifest.schema.json")
            }
            Self::EffectObservation => {
                include_bytes!("../resources/native/state/effect-observation.schema.json")
            }
            Self::Dispatch => include_bytes!("../resources/native/state/dispatch.schema.json"),
        }
    }
    pub fn sha256(self) -> Sha256Hex {
        sha256_hex(self.bytes())
    }
}

pub fn validate_state_payload(kind: StateRecordKind, bytes: &[u8]) -> Result<()> {
    let value = parse_bounded_json(bytes, limits())?;
    validate_state_value(kind, value)
}
fn validate_state_value(kind: StateRecordKind, value: serde_json::Value) -> Result<()> {
    if !matches!(kind, StateRecordKind::Dispatch) {
        reject_duplicate_sets(&value)?;
    }
    match kind {
        StateRecordKind::Archive => crate::native_shape::archive_record(&value),
        StateRecordKind::Dispatch => crate::native_shape::dispatch_record(&value),
        StateRecordKind::Attachment => crate::native_shape::attachment_record(&value),
        StateRecordKind::EffectObservation => {
            crate::native_shape::effect_observation_record(&value)
        }
        StateRecordKind::Entry => crate::native_shape::entry(&value),
        StateRecordKind::ExecutionManifest => {
            crate::native_shape::execution_manifest_record(&value)
        }
        StateRecordKind::Execution => crate::native_shape::execution_record(&value),
        StateRecordKind::Knowledge => crate::native_shape::knowledge_record(&value),
        StateRecordKind::Manifest => crate::native_shape::manifest_record(&value),
        StateRecordKind::Mission => crate::native_shape::mission_record(&value),
        StateRecordKind::Receipt => crate::native_shape::receipt_record(&value),
        StateRecordKind::Review => crate::native_shape::review_record(&value),
    }
    .map_err(StateError::Schema)?;
    fn typed<T: Record>(v: serde_json::Value) -> Result<()> {
        let r: T = serde_json::from_value(v)?;
        r.validate()
    }
    match kind {
        StateRecordKind::Mission => typed::<Mission>(value),
        // A dispatch is data; admission additionally validates it against its original views.
        StateRecordKind::Dispatch => Ok(()),
        StateRecordKind::Knowledge => typed::<KnowledgeSnapshot>(value),
        StateRecordKind::Receipt => typed::<Receipt>(value),
        StateRecordKind::Entry => typed::<Entry>(value),
        StateRecordKind::Attachment => typed::<Attachment>(value),
        StateRecordKind::Review => typed::<ReviewState>(value),
        StateRecordKind::Manifest => typed::<StoreManifest>(value),
        StateRecordKind::Archive => typed::<ArchiveBundle>(value),
        StateRecordKind::Execution => typed::<crate::ledger::LedgerSnapshot>(value),
        StateRecordKind::ExecutionManifest => typed::<StoreManifest>(value),
        StateRecordKind::EffectObservation => {
            typed::<crate::ledger::effect::EffectObservation>(value)
        }
    }
}
/// Validate a caller-selected critx-native/2 envelope. No identity/authority is inferred.
pub fn validate_state_record(
    kind: StateRecordKind,
    bytes: &[u8],
    capabilities: &[&str],
) -> Result<crate::native::StructurallyValidatedNative> {
    let sha = kind.sha256();
    let mut profile = limits();
    profile.max_bytes += critx_wire::MAX_NATIVE_HEADER_BYTES;
    let envelope = critx_wire::decode_native_envelope(
        bytes,
        profile,
        critx_wire::NativeRecordSpec {
            kind: kind.kind(),
            schema_id: kind.id(),
            schema_sha256: &sha,
            release: critx_wire::ReleaseBinding::Named("Hephaestus"),
            supported_capabilities: capabilities,
            max_payload_bytes: MAX_RECORD_BYTES,
        },
    )?;
    validate_state_value(kind, envelope.payload.clone())?;
    Ok(crate::native::StructurallyValidatedNative {
        envelope,
        raw_sha256: Digest::from_bytes(bytes),
    })
}

/// Native review persistence records a declaration decision, never a human vote,
/// domain acceptance, risk satisfaction or external-action authorization.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecision {
    pub request: String,
    pub actor: String,
    pub kind: String,
    pub record: Digest,
    pub binding: DecisionBinding,
    pub context: BTreeMap<String, Digest>,
    pub evaluator: Digest,
    pub configuration: Digest,
    pub admitted: u64,
    pub expires: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewState {
    pub format: String,
    pub id: String,
    pub revision: u64,
    pub parent: Option<Digest>,
    pub policy_generation: u64,
    pub entity_generation: u64,
    pub decisions: BTreeMap<String, ReviewDecision>,
}
impl Record for ReviewState {
    fn validate(&self) -> Result<()> {
        if self.format != "critx-native-review-state/2"
            || self.revision == 0
            || (self.revision == 1) != self.parent.is_none()
        {
            return Err(StateError::Invalid("review state lineage/format"));
        }
        id(&self.id)?;
        bounded(self.decisions.len())?;
        for (k, d) in &self.decisions {
            id(k)?;
            id(&d.actor)?;
            if k != &d.request
                || d.kind != critx_protocol::review::FORMAT
                || d.admitted >= d.expires
                || d.context.len() > 16
                || d.binding.action != Action::Review
            {
                return Err(StateError::Invalid("review decision binding"));
            }
            for k in d.context.keys() {
                id(k)?;
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveBundle {
    pub format: String,
    pub entry: String,
    pub revisions: BTreeMap<Digest, Entry>,
    pub content: BTreeMap<Digest, String>,
    pub restricted: bool,
}
impl Record for ArchiveBundle {
    fn validate(&self) -> Result<()> {
        if self.format != "critx-knowledge-archive/1"
            || self.revisions.is_empty()
            || self.revisions.len() > MAX_ENTITIES
            || self.content.len() > MAX_ENTITIES
        {
            return Err(StateError::Invalid("archive bounds/format"));
        }
        id(&self.entry)?;
        for (d, e) in &self.revisions {
            e.validate()?;
            if e.id != self.entry || binding(e)? != *d {
                return Err(StateError::Invalid("archive entry binding"));
            }
            if !self.content.contains_key(e.body.digest()) {
                return Err(StateError::Invalid("missing archived body"));
            }
        }
        let restricted = self.revisions.values().any(|e| {
            e.sensitivity == Sensitivity::Restricted || matches!(e.body, Body::External { .. })
        });
        if self.restricted != restricted
            || self
                .revisions
                .values()
                .any(|e| e.parents.iter().any(|p| !self.revisions.contains_key(p)))
        {
            return Err(StateError::Invalid("archive sensitivity/lineage"));
        }
        for (d, s) in &self.content {
            if s.len() > MAX_CONTENT_BYTES || Digest::from_bytes(s.as_bytes()) != *d {
                return Err(StateError::Invalid("archive content digest/bound"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StorePolicyBinding {
    pub generation: u64,
    pub mission: Option<String>,
    pub mission_state: Option<Digest>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StoreManifest {
    pub format: String,
    pub store: String,
    pub owners: BTreeSet<String>,
    pub policy: StorePolicyBinding,
    pub schema: critx_wire::SchemaBinding,
    pub active_snapshot: Option<Head>,
    pub manifest: Option<Digest>,
}
impl Record for StoreManifest {
    fn validate(&self) -> Result<()> {
        id(&self.store)?;
        if let Some(mission) = &self.policy.mission {
            id(mission)?;
        }
        bounded(self.owners.len())?;
        for owner in &self.owners {
            id(owner)?;
        }
        let supported = match self.format.as_str() {
            "critx-state-store/2" => {
                [
                    StateRecordKind::Mission,
                    StateRecordKind::Knowledge,
                    StateRecordKind::Review,
                ]
                .into_iter()
                .any(|kind| self.schema.id == kind.id() && self.schema.sha256 == kind.sha256())
                    || (self.schema.id == "critx-native-review-model/1"
                        && self.schema.sha256 == sha256_hex(REVIEW_MODEL_SCHEMA))
            }
            "critx-execution-store/2" => {
                self.schema.id == StateRecordKind::Execution.id()
                    && self.schema.sha256 == StateRecordKind::Execution.sha256()
            }
            crate::progress::STORE_FORMAT => {
                self.schema == crate::progress::ProgressRecordKind::ReceiverState.schema_binding()
            }
            _ => false,
        };
        if !supported {
            return Err(StateError::Invalid("manifest pinned schema"));
        }
        match (&self.active_snapshot, &self.manifest) {
            (None, None) => {
                if !self.owners.is_empty()
                    || self.policy.mission_state.is_some()
                    || self.policy.mission.is_some()
                {
                    return Err(StateError::Invalid("uninitialized manifest"));
                }
            }
            (Some(h), Some(d)) => {
                if h.revision == 0
                    || &h.digest != d
                    || self.owners.is_empty()
                    || self.policy.mission_state.is_none()
                    || self.policy.mission.is_none()
                {
                    return Err(StateError::Invalid("manifest head/owners/policy"));
                }
            }
            _ => return Err(StateError::Invalid("manifest head binding")),
        }
        Ok(())
    }
}
