//! The projection of a checked assurance case to a `regen.diagram/1` book
//! with `assurance_case` views (the interface of ReGen's diagram renderer).
//!
//! Each view is the argument beneath one Goal: the Goal, its Strategies and
//! the Goals beneath them are drawn whole; each further Goal's argument is
//! drawn while the view stays within the renderer's budget, and otherwise
//! opens as the Goal's child view. Contexts, Assumptions and Justifications
//! stand beside the element they qualify when they fit. A Solution shared by
//! two Goals of one view is one node with two supported-by edges. The book is
//! presentation only; the case remains the record.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

use crate::ToolingError;
use crate::assurance_case::{
    CaseView, LinkKind, LinkView, NodeKind, NodeView, Status, bounded_id, claim_kind_name,
    dimension_name, evidence_kind_name,
};
use crate::workspace::reject;

/// Elements the renderer's `assurance_case` layout admits in one view.
pub const MAX_VIEW_NODES: usize = 12;
/// Relations it admits in one view.
pub const MAX_VIEW_EDGES: usize = 16;
/// Levels of support in one view.
const MAX_LEVELS: usize = 6;
/// Elements in one level, counting the contextual elements beside them.
const MAX_PER_LEVEL: usize = 6;
/// Views in one book.
const MAX_VIEWS: usize = 32;
const MAX_LABEL: usize = 80;
const MAX_TITLE: usize = 60;
const MAX_TECHNICAL: usize = 160;

const fn status_name(status: Status) -> &'static str {
    match status {
        Status::Planned => "planned",
        Status::InProgress => "in_progress",
        Status::Supported => "supported",
        Status::Challenged => "challenged",
        Status::Unknown => "unknown",
        Status::NotRun => "not_run",
    }
}

/// At most `limit` characters, cut at a word boundary with an ellipsis.
fn shorten(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(limit - 1).collect();
    if let Some(space) = cut.rfind(' ').filter(|space| *space > limit / 2) {
        cut.truncate(space);
    }
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.', ' ']))
}

/// A diagram identifier: the renderer admits `[A-Za-z0-9_-]{1,64}`. Element
/// ids already are; the case id may hold `.` and up to 128 bytes, and a view
/// id adds a prefix, so a longer id is cut and closed with a short hash.
fn diagram_id(id: &str) -> String {
    bounded_id(&id.replace('.', "_"))
}

fn view_id(goal: &str) -> String {
    diagram_id(&format!("argument-{goal}"))
}

/// The renderer's node data for one element, with the Defeated decorator
/// and a claim point (GSN 1:5) on a Solution or Context.
fn data(node: &NodeView<'_>) -> Value {
    let mut value = element_data(node);
    if node.defeated {
        value["defeated"] = json!(true);
    }
    if let Some(label) = node.claim_point {
        value["claim_point"] = json!(shorten(label, MAX_LABEL));
    }
    value
}

fn element_data(node: &NodeView<'_>) -> Value {
    let status = status_name(node.status);
    match node.kind {
        NodeKind::Goal | NodeKind::Strategy => json!({
            "kind": node.kind_name, "statement": node.statement, "status": status,
            "undeveloped": node.undeveloped, "uninstantiated": node.uninstantiated,
        }),
        NodeKind::Solution => {
            let mut value = json!({"kind": "solution", "statement": node.statement, "status": status, "uninstantiated": node.uninstantiated});
            if let Some((key, sha256, kind, _)) = node.evidence {
                value["evidence"] = json!({
                    "path": key,
                    "sha256": sha256.trim_start_matches("sha256:"),
                    "kind": evidence_kind_name(kind),
                });
                if let Some(class) = node.evidence_class {
                    value["evidence"]["class"] = json!(class.name());
                }
            }
            value
        }
        NodeKind::AwayGoal => {
            let mut value = json!({
                "kind": "away_goal", "statement": node.statement,
                "module": shorten(node.away.map_or("", |(module, _)| module), MAX_LABEL),
                "status": status, "uninstantiated": node.uninstantiated,
            });
            // GSN 1:4.2: an Away Goal shows the identifier of the goal it repeats.
            if let Some((_, Some(goal))) = node.away {
                value["goal"] = json!(diagram_id(goal));
            }
            value
        }
        NodeKind::Context | NodeKind::Assumption | NodeKind::Justification | NodeKind::Module => {
            json!({
                "kind": node.kind_name, "statement": node.statement, "status": status, "uninstantiated": node.uninstantiated,
            })
        }
    }
}

/// The short machine text under a node's label.
fn technical(node: &NodeView<'_>) -> String {
    let text = match (node.kind, node.evidence, node.away) {
        // The file's name keeps a Solution's circle small; the inspector shows the path.
        (_, Some((key, _, _, dimension)), _) => format!(
            "{} · {}",
            key.rsplit('/').next().unwrap_or(key),
            dimension_name(dimension)
        ),
        (_, _, Some((module, Some(goal)))) => format!("{module}:{goal}"),
        (_, _, Some((module, None))) => module.to_owned(),
        (NodeKind::Goal, ..) => {
            let kind = node.claim_kind.map_or("", claim_kind_name);
            node.pcx_claim
                .map_or_else(|| kind.to_owned(), |claim| format!("{kind} · {claim}"))
        }
        _ => String::new(),
    };
    shorten(&text, MAX_TECHNICAL)
}

struct Graph<'a> {
    nodes: HashMap<&'a str, &'a NodeView<'a>>,
    links: HashMap<&'a str, &'a LinkView<'a>>,
    supported: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
    context: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
    /// Challenges by the element or relationship they target: (link, source).
    challenges: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
    /// Each element's position in the case, for refusals that name places only.
    position: HashMap<&'a str, usize>,
}

impl<'a> Graph<'a> {
    fn new(case: &'a CaseView<'a>) -> Self {
        let nodes = case.nodes.iter().map(|node| (node.id, node)).collect();
        let links = case.links.iter().map(|link| (link.id, link)).collect();
        let mut supported: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        let mut context: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        let mut challenges: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        for link in &case.links {
            let entry = (link.id, link.to);
            match link.kind {
                LinkKind::SupportedBy => supported.entry(link.from).or_default().push(entry),
                LinkKind::InContextOf => context.entry(link.from).or_default().push(entry),
                LinkKind::Challenges => challenges
                    .entry(link.to)
                    .or_default()
                    .push((link.id, link.from)),
            }
        }
        let position = case
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id, index))
            .collect();
        Self {
            nodes,
            links,
            supported,
            context,
            challenges,
            position,
        }
    }

    fn children(&self, id: &str) -> &[(&'a str, &'a str)] {
        self.supported.get(id).map_or(&[][..], Vec::as_slice)
    }
}

/// One view in the making: what is drawn, and the relations between it.
#[derive(Clone)]
struct Draft<'a> {
    nodes: Vec<&'a str>,
    present: BTreeSet<&'a str>,
    /// link, from, to, relation
    edges: Vec<(&'a str, &'a str, &'a str, &'static str)>,
}

impl<'a> Draft<'a> {
    fn add(&mut self, id: &'a str) {
        if self.present.insert(id) {
            self.nodes.push(id);
        }
    }

    /// Whether the drawing is within every budget of one view: elements,
    /// relations, levels of support and elements per level.
    fn admissible(&self) -> bool {
        if self.nodes.len() > MAX_VIEW_NODES || self.edges.len() > MAX_VIEW_EDGES {
            return false;
        }
        // Longest supported-by path to each element, from the drawn edges.
        let mut level: BTreeMap<&str, usize> = BTreeMap::new();
        let Some(root) = self.nodes.first() else {
            return true;
        };
        level.insert(root, 0);
        for _ in 0..=self.nodes.len() {
            let mut changed = false;
            for (_, from, to, relation) in &self.edges {
                if *relation != "supported_by" {
                    continue;
                }
                if let Some(above) = level.get(from).copied()
                    && level.get(to).is_none_or(|current| *current < above + 1)
                {
                    level.insert(to, above + 1);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // A contextual element stands in the row of the first element it
        // qualifies; a challenging element without support beside what it
        // challenges (a relationship: beside the element it leaves).
        for _ in 0..self.nodes.len() {
            let mut changed = false;
            for id in &self.nodes {
                if level.contains_key(id) {
                    continue;
                }
                let beside =
                    self.edges
                        .iter()
                        .find_map(|(_, from, to, relation)| match *relation {
                            "in_context_of" if to == id => level.get(from).copied(),
                            "challenges" if from == id => level.get(to).copied().or_else(|| {
                                self.edges
                                    .iter()
                                    .find(|(link, ..)| link == to)
                                    .and_then(|(_, leaves, _, _)| level.get(leaves).copied())
                            }),
                            _ => None,
                        });
                if let Some(row) = beside {
                    level.insert(id, row);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut rows: BTreeMap<usize, usize> = BTreeMap::new();
        for id in &self.nodes {
            let Some(row) = level.get(id).copied() else {
                return false;
            };
            if row >= MAX_LEVELS {
                return false;
            }
            *rows.entry(row).or_default() += 1;
        }
        rows.values().all(|count| *count <= MAX_PER_LEVEL)
    }

    /// Draw every challenge to a drawn element or relationship that fits,
    /// with its source; then challenges to those, and so on.
    fn challenge(&mut self, graph: &Graph<'a>) {
        loop {
            let targets: Vec<&'a str> = self
                .nodes
                .iter()
                .copied()
                .chain(self.edges.iter().map(|edge| edge.0))
                .collect();
            let mut added = false;
            for target in targets {
                for (link, source) in graph.challenges.get(target).into_iter().flatten() {
                    if self.edges.iter().any(|edge| edge.0 == *link) {
                        continue;
                    }
                    let before = self.clone();
                    self.add(source);
                    self.edges.push((link, source, target, "challenges"));
                    if self.admissible() {
                        added = true;
                    } else {
                        *self = before;
                    }
                }
            }
            if !added {
                return;
            }
        }
    }

    /// Draw the Contexts, Assumptions and Justifications of `id` that fit.
    fn attach(&mut self, graph: &Graph<'a>, id: &'a str) {
        for (link, other) in graph.context.get(id).into_iter().flatten() {
            if self.edges.iter().any(|edge| edge.0 == *link) {
                continue;
            }
            let before = self.clone();
            self.add(other);
            self.edges.push((link, id, other, "in_context_of"));
            if !self.admissible() {
                *self = before;
            }
        }
    }
}

/// Draw `goal`'s supported-by children and, beneath each of its Strategies,
/// the Strategy's children, as one block. Returns the Goals drawn whose own
/// argument may follow, or `None` when the block does not fit (refused when
/// `mandatory`).
fn expand<'a>(
    graph: &Graph<'a>,
    draft: &mut Draft<'a>,
    goal: &'a str,
    mandatory: bool,
) -> Result<Option<Vec<&'a str>>, ToolingError> {
    let children = graph.children(goal);
    if children.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let before = draft.clone();
    let mut goals = Vec::new();
    for (link, child) in children {
        draft.add(child);
        draft.edges.push((link, goal, child, "supported_by"));
        if graph.nodes[child].kind == NodeKind::Strategy {
            for (inner, grandchild) in graph.children(child) {
                draft.add(grandchild);
                draft.edges.push((inner, child, grandchild, "supported_by"));
                if graph.nodes[grandchild].kind == NodeKind::Goal {
                    goals.push(*grandchild);
                }
            }
        } else if graph.nodes[child].kind == NodeKind::Goal {
            goals.push(*child);
        }
    }
    if !draft.admissible() {
        *draft = before;
        if mandatory {
            return Err(reject(
                format!("assurance_case.nodes[{}]", graph.position[goal]),
                "a Goal's argument down to the Goals beneath its Strategies does not fit one diagram view (12 elements, 16 relations, 6 per level); split it with a further Goal",
            ));
        }
        return Ok(None);
    }
    Ok(Some(goals))
}

/// One view: the argument beneath `goal`, and the Goals whose argument opens as a child view.
fn view<'a>(graph: &Graph<'a>, goal: &'a str) -> Result<(Draft<'a>, Vec<&'a str>), ToolingError> {
    let mut draft = Draft {
        nodes: Vec::new(),
        present: BTreeSet::new(),
        edges: Vec::new(),
    };
    draft.add(goal);
    let mut batch = expand(graph, &mut draft, goal, true)?.unwrap_or_default();
    // What qualifies the drawn argument comes before deeper arguments.
    for id in draft.nodes.clone() {
        if matches!(graph.nodes[id].kind, NodeKind::Goal | NodeKind::Strategy) {
            draft.attach(graph, id);
        }
    }
    // Then the dialectic: what challenges the drawn argument stands beside it.
    draft.challenge(graph);
    // Each further level of Goals is drawn whole or not at all, so a view
    // never shows one sibling's argument and hides another's.
    let mut expanded = BTreeSet::from([goal]);
    while !batch.is_empty() {
        let before = draft.clone();
        let mut next = Vec::new();
        let mut fits = true;
        for id in batch {
            if !expanded.insert(id) {
                continue;
            }
            match expand(graph, &mut draft, id, false)? {
                Some(more) => next.extend(more),
                None => {
                    fits = false;
                    break;
                }
            }
        }
        if !fits {
            draft = before;
            break;
        }
        let drawn = draft.nodes.clone();
        for id in drawn {
            if matches!(graph.nodes[id].kind, NodeKind::Goal | NodeKind::Strategy) {
                draft.attach(graph, id);
            }
        }
        draft.challenge(graph);
        batch = next;
    }
    // A drawn Goal whose argument, or a challenge to it, its context or its
    // relationships, is not drawn here opens it as a child view.
    let drawn = |link: &str| draft.edges.iter().any(|edge| edge.0 == link);
    let mut deferred = Vec::new();
    for id in &draft.nodes {
        if *id == goal || graph.nodes[id].kind != NodeKind::Goal {
            continue;
        }
        let children = graph.children(id);
        let context = graph.context.get(id).map_or(&[][..], Vec::as_slice);
        let challenged = std::iter::once(*id)
            .chain(
                children
                    .iter()
                    .chain(context)
                    .flat_map(|(link, target)| [*link, *target]),
            )
            .flat_map(|target| graph.challenges.get(target).into_iter().flatten())
            .any(|(link, _)| !drawn(link));
        if challenged || (!children.is_empty() && !children.iter().all(|(link, _)| drawn(link))) {
            deferred.push(*id);
        }
    }
    Ok((draft, deferred))
}

fn node_value(node: &NodeView<'_>, child: Option<String>, focal: bool) -> Value {
    let mut value = json!({
        "id": diagram_id(node.id),
        "label": shorten(node.statement, MAX_LABEL),
        "description": node.statement,
        "technical": technical(node),
        "data": data(node),
    });
    if focal {
        value["focal"] = json!(true);
    }
    if let Some(child) = child {
        value["child"] = json!(child);
    }
    value
}

/// The book for one checked case.
pub(crate) fn book(case: &CaseView<'_>) -> Result<Value, ToolingError> {
    let graph = Graph::new(case);
    let mut views = Vec::new();
    // A confidence argument the main argument does not reach opens as its own
    // view after the argument (GSN 1:5.3.1: a separate argument).
    let mut main = BTreeSet::from([case.root_goal]);
    let mut stack = vec![case.root_goal];
    while let Some(id) = stack.pop() {
        for (_, next) in graph
            .children(id)
            .iter()
            .chain(graph.context.get(id).into_iter().flatten())
        {
            if main.insert(next) {
                stack.push(next);
            }
        }
    }
    let mut pending: Vec<&str> = Vec::new();
    for point in case.claim_points.iter().rev() {
        if let Some((goal, node)) = graph.nodes.get_key_value(point.confidence.as_str())
            && matches!(node.kind, NodeKind::Goal | NodeKind::AwayGoal)
            && !main.contains(goal)
            && !pending.contains(goal)
        {
            pending.push(goal);
        }
    }
    pending.push(case.root_goal);
    let mut done = BTreeSet::new();
    while let Some(goal) = pending.pop() {
        if !done.insert(goal) {
            continue;
        }
        if views.len() == MAX_VIEWS {
            return Err(reject(
                "assurance_case",
                "the case needs more than 32 diagram views; project a module of it",
            ));
        }
        let (draft, deferred) = view(&graph, goal)?;
        let nodes: Vec<Value> = draft
            .nodes
            .iter()
            .map(|id| {
                let child = deferred.contains(id).then(|| view_id(id));
                node_value(graph.nodes[id], child, *id == goal)
            })
            .collect();
        let edges: Vec<Value> = draft
            .edges
            .iter()
            .map(|(link, from, to, relation)| {
                let mut edge = json!({"id": diagram_id(link), "from": diagram_id(from), "to": diagram_id(to), "relation": relation});
                if graph.links.get(link).is_some_and(|link| link.defeated) {
                    edge["defeated"] = json!(true);
                }
                // A claim point spanning a Goal's several SupportedBy legs (GSN 1:5.3.5) names each leg; the
                // renderer draws it once, on their shared trunk (Figure 1:5-3).
                if let Some(label) = graph.links.get(link).and_then(|link| link.claim_point) {
                    edge["claim_point"] = json!(shorten(label, MAX_LABEL));
                }
                edge
            })
            .collect();
        let node = graph.nodes[goal];
        let undeveloped = draft
            .nodes
            .iter()
            .filter(|id| graph.nodes[*id].undeveloped)
            .count();
        let mut notes = Vec::new();
        if undeveloped > 0 {
            notes.push(format!(
                "{undeveloped} undeveloped element(s) in this view: each is a recorded gap."
            ));
        }
        if !deferred.is_empty() {
            notes.push(format!(
                "{} Goal(s) open their own argument as a child view.",
                deferred.len()
            ));
        }
        let hidden: usize = draft
            .nodes
            .iter()
            .copied()
            .chain(draft.edges.iter().map(|edge| edge.0))
            .flat_map(|target| graph.challenges.get(target).into_iter().flatten())
            .filter(|(link, _)| !draft.edges.iter().any(|edge| edge.0 == *link))
            .count();
        if hidden > 0 {
            notes.push(format!(
                "{hidden} challenge(s) to drawn elements are drawn in a child view or recorded in the case."
            ));
        }
        // Claim points, not decorated legs: one spanning several legs counts once.
        let points = draft
            .nodes
            .iter()
            .filter_map(|id| graph.nodes[*id].claim_point)
            .chain(
                draft
                    .edges
                    .iter()
                    .filter_map(|edge| graph.links.get(edge.0).and_then(|link| link.claim_point)),
            )
            .collect::<BTreeSet<_>>()
            .len();
        if points > 0 {
            notes.push(format!(
                "{points} claim point(s) in this view: each solid square names the confidence argument a reviewer judges there."
            ));
        }
        let title = if goal == case.root_goal {
            case.title
        } else {
            node.statement
        };
        views.push(json!({
            "id": view_id(goal),
            "title": shorten(title, MAX_TITLE),
            "description": node.statement,
            "size": "fit",
            "layout": {"kind": "assurance_case"},
            "nodes": nodes,
            "edges": edges,
            "notes": notes,
        }));
        pending.extend(deferred.into_iter().rev());
    }
    Ok(json!({
        "format": "regen.diagram/1",
        "id": diagram_id(case.id),
        "title": shorten(case.title, MAX_TITLE),
        "description": format!("{} (revision {}, {})", case.subject, case.revision, case.sha256),
        "root": view_id(case.root_goal),
        "views": views,
    }))
}
