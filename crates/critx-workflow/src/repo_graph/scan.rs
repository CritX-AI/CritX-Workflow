//! Bounded, symlink-free repository scanner for code structure, requirements, and `GSN` bindings.

use super::{
    EdgeKind, GRAPH_RECORD_FORMAT, GraphError, GraphNode, GraphView, NodeKind, RepoGraph,
    SymbolEntry, invalid, protocol, snapshot, targets,
};
use crate::RepositoryRoot;
use critx_wire::sha256_hex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::Read as _,
    path::{Path, PathBuf},
};

pub(super) const MAX_SCAN_FILES: usize = 16_384;
pub(super) const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PROMOTED_TEST_NODES: usize = 512;

pub(super) const SKIP_DIRS: &[&str] = &[
    ".cache",
    ".critx",
    ".dd-12",
    ".generated",
    ".git",
    ".omp",
    ".regen",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "out",
    "target",
    "vendor",
];

#[derive(Debug)]
struct ScannedPackage {
    id: String,
    name: String,
    dir: String,
    manifest_rel: String,
    manifest_len: u64,
    manifest_sha: String,
    language: &'static str,
    // Manifest dependency name and, for local Cargo dependencies, the declared directory.
    raw_deps: Vec<(String, Option<String>)>,
}

fn scan_limit(
    code: &'static str,
    path: &str,
    budget: &'static str,
    observed: u64,
    ceiling: u64,
) -> GraphError {
    let mut error = GraphError::refuse(
        code,
        path,
        format!("{path}: {budget} observed {observed}, ceiling {ceiling}"),
        "select regular files within the scan bounds or narrow --include-root",
    );
    *error.details = json!({"budget":budget,"observed":observed,"ceiling":ceiling});
    error
}

/// Read a regular non-symlink file up to `max_bytes`.
///
/// # Errors
/// Returns `GraphError` if the entry is missing, a symlink, irregular, or exceeds `max_bytes`.
pub fn read_bounded_regular(
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, GraphError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        GraphError::refuse(
            "file_stat_failed",
            label,
            format!("cannot inspect {label}: {err}"),
            "verify file permissions",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(scan_limit("irregular_file", label, "irregular_files", 1, 0));
    }
    if meta.len() > max_bytes {
        return Err(scan_limit(
            "file_too_large",
            label,
            "max_file_bytes",
            meta.len(),
            max_bytes,
        ));
    }
    let mut out = Vec::new();
    let file = File::open(path).map_err(|err| {
        GraphError::refuse(
            "file_open_failed",
            label,
            format!("cannot open {label}: {err}"),
            "verify read permissions",
        )
    })?;
    file.take(max_bytes + 1)
        .read_to_end(&mut out)
        .map_err(|err| {
            GraphError::refuse(
                "file_read_failed",
                label,
                format!("cannot read {label}: {err}"),
                "retry on stable storage",
            )
        })?;
    if out.len() as u64 > max_bytes {
        return Err(scan_limit(
            "file_too_large",
            label,
            "max_file_bytes",
            out.len() as u64,
            max_bytes,
        ));
    }
    Ok(out)
}

/// Build the resolved view from the current subject.
///
/// # Errors
/// Returns a diagnostic for unreadable inputs or conflicting declarations.
pub fn build_graph(root: &RepositoryRoot) -> Result<GraphView, GraphError> {
    build_scoped(root, &[])
}

pub(super) fn build_scoped(
    root: &RepositoryRoot,
    include_roots: &[String],
) -> Result<GraphView, GraphError> {
    let graph = observe(root, include_roots)?;
    let overlay = super::overlay::load_overlay(root, &graph)?;
    GraphView::new(graph, overlay)
}

pub(super) fn observe(
    root: &RepositoryRoot,
    include_roots: &[String],
) -> Result<RepoGraph, GraphError> {
    build_graph_with(root, include_roots, |rel, max| {
        let path = root.resolve(Path::new(rel)).map_err(|err| {
            GraphError::refuse(
                "invalid_source",
                rel,
                err.to_string(),
                "select a regular source without links",
            )
        })?;
        read_bounded_regular(&path, max, rel)
    })
}

pub(crate) fn build_graph_with<E: From<GraphError>>(
    root: &RepositoryRoot,
    include_roots: &[String],
    mut read: impl FnMut(&str, u64) -> Result<Vec<u8>, E>,
) -> Result<RepoGraph, E> {
    let snapshot = snapshot::working(root, include_roots)?;
    let observed = from_snapshot(Some(root), include_roots, &snapshot, &mut read)?;
    if snapshot::working(root, include_roots)?.digest()? != observed.manifest_sha256 {
        return Err(invalid("workspace changed during scan").into());
    }
    Ok(observed)
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: single deterministic pass binds packages, modules, symbols, tests, schemas, requirements, GSN citations, and authored overlays"
)]
pub(super) fn from_snapshot<E: From<GraphError>>(
    root: Option<&RepositoryRoot>,
    include_roots: &[String],
    snapshot: &snapshot::Snapshot,
    mut read: impl FnMut(&str, u64) -> Result<Vec<u8>, E>,
) -> Result<RepoGraph, E> {
    let mut source = |rel: &str| read(rel, MAX_SOURCE_BYTES);
    let rel_files = snapshot.scannable();
    let mut packages: Vec<ScannedPackage> = Vec::new();
    for rel in &rel_files {
        let file_name = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if matches!(file_name, "Cargo.toml" | "package.json" | "pyproject.toml")
            && !is_fixture_or_example_noise(rel)
            && let Some(pkg) =
                parse_package_manifest(rel, file_name, source_text(rel, &source(rel)?)?)
        {
            packages.push(pkg);
        }
    }
    packages.sort_by(|a, b| a.id.cmp(&b.id));
    // Generated workspaces often repeat the same crate names. A bare name
    // must not silently bind to the last manifest in directory order.
    for duplicates in packages.chunk_by_mut(|a, b| a.id == b.id) {
        if duplicates.len() > 1 {
            for pkg in duplicates {
                pkg.name.push('@');
                pkg.name.push_str(&pkg.manifest_rel);
                pkg.id = format!("pkg:{}", pkg.name);
            }
        }
    }
    let mut owners = BTreeMap::new();
    let mut crates = BTreeMap::new();
    let mut named = BTreeMap::new();
    for pkg in &packages {
        owners.entry(pkg.dir.as_str()).or_insert(pkg);
        if pkg.language == "rust" {
            crates.insert(pkg.dir.as_str(), pkg);
        }
        named.insert(pkg.name.clone(), pkg);
    }
    let mut imports: BTreeMap<&str, BTreeMap<String, &ScannedPackage>> = BTreeMap::new();

    let mut nodes_map: BTreeMap<String, GraphNode> = BTreeMap::new();
    let mut edge_set: BTreeSet<(String, String, EdgeKind, Option<String>)> = BTreeSet::new();

    for pkg in &packages {
        nodes_map.insert(
            pkg.id.clone(),
            GraphNode {
                id: pkg.id.clone(),
                kind: NodeKind::Package,
                label: pkg.name.clone(),
                path: Some(pkg.manifest_rel.clone()),
                line: None,
                language: Some(pkg.language.to_owned()),
                package: Some(pkg.name.clone()),
                byte_len: Some(pkg.manifest_len),
                sha256: Some(pkg.manifest_sha.clone()),
                summary: Some(format!("{} package ({})", pkg.language, pkg.manifest_rel)),
                symbols: Vec::new(),
            },
        );
        for (dep, path) in &pkg.raw_deps {
            let target = match path {
                Some(dir) => relative_import(&pkg.manifest_rel, dir)
                    .and_then(|resolved| crates.get(resolved.as_str())),
                None => named.get(dep),
            };
            if let Some(&target) = target
                && target.id != pkg.id
            {
                edge_set.insert((pkg.id.clone(), target.id.clone(), EdgeKind::DependsOn, None));
                if pkg.language == "rust" {
                    imports
                        .entry(&pkg.dir)
                        .or_default()
                        .insert(dep.replace('-', "_"), target);
                }
            }
        }
    }

    // A trace belongs to its nearest requirements document. Never let a
    // sibling repository supply verification for an identically named rule.
    let mut scopes = BTreeMap::new();
    for rel in &rel_files {
        if (rel == "docs/requirements.md" || rel.ends_with("/docs/requirements.md"))
            && !is_fixture_or_example_noise(rel)
        {
            let dir = rel
                .strip_suffix("docs/requirements.md")
                .unwrap_or("")
                .trim_end_matches('/');
            let prefix = if dir.is_empty() {
                "req:".to_owned()
            } else {
                format!("req:{dir}:")
            };
            let bytes = source(rel)?;
            extract_requirements_markdown(rel, &bytes, &prefix, &mut nodes_map)?;
            scopes.insert(dir, prefix);
        }
    }

    let mut headers = BTreeSet::new();
    let mut rust_imports = Vec::new();
    let mut script_imports = Vec::new();
    let mut promoted_tests = 0_usize;

    for rel in &rel_files {
        if is_fixture_data_file(rel) {
            continue;
        }
        let path_obj = Path::new(rel);
        let ext = path_obj
            .extension()
            .and_then(|e| e.to_str())
            .map_or_else(String::new, str::to_ascii_lowercase);

        if is_schema_json(rel) {
            let bytes = source(rel)?;
            let summary = critx_wire::parse_unique_json(&bytes).ok().and_then(|doc| {
                doc.get("title")
                    .or_else(|| doc.get("$id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            let id = format!("contract:{rel}");
            let owner = enclosing(rel, &owners);
            let owner_name = owner.map(|p| p.name.clone());
            if let Some(pkg) = owner {
                edge_set.insert((pkg.id.clone(), id.clone(), EdgeKind::Contains, None));
            }
            nodes_map.insert(
                id.clone(),
                GraphNode {
                    id,
                    kind: NodeKind::Contract,
                    label: short_label(rel),
                    path: Some(rel.clone()),
                    line: None,
                    language: Some("json-schema".to_owned()),
                    package: owner_name,
                    byte_len: Some(bytes.len() as u64),
                    sha256: Some(sha256_hex(&bytes).to_string()),
                    summary,
                    symbols: Vec::new(),
                },
            );
            continue;
        }

        let lang = match ext.as_str() {
            "rs" => "rust",
            "c" if path_obj.extension().is_some_and(|suffix| suffix == "C") => "cpp",
            "c" | "h" => "c",
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => "cpp",
            "py" => "python",
            "ts" | "tsx" => "typescript",
            "js" | "mjs" => "javascript",
            _ => continue,
        };

        let bytes = source(rel)?;
        let text = source_text(rel, &bytes)?;

        let mod_id = format!("mod:{rel}");
        let owner = enclosing(rel, &owners);
        let owner_name = owner.map(|p| p.name.clone());
        if let Some(pkg) = owner {
            edge_set.insert((pkg.id.clone(), mod_id.clone(), EdgeKind::Contains, None));
        }

        let (summary, symbols) = match lang {
            "rust" | "c" | "cpp" => {
                let parsed = if lang == "rust" {
                    analyze_rust_source(text)
                } else {
                    for header in text.lines().filter_map(|line| local_header(rel, line)) {
                        headers.insert((rel.as_str(), header));
                    }
                    analyze_native_comments(text)
                };
                let prefix = enclosing(rel, &scopes).map_or("req:", String::as_str);
                for (ids, kind) in [
                    (&parsed.implements, EdgeKind::ImplementsRequirement),
                    (&parsed.module_verifies, EdgeKind::VerifiesRequirement),
                ] {
                    for id in ids {
                        let target = requirement(&mut nodes_map, prefix, id);
                        edge_set.insert((mod_id.clone(), target.id.clone(), kind, None));
                    }
                }
                // Different inline modules may each have a test named e.g. `rejects`.
                // Never merge their requirement edges or overwrite their source lines.
                let mut test_names = BTreeMap::new();
                for test_item in &parsed.tests {
                    *test_names.entry(&test_item.name).or_insert(0_usize) += 1;
                }
                for test_item in &parsed.tests {
                    let promote = (!test_item.verifies.is_empty()
                        || rel.contains("/tests/")
                        || rel.starts_with("tests/"))
                        && promoted_tests < MAX_PROMOTED_TEST_NODES;
                    let source_node = if promote {
                        promoted_tests += 1;
                        let test_id = if test_names.get(&test_item.name) == Some(&1) {
                            format!("test:{rel}#{}", test_item.name)
                        } else {
                            format!("test:{rel}#{}@{}", test_item.name, test_item.line)
                        };
                        nodes_map.insert(
                            test_id.clone(),
                            GraphNode {
                                id: test_id.clone(),
                                kind: NodeKind::Test,
                                label: test_item.name.clone(),
                                path: Some(rel.clone()),
                                line: Some(test_item.line),
                                language: Some("rust".to_owned()),
                                package: owner_name.clone(),
                                byte_len: None,
                                sha256: None,
                                summary: Some(format!("Rust test in {rel}:{}", test_item.line)),
                                symbols: Vec::new(),
                            },
                        );
                        edge_set.insert((
                            mod_id.clone(),
                            test_id.clone(),
                            EdgeKind::Contains,
                            None,
                        ));
                        test_id
                    } else {
                        mod_id.clone()
                    };
                    for req_id in &test_item.verifies {
                        let target = requirement(&mut nodes_map, prefix, req_id);
                        edge_set.insert((
                            source_node.clone(),
                            target.id.clone(),
                            EdgeKind::VerifiesRequirement,
                            None,
                        ));
                    }
                }

                if !parsed.raw_imports.is_empty() {
                    let dir = owner.map_or("", |pkg| pkg.dir.as_str());
                    rust_imports.push((rel.as_str(), dir, parsed.raw_imports));
                }
                (parsed.doc_summary, parsed.symbols)
            }
            _ => {
                let (doc, symbols, imports) = if lang == "python" {
                    let (doc, symbols, imports, _tests) = analyze_python_source(text);
                    (doc, symbols, imports)
                } else {
                    analyze_js_ts_source(text)
                };
                if !imports.is_empty() {
                    script_imports.push((rel.as_str(), imports));
                }
                (doc, symbols)
            }
        };
        nodes_map.insert(
            mod_id.clone(),
            GraphNode {
                id: mod_id,
                kind: NodeKind::Module,
                label: short_label(rel),
                path: Some(rel.clone()),
                line: Some(1),
                language: Some(lang.to_owned()),
                package: owner_name,
                byte_len: Some(bytes.len() as u64),
                sha256: Some(sha256_hex(&bytes).to_string()),
                summary,
                symbols,
            },
        );
    }

    let known_mod_paths: BTreeSet<_> = nodes_map
        .values()
        .filter(|n| n.kind == NodeKind::Module)
        .filter_map(|n| n.path.as_deref())
        .collect();

    for (from, to) in headers {
        if from != to && known_mod_paths.contains(to.as_str()) {
            edge_set.insert((
                format!("mod:{from}"),
                format!("mod:{to}"),
                EdgeKind::Imports,
                None,
            ));
        }
    }

    // Resolve Rust `mod` and `use` edges.
    for (rel, pkg_dir, raw_list) in rust_imports {
        let from_id = format!("mod:{rel}");
        for raw in raw_list {
            if let Some(child_mod) = raw.strip_prefix("mod:") {
                for cand in candidate_rust_child_paths(rel, child_mod) {
                    if known_mod_paths.contains(cand.as_str()) && cand != rel {
                        edge_set.insert((
                            from_id.clone(),
                            format!("mod:{cand}"),
                            EdgeKind::Imports,
                            Some(format!("mod {child_mod}")),
                        ));
                        break;
                    }
                }
            } else if let Some(use_path) = raw.strip_prefix("use:") {
                resolve_rust_use(
                    rel,
                    pkg_dir,
                    use_path,
                    &known_mod_paths,
                    imports.get(pkg_dir),
                    &mut edge_set,
                );
            }
        }
    }

    // Resolve Python / TS / JS relative imports.
    for (rel, raw_list) in script_imports {
        let from_id = format!("mod:{rel}");
        for spec in raw_list {
            for cand in candidate_script_paths(rel, &spec) {
                if known_mod_paths.contains(cand.as_str()) && cand != rel {
                    edge_set.insert((
                        from_id.clone(),
                        format!("mod:{cand}"),
                        EdgeKind::Imports,
                        None,
                    ));
                    break;
                }
            }
        }
    }

    // Keep source discovery rooted at the subject. Only case documents from
    // the overlay contribute additional nodes, using their logical paths.
    let mut cases: BTreeSet<_> = rel_files
        .iter()
        .filter(|rel| Path::new(rel).ends_with("assurance-case.json"))
        .cloned()
        .collect();
    if let Some(root) = root.filter(|r| r.is_overlay()) {
        cases.extend(
            collect_workspace_files(
                root.state().canonical_path(),
                include_roots,
                &ScanMode::Overlay,
            )?
            .into_iter()
            .filter(|rel| {
                rel != super::DEFAULT_GRAPH_REL
                    && Path::new(rel)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            }),
        );
    }
    let mut parsed_cases: Vec<(String, String, Value)> = Vec::new();
    for rel in &cases {
        if !is_fixture_or_example_noise(rel)
            && let Ok(doc) = critx_wire::parse_unique_json(&source(rel)?)
            && matches!(
                doc.get("format").and_then(Value::as_str),
                Some("critx.assurance-case/2" | "critx.assurance-case/1")
            )
        {
            let cid = case_identifier(rel, &doc);
            parsed_cases.push((rel.clone(), cid, doc));
        }
    }
    ingest_assurance_cases(&parsed_cases, &mut nodes_map, &mut edge_set);

    let mut observed = RepoGraph {
        format: GRAPH_RECORD_FORMAT.into(),
        workspace_id: snapshot.workspace.clone(),
        manifest_sha256: snapshot.digest()?,
        include_roots: include_roots
            .iter()
            .map(|s| critx_wire::Key::parse(s).map_err(invalid))
            .collect::<Result<BTreeSet<_>, _>>()?
            .into_iter()
            .collect(),
        complete: true,
        omitted_sources: vec![],
        nodes: vec![],
        edges: vec![],
        targets: vec![],
        inputs: vec![],
        unresolved: vec![],
        authority_boundary: super::AUTHORITY,
    };
    let mut ids = BTreeMap::new();
    for node in nodes_map.values() {
        let key = if node.kind == NodeKind::Package {
            format!("pkg:{}", node.path.as_deref().unwrap_or(&node.label))
        } else {
            node.id.clone()
        };
        ids.insert(node.id.clone(), super::view::stable_id(&key));
    }
    let mut unbacked = BTreeSet::new();
    for node in nodes_map.into_values() {
        let original = if let Some(path) = &node.path {
            let original = if let Some(pin) = snapshot.files.get(path) {
                Some(pin.clone())
            } else if root
                .is_some_and(|r| r.is_overlay() && r.state().canonical_path().join(path).is_file())
            {
                Some(critx_wire::Bytes::of(
                    critx_wire::Key::parse(path).map_err(invalid)?,
                    &source(path)?,
                ))
            } else {
                None
            };
            if original.is_none()
                || node.sha256.as_ref().is_some_and(|s| {
                    original
                        .as_ref()
                        .is_none_or(|b| b.sha256.as_str() != s.trim_start_matches("sha256:"))
                })
            {
                observed.complete = false;
                observed
                    .omitted_sources
                    .push(critx_wire::Key::parse(path).map_err(invalid)?);
            }
            original
        } else {
            None
        };
        let package = node
            .package
            .as_ref()
            .and_then(|name| ids.get(&format!("pkg:{name}")))
            .cloned();
        let mut symbols: Vec<_> = node
            .symbols
            .into_iter()
            .map(|s| protocol::SymbolEntry {
                name: s.name,
                kind: s.kind,
                line: u32::try_from(s.line).unwrap_or(u32::MAX),
            })
            .collect();
        symbols.sort_by(|a, b| (a.line, &a.kind, &a.name).cmp(&(b.line, &b.kind, &b.name)));
        symbols.dedup();
        let id = ids.get(&node.id).ok_or_else(|| invalid(&node.id))?;
        // Goals can support goals directly. Solutions and the modules or
        // contracts they cite require source bytes on evidence edges.
        if node.kind != NodeKind::GsnGoal && original.is_none() {
            unbacked.insert(id);
        }
        observed.nodes.push(protocol::GraphNode {
            id: id.clone(),
            kind: node.kind,
            label: node.label,
            source: original,
            line: node.line.map(u32::try_from).transpose().map_err(invalid)?,
            language: node.language,
            package,
            summary: node
                .summary
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty()),
            symbols,
        });
    }
    for (from, to, kind, detail) in edge_set {
        let (Some(from), Some(to)) = (ids.get(&from), ids.get(&to)) else {
            observed.complete = false;
            continue;
        };
        if kind == EdgeKind::EvidencesGoal && (unbacked.contains(from) || unbacked.contains(to)) {
            observed.complete = false;
            continue;
        }
        observed
            .edges
            .push(super::view::edge(from, to, kind, detail)?);
    }
    targets::populate(&mut observed, snapshot, &mut read)?;
    observed.nodes.sort_by(|a, b| a.id.cmp(&b.id));
    observed.edges.sort_by(|a, b| a.id.cmp(&b.id));
    observed.edges.dedup();
    observed.omitted_sources.sort();
    observed.omitted_sources.dedup();
    observed.complete &= observed.unresolved.is_empty();
    observed.validate().map_err(invalid)?;
    Ok(observed)
}

// Resolve literal quoted includes relative to the including file only.
fn local_header(rel: &str, line: &str) -> Option<String> {
    let directive = line
        .trim_start()
        .strip_prefix('#')?
        .trim_start()
        .strip_prefix("include")?;
    let (header, _) = directive.trim_start().strip_prefix('"')?.split_once('"')?;
    relative_import(rel, header)
}

fn relative_import(rel: &str, header: &str) -> Option<String> {
    if header.is_empty() || header.contains('\\') {
        return None;
    }
    let mut path = Path::new(rel).parent()?.to_path_buf();
    for component in Path::new(header).components() {
        match component {
            std::path::Component::Normal(part) => path.push(part),
            std::path::Component::CurDir => (),
            std::path::Component::ParentDir if path.pop() => (),
            _ => return None,
        }
    }
    Some(path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"))
}

pub(super) fn selected_roots(roots: &[String]) -> Result<BTreeSet<&str>, GraphError> {
    if roots.len() > MAX_SCAN_FILES {
        return Err(scan_limit(
            "limit_exceeded",
            "include_roots",
            "max_scan_roots",
            roots.len() as u64,
            MAX_SCAN_FILES as u64,
        ));
    }
    let mut missing = BTreeSet::new();
    for root in roots {
        super::validate_safe_rel(root)?;
        if root
            .split('/')
            .any(|p| p.is_empty() || p.starts_with('.') || SKIP_DIRS.contains(&p))
        {
            return Err(GraphError::refuse(
                "invalid_include_root",
                root,
                "invalid or excluded directory",
                "select a workspace source directory",
            ));
        }
        missing.insert(root.as_str());
    }
    Ok(missing)
}

fn scan_error(directory: &Path, err: &std::io::Error) -> GraphError {
    GraphError::refuse(
        "scan_readdir_failed",
        directory.to_string_lossy(),
        format!("cannot list workspace directory: {err}"),
        "verify directory permissions",
    )
}

pub(super) fn scan_key(relative: &Path) -> Result<String, GraphError> {
    relative
        .to_str()
        .map(|s| s.replace(std::path::MAIN_SEPARATOR, "/"))
        .ok_or_else(|| {
            GraphError::refuse(
                "invalid_source",
                relative.to_string_lossy(),
                "non-UTF-8 path",
                "use UTF-8 paths",
            )
        })
}

fn sorted_entries(
    ws_root: &Path,
    dir: &Path,
    roots: &[String],
    inventory: bool,
) -> Result<Vec<(PathBuf, fs::DirEntry)>, GraphError> {
    let listing = fs::read_dir(dir).map_err(|err| scan_error(dir, &err))?;
    let mut selected = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|err| scan_error(dir, &err))?;
        let path = entry.path();
        let relative = path.strip_prefix(ws_root).map_err(|err| {
            GraphError::refuse(
                "invalid_source",
                "workspace",
                err.to_string(),
                "select workspace files",
            )
        })?;
        // Preserve workspace inheritance and license evidence for a selected member.
        let metadata = inventory
            && relative
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    matches!(name, "Cargo.toml" | "Cargo.lock" | "vendor")
                        || name.starts_with("LICENSE")
                        || name.starts_with("NOTICE")
                });
        let vendored = inventory && relative.iter().any(|name| name == "vendor");
        if !metadata
            && !vendored
            && !roots.is_empty()
            && !roots
                .iter()
                .any(|r| relative.starts_with(r) || Path::new(r).starts_with(relative))
        {
            continue;
        }
        // Bound the sort buffer even for a single very wide directory.
        if selected.len() >= 2 * MAX_SCAN_FILES {
            return Err(scan_limit(
                "limit_exceeded",
                "workspace",
                "directory_entries",
                (selected.len() + 1) as u64,
                (2 * MAX_SCAN_FILES) as u64,
            ));
        }
        selected.push((relative.to_path_buf(), entry));
    }
    selected.sort_by_cached_key(|(_, entry)| entry.file_name());
    Ok(selected)
}

pub(super) enum ScanMode<'a> {
    Sources { git_roots: BTreeSet<&'a str> },
    Overlay,
    Inventory,
}

impl ScanMode<'_> {
    fn skip_directory(&self, path: &Path, rel: &str, roots: &[String]) -> bool {
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let excluded = name.starts_with('.') || SKIP_DIRS.contains(&name);
        match self {
            Self::Sources { git_roots } => {
                let metadata = matches!(name, ".github" | ".cargo" | ".config")
                    && (roots.is_empty() && parent.is_empty() || roots.iter().any(|r| r == parent));
                // A plain ancestor must not reintroduce ignored Git files.
                git_roots.contains(rel) || excluded && !metadata
            }
            Self::Overlay => {
                rel != ".critx"
                    && (excluded
                        || path.join("inventory.json").is_file()
                        || parent == ".critx" && matches!(name, "work" | "runs" | "journals"))
            }
            // Inventory scans need vendor manifests, never the vendored source tree.
            Self::Inventory => {
                excluded && name != "vendor"
                    || rel
                        .split('/')
                        .skip_while(|part| *part != "vendor")
                        .nth(2)
                        .is_some()
            }
        }
    }
}

pub(super) fn file_limit(rel: &str) -> GraphError {
    scan_limit(
        "limit_exceeded",
        rel,
        "max_scan_files",
        (MAX_SCAN_FILES + 1) as u64,
        MAX_SCAN_FILES as u64,
    )
}

pub(super) fn collect_workspace_files(
    ws_root: &Path,
    roots: &[String],
    mode: &ScanMode<'_>,
) -> Result<Vec<String>, GraphError> {
    let overlay = matches!(mode, ScanMode::Overlay);
    let inventory = matches!(mode, ScanMode::Inventory);
    let mut files = Vec::new();
    let mut pending = VecDeque::from([PathBuf::from(ws_root)]);
    let mut missing = selected_roots(roots)?;
    let mut directories = 0_usize;
    let mut entries = 0_usize;
    while let Some(dir) = pending.pop_front() {
        let config: &[&str] = if dir != ws_root && dir.ends_with(".cargo") {
            &["config", "config.toml"]
        } else if dir != ws_root && dir.ends_with(".config") {
            &["nextest.toml"]
        } else {
            &[]
        };
        for (relative, entry) in sorted_entries(ws_root, &dir, roots, inventory)? {
            let path = entry.path();
            if !config.is_empty() && !config.iter().any(|name| relative.ends_with(name)) {
                continue;
            }
            let rel = scan_key(&relative)?;
            let kind = entry.file_type().map_err(|err| {
                GraphError::refuse(
                    "file_stat_failed",
                    &rel,
                    err.to_string(),
                    "verify read permissions",
                )
            })?;
            entries += 1;
            if overlay && entries > MAX_SCAN_FILES {
                return Err(scan_limit(
                    "limit_exceeded",
                    &rel,
                    "overlay_entries",
                    entries as u64,
                    MAX_SCAN_FILES as u64,
                ));
            }
            if kind.is_dir() {
                if !config.is_empty() || mode.skip_directory(&path, &rel, roots) {
                    continue;
                }
                missing.remove(rel.as_str());
                directories += 1;
                if directories > MAX_SCAN_FILES {
                    return Err(scan_limit(
                        "limit_exceeded",
                        &rel,
                        "scan_directories",
                        directories as u64,
                        MAX_SCAN_FILES as u64,
                    ));
                }
                pending.push_back(path);
            } else if !kind.is_file() {
                return Err(scan_limit("irregular_file", &rel, "irregular_files", 1, 0));
            } else {
                // Linked worktrees store Git metadata in a regular file.
                if relative
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
                {
                    continue;
                }
                if files.len() >= MAX_SCAN_FILES {
                    return Err(file_limit(&rel));
                }
                files.push(rel);
            }
        }
    }
    if !overlay && let Some(root) = missing.first() {
        return Err(GraphError::refuse(
            "missing_include_root",
            *root,
            "include root is missing or not a directory",
            "select an existing workspace directory",
        ));
    }
    files.sort();
    Ok(files)
}

pub(super) fn is_fixture_or_example_noise(rel: &str) -> bool {
    rel.contains("/fixtures/")
        || rel.starts_with("examples/projects/corpus/")
        || rel.contains("/proofs/kani/")
}

fn is_fixture_data_file(rel: &str) -> bool {
    rel.starts_with("examples/projects/corpus/")
}

fn is_schema_json(rel: &str) -> bool {
    let bytes = rel.as_bytes();
    bytes.len() > 12
        && bytes
            .get(bytes.len() - 12..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(b".schema.json"))
}

fn short_label(rel: &str) -> String {
    rel.rmatch_indices('/')
        .nth(1)
        .and_then(|(i, _)| rel.get(i + 1..))
        .unwrap_or(rel)
        .to_owned()
}

fn enclosing<'a, T>(rel: &str, dirs: &'a BTreeMap<&str, T>) -> Option<&'a T> {
    let mut path = rel;
    while let Some((parent, _)) = path.rsplit_once('/') {
        if let Some(owner) = dirs.get(parent) {
            return Some(owner);
        }
        path = parent;
    }
    dirs.get("")
}

fn source_text<'a>(rel: &str, bytes: &'a [u8]) -> Result<&'a str, GraphError> {
    std::str::from_utf8(bytes).map_err(|err| {
        GraphError::refuse(
            "invalid_source_encoding",
            rel,
            format!("{rel}: {err}"),
            "supply UTF-8 source files",
        )
    })
}

fn parse_package_manifest(rel: &str, file_name: &str, text: &str) -> Option<ScannedPackage> {
    let bytes = text.as_bytes();
    let dir = Path::new(rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_owned();
    let sha = sha256_hex(bytes).to_string();

    match file_name {
        "Cargo.toml" => {
            let doc: toml_edit::DocumentMut = text.parse().ok()?;
            let name = doc
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml_edit::Item::as_str)?
                .to_owned();
            let mut deps = Vec::new();
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(table) = doc.get(section).and_then(toml_edit::Item::as_table_like) {
                    for (dep_key, declaration) in table.iter() {
                        let path = declaration.get("path").and_then(toml_edit::Item::as_str);
                        deps.push((dep_key.to_owned(), path.map(str::to_owned)));
                    }
                }
            }
            Some(ScannedPackage {
                id: format!("pkg:{name}"),
                name,
                dir,
                manifest_rel: rel.to_owned(),
                manifest_len: bytes.len() as u64,
                manifest_sha: sha,
                language: "rust",
                raw_deps: deps,
            })
        }
        "package.json" => {
            let doc = critx_wire::parse_unique_json(bytes).ok()?;
            let name = doc.get("name").and_then(Value::as_str)?.to_owned();
            let mut deps = Vec::new();
            for section in ["dependencies", "devDependencies"] {
                if let Some(obj) = doc.get(section).and_then(Value::as_object) {
                    deps.extend(obj.keys().map(|name| (name.clone(), None)));
                }
            }
            Some(ScannedPackage {
                id: format!("pkg:{name}"),
                name,
                dir,
                manifest_rel: rel.to_owned(),
                manifest_len: bytes.len() as u64,
                manifest_sha: sha,
                language: "javascript",
                raw_deps: deps,
            })
        }
        "pyproject.toml" => {
            let doc: toml_edit::DocumentMut = text.parse().ok()?;
            let name = doc
                .get("project")
                .and_then(|p| p.get("name"))
                .and_then(toml_edit::Item::as_str)?
                .to_owned();
            Some(ScannedPackage {
                id: format!("pkg:{name}"),
                name,
                dir,
                manifest_rel: rel.to_owned(),
                manifest_len: bytes.len() as u64,
                manifest_sha: sha,
                language: "python",
                raw_deps: Vec::new(),
            })
        }
        _ => None,
    }
}

#[derive(Debug, Default)]
struct SourceAnalysis {
    doc_summary: Option<String>,
    symbols: Vec<SymbolEntry>,
    tests: Vec<RustTestItem>,
    implements: Vec<String>,
    module_verifies: Vec<String>,
    raw_imports: Vec<String>,
}

#[derive(Debug)]
struct RustTestItem {
    name: String,
    line: usize,
    verifies: Vec<String>,
}

// Splicing precedes tokenization, even between the two characters of a comment delimiter.
fn native_char(text: &mut &str) -> Option<char> {
    while let Some(tail) = text
        .strip_prefix("\\\n")
        .or_else(|| text.strip_prefix("\\\r\n"))
    {
        *text = tail;
    }
    let mut chars = text.chars();
    let ch = chars.next()?;
    *text = chars.as_str();
    Some(ch)
}

// After the opening quote, look ahead at most 16 delimiter characters and '('.
// Inside a raw string the original line breaks and backslashes have their literal meaning.
fn native_raw_tail(text: &str) -> Option<&str> {
    let end = text
        .bytes()
        .take(17)
        .position(|b| !b.is_ascii_graphic() || matches!(b, b'(' | b')' | b'\\'))?;
    let (delimiter, rest) = text.split_at_checked(end)?;
    let body = rest.strip_prefix('(')?;
    let close = format!("){delimiter}\"");
    Some(body.split_once(&close).map_or("", |(_, tail)| tail))
}

// File-level trace declarations only. Compiler visibility and the executed
// CTest or GoogleTest population must come from the selected build.
fn analyze_native_comments(mut text: &str) -> SourceAnalysis {
    let mut out = SourceAnalysis::default();
    let mut comment = String::new();
    let mut word = String::new();
    while let Some(ch) = native_char(&mut text) {
        if ch.is_alphanumeric() || ch == '_' {
            // u8R is the longest raw prefix. Keep one more character to rule out longer names.
            if word.len() <= 3 {
                word.push(ch);
            }
            continue;
        }
        // An apostrophe can separate digits in a C++ or C23 number.
        if ch == '\'' && word.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let raw = matches!(word.as_str(), "R" | "uR" | "UR" | "LR" | "u8R");
        word.clear();
        if ch == '"'
            && raw
            && let Some(tail) = native_raw_tail(text)
        {
            text = tail;
            continue;
        }
        if matches!(ch, '"' | '\'') {
            while let Some(literal) = native_char(&mut text) {
                if literal == ch {
                    break;
                }
                if literal == '\\' {
                    native_char(&mut text);
                }
            }
            continue;
        }
        if ch != '/' {
            continue;
        }
        let mut tail = text;
        let Some(kind @ ('/' | '*')) = native_char(&mut tail) else {
            continue;
        };
        text = tail;
        comment.clear();
        loop {
            match (kind, native_char(&mut text)) {
                ('/', None | Some('\n')) => break,
                ('*', Some('/')) if comment.ends_with('*') => {
                    comment.pop();
                    break;
                }
                (_, Some(c)) => comment.push(c),
                (_, None) => return out, // Unclosed block comment.
            }
        }
        for line in comment.lines() {
            extract_trace_tags(line, "Implements:", &mut out.implements);
            extract_trace_tags(line, "Verifies:", &mut out.module_verifies);
        }
    }
    out
}

fn analyze_rust_source(text: &str) -> SourceAnalysis {
    let mut out = SourceAnalysis::default();
    let mut pending_test_attr = false;
    let mut pending_outer_verifies: Vec<String> = Vec::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();

        if let Some(doc) = trimmed.strip_prefix("//!") {
            let clean = doc.trim();
            if out.doc_summary.is_none()
                && !clean.is_empty()
                && !clean.starts_with("Implements:")
                && !clean.starts_with("Verifies:")
            {
                out.doc_summary = Some(clean.to_owned());
            }
            extract_trace_tags(clean, "Implements:", &mut out.implements);
            extract_trace_tags(clean, "Verifies:", &mut out.module_verifies);
            continue;
        }
        if let Some(doc) = trimmed.strip_prefix("///") {
            let clean = doc.trim();
            extract_trace_tags(clean, "Implements:", &mut out.implements);
            extract_trace_tags(clean, "Verifies:", &mut pending_outer_verifies);
            continue;
        }
        if trimmed.starts_with("#[test")
            || trimmed.starts_with("#[tokio::test")
            || trimmed.starts_with("#[kani::proof")
        {
            pending_test_attr = true;
            continue;
        }
        if trimmed.starts_with("#[") || trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }

        if let Some(mod_name) = parse_keyword_ident(
            trimmed,
            &["pub mod ", "pub(crate) mod ", "pub(super) mod ", "mod "],
        ) && trimmed.ends_with(';')
        {
            out.raw_imports.push(format!("mod:{mod_name}"));
        }
        if let Some(rest) = trimmed
            .strip_prefix("pub use ")
            .or_else(|| trimmed.strip_prefix("pub(crate) use "))
            .or_else(|| trimmed.strip_prefix("use "))
        {
            let expr = rest.trim_end_matches(';').trim();
            out.raw_imports.push(format!("use:{expr}"));
        }

        if let Some((sym_kind, sym_name)) = extract_rust_symbol(trimmed) {
            if pending_test_attr {
                out.symbols.push(SymbolEntry {
                    name: sym_name.clone(),
                    kind: "test".to_owned(),
                    line: line_no,
                });
                out.tests.push(RustTestItem {
                    name: sym_name,
                    line: line_no,
                    verifies: std::mem::take(&mut pending_outer_verifies),
                });
                pending_test_attr = false;
            } else {
                out.symbols.push(SymbolEntry {
                    name: sym_name,
                    kind: sym_kind.to_owned(),
                    line: line_no,
                });
                out.module_verifies.append(&mut pending_outer_verifies);
            }
        } else {
            pending_test_attr = false;
            out.module_verifies.append(&mut pending_outer_verifies);
        }
    }
    out.implements.sort();
    out.implements.dedup();
    out.module_verifies.sort();
    out.module_verifies.dedup();
    out
}

fn extract_rust_symbol(trimmed: &str) -> Option<(&'static str, String)> {
    for (prefixes, kind) in [
        (
            &[
                "pub async fn ",
                "pub const fn ",
                "pub fn ",
                "pub(crate) async fn ",
                "pub(crate) fn ",
                "async fn ",
                "fn ",
            ][..],
            "fn",
        ),
        (&["pub struct ", "pub(crate) struct "][..], "struct"),
        (&["pub enum ", "pub(crate) enum "][..], "enum"),
        (&["pub trait ", "pub(crate) trait "][..], "trait"),
        (&["pub type ", "pub(crate) type "][..], "type"),
        (&["pub const ", "pub(crate) const "][..], "const"),
    ] {
        if let Some(ident) = parse_keyword_ident(trimmed, prefixes) {
            return Some((kind, ident));
        }
    }
    None
}

fn parse_keyword_ident(line: &str, prefixes: &[&str]) -> Option<String> {
    for prefix in prefixes {
        if let Some(rest) = line.strip_prefix(prefix) {
            let ident: String = rest
                .trim_start_matches("r#")
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !ident.is_empty() {
                return Some(ident);
            }
        }
    }
    None
}

fn extract_trace_tags(line: &str, marker: &str, dest: &mut Vec<String>) {
    let Some((_, after)) = line.split_once(marker) else {
        return;
    };
    let clause = after.split('.').next().unwrap_or(after);
    let without_paren = clause.split('(').next().unwrap_or(clause);
    for raw in without_paren.split(',') {
        let token = raw.trim();
        if !token.is_empty()
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            dest.push(token.to_owned());
        }
    }
}

fn extract_requirements_markdown(
    rel: &str,
    bytes: &[u8],
    prefix: &str,
    nodes: &mut BTreeMap<String, GraphNode>,
) -> Result<(), GraphError> {
    let mut table = false;
    let mut digest = None;
    for (index, line) in source_text(rel, bytes)?.lines().enumerate() {
        let Some(row) = line.trim().strip_prefix('|') else {
            table = false;
            continue;
        };
        let mut cols = row.split('|').map(str::trim);
        let (Some(id), Some(desc)) = (cols.next(), cols.next()) else {
            continue;
        };
        if id == "ID" {
            table = desc == "Shall";
            continue;
        }
        if !(table || id.starts_with("AC-") || id.starts_with("REQ-"))
            || !id.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        let node = requirement(nodes, prefix, id);
        if node.path.is_some() {
            return Err(GraphError::refuse(
                "duplicate_requirement",
                rel,
                format!("duplicate requirement {id} on line {}", index + 1),
                "give each requirement in the document a unique ID",
            ));
        }
        node.path = Some(rel.to_owned());
        node.line = Some(index + 1);
        node.summary = Some(desc.to_owned());
        node.byte_len = Some(bytes.len() as u64);
        node.sha256 = Some(
            digest
                .get_or_insert_with(|| sha256_hex(bytes).to_string())
                .clone(),
        );
    }
    Ok(())
}

fn requirement<'a>(
    nodes: &'a mut BTreeMap<String, GraphNode>,
    prefix: &str,
    id: &str,
) -> &'a mut GraphNode {
    let key = format!("{prefix}{id}");
    nodes.entry(key).or_insert_with_key(|key| GraphNode {
        id: key.clone(),
        kind: NodeKind::Requirement,
        label: id.to_owned(),
        path: None,
        line: None,
        language: None,
        package: None,
        byte_len: None,
        sha256: None,
        summary: None,
        symbols: Vec::new(),
    })
}

fn candidate_rust_child_paths(parent_rel: &str, child: &str) -> Vec<String> {
    let parent_dir = Path::new(parent_rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    let stem = Path::new(parent_rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let base = if matches!(stem, "lib" | "main" | "mod") || parent_dir.is_empty() {
        parent_dir.to_owned()
    } else {
        format!("{parent_dir}/{stem}")
    };
    if base.is_empty() {
        vec![format!("{child}.rs"), format!("{child}/mod.rs")]
    } else {
        vec![
            format!("{base}/{child}.rs"),
            format!("{base}/{child}/mod.rs"),
            format!("{parent_dir}/{child}.rs"),
        ]
    }
}

fn resolve_rust_use(
    from_rel: &str,
    pkg_dir: &str,
    use_expr: &str,
    known_mods: &BTreeSet<&str>,
    imports: Option<&BTreeMap<String, &ScannedPackage>>,
    edge_set: &mut BTreeSet<(String, String, EdgeKind, Option<String>)>,
) {
    let from_id = format!("mod:{from_rel}");
    let root_seg = use_expr
        .split("::")
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    let second_seg = use_expr
        .split("::")
        .nth(1)
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');

    if root_seg == "crate" && !second_seg.is_empty() {
        let src_base = if pkg_dir.is_empty() {
            "src".to_owned()
        } else {
            format!("{pkg_dir}/src")
        };
        for cand in [
            format!("{src_base}/{second_seg}.rs"),
            format!("{src_base}/{second_seg}/mod.rs"),
        ] {
            if known_mods.contains(cand.as_str()) && cand != from_rel {
                edge_set.insert((from_id, format!("mod:{cand}"), EdgeKind::Imports, None));
                return;
            }
        }
    } else if root_seg == "super" {
        if let Some(parent_dir) = Path::new(from_rel).parent().and_then(|p| p.to_str()) {
            let parent_mod = format!("{parent_dir}.rs");
            let mod_rs = format!("{parent_dir}/mod.rs");
            for cand in [parent_mod, mod_rs] {
                if known_mods.contains(cand.as_str()) && cand != from_rel {
                    edge_set.insert((
                        from_id.clone(),
                        format!("mod:{cand}"),
                        EdgeKind::Imports,
                        None,
                    ));
                    break;
                }
            }
            if !second_seg.is_empty() {
                for cand in [
                    format!("{parent_dir}/{second_seg}.rs"),
                    format!("{parent_dir}/{second_seg}/mod.rs"),
                ] {
                    if known_mods.contains(cand.as_str()) && cand != from_rel {
                        edge_set.insert((from_id, format!("mod:{cand}"), EdgeKind::Imports, None));
                        return;
                    }
                }
            }
        }
    } else if let Some(target_pkg) = imports.and_then(|deps| deps.get(root_seg)) {
        let src_base = if target_pkg.dir.is_empty() {
            "src".to_owned()
        } else {
            format!("{}/src", target_pkg.dir)
        };
        if !second_seg.is_empty() {
            for cand in [
                format!("{src_base}/{second_seg}.rs"),
                format!("{src_base}/{second_seg}/mod.rs"),
            ] {
                if known_mods.contains(cand.as_str()) && cand != from_rel {
                    edge_set.insert((from_id, format!("mod:{cand}"), EdgeKind::Imports, None));
                    return;
                }
            }
        }
        let lib_rs = format!("{src_base}/lib.rs");
        if known_mods.contains(lib_rs.as_str()) && lib_rs != from_rel {
            edge_set.insert((from_id, format!("mod:{lib_rs}"), EdgeKind::Imports, None));
        }
    }
}

fn analyze_python_source(text: &str) -> (Option<String>, Vec<SymbolEntry>, Vec<String>, usize) {
    let mut doc = None;
    let mut symbols = Vec::new();
    let mut imports = Vec::new();
    let mut test_count = 0_usize;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if doc.is_none() && (trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''")) {
            let clean = trimmed.trim_matches(['"', '\'']).trim();
            if !clean.is_empty() {
                doc = Some(clean.to_owned());
            }
        }
        if !raw.starts_with([' ', '\t']) {
            if let Some(name) = parse_keyword_ident(trimmed, &["async def ", "def "]) {
                let is_test = name.starts_with("test_");
                if is_test {
                    test_count += 1;
                }
                symbols.push(SymbolEntry {
                    name,
                    kind: if is_test { "test" } else { "def" }.to_owned(),
                    line: line_no,
                });
            } else if let Some(name) = parse_keyword_ident(trimmed, &["class "]) {
                symbols.push(SymbolEntry {
                    name,
                    kind: "class".to_owned(),
                    line: line_no,
                });
            }
        }
        if let Some(rest) = trimmed.strip_prefix("from ")
            && let Some((mod_part, _)) = rest.split_once(" import ")
        {
            imports.push(mod_part.trim().to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("import ") {
            for item in rest.split(',') {
                let clean = item.split_whitespace().next().unwrap_or("").trim();
                if !clean.is_empty() {
                    imports.push(clean.to_owned());
                }
            }
        }
    }
    (doc, symbols, imports, test_count)
}

fn analyze_js_ts_source(text: &str) -> (Option<String>, Vec<SymbolEntry>, Vec<String>) {
    let mut doc = None;
    let mut symbols = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if doc.is_none() && trimmed.starts_with("//") {
            let clean = trimmed.trim_start_matches('/').trim();
            if !clean.is_empty() {
                doc = Some(clean.to_owned());
            }
        }
        for (prefixes, kind) in [
            (
                &["export async function ", "export function ", "function "][..],
                "function",
            ),
            (&["export class ", "class "][..], "class"),
            (&["export interface "][..], "interface"),
            (&["export type "][..], "type"),
            (&["export const "][..], "const"),
        ] {
            if let Some(name) = parse_keyword_ident(trimmed, prefixes) {
                symbols.push(SymbolEntry {
                    name,
                    kind: kind.to_owned(),
                    line: line_no,
                });
                break;
            }
        }
        if (trimmed.starts_with("import ") || trimmed.starts_with("export "))
            && let Some((_, after)) = trimmed.split_once(" from ")
        {
            let spec = after.trim().trim_end_matches(';').trim_matches(['\'', '"']);
            if spec.starts_with('.') {
                imports.push(spec.to_owned());
            }
        }
    }
    (doc, symbols, imports)
}

fn candidate_script_paths(from_rel: &str, spec: &str) -> Vec<String> {
    if Path::new(from_rel)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("py"))
    {
        let module = spec.trim_start_matches('.');
        let levels = spec.len() - module.len();
        let name = module.replace('.', "/");
        let base = if levels == 0 {
            name
        } else {
            let Some(mut dir) = Path::new(from_rel).parent() else {
                return Vec::new();
            };
            for _ in 1..levels {
                let Some(parent) = dir.parent() else {
                    return Vec::new();
                };
                dir = parent;
            }
            dir.join(name)
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        };
        let file = format!("{base}.py");
        let local = (levels == 0)
            .then(|| relative_import(from_rel, &file))
            .flatten();
        let mut paths = vec![file, format!("{base}/__init__.py")];
        paths.extend(local);
        return paths;
    }
    let Some(base) = relative_import(from_rel, spec) else {
        return Vec::new();
    };
    let mut paths = vec![base.clone()];
    for ext in ["ts", "tsx", "js", "mjs"] {
        paths.push(format!("{base}.{ext}"));
        paths.push(format!("{base}/index.{ext}"));
    }
    paths
}

fn case_identifier(case_rel: &str, doc: &Value) -> String {
    if let Some(id) = doc
        .pointer("/case/id")
        .or_else(|| doc.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return id.to_owned();
    }
    Path::new(case_rel)
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("case")
        .to_owned()
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: binds single-case and multi-case assurance-case/2 goals, away-goals, and solutions to workspace modules and folds intermediate strategy edges"
)]
fn ingest_assurance_cases(
    cases: &[(String, String, Value)],
    nodes_map: &mut BTreeMap<String, GraphNode>,
    edge_set: &mut BTreeSet<(String, String, EdgeKind, Option<String>)>,
) {
    let distinct_ids: BTreeSet<&str> = cases.iter().map(|(_, cid, _)| cid.as_str()).collect();
    let multi_case = distinct_ids.len() > 1;
    let fmt_goal_id = |cid: &str, id: &str| {
        if multi_case {
            format!("gsn-goal:{cid}:{id}")
        } else {
            format!("gsn-goal:{id}")
        }
    };
    let fmt_sol_id = |cid: &str, id: &str| {
        if multi_case {
            format!("gsn-solution:{cid}:{id}")
        } else {
            format!("gsn-solution:{id}")
        }
    };
    let fmt_label = |cid: &str, id: &str| {
        if multi_case {
            format!("{cid}:{id}")
        } else {
            id.to_owned()
        }
    };

    let mut case_meta: Vec<(BTreeSet<String>, BTreeMap<String, String>)> =
        Vec::with_capacity(cases.len());

    for (case_rel, cid, doc) in cases {
        let case_dir = Path::new(case_rel)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let mut strategy_ids = BTreeSet::new();
        let mut away_targets = BTreeMap::new();

        if let Some(elements) = doc
            .get("nodes")
            .or_else(|| doc.get("elements"))
            .and_then(Value::as_array)
        {
            for elem in elements {
                let Some(id) = elem.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let kind = elem.get("kind").and_then(Value::as_str).unwrap_or("");
                let statement = elem
                    .get("statement")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();

                match kind {
                    "goal" | "counter_goal" => {
                        let g_id = fmt_goal_id(cid, id);
                        nodes_map.insert(
                            g_id.clone(),
                            GraphNode {
                                id: g_id,
                                kind: NodeKind::GsnGoal,
                                label: fmt_label(cid, id),
                                path: Some(case_rel.clone()),
                                line: None,
                                language: None,
                                package: None,
                                byte_len: None,
                                sha256: None,
                                summary: Some(statement),
                                symbols: Vec::new(),
                            },
                        );
                    }
                    "away_goal" if multi_case => {
                        if let (Some(away_mod), Some(away_goal)) = (
                            elem.pointer("/away/module")
                                .or_else(|| elem.get("module"))
                                .and_then(Value::as_str),
                            elem.pointer("/away/goal").and_then(Value::as_str),
                        ) {
                            away_targets
                                .insert(id.to_owned(), format!("gsn-goal:{away_mod}:{away_goal}"));
                        }
                    }
                    "strategy" => {
                        strategy_ids.insert(id.to_owned());
                    }
                    "solution" => {
                        let sn_id = fmt_sol_id(cid, id);
                        let ev_path = elem
                            .pointer("/evidence/path")
                            .and_then(Value::as_str)
                            .and_then(|p| {
                                crate::assurance_case::resolve_beneath(case_dir, p, "evidence.path")
                                    .ok()
                            })
                            .map(|path| path.to_string_lossy().into_owned());
                        let ev_sha = elem
                            .pointer("/evidence/sha256")
                            .and_then(Value::as_str)
                            .map(|s| {
                                if s.starts_with("sha256:") {
                                    s.to_owned()
                                } else {
                                    format!("sha256:{s}")
                                }
                            });

                        nodes_map.insert(
                            sn_id.clone(),
                            GraphNode {
                                id: sn_id.clone(),
                                kind: NodeKind::GsnSolution,
                                label: fmt_label(cid, id),
                                path: ev_path.clone().or_else(|| Some(case_rel.clone())),
                                line: None,
                                language: None,
                                package: None,
                                byte_len: None,
                                sha256: ev_sha,
                                summary: Some(statement),
                                symbols: Vec::new(),
                            },
                        );
                        if let Some(target_file) = ev_path {
                            for prefix in ["mod", "contract"] {
                                let candidate_id = format!("{prefix}:{target_file}");
                                if nodes_map.contains_key(&candidate_id) {
                                    edge_set.insert((
                                        candidate_id,
                                        sn_id.clone(),
                                        EdgeKind::EvidencesGoal,
                                        Some(format!("bound in {case_rel}")),
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        case_meta.push((strategy_ids, away_targets));
    }

    // Second pass: fold `supported_by` links across strategies and resolve cross-case `away_goal` references.
    for ((_, cid, doc), (strategy_ids, away_targets)) in cases.iter().zip(case_meta.iter()) {
        let mut parent_goals_of_strategy: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut children_of_strategy: BTreeMap<String, Vec<(String, Option<String>)>> =
            BTreeMap::new();

        if let Some(links) = doc.get("links").and_then(Value::as_array) {
            for link in links {
                let lkind = link.get("kind").and_then(Value::as_str).unwrap_or("");
                if lkind != "supported_by" {
                    continue;
                }
                let Some(from) = link.get("from").and_then(Value::as_str) else {
                    continue;
                };
                let Some(to) = link.get("to").and_then(Value::as_str) else {
                    continue;
                };
                let from_goal = fmt_goal_id(cid, from);
                let to_goal = fmt_goal_id(cid, to);
                let to_sol = fmt_sol_id(cid, to);
                let resolved_away = away_targets
                    .get(to)
                    .filter(|target| nodes_map.contains_key(*target));

                if nodes_map.contains_key(&from_goal) && strategy_ids.contains(to) {
                    parent_goals_of_strategy
                        .entry(to.to_owned())
                        .or_default()
                        .push(from_goal);
                } else if strategy_ids.contains(from) {
                    if nodes_map.contains_key(&to_goal) {
                        children_of_strategy
                            .entry(from.to_owned())
                            .or_default()
                            .push((to_goal, None));
                    } else if nodes_map.contains_key(&to_sol) {
                        children_of_strategy
                            .entry(from.to_owned())
                            .or_default()
                            .push((to_sol, None));
                    } else if let Some(away_id) = resolved_away {
                        children_of_strategy
                            .entry(from.to_owned())
                            .or_default()
                            .push((away_id.clone(), Some(format!("away_goal {to}"))));
                    }
                } else if nodes_map.contains_key(&from_goal) {
                    if nodes_map.contains_key(&to_sol) {
                        edge_set.insert((to_sol, from_goal, EdgeKind::EvidencesGoal, None));
                    } else if nodes_map.contains_key(&to_goal) {
                        edge_set.insert((to_goal, from_goal, EdgeKind::EvidencesGoal, None));
                    } else if let Some(away_id) = resolved_away {
                        edge_set.insert((
                            away_id.clone(),
                            from_goal,
                            EdgeKind::EvidencesGoal,
                            Some(format!("away_goal {to}")),
                        ));
                    }
                }
            }
        }

        for (strat, parents) in &parent_goals_of_strategy {
            if let Some(children) = children_of_strategy.get(strat) {
                for (child, away_note) in children {
                    let detail = match away_note {
                        Some(note) => format!("via {strat} ({note})"),
                        None => format!("via {strat}"),
                    };
                    for parent in parents {
                        edge_set.insert((
                            child.clone(),
                            parent.clone(),
                            EdgeKind::EvidencesGoal,
                            Some(detail.clone()),
                        ));
                    }
                }
            }
        }
    }
}
