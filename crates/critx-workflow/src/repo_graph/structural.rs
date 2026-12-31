//! Compare semantic identities while retaining provenance and review support.
use super::{
    EdgeKind, GraphEdge, GraphError, GraphView, digest,
    impact::Set,
    invalid,
    protocol::{self, Relation},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

type Links = BTreeMap<String, Set>;
fn dependency(e: &GraphEdge) -> bool {
    matches!(e.kind, EdgeKind::Imports | EdgeKind::DependsOn)
        || e.kind == EdgeKind::DeclaredLink
            && e.detail
                .as_deref()
                .is_some_and(|s| s.starts_with("DependsOn:"))
}
fn graph(g: &GraphView, filter: impl Fn(&GraphEdge) -> bool) -> Links {
    let mut links = Links::new();
    for e in g.edges.iter().filter(|e| filter(e)) {
        links
            .entry(e.from.clone())
            .or_default()
            .insert(e.to.clone());
    }
    links
}
fn path(
    edges: &Links,
    a: &str,
    b: &str,
    budget: &mut usize,
) -> Result<Option<Vec<String>>, GraphError> {
    let mut prev = BTreeMap::new();
    let mut queue = VecDeque::from([a]);
    prev.insert(a, a);
    while let Some(k) = queue.pop_front() {
        if k == b {
            let mut witness = vec![k.to_owned()];
            let mut last = k;
            while last != a {
                last = prev
                    .get(last)
                    .ok_or_else(|| invalid("missing predecessor"))?;
                witness.push(last.to_owned());
            }
            witness.reverse();
            return Ok(Some(witness));
        }
        for n in edges.get(k).into_iter().flatten() {
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| invalid("dependency traversal limit exceeded"))?;
            if !prev.contains_key(n.as_str()) {
                prev.insert(n, k);
                queue.push_back(n);
            }
        }
    }
    Ok(None)
}
fn groups(g: &GraphView) -> Links {
    let contains = graph(g, |e| e.kind == EdgeKind::Contains);
    let mut map = Links::new();
    for group in &g.subsystems {
        for member in super::worktree::expand(&Set::from([group.id.clone()]), &contains) {
            map.entry(member).or_default().insert(group.id.clone());
        }
    }
    map
}
fn policy(g: &GraphView, a: &str, b: &str) -> Option<&'static str> {
    let mut allowed = false;
    for link in g
        .overlay
        .iter()
        .flat_map(|o| &o.links)
        .filter(|l| l.from == a && l.to == b)
    {
        match link.relation {
            Relation::Forbids => return Some("forbidden"),
            Relation::Allows | Relation::DependsOn => allowed = true,
            Relation::ArchitecturalContract => {}
        }
    }
    if allowed {
        None
    } else if g.subsystems.iter().any(|s| s.id == a && s.closed) {
        Some("closed")
    } else {
        Some("undeclared")
    }
}
pub(super) fn findings(base: &GraphView, head: &GraphView) -> Result<Vec<Value>, GraphError> {
    let before = graph(base, dependency);
    let after = graph(head, dependency);
    let memberships = [("base", base, groups(base)), ("merged", head, groups(head))];
    let mut rows = vec![];
    let mut budget = 8_000_000;
    for (a, neighbors) in &after {
        for b in neighbors {
            if before.get(a).is_some_and(|s| s.contains(b)) {
                continue;
            }
            if let Some(mut cycle) = path(&after, b, a, &mut budget)?
                && (a == b
                    || path(&before, b, a, &mut budget)?.is_none()
                    || path(&before, a, b, &mut budget)?.is_none())
            {
                cycle.insert(0, a.clone());
                rows.push(json!({"kind":"new_cycle","witness":cycle}));
            }
            for (revision, g, members) in &memberships {
                for x in members.get(a).into_iter().flatten() {
                    for y in members.get(b).into_iter().flatten() {
                        if x != y
                            && let Some(kind) = policy(g, x, y)
                        {
                            rows.push(json!({"kind":kind,"policy":revision,"witness":[x,a,b,y]}));
                        }
                    }
                }
            }
            if rows.len() > 16384 {
                return Err(invalid("structural finding limit"));
            }
        }
    }
    let old = protocol::resolve(&base.observed, base.overlay.as_ref()).map_err(invalid)?;
    let new = protocol::resolve(&head.observed, head.overlay.as_ref()).map_err(invalid)?;
    let a = protocol::trace(&old);
    let b = protocol::trace(&new);
    for id in &b.requirements {
        if !b.implemented.contains(id) {
            rows.push(json!({"kind":"orphan","requirement":id}));
        }
        if a.verified.contains(id) && !b.verified.contains(id) {
            rows.push(json!({"kind":"removed_verification","requirement":id}));
        }
    }
    for note in &head.annotations {
        if note.status != protocol::AnnotationStatus::Fresh {
            rows.push(json!({"kind":"stale","id":note.note.id}));
        }
    }
    Ok(rows)
}

type Records = BTreeMap<String, Value>;
fn index(g: &GraphView) -> Result<Records, GraphError> {
    fn put(
        rows: &mut Records,
        kind: &str,
        id: &str,
        value: &impl Serialize,
    ) -> Result<(), GraphError> {
        rows.insert(
            format!("{kind}:{id}"),
            json!({"kind":kind,"id":id,"sha256":digest(value)?}),
        );
        Ok(())
    }
    let mut index = Records::new();
    for n in &g.observed.nodes {
        put(&mut index, "node", &n.id, n)?;
    }
    for t in &g.observed.targets {
        put(&mut index, "target", &t.id, t)?;
    }
    for e in &g.edges {
        put(&mut index, "edge", &e.id, e)?;
    }
    for group in &g.subsystems {
        put(&mut index, "subsystem", &group.id, group)?;
    }
    for note in &g.annotations {
        put(&mut index, "annotation", &note.note.id, note)?;
    }
    for b in &g.observed.inputs {
        put(
            &mut index,
            "binding",
            digest(&(&b.target_id, &b.source_id, b.kind, &b.site_id))?.as_str(),
            b,
        )?;
    }
    Ok(index)
}
pub(super) fn compare(
    base: &GraphView,
    head: &GraphView,
    paths: &Set,
) -> Result<Value, GraphError> {
    let before = index(base)?;
    let after = index(head)?;
    let mut changed = Set::new();
    let mut rows = vec![];
    for key in before.keys().chain(after.keys()).collect::<SetRef<'_>>() {
        let (a, b) = (before.get(key), after.get(key));
        if a == b {
            continue;
        }
        if let Some(id) = a.or(b).and_then(|v| v["id"].as_str()) {
            changed.insert(id.to_owned());
        }
        rows.push(json!({"before":a,"after":b}));
    }
    let mut links = Links::new();
    let mut context = Links::new();
    for e in base.edges.iter().chain(&head.edges) {
        if changed.contains(&e.id)
            || changed.contains(&e.from)
                && matches!(
                    e.kind,
                    EdgeKind::ImplementsRequirement
                        | EdgeKind::VerifiesRequirement
                        | EdgeKind::EvidencesGoal
                )
        {
            changed.extend([e.from.clone(), e.to.clone()]);
            links
                .entry(e.id.clone())
                .or_default()
                .insert(e.from.clone());
            links
                .entry(e.from.clone())
                .or_default()
                .insert(e.id.clone());
        }
        if changed.contains(&e.from) && changed.contains(&e.to) {
            links
                .entry(e.from.clone())
                .or_default()
                .insert(e.to.clone());
            links
                .entry(e.to.clone())
                .or_default()
                .insert(e.from.clone());
        } else if dependency(e) {
            context
                .entry(e.from.clone())
                .or_default()
                .insert(e.to.clone());
        }
    }
    let mut components = vec![];
    let support = digest(&(&rows, paths))?;
    while let Some(id) = changed.pop_first() {
        let ids = super::worktree::expand(&Set::from([id]), &links);
        let mut read = Set::new();
        for k in &ids {
            changed.remove(k);
            read.extend(
                context
                    .get(k)
                    .into_iter()
                    .flatten()
                    .filter(|s| !ids.contains(*s))
                    .cloned(),
            );
        }
        let unit = digest(&(&ids, &read, &support))?;
        components.push(json!({"review_unit":unit,"ids":ids,"read_only":read,"support_sha256":support,
            "route":"isolated_cross_family","route_conflict":"implementer and reviewer families unavailable"}));
    }
    Ok(
        json!({"changes":rows,"paths":paths,"findings":findings(base,head)?,"components":components,"test_execution":"unobserved"}),
    )
}
type SetRef<'a> = std::collections::BTreeSet<&'a String>;
