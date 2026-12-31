//! Resolve references before judging support. The same edges carry gaps and
//! revision impact back to their consumers, once per namespaced element.

use super::Cases;
use crate::assurance_case::{
    Challenge, Checked, ClaimKind, EvidenceKind, Link, LinkKind, Node, SEMANTICS, Status,
    ToolingError, claim_kind_name, reject,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub(super) struct Id<'a> {
    case: &'a str,
    node: &'a str,
}

#[derive(Serialize)]
struct Dependency<'a> {
    target: Id<'a>,
    relation: &'static str,
    via: &'a str,
}

#[derive(Default)]
pub(super) struct Work<'a> {
    dependencies: Vec<Dependency<'a>>,
    cycles: Vec<Dependency<'a>>,
    links: Vec<&'a Link>,
    answered: Vec<Id<'a>>,
    challenges: Vec<&'a Challenge>,
    defeated_links: Vec<&'a str>,
}

type Graph<'a> = BTreeMap<Id<'a>, Work<'a>>;

/// Kahn's algorithm, with stable tie breaking and no recursion through case data.
fn ordered<T: Copy + Ord>(
    items: impl Iterator<Item = T>,
    edges: impl Iterator<Item = (T, T)>,
) -> Result<Vec<T>, ToolingError> {
    let mut remaining: BTreeMap<_, usize> = items.map(|id| (id, 0)).collect();
    let mut parents: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (from, to) in edges {
        let count = remaining
            .get_mut(&from)
            .ok_or_else(|| reject("assurance_set", "unknown dependency source"))?;
        *count += 1;
        parents.entry(to).or_default().push(from);
    }
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .filter_map(|(&id, &n)| (n == 0).then_some(id))
        .collect();
    let mut order = Vec::with_capacity(remaining.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        for parent in parents.get(&id).into_iter().flatten() {
            if let Some(count) = remaining.get_mut(parent) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(*parent);
                }
            }
        }
    }
    if order.len() != remaining.len() {
        return Err(reject(
            "assurance_set",
            "remove the cycle in argument dependencies",
        ));
    }
    Ok(order)
}

pub(super) fn validate<'a>(
    root: &str,
    cases: &'a Cases,
    track_links: bool,
) -> Result<Graph<'a>, ToolingError> {
    let mut graph = Graph::new();
    let mut modules = BTreeSet::new();
    let goals: BTreeSet<_> = cases
        .iter()
        .flat_map(|(case, item)| {
            item.checked
                .goal_support
                .keys()
                .map(|node| (case.as_str(), node.as_str()))
        })
        .collect();
    for (case, item) in cases {
        let checked = &item.checked;
        let doc = &checked.document;
        let id = |node: &'a str| Id { case, node };
        let declared: BTreeSet<_> = doc.case.modules.iter().map(|m| &m.id).collect();
        for node in &doc.nodes {
            let work = graph.entry(id(&node.id)).or_default();
            let Some(away) = &node.away else { continue };
            let place = || format!("{case}:{}.away", node.id);
            let target = &cases
                .get(&away.module)
                .ok_or_else(|| reject(place(), "select the referenced module in the set"))?
                .checked
                .document;
            if !declared.contains(&away.module)
                || node.module.as_ref().is_some_and(|m| m != &away.module)
            {
                return Err(reject(
                    place(),
                    "declare the same module in case.modules, away.module and any node.module",
                ));
            }
            let goal = away.goal.as_ref().unwrap_or(&target.case.root_goal);
            if !goals.contains(&(away.module.as_str(), goal.as_str())) {
                return Err(reject(place(), "reference a Goal of the selected case"));
            }
            modules.insert((case.as_str(), away.module.as_str()));
            work.dependencies.push(Dependency {
                target: Id {
                    case: &away.module,
                    node: goal,
                },
                relation: "away",
                via: &node.id,
            });
        }
        local_edges(&mut graph, case, checked, track_links);
    }
    // With no cycles, every vertex except the declared root must have an
    // incoming reference. This also rejects disconnected components.
    ordered(cases.keys().map(String::as_str), modules.iter().copied())?;
    if cases
        .keys()
        .any(|id| id != root && !modules.iter().any(|(_, to)| to == id))
    {
        return Err(reject(
            "assurance_set.cases",
            "orphan case: connect every member to the selected root",
        ));
    }
    Ok(graph)
}

fn local_edges<'a>(graph: &mut Graph<'a>, case: &'a str, checked: &'a Checked, track_links: bool) {
    let doc = &checked.document;
    let id = |node: &'a str| Id { case, node };
    let links: BTreeMap<_, _> = doc.links.iter().map(|l| (l.id.as_str(), l)).collect();
    let defeated: BTreeSet<_> = checked.defeated_links.iter().collect();
    for link in &doc.links {
        let work = graph.entry(id(&link.from)).or_default();
        if track_links {
            work.links.push(link);
        }
        let relation = match link.kind {
            LinkKind::SupportedBy => "supported_by",
            LinkKind::InContextOf => "in_context_of",
            LinkKind::Challenges => continue,
        };
        work.dependencies.push(Dependency {
            target: id(&link.to),
            relation,
            via: &link.id,
        });
        if defeated.contains(&link.id) {
            work.defeated_links.push(&link.id);
        }
    }
    for point in &checked.claim_points {
        graph
            .entry(id(&point.subject))
            .or_default()
            .dependencies
            .push(Dependency {
                target: id(&point.confidence),
                relation: "confidence",
                via: &point.id,
            });
    }
    for challenge in &checked.challenges {
        let subject = links
            .get(challenge.to.as_str())
            .map_or(&challenge.to, |l| &l.from);
        let work = graph.entry(id(subject)).or_default();
        // Keep the relationship on its consumer for revision comparison,
        // even when a counter-argument has neutralized the attack.
        if track_links && let Some(link) = links.get(challenge.id.as_str()) {
            work.links.push(link);
            if challenge.status == "defeated" {
                work.answered.push(id(&challenge.from));
            }
        }
        if challenge.status == "defeated" {
            continue;
        }
        if challenge.status == "open" {
            work.challenges.push(challenge);
        }
        if subject != &challenge.from {
            work.dependencies.push(Dependency {
                target: id(&challenge.from),
                relation: "challenges",
                via: &challenge.id,
            });
        }
    }
}

#[derive(Default)]
struct Support {
    observed: bool,
    formal: bool,
}

#[derive(Default)]
struct State {
    support: Support,
    open: bool,
}

fn assess<'a>(
    node: &Node,
    work: &'a Work<'a>,
    states: &BTreeMap<Id<'_>, State>,
) -> (State, Vec<&'a Dependency<'a>>) {
    let mut state = State::default();
    if let Some(evidence) = &node.evidence {
        state.support.observed = evidence.kind == EvidenceKind::Observed;
        state.support.formal = evidence.kind == EvidenceKind::Formal;
    }
    let mut blocked = Vec::new();
    for edge in &work.dependencies {
        if let Some(child) = states.get(&edge.target) {
            if matches!(edge.relation, "supported_by" | "away") {
                state.support.observed |= child.support.observed;
                state.support.formal |= child.support.formal;
            }
            if child.open {
                blocked.push(edge);
            }
        }
    }
    (state, blocked)
}

fn requirement(node: &Node) -> Option<&'static str> {
    match node.claim_kind? {
        ClaimKind::Observed => Some("observed"),
        ClaimKind::Formal => Some("formal"),
        ClaimKind::DesignGoal | ClaimKind::Hypothesis => {
            Some("supporting argument or bound evidence")
        }
    }
}

fn gaps(
    node: &Node,
    work: &Work<'_>,
    support: Option<&Support>,
    repair: bool,
    defeated: bool,
    required: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if repair {
        reasons.push("restore_or_replace_evidence");
    }
    let countered = defeated && !required && !node.undeveloped;
    if !work.challenges.is_empty() || (!countered && node.status == Status::Challenged) {
        reasons.push("resolve_challenge");
    }
    if work.cycles.iter().any(|edge| edge.relation == "confidence") {
        reasons.push("resolve_confidence_cycle");
    }
    if !countered && (defeated || !work.defeated_links.is_empty()) {
        reasons.push("revise_defeated_argument");
    }
    if node.uninstantiated {
        reasons.push("instantiate");
    }
    if countered {
        return reasons;
    }
    if node.undeveloped {
        reasons.push("develop");
    }
    if let Some(support) = support
        && (node.claim_kind == Some(ClaimKind::Observed) && !support.observed
            || node.claim_kind == Some(ClaimKind::Formal) && !support.formal)
    {
        reasons.push("supply_required_evidence");
    }
    if node.status != Status::Supported && reasons.is_empty() {
        reasons.push("resolve_status");
    }
    reasons
}

type Consumers<'a> = BTreeMap<Id<'a>, Vec<Id<'a>>>;

// Only support and module references must be acyclic. Find strongly connected
// components by two iterative DFS passes. Keep circular challenges and claim
// points visible as work, not as prerequisites that can never become ready.
fn separate_cycles<'a>(graph: &mut Graph<'a>, consumers: &Consumers<'a>) {
    let mut seen = BTreeSet::new();
    let mut finish = Vec::with_capacity(graph.len());
    let mut stack = Vec::new();
    for &start in graph.keys() {
        stack.push((start, false));
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                finish.push(id);
            } else if seen.insert(id) {
                stack.push((id, true));
                if let Some(work) = graph.get(&id) {
                    stack.extend(work.dependencies.iter().map(|d| (d.target, false)));
                }
            }
        }
    }
    let mut pending = Vec::new();
    let mut component = BTreeSet::new();
    for start in finish.into_iter().rev() {
        if !seen.remove(&start) {
            continue;
        }
        component.clear();
        pending.push(start);
        while let Some(id) = pending.pop() {
            component.insert(id);
            for &parent in consumers.get(&id).into_iter().flatten() {
                if seen.remove(&parent) {
                    pending.push(parent);
                }
            }
        }
        for id in &component {
            if let Some(work) = graph.get_mut(id) {
                work.cycles.extend(work.dependencies.extract_if(.., |edge| {
                    matches!(edge.relation, "confidence" | "challenges")
                        && component.contains(&edge.target)
                }));
            }
        }
    }
}

fn prepare<'a>(
    graph: &mut Graph<'a>,
    cases: &'a Cases,
    previous: Option<(&Cases, &Graph<'_>)>,
) -> (BTreeSet<Id<'a>>, BTreeSet<Id<'a>>) {
    let mut required = BTreeSet::new();
    let mut consumers = Consumers::new();
    let cyclic_possible = cases
        .values()
        .any(|item| !item.checked.claim_points.is_empty() || !item.checked.challenges.is_empty());
    if !cyclic_possible && previous.is_none() {
        return (required, BTreeSet::new());
    }
    for (&id, work) in graph.iter() {
        for edge in &work.dependencies {
            consumers.entry(edge.target).or_default().push(id);
            if cyclic_possible && edge.relation != "challenges" {
                required.insert(edge.target);
            }
        }
    }
    if cyclic_possible {
        separate_cycles(graph, &consumers);
    }
    let mut affected = BTreeSet::new();
    if let Some((before, old_graph)) = previous {
        // A defeated attack no longer blocks support, but changing its
        // argument still warrants reassessing the target.
        for (&id, work) in graph.iter() {
            for &source in &work.answered {
                consumers.entry(source).or_default().push(id);
            }
        }
        let mut pending = Vec::new();
        for (case, item) in cases {
            let Some(old) = before.get(case) else {
                continue;
            };
            if old.checked.sha256 == item.checked.sha256 {
                continue;
            }
            for node in &item.checked.document.nodes {
                let id = Id {
                    case,
                    node: &node.id,
                };
                if changed(&old.checked, &item.checked, node)
                    || old_graph.get(&id).map(|w| &w.links) != graph.get(&id).map(|w| &w.links)
                {
                    pending.push(id);
                }
            }
        }
        while let Some(id) = pending.pop() {
            if affected.insert(id) {
                pending.extend(consumers.get(&id).into_iter().flatten().copied());
            }
        }
    }
    (required, affected)
}

pub(super) fn report(
    root: &str,
    cases: &Cases,
    previous: Option<(&Cases, &Graph<'_>)>,
    planning: bool,
) -> Result<Map<String, Value>, ToolingError> {
    let mut graph = validate(root, cases, previous.is_some())?;
    let (required, affected) = prepare(&mut graph, cases, previous);
    let order = ordered(
        graph.keys().copied(),
        graph
            .iter()
            .flat_map(|(&id, work)| work.dependencies.iter().map(move |d| (id, d.target))),
    )?;
    let mut states = BTreeMap::new();
    let mut open = BTreeSet::new();
    let mut impact = Vec::new();
    let mut steps = Vec::new();
    let mut references = Vec::new();
    for id in order {
        let item = cases
            .get(id.case)
            .ok_or_else(|| reject(id.case, "unknown case"))?;
        let checked = &item.checked;
        let node = checked
            .document
            .nodes
            .iter()
            .find(|n| n.id == id.node)
            .ok_or_else(|| reject(id.node, "unknown node"))?;
        let work = graph
            .get(&id)
            .ok_or_else(|| reject(id.node, "unknown dependency"))?;
        let (mut state, blocked) = assess(node, work, &states);
        let repairs = item.stale.get(id.node);
        let reasons = gaps(
            node,
            work,
            blocked.is_empty().then_some(&state.support),
            repairs.is_some(),
            checked.defeated_elements.contains(&node.id),
            id.node == checked.document.case.root_goal || required.contains(&id),
        );
        state.open = !reasons.is_empty() || !blocked.is_empty();
        if affected.contains(&id) {
            impact.push(id);
        }
        if let Some(edge) = work
            .dependencies
            .iter()
            .find(|edge| edge.relation == "away")
        {
            references.push(json!({"origin":id, "target":edge.target, "target_supported":states.get(&edge.target).is_some_and(|s| !s.open)}));
        }
        if state.open {
            open.insert(id);
            if planning {
                let mut step = json!({
                    "origin":id, "kind":node.kind, "statement":node.statement,
                    "status":node.status, "claim_kind":node.claim_kind.map(claim_kind_name),
                    "required_evidence":requirement(node), "stale_evidence":repairs,
                    "action":reasons.first().copied().unwrap_or("reassess_support"),
                    "gaps":reasons, "challenges":work.challenges, "defeated_links":work.defeated_links,
                    "ready":blocked.is_empty(), "prerequisites":blocked,
                });
                if !work.cycles.is_empty()
                    && let Value::Object(fields) = &mut step
                {
                    fields.insert("cyclic_dependencies".into(), json!(work.cycles));
                }
                steps.push(step);
            }
        }
        states.insert(id, state);
    }
    let format = if planning {
        "critx.assurance-set-plan/1"
    } else {
        "critx.assurance-set-check/1"
    };
    let mut result = Map::from_iter([
        ("format".into(), format.into()),
        ("root".into(), root.into()),
        ("cases".into(), members(cases, &open)),
        ("references".into(), Value::Array(references)),
        ("open".into(), json!(open)),
        (
            "complete".into(),
            json!(open.is_empty() && cases.values().all(|c| c.checked.complete)),
        ),
        ("semantics".into(), SEMANTICS.into()),
        ("domain_acceptance".into(), false.into()),
        ("external_authority".into(), false.into()),
    ]);
    if planning {
        result.insert("steps".into(), Value::Array(steps));
    }
    if previous.is_some() {
        result.insert("reassess".into(), json!(impact));
    }
    Ok(result)
}

fn members(cases: &Cases, open: &BTreeSet<Id<'_>>) -> Value {
    let mut members = Vec::with_capacity(cases.len());
    for (id, item) in cases {
        let case = &item.checked;
        members.push(json!({
            "id":id, "key":case.case_key, "case_sha256":case.sha256,
            "revision":case.document.case.revision.number, "root_goal":case.document.case.root_goal,
            "solutions_bound":case.bindings.len(), "citations_bound":case.citations.len(),
            "complete":case.complete && !open.iter().any(|n| n.case == id),
        }));
    }
    Value::Array(members)
}

fn changed(before: &Checked, after: &Checked, node: &Node) -> bool {
    let old = &before.document;
    let new = &after.document;
    old.case.subject != new.case.subject
        || (new.case.root_goal == node.id
            && (old.case.root_goal != new.case.root_goal || old.case.modules != new.case.modules))
        || old.nodes.iter().find(|n| n.id == node.id) != Some(node)
}
