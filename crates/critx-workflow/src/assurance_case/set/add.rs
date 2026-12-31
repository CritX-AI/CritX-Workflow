//! Extract handoff facts only from validated arguments, including every member and citation.
use super::{ByteSource, Case, Cases, Descriptor, EvidenceFiles, decode, graph, load_cases};
use crate::{
    ToolingError,
    assurance_case::{
        self, Checked, MAX_DOCUMENT_BYTES, NodeKind, impact, key_text, validate_with,
    },
    workspace::reject,
};
use critx_wire::{Bytes, Key, RecordRef, Sha256Hex, sha256_digest};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(crate) const MAX_BYTES: u64 = MAX_DOCUMENT_BYTES as u64;
pub(crate) const SET_LOCATION: &str = "Place the set descriptor at the workspace root, for example set.json referencing arguments/assurance-case.json.";

#[derive(Default)]
pub(crate) struct Argument {
    pub revision: u64,
    pub bounded: bool,
    pub challenges: u64,
    pub unresolved: u64,
    pub evidence: Vec<Bytes>,
}

impl Argument {
    fn include(&mut self, case: &Checked, root: bool) -> Result<(), ToolingError> {
        crate::assurance_projection::book(&case.document_view())?;
        let reachable = impact::reachable(&case.document, false);
        if root {
            self.revision = case.document.case.revision.number.into();
            let has = |kind| {
                case.document.nodes.iter().any(|node| {
                    node.kind == kind
                        && reachable.contains(node.id.as_str())
                        && !node.uninstantiated
                        && !case.defeated_elements.contains(&node.id)
                })
            };
            self.bounded = has(NodeKind::Context) && has(NodeKind::Assumption);
        }
        for challenge in &case.challenges {
            // A successful rebuttal of a counter-argument is a resolution.
            self.challenges += 1;
            if challenge.status == "open"
                || (challenge.status == "defeating" && reachable.contains(challenge.to.as_str()))
            {
                self.unresolved += 1;
            }
        }
        for (key, bytes, sha) in case
            .bindings
            .iter()
            .map(|b| (&b.key, b.bytes, &b.sha256))
            .chain(case.citations.iter().map(|b| (&b.key, b.bytes, &b.sha256)))
        {
            self.evidence.push(Bytes {
                key: Key::parse(key).map_err(|_key| reject(key, "invalid evidence key"))?,
                byte_len: bytes as u64,
                sha256: Sha256Hex::parse(sha.trim_start_matches("sha256:"))
                    .map_err(|_digest| reject(key, "invalid checked digest"))?,
            });
        }
        Ok(())
    }
}

pub(crate) fn inspect(
    root: &dyn ByteSource,
    record: &RecordRef,
    body: &[u8],
) -> Result<Argument, ToolingError> {
    let path = Path::new(record.key.as_str());
    if body.len() > MAX_DOCUMENT_BYTES {
        return Err(ToolingError::LimitExceeded {
            path: record.key.to_string(),
            budget: "assurance_case/max_document_bytes",
            observed: body.len() as u64,
            ceiling: MAX_DOCUMENT_BYTES as u64,
        });
    }
    let mut result = Argument::default();
    match record.format.as_str() {
        assurance_case::FORMAT => {
            let doc: assurance_case::CaseDocument = decode(body, "assurance_case")?;
            if doc.format != record.format {
                return Err(reject(
                    record.key.as_str(),
                    "mismatched assurance case format",
                ));
            }
            let mut files = EvidenceFiles::default();
            let case = validate_with(
                doc,
                path,
                sha256_digest(body).to_string(),
                |_, key, expected, _| match files.read(root, key)? {
                    Some((digest, len)) if digest == expected => Ok(Some(len)),
                    Some(_) => Err(ToolingError::StaleOutputs(vec![key_text(key)])),
                    None => Err(ToolingError::missing_artifact(key)),
                },
            )?;
            result.include(&case, true)?;
            result.bounded &= case.complete
                && case.goal_support.get(&case.document.case.root_goal) == Some(&true)
                && case.document.nodes.iter().all(|n| n.away.is_none());
            if result.bounded {
                // Use the same support walk as linked cases. It checks status, instantiation,
                // development, evidence kind and confidence dependencies, including cycles.
                let id = case.document.case.id.clone();
                let cases = Cases::from([(
                    id.clone(),
                    Case {
                        checked: case,
                        stale: BTreeMap::new(),
                    },
                )]);
                let report = graph::report(&id, &cases, None, false)?;
                result.bounded = report.get("complete") == Some(&Value::Bool(true));
            }
        }
        super::FORMAT => {
            if record.key.as_str().contains('/') {
                return Err(reject(record.key.as_str(), SET_LOCATION));
            }
            let set: Descriptor = decode(body, "assurance_set")?;
            set.validate()?;
            let cases = load_cases(root, &set, false)?;
            let report = graph::report(&set.root, &cases, None, false)?;
            for member in set.cases {
                result.evidence.push(Bytes {
                    key: member.key,
                    byte_len: member.byte_len as u64,
                    sha256: member.sha256,
                });
                let case = cases
                    .get(&member.id)
                    .ok_or_else(|| reject(&member.id, "missing member"))?;
                result.include(&case.checked, member.id == set.root)?;
            }
            result.bounded &= report.get("complete") == Some(&Value::Bool(true));
        }
        _ => {
            return Err(reject(
                record.key.as_str(),
                "expected critx.assurance-case/2 or critx.assurance-set/1",
            ));
        }
    }
    Ok(result)
}
