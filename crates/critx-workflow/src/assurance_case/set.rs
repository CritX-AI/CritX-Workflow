//! Develop related cases without changing the selected files. Set keys and
//! evidence resolution share the directory containing the descriptor.

use super::{
    ByteSource, CaseDocument, Checked, MAX_DOCUMENT_BYTES, MAX_EVIDENCE_BYTES, RepositoryRoot,
    ToolingError, directory_of, element_id, key_text, next_revision, parse_unique_json, pretty,
    reject, sha256_digest, validate_with,
};
use crate::lifecycle::folded;
use critx_wire::{Key, Sha256Hex, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[cfg(feature = "graph")]
pub(crate) mod add;
mod graph;

/// Closed descriptor of exact /2 originals.
pub const FORMAT: &str = "critx.assurance-set/1";
/// Bind reviewed successors to an exact predecessor set.
pub const REFRESH_FORMAT: &str = "critx.assurance-set-refresh/1";
const MAX_CASES: usize = 32;
const MAX_TOTAL: usize = 16 * MAX_DOCUMENT_BYTES;
const MAX_ELEMENTS: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    format: String,
    root: String,
    cases: Vec<Member>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Member {
    id: String,
    key: Key,
    byte_len: usize,
    sha256: Sha256Hex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Refresh {
    format: String,
    set: Key,
    sha256: Sha256Hex,
    revisions: Vec<Member>,
}

// Serde also accepts positional structs and treats null as a missing Option.
// Check the JSON shapes before those distinctions are lost. The wire reader
// bounds nesting; the typed records below still own field names and types.
fn object_shape(value: &Value) -> bool {
    let Value::Object(fields) = value else {
        return false;
    };
    fields.iter().all(|(name, value)| match value {
        Value::Array(items) => {
            matches!(
                name.as_str(),
                "cases" | "revisions" | "modules" | "nodes" | "links" | "cites"
            ) && items.iter().all(object_shape)
        }
        Value::Object(revision) if name == "revision" => {
            revision.contains_key("predecessor_sha256") && object_shape(value)
        }
        Value::Object(_) => {
            matches!(
                name.as_str(),
                "case" | "authority_boundary" | "away" | "evidence" | "claim_point"
            ) && object_shape(value)
        }
        Value::Null => name == "predecessor_sha256",
        _ => true,
    })
}

pub(super) fn object(bytes: &[u8], place: &str) -> Result<Value, ToolingError> {
    let value = parse_unique_json(bytes)
        .map_err(|_wire| reject(place, "expected bounded JSON without duplicate keys"))?;
    if !object_shape(&value) {
        return Err(reject(
            place,
            "use named JSON objects and omit absent fields; only predecessor_sha256 may be null",
        ));
    }
    Ok(value)
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], place: &str) -> Result<T, ToolingError> {
    serde_json::from_value(object(bytes, place)?)
        .map_err(|_schema| reject(place, "document does not match its closed format"))
}

pub(super) fn portable(key: &Key) -> Result<(), ToolingError> {
    key.check_destination()
        .map_err(|_destination| reject(key.as_str(), "use a portable, non-reserved logical key"))
}

impl Descriptor {
    fn validate(&self) -> Result<(), ToolingError> {
        if self.format != FORMAT || !(1..=MAX_CASES).contains(&self.cases.len()) {
            return Err(reject(
                "assurance_set",
                "expected critx.assurance-set/1 with 1..32 cases",
            ));
        }
        let mut ids = BTreeSet::new();
        let mut keys = BTreeMap::new();
        let mut total = 0;
        for member in &self.cases {
            let id = member.id.as_str();
            element_id(id, "assurance_set.cases.id")?;
            if !id.starts_with(|c: char| c.is_ascii_alphabetic()) || !ids.insert(id) {
                return Err(reject(
                    "assurance_set.cases.id",
                    "use distinct case IDs beginning with an ASCII letter",
                ));
            }
            portable(&member.key)?;
            // Directory spellings must agree even when the file names differ.
            let key = member.key.as_str();
            let mut parent = 0;
            let mut parts = key.split('/').peekable();
            while let Some(part) = parts.next() {
                let directory = parts.peek().is_some();
                let next = keys.len() + 1;
                let entry = keys
                    .entry((parent, folded(part)))
                    .or_insert((next, part, directory));
                if entry.1 != part || entry.2 != directory || (!directory && entry.0 != next) {
                    return Err(reject(key, "duplicate or aliased member key"));
                }
                parent = entry.0;
            }
            if member.byte_len > MAX_DOCUMENT_BYTES || member.byte_len > MAX_TOTAL - total {
                return Err(reject(
                    key,
                    "case exceeds 1 MiB or set exceeds 16 MiB of cases",
                ));
            }
            total += member.byte_len;
        }
        if !ids.contains(self.root.as_str()) {
            return Err(reject("assurance_set.root", "select a declared root case"));
        }
        Ok(())
    }
}

/// Show only relationships stated by exact retained members, without
/// evaluating the set or looking up originals outside the selected package.
#[cfg(feature = "review")]
pub(super) fn overview(
    input: &Path,
    bytes: &[u8],
    lookup: &dyn Fn(&Key) -> Option<Vec<u8>>,
) -> Result<Value, ToolingError> {
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(reject("assurance_set", "keep the descriptor within 1 MiB"));
    }
    let set: Descriptor = decode(bytes, "assurance_set")?;
    set.validate()?;
    let base = directory_of(input);
    let mut rows = Vec::new();
    let mut links = Vec::new();
    for member in &set.cases {
        let path = base.join(member.key.as_str());
        let key = Key::parse(&key_text(&path).replace('\\', "/"))
            .map_err(|_error| reject("assurance_set", "invalid member key"))?;
        let mut row =
            json!({"id":member.id,"key":key,"byte_len":member.byte_len,"sha256":member.sha256});
        if let Some(body) = lookup(&key)
            && body.len() == member.byte_len
            && sha256_hex(&body) == member.sha256
        {
            let document: CaseDocument = decode(&body, key.as_str())?;
            if document.format != super::FORMAT || document.case.id != member.id {
                return Err(reject("assurance_set", "member format or ID differs"));
            }
            let fields = row
                .as_object_mut()
                .ok_or_else(|| reject("assurance_set", "missing member"))?;
            fields.insert("root_goal".into(), json!(document.case.root_goal));
            fields.insert(
                "authority_boundary".into(),
                json!(document.authority_boundary),
            );
            for node in document.nodes {
                if let Some(away) = node.away {
                    if links.len() >= MAX_ELEMENTS {
                        return Err(reject("assurance_set", "too many links"));
                    }
                    links.push(json!({"case":member.id,"id":node.id,"kind":node.kind,"module":away.module,"goal":away.goal}));
                }
            }
        }
        rows.push(row);
    }
    Ok(json!({"format":FORMAT,"cases":rows,"root":set.root,"links":links}))
}

fn descriptor(
    root: &RepositoryRoot,
    input: &Path,
) -> Result<(RepositoryRoot, Descriptor, Sha256Hex), ToolingError> {
    let (path, bytes) = root.read(input, MAX_DOCUMENT_BYTES)?;
    let descriptor: Descriptor = decode(&bytes, "assurance_set")?;
    descriptor.validate()?;
    let base = RepositoryRoot::open_absolute(&directory_of(&path))?;
    Ok((base, descriptor, sha256_hex(&bytes)))
}

struct Case {
    checked: Checked,
    // Indexed by the citing node, not by file: two claims can cite the same bytes.
    stale: BTreeMap<String, Vec<Value>>,
}

type Cases = BTreeMap<String, Case>;

#[derive(Default)]
pub(super) struct EvidenceFiles {
    files: BTreeMap<PathBuf, Option<(String, usize)>>,
    total: u64,
}

impl EvidenceFiles {
    pub(super) fn read(
        &mut self,
        root: &dyn ByteSource,
        key: &Path,
    ) -> Result<Option<(&str, usize)>, ToolingError> {
        use std::collections::btree_map::Entry;
        let count = self.files.len();
        let item = match self.files.entry(key.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let name = key_text(key);
                portable(
                    &Key::parse(&name).map_err(|_key| reject(&name, "invalid evidence key"))?,
                )?;
                let limits = critx_wire::Limits::default().artifacts;
                if count >= 65_536 {
                    return Err(reject(name, "more than 65536 evidence files"));
                }
                let remaining = limits.max_total_bytes.saturating_sub(self.total);
                let maximum = usize::try_from(remaining.min(MAX_EVIDENCE_BYTES as u64))
                    .unwrap_or(MAX_EVIDENCE_BYTES);
                let value = match root.read(key, maximum) {
                    Ok((_, bytes)) => {
                        self.total += bytes.len() as u64;
                        Some((sha256_digest(&bytes).to_string(), bytes.len()))
                    }
                    Err(error) if error.is_missing_artifact() => None,
                    Err(error) => return Err(error),
                };
                entry.insert(value)
            }
        };
        Ok(item.as_ref().map(|(sha, len)| (sha.as_str(), *len)))
    }
}

fn load_cases(
    root: &dyn ByteSource,
    set: &Descriptor,
    planning: bool,
) -> Result<Cases, ToolingError> {
    let mut cases = Cases::new();
    let mut files = EvidenceFiles::default();
    let (mut nodes, mut links) = (0, 0);
    for member in &set.cases {
        let key = Path::new(member.key.as_str());
        let (_, bytes) = root.read(key, MAX_DOCUMENT_BYTES)?;
        if bytes.len() != member.byte_len || sha256_hex(&bytes) != member.sha256 {
            return Err(ToolingError::StaleOutputs(vec![key_text(key)]));
        }
        let document: CaseDocument = decode(&bytes, member.key.as_str())?;
        if document.format != super::FORMAT || document.case.id != member.id {
            return Err(reject(
                key_text(key),
                "expected a critx.assurance-case/2 original with the selected ID",
            ));
        }
        nodes += document.nodes.len();
        links += document.links.len();
        if nodes > MAX_ELEMENTS || links > MAX_ELEMENTS {
            return Err(reject(
                "assurance_set.cases",
                "a set admits at most 4096 nodes and 4096 links",
            ));
        }
        let mut stale = BTreeMap::<String, Vec<Value>>::new();
        let digest = format!("sha256:{}", member.sha256);
        let checked = validate_with(document, key, digest, |node, path, expected, _| {
            let actual = files.read(root, path)?;
            if let Some((digest, len)) = actual
                && digest == expected
            {
                return Ok(Some(len));
            }
            if !planning {
                return Err(if actual.is_none() {
                    ToolingError::missing_artifact(path)
                } else {
                    ToolingError::StaleOutputs(vec![key_text(path)])
                });
            }
            stale.entry(node.id.clone()).or_default().push(json!({
                "key":path, "expected":expected, "actual":actual.map(|(sha, _)| sha),
                "reason":if actual.is_some() { "changed" } else { "missing" }
            }));
            Ok(None)
        })
        .map_err(|error| match error {
            ToolingError::InvalidDocument { path, reason } => {
                reject(format!("{}:{path}", member.key), reason)
            }
            other => other,
        })?;
        cases.insert(member.id.clone(), Case { checked, stale });
    }
    Ok(cases)
}

pub(super) fn impact(
    root: &RepositoryRoot,
    input: &Path,
    owner: &str,
    target: &str,
) -> Result<Value, ToolingError> {
    let (base, set, digest) = descriptor(root, input)?;
    let cases = load_cases(&base, &set, false)?;
    graph::validate(&set.root, &cases, false)?;
    let members = cases
        .iter()
        .map(|(id, item)| (id.as_str(), &item.checked))
        .collect();
    let affected = super::impact::linked(&members, owner, target)?;
    Ok(json!({"set_sha256":digest,"case_id":owner,"target":target,"affected":affected}))
}

/// Check exact members, evidence, cross-references and outstanding obligations.
///
/// # Errors
/// Refuses malformed graphs, unsafe paths and missing or changed bindings.
pub fn check(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    examine(root, input, false)
}

/// Return dependency-first work, retaining stale evidence as a repair task.
///
/// # Errors
/// Refuses invalid sets and unavailable originals. Missing evidence alone
/// does not prevent planning.
pub fn plan(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    examine(root, input, true)
}

fn examine(root: &RepositoryRoot, input: &Path, planning: bool) -> Result<Value, ToolingError> {
    let (base, set, digest) = descriptor(root, input)?;
    let cases = load_cases(&base, &set, planning)?;
    let mut record = graph::report(&set.root, &cases, None, planning)?;
    record.insert("set_sha256".into(), json!(digest));
    Ok(Value::Object(record))
}

/// Return a new descriptor for exact, separately saved successor cases.
/// No member, predecessor or descriptor is written by this operation.
///
/// # Errors
/// Refuses stale predecessors, non-successors and invalid or stale dependencies.
pub fn refresh(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    let (_, bytes) = root.read(input, MAX_DOCUMENT_BYTES)?;
    let request: Refresh = decode(&bytes, "assurance_set_refresh")?;
    if request.format != REFRESH_FORMAT || !(1..=MAX_CASES).contains(&request.revisions.len()) {
        return Err(reject(
            "assurance_set_refresh",
            "supply 1..32 reviewed revisions",
        ));
    }
    portable(&request.set)?;
    let (base, mut set, digest) = descriptor(root, Path::new(request.set.as_str()))?;
    if digest != request.sha256 {
        return Err(ToolingError::StaleOutputs(vec![request.set.to_string()]));
    }
    // A replacement may repair stale evidence, but must start from a real,
    // structurally valid argument and exactly the originals named by the set.
    let before = load_cases(&base, &set, true)?;
    let previous = graph::validate(&set.root, &before, true)?;
    // A successor can cite the old descriptor once its digest is known.
    let mut retired = BTreeSet::from([format!("sha256:{digest}")]);
    let mut revised = BTreeSet::new();
    for revision in request.revisions {
        let member = set
            .cases
            .iter_mut()
            .find(|m| m.id == revision.id)
            .ok_or_else(|| {
                reject(
                    "assurance_set_refresh.revisions",
                    "select an existing case ID",
                )
            })?;
        if !revised.insert(revision.id.clone())
            || folded(member.key.as_str()) == folded(revision.key.as_str())
        {
            return Err(reject(
                "assurance_set_refresh.revisions",
                "supply one distinct successor file per revised case",
            ));
        }
        retired.insert(format!("sha256:{}", member.sha256));
        *member = revision;
    }
    set.validate()?;
    let after = load_cases(&base, &set, false)?;
    for (id, case) in &after {
        let checked = &case.checked;
        let old = &before
            .get(id)
            .ok_or_else(|| reject(id, "missing predecessor"))?
            .checked;
        let revision = &checked.document.case.revision;
        if revised.contains(id)
            && (revision.number != next_revision(old.document.case.revision.number)?
                || revision.predecessor_sha256.as_ref() != Some(&old.sha256))
        {
            return Err(ToolingError::StaleOutputs(vec![format!(
                "{id}:case.revision"
            )]));
        }
        // A superseded case or descriptor can still hash correctly on disk,
        // even under another key.
        for (key, sha) in checked
            .bindings
            .iter()
            .map(|b| (&b.key, &b.sha256))
            .chain(checked.citations.iter().map(|b| (&b.key, &b.sha256)))
        {
            if retired.contains(sha) {
                return Err(ToolingError::StaleOutputs(vec![format!("{id}:{key}")]));
            }
        }
    }
    let text = pretty(&set)?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(reject(
            "assurance_set_refresh",
            "successor descriptor exceeds 1 MiB",
        ));
    }
    let mut record = graph::report(&set.root, &after, Some((&before, &previous)), false)?;
    record.insert(
        "format".into(),
        json!("critx.assurance-set-refresh-result/1"),
    );
    record.insert("predecessor_sha256".into(), json!(digest));
    record.insert("set_sha256".into(), json!(sha256_hex(text.as_bytes())));
    record.insert("set_json".into(), Value::String(text));
    Ok(Value::Object(record))
}
