//! Project bounded, digest-matched repository context into the review.
use super::{BTreeMap, Key, protocol};
use crate::repo_graph::{EdgeLabel as _, GraphView};

type Links = BTreeMap<Key, Vec<(String, String)>>;

fn add(rows: &mut Links, key: &Key, kind: &str, text: &str) {
    // Leave room for notes even on heavily imported modules.
    let items = rows.entry(key.clone()).or_default();
    if items.len() >= 32 || items.iter().filter(|(k, _)| k == kind).count() >= 4 {
        return;
    }
    let item = (kind.to_owned(), text.chars().take(320).collect());
    if !items.contains(&item) {
        items.push(item);
    }
}

fn inverse(kind: &str) -> &'static str {
    match kind {
        "depends_on" | "imports" => "depended_on_by",
        "evidences_goal" => "cited_by",
        "implements_requirement" => "implemented_by",
        "verifies_requirement" => "verified_by",
        _ => "impact",
    }
}

pub(super) fn project(graph: &GraphView, review: &protocol::review::Review) -> Links {
    let paths: BTreeMap<_, _> = review
        .subjects
        .iter()
        .map(|s| (s.path.as_str(), s))
        .collect();
    let nodes: BTreeMap<_, _> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut matched = BTreeMap::new();
    for node in &graph.nodes {
        if let Some(subject) = node.path.as_deref().and_then(|path| paths.get(path))
            && node.sha256.as_deref() == Some(subject.original.sha256.as_str())
        {
            matched.insert(node.id.as_str(), &subject.path);
        }
    }
    let mut result = Links::new();
    for note in &graph.annotations {
        if let Some(key) = matched.get(note.target_id.as_str()) {
            let kind = match note.status {
                protocol::repo_graph::AnnotationStatus::Fresh => "fresh_note",
                protocol::repo_graph::AnnotationStatus::Unbound => "unbound_note",
                _ => "stale_note",
            };
            add(&mut result, key, kind, &note.summary);
            for item in note.invariants.iter().take(2) {
                add(&mut result, key, kind, item);
            }
        }
    }
    for group in &graph.subsystems {
        for key in group.members.iter().filter_map(|m| matched.get(m.as_str())) {
            add(
                &mut result,
                key,
                "subsystem",
                &format!("{} · {}", group.title, group.summary),
            );
            for item in group.invariants.iter().take(4) {
                add(&mut result, key, "invariant", item);
            }
        }
    }
    for edge in &graph.edges {
        let kind = edge.kind.as_str();
        for (src, dst, relation) in [
            (&edge.from, &edge.to, kind),
            (&edge.to, &edge.from, inverse(kind)),
        ] {
            if let Some(key) = matched.get(src.as_str())
                && let Some(other) = nodes.get(dst.as_str())
            {
                let label = match kind {
                    "evidences_goal" | "verifies_requirement" | "implements_requirement" => {
                        &other.label
                    }
                    _ => other.path.as_ref().unwrap_or(&other.label),
                };
                if label != key.as_str() {
                    add(&mut result, key, relation, label);
                }
            }
        }
    }
    result
}
