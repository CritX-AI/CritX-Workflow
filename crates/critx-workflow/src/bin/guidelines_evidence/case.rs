//! Renew only the three observed solutions, leaving the reviewed argument intact.
use super::{ASSESSMENT, DOUBLE, Result, pretty};
use critx_wire::{Digest, Limits, parse_bounded_json};
use serde_json::{Value, json};

const SOLUTIONS: [(&str, &str, &str); 3] = [
    ("G3", "Sn3", ASSESSMENT),
    ("G4", "Sn4", ASSESSMENT),
    ("G5", "Sn5", DOUBLE),
];

pub(super) struct Renewal {
    supported: Value,
    pub detached: Vec<u8>,
    pub revision: u32,
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn nodes(value: &mut Value) -> Result<&mut Vec<Value>> {
    value
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "expected case nodes".into())
}

pub(super) fn check_successor(prior: &[u8], draft: &[u8]) -> Result<()> {
    let old = parse_bounded_json(prior, Limits::default().json)?;
    let next = parse_bounded_json(draft, Limits::default().json)?;
    let number = old
        .pointer("/case/revision/number")
        .and_then(Value::as_u64)
        .and_then(|n| n.checked_add(1))
        .ok_or("invalid prior revision")?;
    if old.pointer("/case/id") != next.pointer("/case/id")
        || next
            .pointer("/case/revision/number")
            .and_then(Value::as_u64)
            != Some(number)
        || next
            .pointer("/case/revision/predecessor_sha256")
            .and_then(Value::as_str)
            != Some(Digest::from_bytes(prior).as_str())
        || !critx_cert::assurance_case::examine(super::CASE, draft, &|_| None).structure_ok()
    {
        return Err("expected a valid direct successor of the bound Guidelines case".into());
    }
    Ok(())
}

impl Renewal {
    pub fn new(prior: &[u8], version: &str) -> Result<Self> {
        let mut supported = parse_bounded_json(prior, Limits::default().json)?;
        let case = supported.get("case").ok_or("missing case")?;
        if text(&supported, "format") != Some("critx.assurance-case/2")
            || text(case, "id") != Some("critx-guidelines")
            || text(case, "root_goal") != Some("G1")
        {
            return Err("expected the Guidelines assurance case rooted at G1".into());
        }
        let revision = case
            .pointer("/revision/number")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_add(2))
            .ok_or("invalid or exhausted assurance case revision")?;
        *supported
            .pointer_mut("/case/subject")
            .ok_or("missing case subject")? = json!(format!(
            "The CritX development guidelines, version {version}, as bound by cert-input.json"
        ));
        let mut interim = supported.clone();
        *interim
            .pointer_mut("/case/revision")
            .ok_or("missing revision")? =
            json!({"number":revision-1, "predecessor_sha256":Digest::from_bytes(prior)});
        let nodes = nodes(&mut interim)?;
        let mut ids = std::collections::BTreeSet::new();
        for node in &*nodes {
            if !ids.insert(text(node, "id").ok_or("missing node ID")?) {
                return Err("duplicate case node ID".into());
            }
        }
        for id in ["G1", "G3", "G4", "G5"] {
            let goal = nodes
                .iter_mut()
                .find(|n| {
                    text(n, "id") == Some(id)
                        && text(n, "kind") == Some("goal")
                        && n.get("undeveloped").and_then(Value::as_bool) == Some(false)
                })
                .ok_or_else(|| format!("expected developed goal {id}"))?;
            let status = goal.get_mut("status").ok_or("missing goal status")?;
            if *status == "supported" {
                *status = if id == "G1" {
                    json!("in_progress")
                } else {
                    json!("planned")
                };
            }
            if id != "G1" {
                *goal
                    .get_mut("undeveloped")
                    .ok_or("missing goal development flag")? = json!(true);
            }
        }
        for (_, id, path) in SOLUTIONS {
            let i = nodes
                .iter()
                .position(|n| {
                    text(n, "id") == Some(id)
                        && text(n, "kind") == Some("solution")
                        && n.pointer("/evidence/path").and_then(Value::as_str) == Some(path)
                        && text(n, "status") == Some("supported")
                })
                .ok_or_else(|| format!("expected {id} bound to {path}"))?;
            nodes.remove(i);
        }
        let links = interim
            .get_mut("links")
            .and_then(Value::as_array_mut)
            .ok_or("expected case links")?;
        for (goal, id, _) in SOLUTIONS {
            let i = links
                .iter()
                .position(|l| {
                    text(l, "kind") == Some("supported_by")
                        && text(l, "from") == Some(goal)
                        && text(l, "to") == Some(id)
                })
                .ok_or_else(|| format!("expected support from {goal} to {id}"))?;
            links.remove(i);
        }
        let detached = pretty(&interim)?;
        if !critx_cert::assurance_case::examine(super::CASE, &detached, &|_| None).structure_ok() {
            return Err("renewal would leave a malformed argument; check references to the detached solutions and their support links".into());
        }
        *supported
            .pointer_mut("/case/revision")
            .ok_or("missing revision")? =
            json!({"number":revision, "predecessor_sha256":Digest::from_bytes(&detached)});
        Ok(Self {
            supported,
            detached,
            revision,
        })
    }

    pub fn finish(mut self, assessment: &[u8], double: &[u8]) -> Result<Vec<u8>> {
        let assessment = Digest::from_bytes(assessment);
        let double = Digest::from_bytes(double);
        for node in nodes(&mut self.supported)? {
            let digest = match text(node, "id") {
                Some("Sn3" | "Sn4") => &assessment,
                Some("Sn5") => &double,
                _ => continue,
            };
            node.get_mut("evidence")
                .and_then(Value::as_object_mut)
                .ok_or("missing evidence")?
                .insert("sha256".into(), json!(digest));
        }
        pretty(&self.supported)
    }
}
