//! Forward propagation in a union of observations. Shared providers remain reads.
use super::{EdgeKind, GraphView, NodeKind, protocol::TargetScope};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) type Set = BTreeSet<String>;

#[derive(Default, Debug)]
pub(crate) struct Network {
    pub next: BTreeMap<String, Set>,
    pub owners: BTreeMap<String, Set>,
    pub targets: Set,
    pub checks: Set,
    pub shipping: Set,
    pub incomplete: bool,
    pub inputs: Set,
}

impl Network {
    pub fn connect(&mut self, a: &str, b: &str) {
        self.next.entry(a.into()).or_default().insert(b.into());
    }
    pub fn include(&mut self, g: &GraphView) {
        self.incomplete |= !g.observed.complete
            || !g.observed.omitted_sources.is_empty()
            || !g.observed.unresolved.is_empty();
        let nodes: BTreeMap<_, _> = g.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut packages = BTreeMap::new();
        for n in &g.nodes {
            if let Some(key) = &n.path {
                self.owners
                    .entry(key.clone())
                    .or_default()
                    .insert(n.id.clone());
                self.connect(&format!("file:{key}"), &n.id);
            }
            if n.kind == NodeKind::Package {
                packages.insert(n.id.as_str(), n.label.as_str());
            }
        }
        for e in &g.edges {
            match e.kind {
                EdgeKind::ReadsInput => {
                    self.inputs.insert(e.to.clone());
                    self.connect(&e.to, &e.from);
                }
                EdgeKind::Imports | EdgeKind::DependsOn => self.connect(&e.to, &e.from),
                EdgeKind::DeclaredLink
                    if e.detail
                        .as_deref()
                        .is_some_and(|d| d.starts_with("DependsOn:")) =>
                {
                    self.connect(&e.to, &e.from);
                }
                EdgeKind::Contains
                    if nodes
                        .get(e.to.as_str())
                        .is_some_and(|n| n.kind == NodeKind::Test) =>
                {
                    self.connect(&e.from, &e.to);
                }
                EdgeKind::ImplementsRequirement
                | EdgeKind::VerifiesRequirement
                | EdgeKind::EvidencesGoal => self.connect(&e.from, &e.to),
                _ => {}
            }
        }
        for group in &g.subsystems {
            for member in &group.members {
                for invariant in &group.invariants {
                    self.connect(
                        member,
                        &format!("invariant:{}", critx_wire::sha256_hex(invariant.as_bytes())),
                    );
                }
            }
        }
        self.catalog(g, &packages);
    }

    pub fn seeds(&self, changed: &Set) -> (Set, Set) {
        let mut seeds = Set::new();
        let mut fallbacks = Set::new();
        for key in changed {
            seeds.insert(format!("file:{key}"));
            if let Some(ids) = self.owners.get(key) {
                seeds.extend(ids.iter().cloned());
                if !self.targets.is_empty() && !ids.iter().any(|i| self.inputs.contains(i)) {
                    fallbacks.insert(format!("unowned:{key}"));
                }
            } else {
                fallbacks.insert(format!("unowned:{key}"));
            }
        }
        if self.incomplete && !changed.is_empty() {
            fallbacks.insert("incomplete_graph".into());
        }
        (seeds, fallbacks)
    }

    pub fn widen(&self, seed: &mut Set) {
        seed.extend(self.targets.iter().chain(&self.checks).cloned());
    }

    pub fn propagate(&self, sets: &[Set]) -> Closure {
        let mut result = Closure::default();
        let mut queue = VecDeque::new();
        for (i, set) in sets.iter().enumerate() {
            let bit = 1_u32
                .checked_shl(u32::try_from(i).unwrap_or(32))
                .unwrap_or_default();
            for id in set {
                *result.bits.entry(id.clone()).or_default() |= bit;
                queue.push_back((id.as_str(), bit));
            }
        }
        while let Some((id, bits)) = queue.pop_front() {
            for next in self.next.get(id).into_iter().flatten() {
                let mask = result.bits.entry(next.clone()).or_default();
                let new = bits & !*mask;
                if new != 0 {
                    *mask |= new;
                    result
                        .predecessors
                        .entry(next.clone())
                        .or_default()
                        .push((new, id.into()));
                    queue.push_back((next, new));
                }
            }
        }
        result
    }
}

#[derive(Default, Debug)]
pub(crate) struct Closure {
    pub bits: BTreeMap<String, u32>,
    pub predecessors: BTreeMap<String, Vec<(u32, String)>>,
}

impl Closure {
    pub fn reaches(&self, id: &str) -> bool {
        self.bits.contains_key(id)
    }
    pub fn path(&self, id: &str, bit: u32) -> Vec<String> {
        let mut path = vec![id.to_owned()];
        let mut current = id;
        while let Some((_, prev)) = self
            .predecessors
            .get(current)
            .and_then(|rows| rows.iter().find(|(mask, _)| mask & bit != 0))
        {
            path.push(prev.clone());
            current = prev;
        }
        path.reverse();
        path
    }
    pub fn project(&self, prefix: &str) -> Set {
        self.bits
            .keys()
            .filter_map(|s| s.strip_prefix(prefix).map(str::to_owned))
            .collect()
    }
}

impl Network {
    fn catalog(&mut self, g: &GraphView, packages: &BTreeMap<&str, &str>) {
        let suites: Vec<_> = critx_runners::catalog::suites()
            .filter_map(Result::ok)
            .collect();
        for t in &g.observed.targets {
            self.targets.insert(t.id.clone());
            if t.scope == TargetScope::Gate {
                self.checks.insert(t.id.clone());
                continue;
            }
            let Some(pkg) = t
                .package
                .as_deref()
                .and_then(|id| packages.get(id))
                .copied()
            else {
                continue;
            };
            self.connect(&t.id, &format!("check:{pkg}"));
            if pkg == "critx-runners"
                && matches!(
                    t.scope,
                    TargetScope::Lib | TargetScope::Bin | TargetScope::BuildScript
                )
            {
                self.shipping.insert(t.id.clone());
            }
        }
        for p in packages.values() {
            for s in &suites {
                if s.packages.iter().any(|name| name == p) {
                    let id = format!("suite:{}", s.id);
                    self.connect(&format!("check:{p}"), &id);
                    self.checks.insert(id);
                }
            }
        }
        for edge in &g.observed.edges {
            if edge.kind == EdgeKind::DependsOn
                && let (Some(a), Some(b)) = (
                    packages.get(edge.from.as_str()),
                    packages.get(edge.to.as_str()),
                )
            {
                self.connect(&format!("check:{b}"), &format!("check:{a}"));
            }
        }
        for key in ["clippy", "add", "fuzz"] {
            let gate = format!("gate:{key}");
            if packages.values().any(|p| *p == "critx-runners") {
                self.connect("check:critx-runners", &gate);
                self.checks.insert(gate);
            }
        }
    }
}
