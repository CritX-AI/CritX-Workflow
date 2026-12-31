//! The mission argument a rendered packet embeds: which packet artifacts its
//! Solutions and Contexts cite, which Solutions cite no rendered artifact, and
//! the review items at its claim points (Assurance Claim Points, GSN 1:5).
//!
//! The claim-point review items and the completion rule are the case's own
//! (`critx_workflow::assurance_case::{claim_point_items, review_completion}`):
//! the packet builder seals the items, and the examination binds judgements to
//! their digests. [`evidence_class`] reads a Solution's `evidence.class`
//! (`technical_check`, `human_review` or `design_record`). A Context cites an
//! artifact through `cites: [{path, sha256}]` where the case format holds one.
//! Paths are relative to the case file's directory.
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// One artifact of the packet, as linking sees it.
#[derive(Clone, Copy, Debug)]
pub struct PacketArtifact<'a> {
    pub id: &'a str,
    /// Root-relative path.
    pub path: &'a str,
    pub sha256: &'a str,
    pub rendered: bool,
}

/// Lexically join a case-relative path onto the case file's directory; `None` where it leaves the root.
pub fn resolve(case_path: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = case_path.split('/').collect();
    parts.pop();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn nodes(case: &Value) -> impl Iterator<Item = &Value> {
    case["nodes"].as_array().into_iter().flatten()
}

/// A Solution's evidence class: `evidence.class`, else derived from an observed or formal kind.
pub fn evidence_class(solution: &Value) -> &str {
    if let Some(class) = solution["evidence"]["class"]
        .as_str()
        .or_else(|| solution["evidence_class"].as_str())
    {
        return class;
    }
    match solution["evidence"]["kind"].as_str() {
        Some("observed" | "formal") => "technical_check",
        Some("design") => "design_record",
        _ => "unclassified",
    }
}

/// Which packet artifacts the case cites, the Solutions without a rendered target and the claim-point review items.
/// `argument` is the packet artifact that is the case itself; it needs no citation.
pub fn link(
    case: &Value,
    case_path: &str,
    argument: Option<&str>,
    artifacts: &[PacketArtifact<'_>],
) -> Value {
    let find = |path: Option<&str>, sha256: Option<&str>| -> Option<&PacketArtifact<'_>> {
        let resolved = path.and_then(|path| resolve(case_path, path));
        artifacts
            .iter()
            .find(|artifact| resolved.as_deref() == Some(artifact.path))
            .or_else(|| {
                sha256.and_then(|sha| artifacts.iter().find(|artifact| artifact.sha256 == sha))
            })
    };
    let (mut citations, mut cited, mut without) = (Vec::new(), BTreeSet::new(), Vec::new());
    for node in nodes(case) {
        let id = node["id"].as_str().unwrap_or_default();
        match node["kind"].as_str() {
            Some("solution") => {
                let (path, sha256) = (
                    node["evidence"]["path"].as_str(),
                    node["evidence"]["sha256"].as_str(),
                );
                let target = find(path, sha256);
                if let Some(target) = target {
                    cited.insert(target.id);
                }
                match target {
                    None => without.push(json!({"node": id, "path": path, "reason": "not_in_packet"})),
                    Some(target) if !target.rendered => without.push(json!({"node": id, "path": path, "artifact": target.id, "reason": "not_rendered"})),
                    Some(_) => {}
                }
                citations.push(json!({"node": id, "kind": "solution", "artifact": target.map(|target| target.id), "path": path, "sha256": sha256,
                    "rendered": target.is_some_and(|target| target.rendered), "class": evidence_class(node)}));
            }
            Some("context") => {
                for cite in node["cites"].as_array().into_iter().flatten() {
                    let target = find(cite["path"].as_str(), cite["sha256"].as_str());
                    if let Some(target) = target {
                        cited.insert(target.id);
                    }
                    citations.push(json!({"node": id, "kind": "context", "artifact": target.map(|target| target.id), "path": cite["path"], "sha256": cite["sha256"],
                    "rendered": target.is_some_and(|target| target.rendered)}));
                }
            }
            _ => {}
        }
    }
    let uncited: Vec<&str> = artifacts
        .iter()
        .map(|artifact| artifact.id)
        .filter(|id| Some(*id) != argument && !cited.contains(id))
        .collect();
    json!({"citations": citations, "uncited": uncited, "solutions_without_rendered_target": without,
        "ok": uncited.is_empty() && without.is_empty()})
}
