//! Read-only planning over immutable commits. Scratch Git objects belong to a disposable store.
use super::{
    EdgeKind, GraphError, GraphView, RepositoryRoot, digest, fence,
    impact::{Network, Set},
    invalid, scan,
    snapshot::{self, Snapshot},
};
use crate::{
    decisions::{Pair, converges},
    lifecycle::git::git,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
pub struct Task {
    pub id: String,
    #[serde(default)]
    pub targets: Set,
    #[serde(default)]
    pub writes: Set,
    #[serde(default)]
    pub reads: Set,
    #[serde(default)]
    pub needs: Set,
}

/// Read CLI input under the same byte and duplicate-key limits as an inline MCP request.
///
/// # Errors
/// Returns a refusal for oversized or malformed task sets.
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: the CLI reads task files outside libtest"
    )
)]
pub fn tasks(path: &Path) -> Result<Vec<Task>, GraphError> {
    let bytes = scan::read_bounded_regular(path, 1 << 20, "tasks")?;
    serde_json::from_value(critx_wire::parse_unique_json(&bytes).map_err(invalid)?).map_err(invalid)
}

type Plan = Result<(Value, u8), GraphError>;
fn finish(mut data: Value, findings: bool) -> Plan {
    crate::repo_graph::put(&mut data, "algorithm", json!("critx.worktree/1"))?;
    crate::repo_graph::put(&mut data, "authority_boundary", json!(super::AUTHORITY))?;
    super::encode_json("plan", &data, super::MAX_GRAPH_BYTES)?;
    Ok((data, u8::from(findings)))
}

struct Head {
    commit: String,
    s: Snapshot,
    g: GraphView,
}
impl Head {
    fn read(path: &Path, rev: &str) -> Result<Self, GraphError> {
        let commit = snapshot::revision(path, rev, "commit")?;
        let (s, g) = snapshot::at(path, &commit)?;
        Ok(Self { commit, s, g })
    }
    fn basis(&self) -> Result<Value, GraphError> {
        Ok(
            json!({"commit":self.commit,"tree":self.s.tree,"workspace":self.s.workspace,"inputs_sha256":self.s.digest()?,
            "graph_sha256":digest(&self.g.observed)?,"overlay_sha256":self.g.overlay.as_ref().map(digest).transpose()?,
            "scope":self.g.include_roots,"configuration":digest(&self.g.observed.targets)?}),
        )
    }
}

#[derive(Default)]
struct Unit {
    writes: Set,
    reads: Set,
    needs: Set,
    conflicts: Set,
    checks: Set,
    impact: usize,
}
type Links = BTreeMap<String, Set>;

pub(super) fn expand(start: &Set, edges: &Links) -> Set {
    let mut seen = start.clone();
    let mut stack: Vec<_> = seen.iter().cloned().collect();
    while let Some(k) = stack.pop() {
        for n in edges.get(&k).into_iter().flatten() {
            if seen.insert(n.clone()) {
                stack.push(n.clone());
            }
        }
    }
    seen
}

pub(super) fn partition(
    root: &RepositoryRoot,
    rev: &str,
    tasks: &[Task],
    workers: Option<usize>,
) -> Plan {
    let capacity = workers.unwrap_or(32);
    if !(1..=256).contains(&tasks.len()) || !(1..=32).contains(&capacity) {
        return Err(invalid("expected 1–256 tasks and 1–32 workers"));
    }
    let head = Head::read(root.canonical_path(), rev)?;
    let basis = head.basis()?;
    let mut net = Network::default();
    net.include(&head.g);
    let (reads, owned, known) = ownership(&head, &net);
    let mut finalizers = fence::finalizers();
    finalizers.extend(head.s.files.keys().filter(|k| fence::reserved(k)).cloned());
    let mut reserved = fence::Paths::new(&finalizers);
    let mut deltas = vec![];
    let mut units = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut count = 0;
    for t in tasks {
        if t.id.is_empty()
            || t.id.len() > 96
            || !t
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || units.contains_key(&t.id)
            || !t.targets.is_subset(&known)
        {
            return Err(invalid("unknown target or invalid/duplicate task ID"));
        }
        let mut unit = Unit {
            writes: t.writes.clone(),
            reads: t.reads.clone(),
            needs: t.needs.clone(),
            ..Unit::default()
        };
        if t.writes.is_empty() {
            for target in &t.targets {
                unit.writes
                    .extend(owned.get(target).into_iter().flatten().cloned());
            }
        }
        if unit.writes.is_empty() {
            return Err(invalid(format!(
                "task {} needs a bounded ownership key",
                t.id
            )));
        }
        for key in unit.writes.iter().chain(&unit.reads) {
            fence::validate(key)?;
            let raw = key.trim_end_matches('/');
            let fold = crate::lifecycle::folded(raw).into_owned();
            if aliases.insert(fold, key.clone()).is_some_and(|k| k != *key) {
                return Err(invalid("aliased task paths"));
            }
        }
        let writes = fence::Paths::new(&unit.writes);
        let paths = dependencies(&head, &net, &reads, &owned, t, &mut unit, &writes);
        for key in unit
            .writes
            .iter()
            .chain(&paths)
            .filter(|k| fence::reserved(k))
        {
            if reserved.insert(key) {
                finalizers.insert(key.clone());
            }
        }
        for key in &finalizers {
            if writes.conflicts(key) {
                deltas.push(json!({"key":key,"old":head.s.files.get(key),"affected_ids":t.targets,"producer":t.id,
                    "kind":if key.rsplit('/').next().is_some_and(|name|name.eq_ignore_ascii_case("Cargo.lock")){"lock"}else{"shared_record"},"rationale":"integrate once after landing"}));
            }
        }
        unit.writes.retain(|k| !reserved.covers(k));
        if paths.iter().any(|k| k.ends_with("Cargo.toml")) {
            unit.checks.insert("candidate_lock".into());
        }
        let assigned = fence::Paths::new(&unit.writes);
        unit.reads.retain(|k| !assigned.covers(k));
        count += unit.reads.len() + unit.writes.len() + unit.checks.len();
        if count > 300_000 {
            return Err(invalid("expanded assignment scope too large"));
        }
        units.insert(t.id.clone(), unit);
    }
    schedule(units, capacity, &head, &basis, &finalizers, &deltas)
}
fn git_text(dir: &Path, args: &[&str]) -> Result<String, GraphError> {
    Ok(String::from_utf8(git(dir, args).map_err(invalid)?)
        .map_err(invalid)?
        .trim_end()
        .to_owned())
}
fn common(dir: &Path) -> Result<String, GraphError> {
    git_text(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
}
fn scratch(dir: &Path) -> Result<tempfile::TempDir, GraphError> {
    let repo = tempfile::tempdir().map_err(invalid)?;
    let format = git_text(dir, &["rev-parse", "--show-object-format"])?;
    git(
        repo.path(),
        &[
            "init",
            "--bare",
            "--template=",
            &format!("--object-format={format}"),
        ],
    )
    .map_err(invalid)?;
    let source = common(dir)?;
    if source.contains(['\n', '\r']) {
        return Err(invalid("invalid Git object store"));
    }
    std::fs::write(
        repo.path().join("objects/info/alternates"),
        format!("{source}/objects\n"),
    )
    .map_err(invalid)?;
    Ok(repo)
}
fn merge(dir: &Path, a: &str, b: &str) -> Result<String, GraphError> {
    let tree = git_text(dir, &["merge-tree", "--write-tree", "--no-messages", a, b])?;
    if !matches!(tree.len(), 40 | 64) || !tree.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid("unclean merge"));
    }
    Ok(tree)
}
fn combine(dir: &Path, heads: &[String]) -> Result<String, GraphError> {
    let mut current = heads.first().ok_or_else(|| invalid("no heads"))?.clone();
    for head in heads.iter().skip(1) {
        let tree = merge(dir, &current, head)?;
        current = git_text(
            dir,
            &[
                "-c",
                "user.name=Planner",
                "-c",
                "user.email=planner@example.invalid",
                "commit-tree",
                &tree,
                "-p",
                &current,
                "-p",
                head,
                "-m",
                "scratch merge",
            ],
        )?;
    }
    snapshot::revision(dir, &current, "tree")
}

fn candidate(dir: &Path, base: &str, handle: &str, mcp: bool) -> Result<String, GraphError> {
    let path = dir.join(handle);
    let id = if !mcp && path.is_dir() && path.join(".git").exists() {
        if common(dir)? != common(&path)?
            || !git(
                &path,
                &["status", "--porcelain", "--untracked-files=normal"],
            )
            .map_err(invalid)?
            .is_empty()
        {
            return Err(invalid("expected a clean linked worktree"));
        }
        snapshot::revision(&path, "HEAD", "commit")?
    } else {
        snapshot::revision(dir, handle, "commit")?
    };
    git(dir, &["merge-base", "--is-ancestor", base, &id])
        .map_err(|error| invalid(format!("base must be a common ancestor ({error})")))?;
    Ok(id)
}

fn direct(net: &Network, base: &Head, head: &Head) -> (Set, Set, Set) {
    let mut keys = snapshot::changed(&base.s, &head.s);
    let (mut ids, mut fallback) = net.seeds(&keys);
    for graph in [&head.g, &base.g] {
        for target in &graph.observed.targets {
            if target.entry.as_ref().is_some_and(|id| ids.contains(id)) {
                ids.insert(target.id.clone());
            }
        }
    }
    let edges = |g: &GraphView| {
        g.edges
            .iter()
            .map(|e| (e.id.clone(), e.from.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let (before, after) = (edges(&base.g), edges(&head.g));
    for (a, b) in [(&before, &after), (&after, &before)] {
        for (id, source) in a {
            if !b.contains_key(id) {
                ids.insert(source.clone());
                ids.insert(id.clone());
            }
        }
    }
    if head.g.overlay != base.g.overlay {
        keys.insert(super::DEFAULT_OVERLAY_REL.into());
        ids.insert(format!("file:{}", super::DEFAULT_OVERLAY_REL));
        fallback.insert("overlay_changed".into());
    }
    (keys, ids, fallback)
}

pub(super) fn plan(root: &RepositoryRoot, rev: &str, handles: &[String], mcp: bool) -> Plan {
    if !(2..=32).contains(&handles.len()) {
        return Err(invalid("merge plans require 2–32 worktrees"));
    }
    let dir = root.canonical_path();
    let base = Head::read(dir, rev)?;
    let mut ids = Set::new();
    #[cfg(feature = "verify-engine")]
    let mut journals = BTreeMap::new();
    for h in handles {
        let id = candidate(dir, &base.commit, h, mcp)?;
        #[cfg(feature = "verify-engine")]
        if !mcp
            && dir.join(h).join(".git").exists()
            && dir.join(h).join(".critx/verify/latest.json").is_file()
        {
            journals.insert(id.clone(), dir.join(h).canonicalize().map_err(invalid)?);
        }
        if !ids.insert(id) {
            return Err(invalid("duplicate worktree revision"));
        }
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let store = scratch(dir)?;
    let tmp = store.path();
    let mut net = Network::default();
    net.include(&base.g);
    let mut inputs = vec![];
    let mut changes = vec![];
    for id in &ids {
        let head = Head::read(dir, id)?;
        net.include(&head.g);
        inputs.push(head.basis()?);
        changes.push(direct(&net, &base, &head));
    }
    let joint = combine(tmp, &ids).ok();
    let mut findings = vec![];
    let mut joint_basis = None;
    let merged = joint
        .as_ref()
        .map(|tree| snapshot::at(tmp, tree))
        .transpose()?;
    if let Some((s, g)) = &merged {
        let tree = &s.tree;
        net.include(g);
        findings = super::structural::findings(&base.g, g)?;
        joint_basis = Some(
            json!({"tree":tree,"manifest":s.digest()?,"graph":digest(&g.observed)?,"overlay":digest(&g.overlay)?}),
        );
    }
    let mut origins = vec![];
    for (_, direct, gaps) in &changes {
        let mut seeds = direct.clone();
        if net.incomplete || !gaps.is_empty() {
            net.widen(&mut seeds);
        }
        origins.push(seeds);
    }
    let reach = net.propagate(&origins);
    let delta: Set = reach
        .bits
        .iter()
        .filter(|(_, bits)| converges(**bits))
        .map(|(id, _)| id.clone())
        .collect();
    let Relations {
        pairs,
        needs,
        mut blocked,
        incomplete,
    } = classify(tmp, &ids, &changes, &net, &reach, &delta)?;
    if (joint.is_none() && blocked.is_empty()) || !findings.is_empty() {
        blocked.extend(ids.iter().cloned());
    }
    let (waves, done) = landing_waves(tmp, &ids, &needs, &mut blocked);
    let pending: Set = reach
        .bits
        .keys()
        .filter(|id| net.checks.contains(*id) || id.starts_with("check:"))
        .cloned()
        .collect();
    #[cfg(feature = "verify-engine")]
    let (composed, refused) = if let Some(view) = &merged
        && findings.is_empty()
        && !incomplete
        && pairs.iter().all(|p| p["tier"] == 0)
    {
        composition(&journals, &ids, &inputs, &reach, &pending, view)
    } else {
        (vec![], vec![])
    };
    #[cfg(not(feature = "verify-engine"))]
    let (composed, refused) = (Vec::<Value>::new(), Vec::<Value>::new());
    let cross: Vec<_> = pending.intersection(&delta).collect();
    let waiting: Vec<_> = ids.iter().filter(|id| !done.contains(*id)).collect();
    finish(
        json!({"base":base.basis()?,"inputs":inputs,"joint":joint_basis,"pairs":pairs,"changes":changes,"waves":waves,
        "reconciliation":blocked,"blocked":waiting,"rebase_and_reverify":needs,"convergent_delta":delta,"cross_checks":cross,
        "findings":findings,"incomplete":incomplete,"pending":pending,"composed":composed,"unusable_receipts":refused}),
        !waiting.is_empty() || incomplete,
    )
}

pub(super) fn diff(root: &RepositoryRoot, rev: &str, merged: &str) -> Plan {
    let dir = root.canonical_path();
    let base = Head::read(dir, rev)?;
    let head = Head::read(dir, &candidate(dir, &base.commit, merged, true)?)?;
    let paths = snapshot::changed(&base.s, &head.s);
    let mut result = super::structural::compare(&base.g, &head.g, &paths)?;
    crate::repo_graph::put(&mut result, "base", base.basis()?)?;
    crate::repo_graph::put(&mut result, "merged", head.basis()?)?;
    let changed = result
        .get("findings")
        .and_then(Value::as_array)
        .is_some_and(|rows| !rows.is_empty());
    finish(result, changed)
}
pub(super) fn basis(path: &Path, rev: &str) -> Result<Value, GraphError> {
    Head::read(path, rev)?.basis()
}

fn schedule(
    mut units: BTreeMap<String, Unit>,
    capacity: usize,
    head: &Head,
    basis: &Value,
    finalizers: &Set,
    deltas: &[Value],
) -> Plan {
    let ids: Set = units.keys().cloned().collect();
    let mut conflicts = Links::new();
    let mut dependencies = Links::new();
    let mut compatibility = vec![];
    for (a, u) in &units {
        if !u.needs.is_subset(&ids) {
            return Err(invalid("unknown prerequisite"));
        }
        for (b, v) in &units {
            if a == b {
                continue;
            }
            if fence::overlaps(&u.writes, &v.writes)
                || fence::overlaps(&u.writes, &v.reads)
                || fence::overlaps(&u.reads, &v.writes)
            {
                conflicts.entry(a.clone()).or_default().insert(b.clone());
                if fence::overlaps(&u.reads, &v.writes) {
                    dependencies.entry(a.clone()).or_default().insert(b.clone());
                }
            } else if a < b && !u.checks.is_disjoint(&v.checks) {
                compatibility.push(json!([
                    a,
                    b,
                    u.checks.intersection(&v.checks).collect::<Vec<_>>()
                ]));
            }
        }
    }
    for (id, u) in &mut units {
        u.conflicts = conflicts.remove(id).unwrap_or_default();
        u.needs.extend(dependencies.remove(id).unwrap_or_default());
    }
    let mut done = Set::new();
    let mut rows = vec![];
    let mut wave = 0;
    loop {
        let mut eligible: Vec<_> = units
            .iter()
            .filter(|(k, u)| !done.contains(*k) && u.needs.is_subset(&done))
            .collect();
        if eligible.is_empty() {
            break;
        }
        eligible.sort_by_key(|(id, u)| {
            (
                std::cmp::Reverse(u.conflicts.len()),
                std::cmp::Reverse(u.impact),
                *id,
            )
        });
        wave += 1;
        let mut chosen = Set::new();
        for (id, u) in eligible {
            if !chosen.is_disjoint(&u.conflicts) {
                continue;
            }
            chosen.insert(id.clone());
            rows.push(
                fence::Assignment {
                    wave,
                    task_ids: Set::from([id.clone()]),
                    worktree_id: format!("worker-{id}"),
                    base: head.commit.clone(),
                    write_allowed: u.writes.clone(),
                    read_only: u.reads.clone(),
                    finalizer_only: finalizers.clone(),
                    inputs_sha256: digest(basis)?,
                    required_checks: u.checks.clone(),
                }
                .sealed()?,
            );
            if chosen.len() == capacity {
                break;
            }
        }
        done.extend(chosen);
    }
    let blocked: Set = ids.difference(&done).cloned().collect();
    finish(
        json!({"basis":basis,"assignments":rows,"blocked":blocked,"finalizer_deltas":deltas,"compatibility":compatibility,"workers":capacity}),
        !blocked.is_empty(),
    )
}

fn ownership(head: &Head, net: &Network) -> (Links, Links, Set) {
    let mut reads = Links::new();
    let mut owned = Links::new();
    let mut known = net.targets.clone();
    for n in &head.g.nodes {
        known.insert(n.id.clone());
        if let Some(key) = &n.path {
            owned.entry(n.id.clone()).or_default().insert(key.clone());
            if let Some(p) = &n.package {
                owned
                    .entry(format!("pkg:{p}"))
                    .or_default()
                    .insert(key.clone());
            }
        }
    }
    for e in &head.g.edges {
        if matches!(
            e.kind,
            EdgeKind::ReadsInput | EdgeKind::DependsOn | EdgeKind::Imports | EdgeKind::Contains
        ) {
            reads
                .entry(e.from.clone())
                .or_default()
                .insert(e.to.clone());
        }
        if e.kind == EdgeKind::ReadsInput
            && matches!(e.detail.as_deref(), Some("Source" | "PathModule"))
            && let Some(keys) = owned.get(&e.to).cloned()
        {
            owned.entry(e.from.clone()).or_default().extend(keys);
        }
    }
    (reads, owned, known)
}

fn dependencies(
    head: &Head,
    net: &Network,
    reads: &Links,
    owned: &Links,
    t: &Task,
    unit: &mut Unit,
    writes: &fence::Paths,
) -> Set {
    let mut seeds = t.targets.clone();
    let paths: Set = head
        .s
        .files
        .keys()
        .filter(|k| writes.conflicts(k))
        .cloned()
        .collect();
    for path in &paths {
        seeds.extend(net.owners.get(path).into_iter().flatten().cloned());
    }
    let (mut origin, fallback) = net.seeds(&paths);
    origin.extend(seeds.iter().cloned());
    if paths.is_empty() || !fallback.is_empty() {
        net.widen(&mut origin);
    }
    let closure = net.propagate(&[origin]);
    unit.impact = closure.bits.len();
    unit.checks = closure
        .bits
        .keys()
        .filter(|k| net.checks.contains(*k) || k.starts_with("check:"))
        .cloned()
        .collect();
    let mut needed = seeds;
    for key in &paths {
        for id in net.owners.get(key).into_iter().flatten() {
            needed.extend(
                net.next
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter(|id| net.targets.contains(*id))
                    .cloned(),
            );
        }
    }
    for id in expand(&needed, reads) {
        unit.reads
            .extend(owned.get(&id).into_iter().flatten().cloned());
    }
    paths
}

struct Relations {
    pairs: Vec<Value>,
    needs: Links,
    blocked: Set,
    incomplete: bool,
}
fn classify(
    tmp: &Path,
    ids: &[String],
    changes: &[(Set, Set, Set)],
    net: &Network,
    reach: &super::impact::Closure,
    delta: &Set,
) -> Result<Relations, GraphError> {
    let mut pairs = vec![];
    let mut needs = Links::new();
    let mut blocked = Set::new();
    let mut incomplete = false;
    for (i, (a, (_, left, x))) in ids.iter().zip(changes).enumerate() {
        for (j, (b, (_, right, y))) in ids.iter().zip(changes).enumerate().skip(i + 1) {
            let clean = merge(tmp, a, b)
                .is_ok_and(|tree| merge(tmp, b, a).is_ok_and(|reverse| reverse == tree));
            let complete = !net.incomplete && x.is_empty() && y.is_empty();
            incomplete |= !complete;
            let touched = |s: &Set, idx: usize| {
                s.iter()
                    .any(|k| reach.bits.get(k).is_some_and(|bits| bits & (1 << idx) != 0))
            };
            let forward = complete && touched(right, i);
            let reverse = complete && touched(left, j);
            let mask = (1 << i) | (1 << j);
            let shared = delta
                .iter()
                .find(|k| reach.bits.get(*k).is_some_and(|bits| bits & mask == mask));
            let tier = Pair {
                conflict: !clean || !left.is_disjoint(right),
                forward,
                reverse,
                shared: shared.is_some(),
                complete,
            }
            .tier();
            match tier {
                3 => {
                    blocked.extend([a.clone(), b.clone()]);
                }
                2 => {
                    let (up, down) = if forward { (a, b) } else { (b, a) };
                    needs.entry(down.clone()).or_default().insert(up.clone());
                }
                _ => {}
            }
            pairs.push(
                json!({"left":a,"right":b,"tier":tier,"complete":complete,"git_clean":clean,
                "shared_seeds":left.intersection(right).collect::<Vec<_>>(),
                "witnesses":shared.map(|key|[reach.path(key,1<<i),reach.path(key,1<<j)])}),
            );
        }
    }
    for (id, deps) in &needs {
        if expand(deps, &needs).contains(id) {
            blocked.insert(id.clone());
        }
    }
    for pair in &mut pairs {
        if pair["tier"] == 2
            && ["left", "right"]
                .iter()
                .all(|k| pair[k].as_str().is_some_and(|id| blocked.contains(id)))
        {
            crate::repo_graph::put(pair, "tier", json!(3))?;
        }
    }
    Ok(Relations {
        pairs,
        needs,
        blocked,
        incomplete,
    })
}

fn landing_waves(
    tmp: &Path,
    ids: &[String],
    needs: &Links,
    blocked: &mut Set,
) -> (Vec<Value>, Set) {
    let mut waves = vec![];
    let mut done = Set::new();
    loop {
        let wave: Vec<_> = ids
            .iter()
            .filter(|k| {
                !blocked.contains(*k)
                    && !done.contains(*k)
                    && needs.get(*k).is_none_or(|deps| deps.is_subset(&done))
            })
            .cloned()
            .collect();
        if wave.is_empty() {
            break;
        }
        let Ok(tree) = combine(tmp, &wave) else {
            blocked.extend(wave);
            continue;
        };
        done.extend(wave.iter().cloned());
        waves.push(json!({"heads":wave,"tree":tree,"recompute_after_landing":true}));
    }
    (waves, done)
}

#[cfg(feature = "verify-engine")]
fn composition(
    journals: &BTreeMap<String, std::path::PathBuf>,
    ids: &[String],
    inputs: &[Value],
    reach: &super::impact::Closure,
    pending: &Set,
    joint: &(Snapshot, GraphView),
) -> (Vec<Value>, Vec<Value>) {
    let mut composed = vec![];
    let mut refused = vec![];
    for (index, (id, basis)) in ids.iter().zip(inputs).enumerate() {
        let (Some(source), Some(tree)) =
            (journals.get(id), basis.get("tree").and_then(Value::as_str))
        else {
            continue;
        };
        let checks = pending
            .iter()
            .filter(|k| {
                reach
                    .bits
                    .get(*k)
                    .is_some_and(|bits| bits & (1 << index) != 0)
            })
            .cloned()
            .collect();
        match crate::verify::compose(source, tree, joint, &checks) {
            Ok(rows) => composed.extend(rows),
            Err(error) => refused.push(json!({"head":id,"reason":error.message})),
        }
    }
    (composed, refused)
}

#[cfg(test)]
#[test]
fn partition_separates_portable_prefixes_and_refuses_aliases()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let dir = tempfile::tempdir()?;
    let ws = dir.path();
    git(ws, &["init", "--template="])?;
    std::fs::write(
        ws.join("Cargo.toml"),
        "[package]\nname='app'\nversion='1.0.0'\n",
    )?;
    git(ws, &["add", "."])?;
    git(
        ws,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "fixture",
        ],
    )?;
    let root = RepositoryRoot::open_absolute(ws)?;
    let schedule = |left: &str, right: &[&str]| {
        let tasks: Vec<Task> =
            serde_json::from_value(json!([{"id":"a","writes":[left]},{"id":"b","writes":right}]))
                .map_err(invalid)?;
        partition(&root, "HEAD", &tasks, Some(2))
    };
    for (left, right) in [
        ("src/foo", &["src/foo-bar.rs", "src/foo/a.rs"][..]),
        ("src/Foo/", &["src/foo/bar.rs"]),
    ] {
        let (plan, _) = schedule(left, right)?;
        assert_eq!(
            plan.pointer("/assignments/1/wave"),
            Some(&json!(2)),
            "{plan}"
        );
    }
    for file in ["src/foo", "src/Foo"] {
        assert!(schedule(file, &["src/foo/"]).is_err());
    }
    for read in ["docs/", "docs/b", "other/"] {
        let tasks = serde_json::from_value::<Vec<Task>>(json!([
            {"id":"a","writes":["docs/a"],"reads":[read]},
            {"id":"b","writes":["docs/b"]}
        ]))?;
        let (plan, _) = partition(&root, "HEAD", &tasks, Some(2))?;
        let rows = plan
            .get("assignments")
            .and_then(Value::as_array)
            .ok_or("assignments")?;
        for (id, wave) in [
            ("worker-a", if read == "other/" { 1 } else { 2 }),
            ("worker-b", 1),
        ] {
            let mut row = rows
                .iter()
                .find(|r| r.get("worktree_id") == Some(&json!(id)))
                .and_then(Value::as_object)
                .cloned()
                .ok_or("assignment")?;
            row.remove("fence_sha256");
            let assignment: fence::Assignment = serde_json::from_value(Value::Object(row))?;
            assert_eq!(assignment.wave, wave);
            if id == "worker-a" {
                assignment.check(None, Some("Docs/A"))?;
                assert!(assignment.check(None, Some("docs/b")).is_err());
            }
        }
    }
    for (path, finalizer) in [
        ("Cargo.lock", "Cargo.lock"),
        ("cargo.lock", "Cargo.lock"),
        (".critx", ".critx"),
        (".critx/", ".critx/"),
        (".CRITX/", ".CRITX/"),
    ] {
        let (plan, _) = schedule(path, &["other.txt"])?;
        assert_eq!(
            plan.pointer("/assignments/0/write_allowed"),
            Some(&json!([])),
            "{path}"
        );
        assert_eq!(
            plan.pointer("/finalizer_deltas/0/key"),
            Some(&json!(finalizer))
        );
    }
    Ok(())
}
