use super::{BTreeMap, BTreeSet, Declarations, Graph, Result, Step, refusal};
use crate::release_description::{DerivedEdge, Refusal};
use std::collections::HashMap;

type Needs = BTreeMap<String, BTreeSet<String>>;
type Edges<'a> = BTreeMap<&'a str, BTreeMap<&'a str, Edge>>;
struct Edge {
    pointer: String,
    rule: Option<&'static str>,
}

fn authored<'a>(g: &Graph<'a>, d: &Declarations<'_>) -> Result<Edges<'a>> {
    let mut edges = Edges::new();
    for s in g.steps.values() {
        let deps = edges.entry(s.id).or_default();
        for n in s.node.member("needs")?.rows()? {
            let id = n.name()?;
            if !g.steps.contains_key(id) {
                return Err(n.error(("unknown_need", "Name a declared step prerequisite.")));
            }
            if deps.contains_key(id) {
                return Err(n.error(super::DUPLICATE));
            }
            deps.insert(
                id,
                Edge {
                    pointer: n.at,
                    rule: None,
                },
            );
        }
        let mut keys = BTreeSet::new();
        for n in s.node.member("inputs")?.rows()? {
            let key = n.text()?;
            if !keys.insert(key) {
                return Err(n.error(("duplicate_input", "List each input key once.")));
            }
            if !d.units.contains_key(key) {
                let id = g.outputs.get(n.key()?).ok_or_else(|| {
                    n.error(("unknown_input", "Name a unit or a declared step output."))
                })?;
                deps.entry(id).or_insert(Edge {
                    pointer: n.at,
                    rule: None,
                });
            }
        }
    }
    Ok(edges)
}

fn cycle(edges: &Edges<'_>, path: &[&str], target: &str) -> Refusal {
    let nodes = path.iter().copied().skip_while(|id| *id != target);
    let mut pointer = None;
    let mut detail = String::new();
    for (id, prior) in nodes.clone().zip(nodes.skip(1).chain([target])) {
        if let Some(edge) = edges.get(id).and_then(|deps| deps.get(prior)) {
            if let Some(rule) = edge.rule {
                detail = format!("{id} requires {prior} ({rule} in the same scope).");
            } else if pointer.is_none_or(|p: &str| edge.pointer.as_str() < p) {
                pointer = Some(edge.pointer.as_str());
            }
        }
    }
    let mut r = refusal(
        pointer.unwrap_or_default().into(),
        (
            "cycle",
            "Change needs or inputs on this cycle to put each prerequisite before its consumer.",
        ),
    );
    r.detail = detail;
    r
}

// Iterative postorder: a long needs chain must not consume the process stack.
fn ordered<'a>(edges: &Edges<'a>) -> Result<Vec<&'a str>> {
    let mut done = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut order = Vec::with_capacity(edges.len());
    for (&id, deps) in edges {
        if done.contains(id) {
            continue;
        }
        active.insert(id);
        let mut stack = vec![(id, deps.keys())];
        while let Some((id, children)) = stack.last_mut() {
            if let Some(&next) = children.next() {
                if done.contains(next) {
                    continue;
                }
                if !active.insert(next) {
                    return Err(cycle(
                        edges,
                        &stack.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                        next,
                    ));
                }
                if let Some(deps) = edges.get(next) {
                    stack.push((next, deps.keys()));
                }
            } else {
                done.insert(*id);
                active.remove(id);
                order.push(*id);
                stack.pop();
            }
        }
    }
    Ok(order)
}

#[derive(Default)]
struct Group<'a> {
    producers: Vec<&'a str>,
    consumers: Vec<(&'a Step<'a>, bool)>,
}
type Scoped<'a> = (&'static str, &'a str, bool);
fn groups<'a>(g: &'a Graph<'a>) -> BTreeMap<Scoped<'a>, Group<'a>> {
    let mut groups = BTreeMap::<_, Group<'a>>::new();
    let mut signatures = BTreeSet::new();
    for s in g.steps.values() {
        for (&after, optional) in s
            .kind
            .after
            .iter()
            .map(|r| (r, false))
            .chain(s.kind.after_if_present.iter().map(|r| (r, true)))
        {
            if after.starts_with('?') && s.selector != "unit" {
                continue;
            }
            let rule = after.trim_start_matches('?');
            let unit = s.selector == "unit"
                && super::KINDS.iter().any(|k| k.name == rule && k.unit_only());
            let scope = if unit { s.subject } else { s.repo };
            signatures.insert((rule, unit));
            groups
                .entry((rule, scope, unit))
                .or_default()
                .consumers
                .push((s, optional));
        }
    }
    for s in g.steps.values() {
        for &(rule, unit) in &signatures {
            if rule.split('/').any(|k| k == s.kind.name)
                && let Some(group) =
                    groups.get_mut(&(rule, if unit { s.subject } else { s.repo }, unit))
            {
                group.producers.push(s.id);
            }
        }
    }
    groups
}

fn missing(s: &Step<'_>, scope: &str, rule: &str, detail: &str) -> Refusal {
    let mut err = refusal(
        s.node.path("needs"),
        (
            "required_predecessor",
            "Declare a matching step and order it before this step using needs or inputs.",
        ),
    );
    let id = s.id;
    let kind = s.kind.name;
    err.detail = format!("{id} ({kind}) requires {rule} in {scope} before it. {detail}");
    err
}

// Carry one bit per query through authored needs and inputs. A group never
// matches its own consumer's kind, so including the seeds is harmless.
fn propagate<'a>(
    mut bits: HashMap<&'a str, u64>,
    edges: &Edges<'a>,
    order: &[&'a str],
) -> HashMap<&'a str, u64> {
    for &id in order {
        let mask = edges
            .get(id)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .fold(0, |m, p| m | bits.get(p).copied().unwrap_or(0));
        if mask != 0 {
            *bits.entry(id).or_default() |= mask;
        }
    }
    bits
}

fn derive(g: &Graph<'_>, edges: &Edges<'_>, order: &[&str]) -> Result<Vec<DerivedEdge>> {
    let groups: Vec<_> = groups(g).into_iter().collect();
    let mut unresolved = Vec::new();
    for chunk in groups.chunks(64) {
        let mut seeds = HashMap::new();
        for (i, (_, group)) in chunk.iter().enumerate() {
            for id in &group.producers {
                *seeds.entry(*id).or_insert(0_u64) |= 1 << i;
            }
        }
        let reached = propagate(seeds, edges, order);
        for (i, ((rule, scope, _), group)) in chunk.iter().enumerate() {
            for &(s, optional) in &group.consumers {
                if reached.get(s.id).is_some_and(|mask| mask & (1 << i) != 0) {
                    continue;
                }
                if group.producers.is_empty() {
                    if !optional {
                        return Err(missing(s, scope, rule, "Add a matching step before it."));
                    }
                } else {
                    unresolved.push((s, *scope, *rule, optional, group.producers.as_slice()));
                }
            }
        }
    }
    // Seed consumers separately: a producer later than one consumer can be
    // unordered with another consumer in the very same group.
    let mut result = Vec::new();
    for chunk in unresolved.chunks(64) {
        let mut seeds = HashMap::new();
        for (i, (s, ..)) in chunk.iter().enumerate() {
            *seeds.entry(s.id).or_default() |= 1 << i;
        }
        let later = propagate(seeds, edges, order);
        for (i, &(s, scope, rule, optional, producers)) in chunk.iter().enumerate() {
            let mut unordered = producers
                .iter()
                .copied()
                .filter(|p| later.get(p).is_none_or(|mask| mask & (1 << i) == 0));
            let first = unordered.next();
            let second = unordered.next();
            if let (Some(prior), None) = (first, second)
                && (optional || producers.len() == 1)
            {
                result.push(DerivedEdge {
                    step: s.id.into(),
                    predecessor: prior.into(),
                    required_kind: rule,
                    scope: scope.into(),
                });
            } else {
                let detail = match (first, producers) {
                    (None, [only]) => format!(
                        "The only match, {only}, comes after {}. Add one before {}.",
                        s.id, s.id
                    ),
                    (None, _) => format!("All matches come after {}. Add one before it.", s.id),
                    (Some(a), _) => {
                        let choices: Vec<_> =
                            [a].into_iter().chain(second).chain(unordered).collect();
                        format!("Choose a predecessor from: {}.", choices.join(", "))
                    }
                };
                return Err(missing(s, scope, rule, &detail));
            }
        }
    }
    Ok(result)
}

pub(super) fn dependencies(
    g: &Graph<'_>,
    d: &Declarations<'_>,
) -> Result<(Needs, Vec<DerivedEdge>)> {
    let mut edges = authored(g, d)?;
    let order = ordered(&edges)?;
    let derived = derive(g, &edges, &order)?;
    for edge in &derived {
        if let Some(deps) = edges.get_mut(edge.step.as_str()) {
            deps.insert(
                &edge.predecessor,
                Edge {
                    pointer: String::new(),
                    rule: Some(edge.required_kind),
                },
            );
        }
    }
    if !derived.is_empty() {
        ordered(&edges)?;
    }
    let needs = edges
        .into_iter()
        .map(|(id, deps)| (id.into(), deps.into_keys().map(str::to_owned).collect()))
        .collect();
    Ok((needs, derived))
}
