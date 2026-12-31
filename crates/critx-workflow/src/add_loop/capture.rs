//! Shared capture boundaries for context export and ADD examination.
use super::{Result, Value};
use critx_wire::{Sha256Hex, sha256_hex, validate_identifier};
use serde::Deserialize;

pub(crate) const MAX_MANIFEST: u64 = 128 << 10;
pub(crate) const MAX_TOTAL: usize = 64 << 20;
const MAX_CAPTURE: usize = 8 << 20;
const CHUNK: usize = 256 << 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    format: String,
    origin: Origin,
    raw_sha256: Sha256Hex,
    pub(crate) bytes: usize,
    messages: u64,
    chunks: Vec<Chunk>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    installation: String,
    subject: Subject,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subject {
    kind: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    id: Sha256Hex,
    bytes: usize,
}

impl Manifest {
    pub(crate) fn decode(
        bytes: &[u8],
        id: &str,
        parse: impl FnOnce(&[u8]) -> Result<Value>,
    ) -> Result<Self> {
        if bytes.len() as u64 > MAX_MANIFEST || sha256_hex(bytes).as_str() != id {
            return Err("invalid capture manifest size or digest".into());
        }
        let doc = parse(bytes)?;
        // Serde also accepts positional structs. This wire format requires named fields.
        if !doc.get("origin").is_some_and(Value::is_object)
            || !doc.pointer("/origin/subject").is_some_and(Value::is_object)
            || !doc
                .get("chunks")
                .and_then(Value::as_array)
                .is_some_and(|c| c.iter().all(Value::is_object))
        {
            return Err("invalid capture manifest shape".into());
        }
        let manifest: Self = serde_json::from_value(doc)?;
        let origin = &manifest.origin;
        validate_identifier(&origin.installation, "installation")?;
        validate_identifier(&origin.subject.id, "subject")?;
        if !matches!(origin.subject.kind.as_str(), "mission" | "session") {
            return Err("invalid capture origin".into());
        }
        let count = manifest.chunks.len();
        let valid = match manifest.format.as_str() {
            "critx.context.capture/1" => {
                (1..=10_000).contains(&manifest.messages)
                    && manifest.bytes <= MAX_CAPTURE
                    && (1..=MAX_CAPTURE.div_ceil(CHUNK)).contains(&count)
            }
            "critx.context.observation-source/1" | "critx.context.pi-jsonl/1" => {
                manifest.messages == 0
                    && manifest.bytes <= MAX_TOTAL
                    && count == manifest.bytes.div_ceil(CHUNK)
            }
            _ => false,
        };
        if !valid
            || manifest.bytes == 0
            || manifest.chunks.iter().try_fold(0usize, |sum, c| {
                (1..=CHUNK)
                    .contains(&c.bytes)
                    .then(|| sum.checked_add(c.bytes))
                    .flatten()
            }) != Some(manifest.bytes)
        {
            return Err("invalid capture format, message count or chunk lengths".into());
        }
        Ok(manifest)
    }

    pub(crate) fn visit(
        &self,
        raw: &[u8],
        mut chunk: impl FnMut(&Sha256Hex, &[u8]) -> Result<()>,
    ) -> Result<()> {
        if raw.len() != self.bytes || sha256_hex(raw) != self.raw_sha256 {
            return Err("capture raw binding mismatch".into());
        }
        let mut offset = 0;
        for row in &self.chunks {
            // decode checked every length and the full sum before reading raw.
            let end = offset + row.bytes;
            let part = raw.get(offset..end).ok_or("invalid capture range")?;
            if sha256_hex(part) != row.id {
                return Err("capture chunk digest mismatch".into());
            }
            chunk(&row.id, part)?;
            offset = end;
        }
        Ok(())
    }
}
