//! Claim points as review items, the completion rule of a review, and the
//! difference between two case revisions.
//!
//! A reviewer's judgement belongs at claim points (GSN 1:5): each claim point
//! of a checked case is one review item, bound by SHA-256 to what it shows
//! (its place, the confidence argument it names and the evidence at and
//! beneath it). Artifact visits are a separate population. A review is
//! complete when every claim-point review item has a recorded judgement bound
//! to the item's current digest; an unvisited artifact outside every claim
//! point is optional depth and never makes a review incomplete. Nothing here
//! reads a review or writes a file: the caller supplies the judgements, the
//! artifacts and the visits, and receives a record.

use super::*;

/// The format of a completion record.
pub const COMPLETION_FORMAT: &str = "critx.assurance-case-review-completion/1";
/// The format of a revision difference.
pub const DIFF_FORMAT: &str = "critx.assurance-case-diff/1";
/// The completion rule, stated in every completion record.
pub const COMPLETION_RULE: &str = "a review is complete when every claim-point review item has a recorded judgement bound to the item's current SHA-256 (of repeated judgements of an item, the latest one bound to its current digest counts); artifact visits are a separate population, and an unvisited artifact outside every claim point is optional depth";

/// One cited file: its root-relative key and SHA-256, the element citing it
/// (a Solution's evidence, or one of a Context's `cites`) and the Solution's
/// evidence class (`context_citation` for a Context's).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CitedEvidence {
    /// The citing element: a Solution, or a Context (see `cited_by`).
    pub solution: String,
    /// `solution` or `context`.
    pub cited_by: &'static str,
    pub key: String,
    pub sha256: String,
    pub class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
}

/// One claim point as a review item.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ClaimPointItem {
    /// The claim point's identifier; also the item's identifier.
    pub id: String,
    /// `CP1`, or `CP1[Module]` for a confidence argument in another module.
    pub label: String,
    /// `relationship` or `element`.
    pub on: &'static str,
    /// The decorated relationships or element.
    pub targets: Vec<String>,
    /// The element the relationships leave, or the decorated element, with its statement.
    pub subject: String,
    pub subject_statement: String,
    /// The Goal or Away Goal stating the confidence argument, with its statement.
    pub confidence: String,
    pub confidence_statement: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The artifacts whose trustworthiness or use the claim point puts in
    /// question: the files of the decorated Solution or of the Solutions the
    /// decorated relationships reach.
    pub artifacts: Vec<CitedEvidence>,
    /// The evidence of the confidence argument: every Solution beneath its
    /// Goal through SupportedBy, technical checks first.
    pub confidence_evidence: Vec<CitedEvidence>,
    /// SHA-256 of the canonical JSON of every other member: a judgement binds it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

/// One recorded judgement of a claim-point review item, as the caller read it
/// from a review: the item, the digest of the item it judged, and the
/// judgement (non-empty text the review format defines).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordedJudgement {
    pub item: String,
    pub item_sha256: String,
    pub judgement: String,
}

fn cited(checked: &Checked, solution: &str) -> Option<CitedEvidence> {
    let binding = checked
        .bindings
        .iter()
        .find(|binding| binding.solution == solution)?;
    let node = checked
        .document
        .nodes
        .iter()
        .find(|node| node.id == solution)?;
    Some(CitedEvidence {
        solution: solution.to_owned(),
        cited_by: "solution",
        key: binding.key.clone(),
        sha256: binding.sha256.clone(),
        class: binding.class.map_or("unclassified", EvidenceClass::name),
        property: node
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.property.clone()),
    })
}

/// Every claim point of a checked case as a review item, in the check's order.
pub(super) fn items_of(checked: &Checked) -> Result<Vec<ClaimPointItem>, ToolingError> {
    let document = &checked.document;
    let links: HashMap<&str, &Link> = document
        .links
        .iter()
        .map(|link| (link.id.as_str(), link))
        .collect();
    let kind_of = |id: &str| {
        document
            .nodes
            .iter()
            .find(|node| node.id == id)
            .map(|node| node.kind)
    };
    let mut items = Vec::new();
    for point in &checked.claim_points {
        // The artifacts at the claim point.
        let reached: Vec<&str> = if point.on == "element" {
            vec![point.subject.as_str()]
        } else {
            point
                .targets
                .iter()
                .filter_map(|link| links.get(link.as_str()))
                .map(|link| link.to.as_str())
                .collect()
        };
        // A Solution's evidence, or the artifacts a Context cites.
        let mut artifacts: Vec<CitedEvidence> = Vec::new();
        for id in reached {
            match kind_of(id) {
                Some(NodeKind::Solution) => artifacts.extend(cited(checked, id)),
                Some(NodeKind::Context) => artifacts.extend(
                    checked
                        .citations
                        .iter()
                        .filter(|cite| cite.context == id)
                        .map(|cite| CitedEvidence {
                            solution: cite.context.clone(),
                            cited_by: "context",
                            key: cite.key.clone(),
                            sha256: cite.sha256.clone(),
                            class: "context_citation",
                            property: None,
                        }),
                ),
                _ => {}
            }
        }
        // The confidence argument's evidence: Solutions beneath its Goal.
        let mut seen = BTreeSet::from([point.confidence.as_str()]);
        let mut stack = vec![point.confidence.as_str()];
        let mut beneath = Vec::new();
        while let Some(id) = stack.pop() {
            for link in document
                .links
                .iter()
                .filter(|link| link.kind == LinkKind::SupportedBy && link.from == id)
            {
                if seen.insert(link.to.as_str()) {
                    stack.push(link.to.as_str());
                    if kind_of(&link.to) == Some(NodeKind::Solution) {
                        beneath.push(link.to.as_str());
                    }
                }
            }
        }
        let mut confidence_evidence: Vec<CitedEvidence> = document
            .nodes
            .iter()
            .filter(|node| beneath.contains(&node.id.as_str()))
            .filter_map(|node| cited(checked, &node.id))
            .collect();
        confidence_evidence
            .sort_by_key(|evidence| evidence.class != EvidenceClass::TechnicalCheck.name());
        let mut item = ClaimPointItem {
            id: point.id.clone(),
            label: point.label.clone(),
            on: point.on,
            targets: point.targets.clone(),
            subject: point.subject.clone(),
            subject_statement: statement_of(document, &point.subject).to_owned(),
            confidence: point.confidence.clone(),
            confidence_statement: statement_of(document, &point.confidence).to_owned(),
            module: point.module.clone(),
            artifacts,
            confidence_evidence,
            sha256: String::new(),
        };
        let bytes = critx_wire::canonical_json_bytes(&item).map_err(|_| {
            reject(
                "assurance_case.claim_points",
                "a review item cannot be serialized",
            )
        })?;
        item.sha256 = sha256_digest(&bytes).to_string();
        items.push(item);
    }
    Ok(items)
}

/// The claim-point review items of the case at `input` (checked first,
/// bindings included), with the case's digest.
pub fn claim_point_items(
    root: &RepositoryRoot,
    input: &Path,
) -> Result<(String, Vec<ClaimPointItem>), ToolingError> {
    claim_point_items_from(root, input)
}

/// [`claim_point_items`] over any byte source.
pub(crate) fn claim_point_items_from(
    source: &dyn ByteSource,
    input: &Path,
) -> Result<(String, Vec<ClaimPointItem>), ToolingError> {
    let checked = load(source, input)?;
    let items = items_of(&checked)?;
    Ok((checked.sha256, items))
}

/// The keys of the artifacts that stand at some claim point.
pub fn artifacts_at_claim_points(items: &[ClaimPointItem]) -> BTreeSet<String> {
    items
        .iter()
        .flat_map(|item| item.artifacts.iter().map(|artifact| artifact.key.clone()))
        .collect()
}

/// The completion record of one review: claim-point review items and artifact
/// visits as separate populations, under [`COMPLETION_RULE`].
///
/// `items` are the case's review items ([`claim_point_items`]); `judgements`
/// the recorded judgements; `artifacts` the keys of every review artifact;
/// `visited` the keys the review reports visited. A judgement of an item with
/// another digest is void; a judgement naming no item is reported unmatched;
/// a visit never completes an item, and an unvisited artifact outside every
/// claim point is listed as optional depth.
pub fn review_completion(
    case_sha256: &str,
    items: &[ClaimPointItem],
    judgements: &[RecordedJudgement],
    artifacts: &BTreeSet<String>,
    visited: &BTreeSet<String>,
) -> Value {
    let mut rows = Vec::new();
    let (mut judged, mut pending, mut void) = (Vec::new(), Vec::new(), Vec::new());
    for item in items {
        let mut recorded = judgements
            .iter()
            .rev()
            .filter(|row| row.item == item.id && !row.judgement.trim().is_empty())
            .peekable();
        let any = recorded.peek().is_some();
        let current = recorded.find(|row| row.item_sha256 == item.sha256);
        let state = match current {
            Some(_) => {
                judged.push(item.id.as_str());
                "judged"
            }
            None if any => {
                void.push(item.id.as_str());
                "void"
            }
            None => {
                pending.push(item.id.as_str());
                "pending"
            }
        };
        rows.push(json!({
            "id": item.id,
            "label": item.label,
            "sha256": item.sha256,
            "state": state,
            "judgement": current.map(|judgement| judgement.judgement.as_str()),
        }));
    }
    let unmatched: Vec<&str> = judgements
        .iter()
        .filter(|judgement| !items.iter().any(|item| item.id == judgement.item))
        .map(|judgement| judgement.item.as_str())
        .collect();
    let at_points = artifacts_at_claim_points(items);
    let inside: BTreeSet<&String> = artifacts
        .iter()
        .filter(|key| at_points.contains(*key))
        .collect();
    let outside: BTreeSet<&String> = artifacts
        .iter()
        .filter(|key| !at_points.contains(*key))
        .collect();
    let visited_of =
        |set: &BTreeSet<&String>| set.iter().filter(|key| visited.contains(**key)).count();
    let unvisited_inside: Vec<&String> = inside
        .iter()
        .filter(|key| !visited.contains(**key))
        .copied()
        .collect();
    let optional: Vec<&String> = outside
        .iter()
        .filter(|key| !visited.contains(**key))
        .copied()
        .collect();
    let unknown_visits: Vec<&String> = visited
        .iter()
        .filter(|key| !artifacts.contains(*key))
        .collect();
    json!({
        "format": COMPLETION_FORMAT,
        "case_sha256": case_sha256,
        "rule": COMPLETION_RULE,
        "complete": pending.is_empty() && void.is_empty(),
        "claim_point_items": {
            "total": items.len(),
            "judged": judged,
            "pending": pending,
            "void": void,
            "items": rows,
            "unmatched_judgements": unmatched,
        },
        "visits": {
            "artifacts": artifacts.len(),
            "visited": visited_of(&artifacts.iter().collect()),
            "at_claim_points": {"total": inside.len(), "visited": visited_of(&inside), "unvisited": unvisited_inside},
            "outside_claim_points": {"total": outside.len(), "visited": visited_of(&outside)},
            "optional_depth": optional,
            "not_review_artifacts": unknown_visits,
        },
        "semantics": "which claim-point review items carry a current judgement and which artifacts were visited; the judgements' content, domain acceptance and authority are not established",
        "domain_acceptance": false,
        "external_authority": false,
    })
}

/// Each member of two JSON objects that differs: `{field, before, after}`.
fn changed_fields(before: &Value, after: &Value) -> Vec<Value> {
    let empty = serde_json::Map::new();
    let (before, after) = (
        before.as_object().unwrap_or(&empty),
        after.as_object().unwrap_or(&empty),
    );
    let fields: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    fields
        .into_iter()
        .filter(|field| before.get(*field) != after.get(*field))
        .map(|field| json!({"field": field, "before": before.get(field).cloned().unwrap_or(Value::Null), "after": after.get(field).cloned().unwrap_or(Value::Null)}))
        .collect()
}

/// Added, removed and changed items of one collection, by identifier.
pub(super) fn collection_diff<T: Serialize>(
    earlier: &[T],
    later: &[T],
    id: impl Fn(&T) -> &str,
) -> Value {
    let value = |item: &T| serde_json::to_value(item).unwrap_or(Value::Null);
    let before: BTreeMap<&str, &T> = earlier.iter().map(|item| (id(item), item)).collect();
    let after: BTreeMap<&str, &T> = later.iter().map(|item| (id(item), item)).collect();
    let added: Vec<Value> = later
        .iter()
        .filter(|item| !before.contains_key(id(item)))
        .map(value)
        .collect();
    let removed: Vec<Value> = earlier
        .iter()
        .filter(|item| !after.contains_key(id(item)))
        .map(value)
        .collect();
    let changed: Vec<Value> = later
        .iter()
        .filter_map(|item| {
            let old = before.get(id(item))?;
            let fields = changed_fields(&value(old), &value(item));
            (!fields.is_empty()).then(|| json!({"id": id(item), "fields": fields}))
        })
        .collect();
    json!({"added": added, "removed": removed, "changed": changed})
}

/// The difference between two revisions of one case, for review: what the
/// later revision added, removed and changed, element by element and
/// relationship by relationship, field by field, and whether the later names
/// the earlier as its direct predecessor. Both are parsed in the closed
/// format; neither is checked, so an earlier revision whose evidence has
/// since changed still compares.
pub fn revision_diff(earlier: &[u8], later: &[u8]) -> Result<Value, ToolingError> {
    let before = parse_case(Path::new("earlier"), earlier)?;
    let after = parse_case(Path::new("later"), later)?;
    let (before_sha, after_sha) = (
        sha256_digest(earlier).to_string(),
        sha256_digest(later).to_string(),
    );
    let header = |document: &CaseDocument| json!({"format": document.format, "id": document.case.id, "title": document.case.title, "subject": document.case.subject, "root_goal": document.case.root_goal, "modules": document.case.modules});
    let nodes = collection_diff(&before.nodes, &after.nodes, |node| node.id.as_str());
    let links = collection_diff(&before.links, &after.links, |link| link.id.as_str());
    let count = |value: &Value, key: &str| value[key].as_array().map_or(0, Vec::len);
    let lineage = if after.case.revision.predecessor_sha256.as_deref() == Some(before_sha.as_str())
    {
        "direct_predecessor"
    } else if before_sha == after_sha {
        "same_revision"
    } else if after.case.revision.number > before.case.revision.number {
        "earlier_revision"
    } else {
        "not_earlier"
    };
    Ok(json!({
        "format": DIFF_FORMAT,
        "case_id": after.case.id,
        "same_case": before.case.id == after.case.id,
        "earlier": {"revision": before.case.revision.number, "sha256": before_sha},
        "later": {"revision": after.case.revision.number, "sha256": after_sha, "predecessor_sha256": after.case.revision.predecessor_sha256},
        "lineage": lineage,
        "header": changed_fields(&header(&before), &header(&after)),
        "nodes": nodes,
        "links": links,
        "counts": {
            "nodes_added": count(&nodes, "added"),
            "nodes_removed": count(&nodes, "removed"),
            "nodes_changed": count(&nodes, "changed"),
            "links_added": count(&links, "added"),
            "links_removed": count(&links, "removed"),
            "links_changed": count(&links, "changed"),
        },
        "semantics": "the difference between the two revisions' parsed documents; whether intermediate revisions exist, and the truth of either, are not established",
        "domain_acceptance": false,
        "external_authority": false,
    }))
}
