//! Render native fragments only. A recorded turn can supply a model, never HTML.
use super::{Draft, Originals, Result, Review, Session, Subject, Value, error, invalid, json};

const MODEL_BYTES: usize = 128 << 10;
const MAX_NODES: usize = 10;
const MAX_EDGES: usize = 16;

fn label(text: &str, limit: usize) -> String {
    text.trim()
        .chars()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub(super) fn context(
    s: &Session,
    review: &Review,
    doc: &Subject,
    target: Option<&str>,
    unit: Option<&str>,
) -> Result<Value> {
    let originals = Originals::load(review, &s.store)?;
    let placement = originals.placement(review, &s.criteria)?;
    let path = doc.path.as_str();
    let mut nodes = vec![
        json!({"id":"source","label":label(path,40),"technical":"Selected file",
        "description":format!("{} · {}",label(path,128),doc.original.sha256),"focal":true}),
    ];
    let mut edges = Vec::new();
    let mut add = |title: &str, technical: &str, description: &str, relation: &str| {
        // The architecture layout has a stricter per-view budget than the book.
        if nodes.len() >= 9 {
            return;
        }
        let id = format!("item-{}", nodes.len());
        nodes.push(json!({"id":id,"label":label(title,40),"technical":label(technical,58),"description":label(description,200)}));
        edges.push(
            json!({"id":format!("e{}",edges.len()),"from":"source","to":id,"label":relation}),
        );
    };
    if let Some(target) = target.filter(|t| *t != "document") {
        let draft = Draft::text(&doc.path, originals.body(&doc.original.key)?)?;
        let range = draft.range(target)?;
        let text = draft
            .source
            .get(range.clone())
            .ok_or_else(|| invalid("Select a current passage."))?;
        add(
            &format!("Bytes {}–{}", range.start, range.end),
            "Selection",
            if text.trim().is_empty() {
                "Whitespace"
            } else {
                text
            },
            "contains",
        );
    }
    let relevant = placement
        .units
        .iter()
        .filter(|(u, _)| u.subject == doc.path && unit.is_none_or(|id| id == u.id));
    if unit.is_some() && relevant.clone().next().is_none() {
        return Err(invalid("Choose a current review unit in this file."));
    }
    for (u, judged) in relevant.take(3) {
        let side = if u.anchor.revision == doc.original {
            "Current"
        } else {
            "Baseline"
        };
        let state = if *judged { "judged" } else { "unjudged" };
        add(
            u.criterion.as_deref().unwrap_or("Review unit"),
            &format!("{side} · {state}"),
            &u.id,
            "review",
        );
    }
    if placement.units.iter().all(|(u, _)| u.subject != doc.path) {
        for criterion in s.criteria.iter().take(2) {
            add(criterion, "Criterion", criterion, "review");
        }
    }
    if let Some(links) = s.neighbors(doc) {
        let mut kinds = std::collections::BTreeSet::new();
        for (relation, neighbor) in links {
            if kinds.insert(relation) {
                let label = relation.replace('_', " ");
                add(neighbor, &label, neighbor, &label);
            }
        }
    }
    for other in review
        .subjects
        .iter()
        .filter(|v| v.path != doc.path)
        .take(3)
    {
        add(
            other.path.as_str(),
            "Review scope",
            other.path.as_str(),
            "also in scope",
        );
    }
    Ok(
        json!({"format":"regen.diagram/1","id":"review-context","root":"root","title":"Review context",
        "description":"Selected file and related review items.","views":[{
            "id":"root","size":"fit","title":"Review context","description":"Selection, criteria and related files in this review.",
            "layout":{"kind":"architecture","direction":"down"},"nodes":nodes,"edges":edges
        }]}),
    )
}

pub(super) fn render(book: &Value) -> Result<String> {
    let bad = || invalid("Supply a regen.diagram/1 model with at most 10 nodes and 16 edges.");
    if book.get("format").and_then(Value::as_str) != Some("regen.diagram/1") {
        return Err(bad());
    }
    let mut nodes = 0;
    let mut edges = 0;
    let views = book
        .get("views")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    if views.is_empty() || views.len() > MAX_NODES {
        return Err(bad());
    }
    for view in views {
        nodes += view
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
            .len();
        edges += view
            .get("edges")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
            .len();
    }
    if nodes == 0 || nodes > MAX_NODES || edges > MAX_EDGES {
        return Err(bad());
    }
    let source = serde_json::to_vec(book).map_err(error)?;
    if source.len() > MODEL_BYTES {
        return Err(invalid("Reduce the diagram to 128 KiB."));
    }
    fragment(&source, "review-context")
}

pub(super) fn subject(source: &[u8]) -> Result<String> {
    // Native books use ReGen's full limits. The smaller agent budget above
    // remains in force for all assistant turns and generated context diagrams.
    fragment(source, "review-subject")
}

fn fragment(source: &[u8], id: &str) -> Result<String> {
    let presentation = regen_render::viewport::Context {
        defaults: regen_render::viewport::Presentation {
            inspector: Some(true),
            framing: Some(regen_render::viewport::Framing::Overview),
            ..Default::default()
        },
        ..Default::default()
    };
    let fragment = regen_render::diagram::render_fragment_with_context(
        source,
        id,
        None,
        &presentation,
        &regen_core::contracts::Limits::bounded(),
        &regen_core::NeverCancel,
    )?;
    String::from_utf8(fragment).map_err(error)
}

#[cfg(feature = "acp")]
pub(super) fn extract(text: &str) -> Result<(String, Value)> {
    let invalid_answer = || {
        invalid(
            "The agent must return one short takeaway and one fenced JSON diagram. Try again with a narrower selection.",
        )
    };
    if text.len() > MODEL_BYTES + 4096 {
        return Err(invalid_answer());
    }
    let (summary, block) = if let Some((before, rest)) = text.split_once("```") {
        let (tag, rest) = rest.split_once('\n').ok_or_else(invalid_answer)?;
        let (block, after) = rest.split_once("```").ok_or_else(invalid_answer)?;
        if !matches!(
            tag.trim(),
            "" | "json" | "regen-diagram" | "regen.diagram/1"
        ) || after.contains("```")
        {
            return Err(invalid_answer());
        }
        (format!("{} {}", before.trim(), after.trim()), block)
    } else {
        (String::new(), text)
    };
    let book = critx_wire::parse_bounded_json(
        block.trim().as_bytes(),
        critx_wire::JsonLimits {
            max_bytes: MODEL_BYTES,
            ..Default::default()
        },
    )
    .map_err(|_parse| invalid_answer())?;
    let takeaway = if summary.trim().is_empty() {
        book.get("description")
            .and_then(Value::as_str)
            .ok_or_else(invalid_answer)?
    } else {
        summary.trim()
    };
    if takeaway.trim().is_empty() || takeaway.len() > 4096 {
        return Err(invalid_answer());
    }
    Ok((takeaway.to_owned(), book))
}
