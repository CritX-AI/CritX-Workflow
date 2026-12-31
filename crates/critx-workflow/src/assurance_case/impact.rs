//! A relationship is itself a possible target. Index both halves of each
//! dependency, including a challenge to a challenge and a point's confidence.
use super::{CaseDocument, Checked, Link, LinkKind, ToolingError, Value, json, reject};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

pub(super) fn consumer(link: &Link) -> &String {
    match link.kind {
        LinkKind::Challenges => &link.to,
        LinkKind::SupportedBy | LinkKind::InContextOf => &link.from,
    }
}

fn edges<'a>(doc: &'a CaseDocument, dialectic: bool, mut add: impl FnMut(&'a str, &'a str)) {
    for link in &doc.links {
        let cause = match link.kind {
            LinkKind::Challenges if !dialectic => continue,
            LinkKind::Challenges => &link.from,
            LinkKind::SupportedBy | LinkKind::InContextOf => &link.to,
        };
        add(cause, &link.id);
        add(&link.id, consumer(link));
        if dialectic && let Some(point) = &link.claim_point {
            add(&point.confidence, &link.id);
        }
    }
    if dialectic {
        for node in &doc.nodes {
            if let Some(point) = &node.claim_point {
                add(&point.confidence, &node.id);
            }
        }
    }
}

type Graph<T> = HashMap<T, Vec<T>>;

fn walk<T: Copy + Hash + Eq>(
    graph: &Graph<T>,
    mut pending: Vec<T>,
    stop: impl Fn(T) -> bool,
) -> HashSet<T> {
    let mut seen = HashSet::new();
    while let Some(id) = pending.pop() {
        if seen.insert(id)
            && !stop(id)
            && let Some(next) = graph.get(&id)
        {
            pending.extend(next);
        }
    }
    seen
}

pub(super) fn reachable(doc: &CaseDocument, dialectic: bool) -> HashSet<&str> {
    let mut graph = Graph::new();
    edges(doc, dialectic, |cause, user| {
        graph.entry(user).or_default().push(cause);
    });
    walk(&graph, vec![doc.case.root_goal.as_str()], |_| false)
}

pub(super) fn propagate(doc: &CaseDocument, affected: &mut BTreeSet<String>) {
    let mut graph = Graph::new();
    edges(doc, true, |cause, user| {
        graph.entry(cause).or_default().push(user);
    });
    let seeds = affected.iter().map(String::as_str).collect();
    *affected = walk(&graph, seeds, |_| false)
        .into_iter()
        .map(str::to_owned)
        .collect();
}

type Id<'a> = (&'a str, &'a str);

#[derive(Default)]
struct Index<'a> {
    graph: Graph<Id<'a>>,
    nodes: HashSet<Id<'a>>,
    goals: HashSet<Id<'a>>,
    points: HashMap<Id<'a>, &'a str>,
}

impl<'a> Index<'a> {
    fn add(&mut self, checked: &'a Checked) {
        let doc = &checked.document;
        let case = doc.case.id.as_str();
        self.nodes
            .extend(doc.nodes.iter().map(|n| (case, n.id.as_str())));
        self.goals
            .extend(checked.goal_support.keys().map(|n| (case, n.as_str())));
        for point in &checked.claim_points {
            for id in &point.targets {
                self.points.insert((case, id), &point.id);
            }
        }
        edges(doc, true, |cause, user| {
            self.graph
                .entry((case, cause))
                .or_default()
                .push((case, user));
        });
    }

    fn includes(&self, id: Id<'_>) -> bool {
        self.nodes.contains(&id) || self.graph.contains_key(&id)
    }

    // At most 16 explicit targets per batch. For each, visit each vertex and
    // edge at most twice: to the first Goal on every path, then to all users.
    fn trace(&self, id: Id<'a>, rows: &mut BTreeMap<&'a str, Row<'a>>) {
        if !self.includes(id) {
            return;
        }
        let direct = walk(&self.graph, vec![id], |key| self.goals.contains(&key));
        for key @ (case, item) in walk(&self.graph, vec![id], |_| false) {
            let row = rows.entry(case).or_default();
            if self.goals.contains(&key) {
                row.goals.insert(item);
                if direct.contains(&key) {
                    row.direct.insert(item);
                }
            }
            if self.nodes.contains(&key) {
                row.elements.insert(item);
            } else {
                row.relations.insert(item);
            }
            if let Some(point) = self.points.get(&key) {
                row.points.insert(*point);
            }
        }
    }
}

#[derive(Default)]
struct Row<'a> {
    goals: BTreeSet<&'a str>,
    direct: BTreeSet<&'a str>,
    elements: BTreeSet<&'a str>,
    relations: BTreeSet<&'a str>,
    points: BTreeSet<&'a str>,
}

impl Row<'_> {
    fn record(&self, old: Option<&Checked>, case: &Checked) -> Value {
        let goals: Vec<_> = self.goals.iter().map(|&id| {
            let mut goal = json!({"id":id,"direct":self.direct.contains(id),"supported":case.goal_support.get(id)});
            if let Some(old) = old && let Some(fields) = goal.as_object_mut() {
                fields.insert("previous_support".into(), json!(old.goal_support.get(id)));
            }
            goal
        }).collect();
        json!({"case_id":case.document.case.id, "revision":case.document.case.revision.number,
            "case_sha256":case.sha256,"goals":goals,"elements":self.elements,
            "relations":self.relations,"claim_points":self.points})
    }
}

// Traverse each revision separately. Combining the arcs first could invent a
// path through two mutually exclusive placements of a moved relationship.
pub(super) fn local(
    before: Option<&Checked>,
    case: &Checked,
    targets: &BTreeSet<String>,
) -> Result<Vec<Value>, ToolingError> {
    let mut old = Index::default();
    if let Some(before) = before {
        old.add(before);
    }
    let mut current = Index::default();
    current.add(case);
    let owner = case.document.case.id.as_str();
    let mut result = Vec::new();
    for target in targets {
        let mut rows = BTreeMap::new();
        let key = (owner, target.as_str());
        old.trace(key, &mut rows);
        current.trace(key, &mut rows);
        // An intermediate link can be both added and removed in one batch.
        // Only the two retained revisions can have dependents to reassess.
        if rows.is_empty() && before.is_some() {
            continue;
        }
        let row = rows
            .get(owner)
            .ok_or_else(|| reject("target", "select a node or relation in this case"))?;
        result.push(json!({"target":target, "affected":row.record(before, case)}));
    }
    Ok(result)
}

pub(super) fn linked(
    cases: &BTreeMap<&str, &Checked>,
    owner: &str,
    target: &str,
) -> Result<Vec<Value>, ToolingError> {
    let mut index = Index::default();
    for (&case, checked) in cases {
        index.add(checked);
        for node in &checked.document.nodes {
            if let Some(away) = &node.away {
                let other = cases
                    .get(away.module.as_str())
                    .ok_or_else(|| reject("case", "select the referenced module"))?;
                let goal = away.goal.as_ref().unwrap_or(&other.document.case.root_goal);
                index
                    .graph
                    .entry((&away.module, goal))
                    .or_default()
                    .push((case, &node.id));
            }
        }
    }
    let mut rows = BTreeMap::new();
    index.trace((owner, target), &mut rows);
    if rows.is_empty() {
        return Err(reject(
            "target",
            "select a case ID and a node or relation owned by that case",
        ));
    }
    Ok(cases
        .iter()
        .filter_map(|(id, case)| rows.get(id).map(|row| row.record(None, case)))
        .collect())
}
