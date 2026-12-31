use crate::{CaptureRef, Error, MAX_CAPTURE_BYTES, Result, decode, encode, hash};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ScopeKind {
    Session(String),
    Mission(String),
}

/// Logical identity only. No host paths, process data or provider identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub installation: String,
    pub subject: ScopeKind,
}
impl Scope {
    pub fn validate(&self) -> Result<()> {
        critx_wire::validate_identifier(&self.installation, "installation")?;
        let (ScopeKind::Session(id) | ScopeKind::Mission(id)) = &self.subject;
        critx_wire::validate_identifier(id, "subject")?;
        Ok(())
    }
}

pub(crate) fn decode_messages(bytes: &[u8]) -> Result<Vec<Value>> {
    crate::bound("capture", "bytes", bytes.len(), MAX_CAPTURE_BYTES)?;
    let messages: Vec<Value> = decode(bytes, MAX_CAPTURE_BYTES)?;
    if messages.is_empty() || messages.iter().any(|m| !m.is_object()) || encode(&messages)? != bytes
    {
        return Err(Error::Capture);
    }
    Ok(messages)
}

/// Immutable canonical captured bytes. Construct only after host normalization.
#[derive(Clone, Debug)]
pub struct CanonicalCapture {
    bytes: Vec<u8>,
    messages: usize,
}
impl CanonicalCapture {
    /// Requires exact canonical bytes; does not silently rewrite supplied capture.
    pub fn from_canonical_json(bytes: Vec<u8>) -> Result<Self> {
        let messages = decode_messages(&bytes)?.len();
        Ok(Self { bytes, messages })
    }
    /// Canonicalizes a host-normalized message array before capture identity exists.
    pub fn from_messages(messages: &[Value]) -> Result<Self> {
        crate::check_limit("capture", "messages", messages.len(), 1..=10_000)?;
        if messages.iter().any(|message| !message.is_object()) {
            return Err(Error::Capture);
        }
        Self::from_canonical_json(encode(&messages)?)
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn message_count(&self) -> usize {
        self.messages
    }
    pub fn raw_sha256(&self) -> String {
        hash(&self.bytes)
    }
}

/// Curation is a separate immutable receipt. It cannot change capture objects.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurationReceipt {
    pub scope: Scope,
    pub capture: CaptureRef,
    pub excluded_messages: Vec<usize>,
    pub reason: String,
}
impl CurationReceipt {
    pub fn validate(&self) -> Result<()> {
        self.scope.validate()?;
        self.capture.validate_messages()?;
        critx_wire::validate_bounded_text(&self.reason, 1024, "curation reason")?;
        if self.reason.is_empty()
            || self.excluded_messages.len() > self.capture.messages
            || self.excluded_messages.windows(2).any(|v| v[0] >= v[1])
            || self
                .excluded_messages
                .last()
                .is_some_and(|n| *n >= self.capture.messages)
        {
            return Err(Error::Capture);
        }
        Ok(())
    }
    pub fn id(&self) -> Result<String> {
        self.validate()?;
        Ok(hash(&encode(self)?))
    }
}

/// Derived host-neutral view; raw capture identity and exclusion receipt stay explicit.
#[derive(Clone, Debug)]
pub struct Projection {
    pub capture: CaptureRef,
    pub receipt_id: Option<String>,
    pub messages: Vec<Value>,
}

/// Exact object spans in the authenticated canonical array, excluding separators.
pub(crate) fn message_ranges(bytes: &[u8], count: usize) -> Result<Vec<std::ops::Range<usize>>> {
    let messages = decode_messages(bytes)?;
    if messages.len() != count {
        return Err(Error::Integrity);
    }
    let mut offset = 1;
    messages
        .iter()
        .map(|message| {
            let start = offset;
            let end = start + encode(message)?.len();
            offset = end + 1;
            Ok(start..end)
        })
        .collect()
}
