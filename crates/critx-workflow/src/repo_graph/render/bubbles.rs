use super::super::EdgeLabel as _;
use super::{
    BTreeMap, BTreeSet, EdgeKind, GraphNode, GraphView, NodeKind, Value, json, truncate_text,
};
use std::collections::VecDeque;

// Match ReGen's bubble book limit when rendering with `--capacity large`.
const MAX_VIEWS: usize = 160;
const MAX_NODES: usize = 32;
const MAX_EDGES: usize = 64;

type Files<'a> = Vec<(&'a str, &'a GraphNode)>;

// Both books count each path once, so prefer the file itself over tests and citations.
fn primary_node_key(node: &GraphNode) -> (u8, bool, &str) {
    let rank = match node.kind {
        NodeKind::Module => 0,
        NodeKind::Package | NodeKind::Contract | NodeKind::Asset => 1,
        NodeKind::Test => 2,
        _ => 3,
    };
    (rank, node.package.is_none(), &node.id)
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    if bytes < KIB {
        return format!("{bytes} B");
    }
    if bytes < MIB {
        return if bytes.is_multiple_of(KIB) {
            format!("{} KiB", bytes / KIB)
        } else {
            format!("~{} KiB", (bytes + KIB / 2) / KIB)
        };
    }
    let (unit, suffix) = if bytes < GIB {
        (MIB, "MiB")
    } else {
        (GIB, "GiB")
    };
    if bytes.is_multiple_of(unit) {
        return format!("{} {suffix}", bytes / unit);
    }
    let unit = u128::from(unit);
    let tenths = (u128::from(bytes) * 10 + unit / 2) / unit;
    format!("~{}.{} {suffix}", tenths / 10, tenths % 10)
}

fn counted(count: usize, noun: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{suffix}")
}

fn with_counts(mut text: String, counts: &[(usize, &str)]) -> String {
    for &(count, noun) in counts {
        if count > 0 {
            text.push_str(", ");
            text.push_str(&counted(count, noun));
        }
    }
    text
}

// Declaration order breaks ties after byte and file counts, independently of
// the precedence of the file classification rules.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum BubbleType {
    Rust,
    Proof,
    Test,
    Schema,
    Docs,
    Tooling,
}

impl BubbleType {
    fn classify(path: &str, kind: NodeKind) -> Self {
        let name = trailing_segments(path, 1);
        let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
        let has_segment = |names: &[&str]| path.split('/').any(|part| names.contains(&part));
        if matches!(kind, NodeKind::GsnGoal | NodeKind::GsnSolution)
            || ext == "lean"
            || matches!(
                name,
                "assurance-case.json" | "assurance-set.json" | "cert-input.json"
            )
            || has_segment(&["proofs", "kani", "evidence"])
        {
            Self::Proof
        } else if kind == NodeKind::Test
            || name.starts_with("test_")
            || name.ends_with("_test.rs")
            || name.contains(".test.")
            || has_segment(&["tests", "fuzz", "benches", "fixtures"])
        {
            Self::Test
        } else if matches!(ext, "rs" | "c" | "cpp" | "cc" | "h" | "hpp" | "wasm") {
            Self::Rust
        } else if matches!(ext, "toml" | "yaml" | "yml" | "json")
            || matches!(name, "Cargo.lock" | "critx-guidelines.lock")
            || has_segment(&["schemas", "rules", "profiles"])
        {
            Self::Schema
        } else if matches!(
            ext,
            "md" | "rst" | "adoc" | "html" | "tera" | "scss" | "css" | "svg"
        ) || has_segment(&["docs", "guide", "chapters", "policies"])
        {
            Self::Docs
        } else {
            // Scripts, CI, Dockerfiles and unrecognized files share the fallback.
            Self::Tooling
        }
    }

    fn metadata(self) -> Value {
        json!({"attributes": {"bubble_type": self}})
    }
}

#[derive(Default)]
struct TypeTotals(BTreeMap<BubbleType, (u128, usize)>);

impl TypeTotals {
    fn add_file(&mut self, path: &str, node: &GraphNode) {
        let category = BubbleType::classify(path, node.kind);
        let (bytes, files) = self.0.entry(category).or_default();
        *bytes += u128::from(node.byte_len.unwrap_or(1024).max(1));
        *files += 1;
    }

    fn dominant(self) -> BubbleType {
        self.0
            .into_iter()
            .max_by_key(|&(category, totals)| (totals, std::cmp::Reverse(category)))
            .map_or(BubbleType::Tooling, |(category, _)| category)
    }
}

struct Group<'a> {
    prefix: String,
    files: Files<'a>,
    bytes: u64,
    unique_files: usize,
    category: BubbleType,
    folded: bool,
}

impl<'a> Group<'a> {
    fn new(prefix: String, files: Files<'a>) -> Self {
        // Tests and GSN nodes often share a file with many other nodes.
        let mut seen = BTreeSet::new();
        let mut bytes = 0u64;
        let mut types = TypeTotals::default();
        for &(path, node) in &files {
            if seen.insert(path) {
                bytes = bytes.saturating_add(node.byte_len.unwrap_or(1024));
                types.add_file(path, node);
            }
        }
        Self {
            prefix,
            files,
            bytes,
            unique_files: seen.len(),
            category: types.dominant(),
            folded: false,
        }
    }

    fn node(
        &self,
        id: &str,
        parent: &str,
        label_override: Option<&str>,
    ) -> serde_json::Map<String, Value> {
        let count = |kind| self.files.iter().filter(|(_, n)| n.kind == kind).count();
        let modules = count(NodeKind::Module);
        let tests = count(NodeKind::Test);
        let packages = count(NodeKind::Package);
        let gsn = count(NodeKind::GsnGoal) + count(NodeKind::GsnSolution);
        let label = label_override.unwrap_or_else(|| {
            self.prefix
                .strip_prefix(parent)
                .unwrap_or(&self.prefix)
                .trim_start_matches('/')
        });
        let contents = if modules > 0 {
            counted(modules, "module")
        } else {
            counted(self.unique_files, "file")
        };
        let technical = format!("{}, {contents}", format_bytes(self.bytes));
        let prefix = truncate_text(&self.prefix, 124);
        let description = if packages == 0 && tests == 0 && gsn == 0 {
            format!("{prefix}, {}", counted(self.unique_files, "file"))
        } else {
            with_counts(
                prefix,
                &[(packages, "package"), (tests, "test"), (gsn, "GSN node")],
            )
        };
        // A nonempty layout needs a positive area even for a zero-byte file.
        #[expect(
            clippy::cast_precision_loss,
            reason = "The scan bounds 16,384 files to 2 MiB each, below the exact integer limit of f64."
        )]
        let weight = self.bytes.max(1) as f64;
        serde_json::Map::from_iter([
            ("id".into(), id.into()),
            ("label".into(), truncate_text(label, 52).into()),
            ("weight".into(), weight.into()),
            ("metadata".into(), self.category.metadata()),
            ("technical".into(), technical.into()),
            ("description".into(), description.into()),
        ])
    }
}

fn split<'a>(parent: &str, files: Files<'a>, roots: &[String]) -> Vec<Group<'a>> {
    let mut groups = BTreeMap::<String, Files<'_>>::new();
    for root in roots {
        groups.entry(root.clone()).or_default();
    }
    for (path, node) in files {
        let prefix = if roots.is_empty() {
            let suffix = path
                .strip_prefix(parent)
                .unwrap_or(path)
                .trim_start_matches('/');
            let name = suffix.split('/').next().unwrap_or(suffix);
            if parent.is_empty() {
                name.into()
            } else {
                format!("{parent}/{name}")
            }
        } else {
            let Some(root) = roots
                .iter()
                .filter(|r| {
                    path.strip_prefix(r.as_str())
                        .is_some_and(|s| s.starts_with('/'))
                })
                .max_by_key(|r| r.len())
            else {
                continue;
            };
            root.clone()
        };
        groups.entry(prefix).or_default().push((path, node));
    }
    let mut sorted: Vec<_> = groups
        .into_iter()
        .map(|(mut prefix, nodes)| {
            // Collapse directory chains, keeping the final file as a selectable leaf.
            if roots.is_empty()
                && let Some((first, _)) = nodes.first()
            {
                for (end, _) in first.match_indices('/') {
                    if end <= prefix.len() {
                        continue;
                    }
                    let Some(candidate) = first.get(..end) else {
                        break;
                    };
                    if !nodes.iter().all(|(path, _)| {
                        path.strip_prefix(candidate)
                            .is_some_and(|s| s.starts_with('/'))
                    }) {
                        break;
                    }
                    candidate.clone_into(&mut prefix);
                }
            }
            Group::new(prefix, nodes)
        })
        .collect();
    sorted.sort_by_key(|group| std::cmp::Reverse(group.bytes));
    if sorted.len() > MAX_NODES {
        let tail = sorted.split_off(MAX_NODES - 1);
        let files = tail.into_iter().flat_map(|group| group.files).collect();
        let mut other = Group::new(String::new(), files);
        other.prefix = format!("other ({} files)", other.unique_files);
        other.folded = true;
        sorted.push(other);
    }
    sorted
}

fn links(graph: &GraphView, owners: &BTreeMap<&str, usize>, repositories: bool) -> Vec<Value> {
    let mut counts = BTreeMap::new();
    for edge in &graph.edges {
        if !(matches!(edge.kind, EdgeKind::DependsOn | EdgeKind::Imports)
            || repositories
                && matches!(edge.kind, EdgeKind::DeclaredLink | EdgeKind::EvidencesGoal))
        {
            continue;
        }
        if let (Some(&from), Some(&to)) =
            (owners.get(edge.from.as_str()), owners.get(edge.to.as_str()))
            && from != to
        {
            *counts.entry((from, to, edge.kind)).or_insert(0_usize) += 1;
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    ranked
        .into_iter()
        .take(MAX_EDGES)
        .enumerate()
        .map(|(i, ((from, to, kind), n))| {
            let short = match kind {
                EdgeKind::DependsOn => "deps",
                EdgeKind::Imports => "imports",
                EdgeKind::DeclaredLink => "links",
                EdgeKind::EvidencesGoal => "gsn",
                _ => "refs",
            };
            let label = truncate_text(&format!("{n} {short}"), 14);
            let description = format!("{n} {} links", kind.as_str());
            json!({"id":format!("e{i}"),"from":format!("n{from}"),"to":format!("n{to}"),
                "label": label, "description": description})
        })
        .collect()
}

fn trailing_segments(path: &str, count: usize) -> &str {
    let trimmed = path.trim_matches('/');
    match trimmed.rmatch_indices('/').nth(count.saturating_sub(1)) {
        Some((idx, _)) => trimmed.get(idx + 1..).unwrap_or(trimmed),
        None => trimmed,
    }
}

fn root_labels(groups: &[Group<'_>]) -> Vec<String> {
    let mut counts = BTreeMap::<&str, usize>::new();
    for group in groups {
        if !group.folded {
            *counts
                .entry(trailing_segments(&group.prefix, 1))
                .or_default() += 1;
        }
    }
    groups
        .iter()
        .map(|group| {
            if group.folded {
                return group.prefix.clone();
            }
            let base = trailing_segments(&group.prefix, 1);
            if counts.get(base).copied().unwrap_or(0) > 1 {
                trailing_segments(&group.prefix, 2).to_owned()
            } else {
                base.to_owned()
            }
        })
        .collect()
}

fn empty_node() -> Value {
    json!({
        "id": "empty", "label": "No files", "weight": 1.0,
        "metadata": BubbleType::Tooling.metadata(),
        "technical": "0 B, 0 files",
        "description": "No indexed paths in this selection."
    })
}

/// Build a breadth-first repository and directory book with byte-weighted bubbles.
#[must_use]
pub fn build_regen_bubble_book(graph: &GraphView) -> Value {
    let mut files: Files<'_> = graph
        .nodes
        .iter()
        .filter_map(|node| node.path.as_deref().map(|path| (path, node)))
        .collect();
    files.sort_by(|(_, a), (_, b)| primary_node_key(a).cmp(&primary_node_key(b)));
    let initial = match graph.include_roots.as_slice() {
        [one] => one.clone(),
        _ => String::new(),
    };
    let mut queue = VecDeque::from([("root".to_owned(), initial, files)]);
    let mut views = Vec::new();
    while let Some((id, parent, files)) = queue.pop_front() {
        let multi = id == "root" && graph.include_roots.len() > 1;
        let roots = if multi {
            graph.include_roots.as_slice()
        } else {
            &[]
        };
        let groups = split(&parent, files, roots);
        let root_names = parent.is_empty().then(|| root_labels(&groups));
        let mut owners = BTreeMap::new();
        let mut nodes = Vec::new();
        for (i, group) in groups.into_iter().enumerate() {
            for &(_, node) in &group.files {
                owners.insert(node.id.as_str(), i);
            }
            let label_override = root_names
                .as_deref()
                .and_then(|names| names.get(i))
                .map(String::as_str);
            let mut node = group.node(&format!("n{i}"), &parent, label_override);
            let ordinal = views.len() + queue.len() + 1;
            if !group.folded
                && ordinal < MAX_VIEWS
                && group
                    .files
                    .iter()
                    .any(|(path, _)| *path != group.prefix.as_str())
            {
                let child = format!("directory-{ordinal}");
                node.insert("child".into(), json!(child));
                queue.push_back((child, group.prefix, group.files));
            }
            nodes.push(Value::Object(node));
        }
        if nodes.is_empty() {
            nodes.push(empty_node());
        }
        let title = if parent.is_empty() {
            &graph.workspace_name
        } else {
            &parent
        };
        views.push(json!({"id":id,"title":truncate_text(title,58),"size":"fit",
            "description":"Area represents indexed file size. Select a directory to open its contents.",
            "layout":{"kind":"bubble_graph","metric":"bytes"},"nodes":nodes,"edges":links(graph,&owners,multi)}));
    }
    json!({"format":"regen.diagram/1","id":"repository-sizes","root":"root",
        "title":"Repository sizes and dependencies","description":"Explore indexed file sizes and links by directory.",
        "views":views})
}

/// The semantic book and directory book share the same bounded `ReGen` model.
pub fn semantic(graph: &GraphView) -> Value {
    let files = primary_files(graph);
    let stale: BTreeSet<_> = graph
        .annotations
        .iter()
        .filter(|n| n.status != crate::repo_graph::overlay::AnnotationStatus::Fresh)
        .map(|n| n.target_id.as_str())
        .collect();
    let mut views = vec![];
    let mut queue = VecDeque::from([(
        "root".to_owned(),
        0usize,
        "Subsystems".to_owned(),
        (0..files.len()).collect::<Vec<_>>(),
    )]);
    while let Some((id, level, title, indices)) = queue.pop_front() {
        let mut nodes = vec![];
        let mut endpoints = BTreeMap::new();
        let ranked = semantic_groups(&files, indices, level);
        let omitted = ranked.len().saturating_sub(MAX_NODES);
        for (i, (name, ids)) in ranked.into_iter().take(MAX_NODES).enumerate() {
            let mut weight = 0u64;
            let mut types = TypeTotals::default();
            let mut overlap = 0;
            let mut flags = 0;
            let mut package_names = BTreeSet::new();
            for index in &ids {
                if let Some((path, n, all, _, pkg, refs)) = files.get(*index) {
                    package_names.insert(*pkg);
                    overlap += refs;
                    weight = weight.saturating_add(n.byte_len.unwrap_or(0));
                    types.add_file(path, n);
                    for row in all {
                        endpoints.insert(row.id.as_str(), i);
                        flags += usize::from(stale.contains(row.id.as_str()));
                    }
                }
            }
            let subsystem = graph.subsystems.iter().find(|s| s.id == name);
            if level == 0 {
                endpoints.insert(subsystem.map_or("Unassigned", |s| s.id.as_str()), i);
            }
            let label = subsystem.map_or(name, |s| s.title.as_str());
            let technical = with_counts(
                format_bytes(weight),
                &[
                    (package_names.len(), "package"),
                    (flags, "stale annotation"),
                ],
            );
            let description = with_counts(
                name.to_owned(),
                &[(ids.len(), "file"), (overlap, "other membership")],
            );
            let category = types.dominant();
            let mut row = json!({"id":format!("n{i}"),"label":truncate_text(label,52),"weight":weight.max(1),
                "metadata":category.metadata(),
                "technical":truncate_text(&technical,58),
                "description":truncate_text(&description,164)});
            let ordinal = views.len() + queue.len() + 1;
            if ordinal < MAX_VIEWS {
                let child = format!("level-{}-{ordinal}", level + 1);
                if level < 2 {
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("child".into(), json!(child));
                    }
                    queue.push_back((child, level + 1, name.to_owned(), ids));
                } else if let Some((key, n, all, _, _, _)) =
                    ids.first().and_then(|idx| files.get(*idx))
                {
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("child".into(), json!(child));
                    }
                    views.push(symbol_view(graph, &child, key, n, all, category));
                }
            }
            nodes.push(row);
        }
        if nodes.is_empty() {
            nodes.push(empty_node());
        }
        let edges = semantic_edges(graph, &endpoints, &stale);
        let omissions = if omitted == 0 {
            String::new()
        } else {
            format!(" {} omitted.", counted(omitted, "group"))
        };
        views.push(json!({"id":id,"title":truncate_text(&title,58),"size":"fit",
            "description":format!("Primary owner by file.{omissions} Use repo-graph query for the complete selection."),
            "layout":{"kind":"bubble_graph","metric":"bytes"},"nodes":nodes,"edges":edges}));
    }
    json!({"format":"regen.diagram/1","id":"semantic-architecture","root":"root","title":"Subsystems and assurance",
        "description":"Follow a subsystem through packages and modules to symbols, links and assurance evidence.","views":views})
}

type PrimaryFile<'a> = (
    &'a str,
    &'a GraphNode,
    Vec<&'a GraphNode>,
    &'a str,
    &'a str,
    usize,
);

fn semantic_groups<'a>(
    files: &[PrimaryFile<'a>],
    indices: Vec<usize>,
    level: usize,
) -> Vec<(&'a str, Vec<usize>)> {
    let mut groups = BTreeMap::<&str, Vec<usize>>::new();
    for index in indices {
        if let Some((key, _, _, owner, pkg, _)) = files.get(index) {
            let name = match level {
                0 => *owner,
                1 => *pkg,
                _ => *key,
            };
            groups.entry(name).or_default().push(index);
        }
    }
    // Stable sort preserves name order for groups of equal size.
    let mut ranked: Vec<_> = groups.into_iter().collect();
    ranked.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
    ranked
}

fn primary_files(graph: &GraphView) -> Vec<PrimaryFile<'_>> {
    let mut membership = BTreeMap::<&str, BTreeSet<&str>>::new();
    for group in &graph.subsystems {
        for member in &group.members {
            membership.entry(member).or_default().insert(&group.id);
        }
    }
    let packages: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Package)
        .map(|n| (n.label.as_str(), n.id.as_str()))
        .collect();
    let mut keys = BTreeMap::<&str, Vec<&GraphNode>>::new();
    for n in &graph.nodes {
        if let Some(path) = &n.path {
            keys.entry(path).or_default().push(n);
        }
    }
    let mut files = vec![];
    for (key, mut nodes) in keys {
        nodes.sort_by(|a, b| primary_node_key(a).cmp(&primary_node_key(b)));
        let Some(n) = nodes.first() else {
            continue;
        };
        let package = nodes
            .iter()
            .find_map(|n| {
                n.package
                    .as_deref()
                    .or_else(|| (n.kind == NodeKind::Package).then_some(&n.label))
            })
            .unwrap_or("Workspace");
        let mut owners = BTreeSet::new();
        for id in nodes
            .iter()
            .map(|n| n.id.as_str())
            .chain(packages.get(package).copied())
        {
            owners.extend(membership.get(id).into_iter().flatten().copied());
        }
        let owner = owners.first().copied().unwrap_or("Unassigned");
        files.push((
            key,
            *n,
            nodes,
            owner,
            package,
            owners.len().saturating_sub(1),
        ));
    }
    files
}
fn symbol_view(
    graph: &GraphView,
    child: &str,
    key: &str,
    n: &GraphNode,
    all: &[&GraphNode],
    category: BubbleType,
) -> Value {
    let mut details = vec![];
    for symbol in &n.symbols {
        details.push((
            symbol.name.clone(),
            format!("{}, {key}:{}", symbol.kind, symbol.line),
        ));
    }
    let local: BTreeSet<_> = all.iter().map(|v| v.id.as_str()).collect();
    for edge in graph
        .edges
        .iter()
        .filter(|e| local.contains(e.from.as_str()) || local.contains(e.to.as_str()))
    {
        let target = if local.contains(edge.from.as_str()) {
            &edge.to
        } else {
            &edge.from
        };
        details.push((
            target.clone(),
            format!("{}, {}", edge.kind.as_str(), edge.id),
        ));
    }
    for note in graph
        .annotations
        .iter()
        .filter(|a| local.contains(a.target_id.as_str()))
    {
        details.push((
            note.id.clone(),
            with_counts(
                format!("{:?}, {:?}", note.author, note.status),
                &[(note.citations.len(), "citation")],
            ),
        ));
    }
    if details.is_empty() {
        details.push((n.label.clone(), n.id.clone()));
    }
    let omitted = details.len().saturating_sub(MAX_NODES);
    let omissions = if omitted == 0 {
        String::new()
    } else {
        format!(", {omitted} omitted")
    };
    let items: Vec<_> = details
        .into_iter()
        .take(MAX_NODES)
        .enumerate()
        .map(|(index, (label, desc))| {
            json!({
                "id": format!("item-{index}"), "weight": 1,
                "metadata": category.metadata(),
                "label": truncate_text(&label, 52),
                "description": truncate_text(&desc, 160)
            })
        })
        .collect();
    json!({"id":child,"title":truncate_text(key,58),"size":"fit",
                        "description":truncate_text(&format!("Symbols and assurance{omissions}. Query {}",n.id),172),
                        "layout":{"kind":"bubble_graph","metric":"bytes"},"nodes":items,"edges":[]})
}
fn semantic_edges(
    graph: &GraphView,
    endpoints: &BTreeMap<&str, usize>,
    stale: &BTreeSet<&str>,
) -> Vec<Value> {
    let mut counts = BTreeMap::new();
    for edge in &graph.edges {
        if let (Some(a), Some(b)) = (
            endpoints.get(edge.from.as_str()),
            endpoints.get(edge.to.as_str()),
        ) && a != b
        {
            let relation = if stale.contains(edge.from.as_str()) || stale.contains(edge.to.as_str())
            {
                "association"
            } else {
                match edge.kind {
                    EdgeKind::DeclaredLink => "reference",
                    EdgeKind::ReadsInput | EdgeKind::Imports | EdgeKind::DependsOn => "dependency",
                    EdgeKind::ImplementsRequirement
                    | EdgeKind::VerifiesRequirement
                    | EdgeKind::EvidencesGoal => "realization",
                    EdgeKind::Contains => continue,
                }
            };
            *counts.entry((*a, *b, relation)).or_insert(0usize) += 1;
        }
    }
    let edges:Vec<_>=counts.into_iter().take(MAX_EDGES).enumerate().map(|(i,((a,b,relation),count))|
            json!({"id":format!("e{i}"),"from":format!("n{a}"),"to":format!("n{b}"),"label":count.to_string(),"relation":relation,"description":format!("{count} {relation} links")})).collect();
    edges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_graph::{GRAPH_RECORD_FORMAT, GraphStats};
    use critx_protocol::repo_graph::OverlaySubsystem;

    fn module_node(path: &str, bytes: u64) -> GraphNode {
        GraphNode {
            id: format!("module:{path}"),
            kind: NodeKind::Module,
            label: path.to_owned(),
            path: Some(path.to_owned()),
            line: None,
            language: Some("rust".to_owned()),
            package: None,
            byte_len: Some(bytes),
            sha256: None,
            summary: None,
            symbols: Vec::new(),
        }
    }

    fn test_graph(include_roots: &[&str], files: &[(&str, u64)]) -> GraphView {
        GraphView {
            observed: crate::repo_graph::RepoGraph {
                format: GRAPH_RECORD_FORMAT.into(),
                workspace_id: "test".into(),
                manifest_sha256: critx_wire::sha256_hex(b""),
                include_roots: vec![],
                complete: true,
                omitted_sources: vec![],
                nodes: vec![],
                edges: vec![],
                targets: vec![],
                inputs: vec![],
                unresolved: vec![],
                authority_boundary: crate::repo_graph::AUTHORITY,
            },
            overlay: None,
            workspace_name: "white-rabbit".to_owned(),
            include_roots: include_roots.iter().map(|s| (*s).to_owned()).collect(),
            stats: GraphStats::default(),
            nodes: files
                .iter()
                .map(|(path, bytes)| module_node(path, *bytes))
                .collect(),
            edges: Vec::new(),
            subsystems: Vec::new(),
            annotations: Vec::new(),
        }
    }

    #[test]
    fn binary_sizes_mark_only_rounded_values() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1535, "~1 KiB"),
            (1536, "~2 KiB"),
            ((1 << 20) - 1, "~1024 KiB"),
            (1 << 20, "1 MiB"),
            ((1 << 20) + 1, "~1.0 MiB"),
            (52_491 * 1024, "~51.3 MiB"),
            ((1 << 30) - 1, "~1024.0 MiB"),
            (1 << 30, "1 GiB"),
            (5 << 28, "~1.3 GiB"),
            (u64::MAX, "~17179869184.0 GiB"),
        ] {
            assert_eq!(format_bytes(bytes), expected, "{bytes} bytes");
        }
    }

    #[test]
    fn directory_and_semantic_books_show_distinct_files_and_populated_counts() {
        let mut graph = test_graph(&[], &[]);
        let mut goal = module_node("case.json", 52_491 * 1024);
        goal.kind = NodeKind::GsnGoal;
        let mut solution = goal.clone();
        solution.id = "solution".into();
        solution.kind = NodeKind::GsnSolution;
        graph.nodes.extend([goal, solution]);

        let directory = build_regen_bubble_book(&graph);
        let semantic = semantic(&graph);
        for (book, technical, description) in [
            (&directory, "~51.3 MiB, 1 file", "case.json, 2 GSN nodes"),
            (&semantic, "~51.3 MiB, 1 package", "Unassigned, 1 file"),
        ] {
            assert_eq!(
                book.pointer("/views/0/nodes/0/technical"),
                Some(&json!(technical))
            );
            assert_eq!(
                book.pointer("/views/0/nodes/0/description"),
                Some(&json!(description))
            );
            assert_eq!(
                book.pointer("/views/0/nodes/0/metadata/attributes/bubble_type"),
                Some(&json!("proof"))
            );
            assert!(!book.to_string().contains('·'));
        }
    }

    #[test]
    fn both_books_prefer_files_over_gsn_citations_in_either_node_order() {
        let books = |graph: &GraphView| [build_regen_bubble_book(graph), semantic(graph)];
        for (path, kind, id, expected) in [
            ("Cargo.toml", NodeKind::Package, "pkg:Cargo.toml", "schema"),
            ("api.schema.json", NodeKind::Contract, "id:api", "schema"),
            ("README.md", NodeKind::Asset, "id:asset", "docs"),
        ] {
            let mut graph = test_graph(&[], &[]);
            let file = GraphNode {
                id: id.into(),
                kind,
                package: (kind == NodeKind::Package).then(|| "sample".into()),
                ..module_node(path, 44)
            };
            let citation = GraphNode {
                id: "gsn-solution:Sn1".into(),
                kind: NodeKind::GsnSolution,
                byte_len: None,
                ..module_node(path, 0)
            };
            graph.nodes.extend([citation, file]);
            let forward = books(&graph);
            graph.nodes.reverse();
            for book in &forward {
                assert_eq!(
                    book.pointer("/views/0/nodes/0/metadata/attributes/bubble_type"),
                    Some(&json!(expected)),
                    "{path}"
                );
            }
            assert_eq!(forward, books(&graph), "{path}");
        }
    }

    #[test]
    fn bubble_types_match_whole_segments_filenames_and_node_kinds_in_order() {
        for (path, kind, expected) in [
            ("tests/proofs/check.rs", NodeKind::Test, "proof"),
            ("kani/goal.rs", NodeKind::Module, "proof"),
            ("evidence/input.json", NodeKind::Asset, "proof"),
            ("case/assurance-set.json", NodeKind::Asset, "proof"),
            ("src/lib.rs", NodeKind::GsnSolution, "proof"),
            ("src/lib.rs", NodeKind::Test, "test"),
            ("fixtures/contract.schema.json", NodeKind::Asset, "test"),
            ("test_reader.py", NodeKind::Module, "test"),
            ("app/unit_test.rs", NodeKind::Module, "test"),
            ("runner.test.ts", NodeKind::Module, "test"),
            ("contests/driver.hpp", NodeKind::Module, "rust"),
            ("docs/demo.wasm", NodeKind::Asset, "rust"),
            ("rules/README.md", NodeKind::Asset, "schema"),
            ("Cargo.lock", NodeKind::Asset, "schema"),
            ("service.yaml", NodeKind::Asset, "schema"),
            ("guide/intro", NodeKind::Asset, "docs"),
            ("icon.svg", NodeKind::Asset, "docs"),
            ("scripts/build.sh", NodeKind::Asset, "tooling"),
            ("unknown", NodeKind::Asset, "tooling"),
        ] {
            assert_eq!(json!(BubbleType::classify(path, kind)), expected, "{path}");
        }
    }

    #[test]
    fn both_books_rank_unique_paths_by_bytes_then_count_then_type_order() {
        let check = |graph: &GraphView, expected: &str| {
            for book in [build_regen_bubble_book(graph), semantic(graph)] {
                assert_eq!(
                    book.pointer("/views/0/nodes/0/metadata/attributes/bubble_type"),
                    Some(&json!(expected))
                );
            }
        };
        let mut graph = test_graph(&[], &[]);
        check(&graph, "tooling");
        let mut proof = module_node("mix/check.lean", 0);
        proof.byte_len = None;
        graph.nodes.push(proof);
        graph.nodes.push(module_node("mix/script.sh", 1023));
        check(&graph, "proof");
        graph.nodes.push(module_node("mix/lib.rs", 1024));
        check(&graph, "rust");
        graph.nodes.push(module_node("mix/intro.md", 1023));
        graph.nodes.push(module_node("mix/empty.md", 0));
        check(&graph, "docs");
        graph.nodes.push(module_node("mix/tests/run.rs", 1025));
        let mut test = module_node("mix/tests/run.rs", 1025);
        test.id = "test:run".into();
        test.kind = NodeKind::Test;
        graph.nodes.push(test);
        check(&graph, "test");
        graph.nodes.push(module_node("mix/Cargo.toml", 1026));
        check(&graph, "schema");
    }

    #[test]
    fn directory_and_semantic_books_stop_at_the_view_limit() {
        let mut graph = test_graph(&["app", "core", "tools", "web", "cli", "docs"], &[]);
        for root in &graph.include_roots {
            let mut members = Vec::new();
            // Each module can open a directory view and a semantic symbol view.
            for i in 0..MAX_NODES {
                let node = module_node(&format!("{root}/dir{i}/lib.rs"), 1024);
                members.push(node.id.clone());
                graph.nodes.push(node);
            }
            graph.subsystems.push(OverlaySubsystem {
                id: format!("subsystem:{root}"),
                title: root.clone(),
                summary: format!("Modules in {root}"),
                members,
                invariants: Vec::new(),
                closed: false,
            });
        }

        for (name, book) in [
            ("directory", build_regen_bubble_book(&graph)),
            ("semantic", semantic(&graph)),
        ] {
            let count = book.get("views").and_then(Value::as_array).map(Vec::len);
            assert_eq!(count, Some(MAX_VIEWS), "{name} book");
        }
    }

    #[test]
    fn root_bubbles_use_unique_short_basenames_and_keep_full_provenance() {
        let roots = [
            "CritX/CritX-gh/critx-cert",
            "CritX/CritX-gh/critx-workflow",
            "CritX/CritX-gh/ReGen",
            "CritX/CritX-ai/critx.ai",
        ];
        let graph = test_graph(
            &roots,
            &[
                ("CritX/CritX-gh/critx-cert/src/lib.rs", 4096),
                ("CritX/CritX-gh/critx-workflow/src/main.rs", 8192),
                ("CritX/CritX-gh/ReGen/src/lib.rs", 6144),
                ("CritX/CritX-ai/critx.ai/site/index.html", 2048),
            ],
        );
        let book = build_regen_bubble_book(&graph);
        let views = book
            .get("views")
            .and_then(Value::as_array)
            .unwrap_or(&Vec::new())
            .clone();
        let root = views.first().and_then(Value::as_object);
        assert!(root.is_some());
        let nodes = root
            .and_then(|v| v.get("nodes"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let labels: Vec<&str> = nodes
            .iter()
            .filter_map(|n| n.get("label").and_then(Value::as_str))
            .collect();
        assert_eq!(
            labels,
            vec!["critx-workflow", "ReGen", "critx-cert", "critx.ai"]
        );
        for (node, expected_prefix) in nodes.iter().zip([
            "CritX/CritX-gh/critx-workflow",
            "CritX/CritX-gh/ReGen",
            "CritX/CritX-gh/critx-cert",
            "CritX/CritX-ai/critx.ai",
        ]) {
            let desc = node
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert!(
                desc.starts_with(expected_prefix),
                "description {desc:?} should start with {expected_prefix:?}"
            );
            let child_id = node.get("child").and_then(Value::as_str);
            let child_title = views
                .iter()
                .find(|v| v.get("id").and_then(Value::as_str) == child_id)
                .and_then(|v| v.get("title"))
                .and_then(Value::as_str);
            assert_eq!(child_title, Some(expected_prefix));
        }
    }

    #[test]
    fn root_bubbles_disambiguate_only_colliding_basenames_with_two_segments() {
        let roots = [
            "CritX/CritX-gh/docs",
            "CritX/CritX-ai/docs",
            "CritX/CritX-gh/critx-cert",
        ];
        let graph = test_graph(
            &roots,
            &[
                ("CritX/CritX-gh/docs/guide.md", 5000),
                ("CritX/CritX-ai/docs/index.md", 3000),
                ("CritX/CritX-gh/critx-cert/src/lib.rs", 2000),
            ],
        );
        let book = build_regen_bubble_book(&graph);
        let nodes = book
            .pointer("/views/0/nodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let labels: Vec<&str> = nodes
            .iter()
            .filter_map(|n| n.get("label").and_then(Value::as_str))
            .collect();
        assert_eq!(labels, vec!["CritX-gh/docs", "CritX-ai/docs", "critx-cert"]);
    }
}
