//! Offline Cargo target discovery. No subject build script or macro is executed.
use super::{
    EdgeKind, GraphError, RepoGraph, invalid,
    protocol::{
        BuildTarget, GapKind, GraphNode, InputBinding, InputKind as Kind, NodeKind,
        TargetScope as Scope, UnresolvedInput,
    },
    scan::MAX_SOURCE_BYTES,
    snapshot::Snapshot,
    view::{edge, stable_id},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use syn::{Expr, ExprLit, Lit, spanned::Spanned, visit::Visit};
use toml_edit::{DocumentMut, Item};

fn join(dir: &str, key: &str) -> Option<String> {
    if key.starts_with('/') || key.contains('\\') {
        return None;
    }
    let mut parts: Vec<_> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for part in key.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}
fn parent(key: &str) -> &str {
    key.rsplit_once('/').map_or("", |p| p.0)
}

fn workspace_config(k: &str) -> bool {
    matches!(
        k,
        "Cargo.toml"
            | "Cargo.lock"
            | "rust-toolchain.toml"
            | "ci/cargo-siblings.toml"
            | "critx-guidelines.lock"
            | ".config/nextest.toml"
            | "deny.toml"
            | ".cargo/config"
            | ".cargo/config.toml"
    )
}

fn category(key: &str) -> Kind {
    if workspace_config(key) {
        Kind::WorkspaceConfig
    } else if key.contains("/catalog/") {
        Kind::Catalog
    } else if key.contains("template") {
        Kind::Template
    } else if key.contains("fixture") || key.starts_with("examples/") {
        Kind::Fixture
    } else if key.contains("policy") {
        Kind::Policy
    } else {
        Kind::Runtime
    }
}

fn node(id: &str, kind: NodeKind, label: &str, package: Option<String>) -> GraphNode {
    GraphNode {
        id: id.into(),
        kind,
        label: label.into(),
        package,
        source: None,
        line: None,
        language: None,
        summary: None,
        symbols: vec![],
    }
}
fn binding(target: &str, source: &str, kind: Kind, site: Option<(&str, u32)>) -> InputBinding {
    InputBinding {
        target_id: target.into(),
        source_id: source.into(),
        kind,
        site_id: site.map(|s| s.0.into()),
        line: site.map(|s| s.1),
    }
}

#[derive(Default, Debug)]
struct Reads {
    // Path, kind, site line, test-only and whether to parse as Rust.
    paths: Vec<(String, Kind, u32, bool, bool)>,
    gaps: Vec<(GapKind, bool)>,
}
struct Rust<'a> {
    dir: &'a str,
    module: String,
    implicit: String,
    manifest: &'a str,
    build: bool,
    test: bool,
    out: Reads,
}

fn literal(expr: &Expr, dir: &str) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Some(s.value()),
        Expr::Macro(m) if m.mac.path.is_ident("concat") => {
            let args = m
                .mac
                .parse_body_with(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                )
                .ok()?;
            args.iter().map(|e| literal(e, dir)).collect()
        }
        Expr::Macro(m) if m.mac.path.is_ident("env") => {
            match m.mac.parse_body::<syn::LitStr>().ok()?.value().as_str() {
                "CARGO_MANIFEST_DIR" => Some(format!("$ROOT/{dir}")),
                "OUT_DIR" => Some("$OUT".into()),
                _ => None,
            }
        }
        Expr::MethodCall(m) if m.method == "join" => Some(format!(
            "{}/{}",
            literal(&m.receiver, dir)?,
            literal(m.args.first()?, dir)?
        )),
        Expr::Call(c)
            if c.args.len() == 1
                && matches!(&*c.func, Expr::Path(p) if p.path.segments.last().is_some_and(|s|s.ident=="new" || s.ident=="from")) =>
        {
            literal(c.args.first()?, dir)
        }
        Expr::Reference(r) => literal(&r.expr, dir),
        _ => None,
    }
}
fn resolve(dir: &str, raw: &str) -> Option<String> {
    raw.strip_prefix("$ROOT/")
        .map_or_else(|| join(dir, raw), |s| join("", s.trim_start_matches('/')))
}

impl Rust<'_> {
    fn record(&mut self, raw: Option<String>, kind: Kind, line: usize, parse: bool) {
        let Some(raw) = raw else {
            self.out.gaps.push((GapKind::Dynamic, self.test));
            return;
        };
        if raw.starts_with("$OUT/") {
            return;
        }
        let base = if self.build && kind != Kind::Embed {
            self.manifest
        } else {
            self.dir
        };
        let path = resolve(base, &raw);
        if let Some(key) = path {
            self.out.paths.push((
                key,
                kind,
                u32::try_from(line).unwrap_or(1),
                self.test,
                parse,
            ));
        } else {
            self.out.gaps.push((GapKind::Unsupported, self.test));
        }
    }
}
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

impl<'ast> Visit<'ast> for Rust<'_> {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        let before = self.test;
        self.test |= test_only(&f.attrs);
        syn::visit::visit_item_fn(self, f);
        self.test = before;
    }
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let before = self.test;
        self.test |= test_only(&m.attrs);
        let name = m.ident.to_string();
        let line = u32::try_from(m.span().start().line).unwrap_or(1);
        let mut path = join(&self.implicit, &name);
        let mut kind = Kind::Source;
        for a in &m.attrs {
            if a.path().is_ident("cfg_attr")
                && a.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|args| args.iter().skip(1).any(|m| m.path().is_ident("path")))
            {
                self.out.gaps.push((GapKind::Unsupported, self.test));
            }
            if let syn::Meta::NameValue(meta) = &a.meta
                && meta.path.is_ident("path")
            {
                kind = Kind::PathModule;
                path = literal(&meta.value, self.manifest).and_then(|s| resolve(&self.module, &s));
            }
        }
        if let Some(path) = path {
            if let Some((_, items)) = &m.content {
                let previous = std::mem::replace(&mut self.module, path.clone());
                let implicit = std::mem::replace(&mut self.implicit, path);
                for item in items {
                    self.visit_item(item);
                }
                self.module = previous;
                self.implicit = implicit;
            } else {
                self.out.paths.push((path, kind, line, self.test, true));
            }
        } else {
            self.out.gaps.push((GapKind::Dynamic, self.test));
        }
        self.test = before;
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        let Some(id) = m.path.segments.last().map(|s| s.ident.to_string()) else {
            return;
        };
        let line = m.span().start().line;
        if matches!(id.as_str(), "include" | "include_bytes" | "include_str") {
            let raw = m
                .parse_body::<Expr>()
                .ok()
                .and_then(|e| literal(&e, self.manifest));
            self.record(raw, Kind::Embed, line, id == "include");
        } else if self.build && matches!(id.as_str(), "println" | "print") {
            if let Some(proc_macro2::TokenTree::Literal(l)) = m.tokens.clone().into_iter().next()
                && let Ok(s) = syn::parse_str::<syn::LitStr>(&l.to_string())
                && let Some((_, k)) = s.value().split_once("rerun-if-changed=")
            {
                self.record(
                    (!k.contains('{')).then(|| k.to_owned()),
                    Kind::RerunIfChanged,
                    line,
                    false,
                );
            }
        } else if let Ok(args) =
            m.parse_body_with(syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated)
        {
            for e in &args {
                self.visit_expr(e);
            }
        }
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if self.build
            && let Expr::Path(p) = &*c.func
            && let Some(seg) = p.path.segments.last()
            && matches!(
                seg.ident.to_string().as_str(),
                "open" | "read" | "read_to_string" | "read_dir" | "compile"
            )
        {
            self.record(
                c.args.first().and_then(|e| literal(e, self.manifest)),
                Kind::BuildRead,
                c.span().start().line,
                false,
            );
        }
        syn::visit::visit_expr_call(self, c);
    }
}

fn rust_reads(path: &str, manifest: &str, text: &str, build: bool, entry: bool) -> Reads {
    let dir = parent(path);
    // A non-mod.rs file owns an implicit subdirectory for unannotated
    // children. Explicit paths in that file start beside it until an
    // inline module establishes a new directory for both forms.
    let implicit = if entry || path.ends_with("/mod.rs") {
        dir.into()
    } else {
        path.trim_end_matches(".rs").into()
    };
    let mut visitor = Rust {
        dir,
        module: dir.into(),
        implicit,
        manifest,
        build,
        test: false,
        out: Reads::default(),
    };
    match syn::parse_file(text) {
        Ok(file) => visitor.visit_file(&file),
        Err(_) => visitor.out.gaps.push((GapKind::Unsupported, false)),
    }
    visitor.out
}

fn roots(
    doc: &DocumentMut,
    package: &str,
    dir: &str,
    snap: &Snapshot,
) -> BTreeSet<(Scope, String, String, Vec<String>)> {
    let mut roots = BTreeSet::new();
    let mut add = |scope, name: String, path: &str, features| {
        if let Some(key) = join(dir, path) {
            roots.insert((scope, name, key, features));
        }
    };
    let has = |p: &str| join(dir, p).is_some_and(|k| snap.files.contains_key(&k));
    let package_table = doc.get("package");
    if let Some(path) = doc
        .get("lib")
        .and_then(|l| l.get("path"))
        .and_then(Item::as_str)
        .or_else(|| has("src/lib.rs").then_some("src/lib.rs"))
    {
        add(Scope::Lib, package.into(), path, vec![]);
        add(Scope::Test, format!("{package}-unit"), path, vec![]);
        add(Scope::Doc, package.into(), path, vec![]);
    }
    let build = package_table.and_then(|p| p.get("build"));
    if let Some(path) = build.and_then(Item::as_str).or_else(|| {
        (has("build.rs") && build.and_then(Item::as_bool) != Some(false)).then_some("build.rs")
    }) {
        add(Scope::BuildScript, "build-script".into(), path, vec![]);
    }
    for (field, folder, scope) in [
        ("bin", "src/bin", Scope::Bin),
        ("test", "tests", Scope::Test),
        ("bench", "benches", Scope::Bench),
        ("example", "examples", Scope::Bin),
    ] {
        let mut declared = BTreeSet::new();
        let mut target = |name: &str, path: &str, features: Vec<String>, test: bool| {
            if field == "bin" && test {
                add(
                    Scope::Test,
                    format!("{name}-bin-unit"),
                    path,
                    features.clone(),
                );
            }
            add(scope, name.into(), path, features);
        };
        if let Some(rows) = doc.get(field).and_then(Item::as_array_of_tables) {
            for row in rows {
                let Some(name) = row.get("name").and_then(Item::as_str) else {
                    continue;
                };
                let default = if field == "bin" && name == package {
                    "src/main.rs".into()
                } else {
                    format!("{folder}/{name}.rs")
                };
                let path = row.get("path").and_then(Item::as_str).unwrap_or(&default);
                let features = row
                    .get("required-features")
                    .and_then(Item::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(toml_edit::Value::as_str)
                    .map(str::to_owned)
                    .collect();
                declared.insert(path.to_owned());
                target(
                    name,
                    path,
                    features,
                    row.get("test").and_then(Item::as_bool) != Some(false),
                );
            }
        }
        if package_table
            .and_then(|p| p.get(format!("auto{field}s")))
            .and_then(Item::as_bool)
            == Some(false)
        {
            continue;
        }
        if field == "bin" && has("src/main.rs") && !declared.contains("src/main.rs") {
            target(package, "src/main.rs", vec![], true);
        }
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        for key in snap.files.keys() {
            if let Some(rel) = key.strip_prefix(&prefix)
                && !declared.contains(rel)
                && let Some(child) = rel.strip_prefix(&format!("{folder}/"))
                && let Some(name) = child
                    .strip_suffix("/main.rs")
                    .or_else(|| child.strip_suffix(".rs"))
                && !name.contains('/')
            {
                target(name, rel, vec![], true);
            }
        }
    }
    roots
}

fn gate(key: &str) -> Option<&'static str> {
    if key.starts_with("fuzz/") {
        Some("fuzz")
    } else if key.contains("/proofs/") || key.starts_with("ci/proof") {
        Some("proof")
    } else if key.starts_with("docs/") || key.starts_with("ci/manual-") {
        Some("manual")
    } else if key.starts_with("ci/lint") {
        Some("clippy")
    } else if key.starts_with("ci/")
        || key.starts_with(".github/")
        || key.starts_with("tools/test-environments/")
        || key == "CHANGELOG.md"
    {
        Some("ci")
    } else if key == "assurance-case.json" || key.contains("add_loop") {
        Some("add")
    } else {
        None
    }
}

pub(super) fn populate<E: From<GraphError>>(
    graph: &mut RepoGraph,
    snap: &Snapshot,
    read: &mut impl FnMut(&str, u64) -> Result<Vec<u8>, E>,
) -> Result<(), E> {
    let CatalogInputs { sources, packages } = index_sources(graph, snap);
    let BuildJobs {
        providers,
        jobs,
        dependencies,
    } = resolve_manifests(graph, snap, read, &packages, &sources)?;
    let mut cache = BTreeMap::new();
    for (index, entry, dir, label) in jobs {
        let target = graph
            .targets
            .get(index)
            .ok_or_else(|| invalid("missing target"))?;
        let package = target
            .package
            .as_ref()
            .ok_or_else(|| invalid("missing package"))?;
        let build = target.scope == Scope::BuildScript;
        let test = matches!(target.scope, Scope::Test | Scope::Bench | Scope::Doc);
        let mut depends = |provider: &String, scope: Scope| -> Result<(), GraphError> {
            if let Some(id) = providers.get(&(provider.clone(), scope))
                && id != &target.id
            {
                graph
                    .edges
                    .push(edge(&target.id, id, EdgeKind::DependsOn, None)?);
            }
            Ok(())
        };
        if !build {
            depends(package, Scope::BuildScript)?;
            depends(package, Scope::Lib)?;
        }
        for (section, other) in dependencies.get(package).into_iter().flatten() {
            if build == (*section == "build-dependencies")
                && (*section != "dev-dependencies" || test)
            {
                depends(other, Scope::Lib)?;
            }
        }
        graph
            .inputs
            .push(binding(&target.id, package, Kind::Source, None));
        for (k, source) in &sources {
            let runner_walk = build
                && label == "critx-runners"
                && ["catalog/", "resources/native/"]
                    .iter()
                    .any(|p| k.starts_with(&format!("{dir}/{p}")));
            if workspace_config(k)
                || runner_walk
                || label == "critx-regen"
                    && (k.starts_with("docs/")
                        || k.starts_with("examples/")
                        || k == "glossary.json")
            {
                graph
                    .inputs
                    .push(binding(&target.id, source, category(k), None));
            }
        }
        // The catalog walk above covers both dynamic operations in this
        // exact script. A modified script needs its own analysis.
        let catalog_walk = build
            && label == "critx-runners"
            && snap.files.get(&entry).is_some_and(|s| {
                s.sha256.as_str()
                    == "8a7c06e559c20290888f88d9e93ac5f2220f063eb62a96e263b30598da4f4ed6"
            });
        visit_sources(
            graph,
            index,
            (&entry, dir, catalog_walk),
            &sources,
            &mut cache,
            read,
        )?;
    }
    graph.targets.sort_by(|a, b| a.id.cmp(&b.id));
    graph.inputs.sort();
    graph.inputs.dedup();
    graph.unresolved.sort();
    graph.unresolved.dedup();
    Ok(())
}

type Packages = Vec<(String, String, String)>;
struct CatalogInputs {
    sources: BTreeMap<String, String>,
    packages: Packages,
}
fn index_sources(graph: &mut RepoGraph, snap: &Snapshot) -> CatalogInputs {
    let mut sources = BTreeMap::new();
    let mut packages = Vec::new();
    for n in &graph.nodes {
        if let Some(pin) = &n.source {
            if matches!(
                n.kind,
                NodeKind::Module | NodeKind::Contract | NodeKind::Package
            ) {
                sources.insert(pin.key.to_string(), n.id.clone());
            }
            if n.kind == NodeKind::Package && n.language.as_deref() == Some("rust") {
                packages.push((n.id.clone(), n.label.clone(), pin.key.to_string()));
            }
        }
    }
    let mut gates = BTreeSet::new();
    for (k, pin) in &snap.files {
        if !sources.contains_key(k) {
            let id = stable_id(&format!("asset:{k}"));
            let mut asset = node(
                &id,
                NodeKind::Asset,
                k.rsplit('/').next().unwrap_or(k),
                None,
            );
            asset.source = Some(pin.clone());
            graph.nodes.push(asset);
            sources.insert(k.clone(), id);
        }
        if let Some(name) = gate(k) {
            gates.insert(name);
        }
    }
    for name in gates {
        let id = format!("gate:{name}");
        graph.nodes.push(node(&id, NodeKind::Target, name, None));
        graph.targets.push(BuildTarget {
            id: id.clone(),
            package: None,
            name: name.into(),
            scope: Scope::Gate,
            triple: critx_runners::HOST.into(),
            features: vec![],
            default_features: false,
            entry: None,
            profile: "gate".into(),
        });
        for (k, source) in &sources {
            if gate(k) == Some(name) || workspace_config(k) {
                graph.inputs.push(binding(&id, source, category(k), None));
            }
        }
    }
    CatalogInputs { sources, packages }
}

struct BuildJobs<'a> {
    providers: BTreeMap<(String, Scope), String>,
    jobs: Vec<(usize, String, &'a str, &'a String)>,
    dependencies: BTreeMap<String, Vec<(&'static str, String)>>,
}
fn resolve_manifests<'a, E: From<GraphError>>(
    graph: &mut RepoGraph,
    snap: &Snapshot,
    read: &mut impl FnMut(&str, u64) -> Result<Vec<u8>, E>,
    packages: &'a Packages,
    sources: &BTreeMap<String, String>,
) -> Result<BuildJobs<'a>, E> {
    let mut providers = BTreeMap::new();
    let mut jobs = vec![];
    let mut dependencies = BTreeMap::new();
    for (package, label, manifest) in packages {
        let dir = parent(manifest);
        let body = read(manifest, MAX_SOURCE_BYTES)?;
        let doc = std::str::from_utf8(&body)
            .map_err(invalid)?
            .parse::<DocumentMut>()
            .map_err(invalid)?;
        let mut deps = Vec::new();
        let tables = std::iter::once(doc.as_item()).chain(
            doc.get("target")
                .and_then(Item::as_table_like)
                .into_iter()
                .flat_map(|t| t.iter().map(|(_, i)| i)),
        );
        for table in tables {
            for section in ["dependencies", "build-dependencies", "dev-dependencies"] {
                if let Some(declarations) = table.get(section).and_then(Item::as_table_like) {
                    for (key, value) in declarations.iter() {
                        let name = value.get("package").and_then(Item::as_str).unwrap_or(key);
                        let path = value
                            .get("path")
                            .and_then(Item::as_str)
                            .and_then(|p| join(dir, p))
                            .and_then(|d| join(&d, "Cargo.toml"));
                        for (id, other, file) in packages {
                            if path.as_ref().map_or(name == other, |p| p == file) {
                                deps.push((section, id.clone()));
                            }
                        }
                    }
                }
            }
        }
        dependencies.insert(package.clone(), deps);
        for (scope, name, key, mut features) in roots(&doc, label, dir, snap) {
            let Some(entry) = sources.get(&key) else {
                graph.unresolved.push(UnresolvedInput {
                    source_id: package.clone(),
                    target_id: None,
                    reason: GapKind::Missing,
                });
                continue;
            };
            features.sort();
            features.dedup();
            let id = format!(
                "target:{}",
                super::digest(&(
                    package,
                    &name,
                    scope,
                    "dev",
                    critx_runners::HOST,
                    true,
                    &features
                ))?
            );
            if matches!(scope, Scope::Lib | Scope::BuildScript) {
                providers.insert((package.clone(), scope), id.clone());
            }
            graph
                .nodes
                .push(node(&id, NodeKind::Target, &name, Some(package.clone())));
            jobs.push((graph.targets.len(), key, dir, label));
            graph.targets.push(BuildTarget {
                id,
                package: Some(package.clone()),
                name,
                scope,
                triple: critx_runners::HOST.into(),
                features,
                default_features: true,
                entry: Some(entry.clone()),
                profile: "dev".into(),
            });
        }
    }
    Ok(BuildJobs {
        providers,
        jobs,
        dependencies,
    })
}

// A shared file can be a module, a target entry and a build-script input.
// The applicable manifest and lookup rules are part of the parse context.
type ReadCache = BTreeMap<(String, String, bool, bool), Reads>;
fn visit_sources<E: From<GraphError>>(
    graph: &mut RepoGraph,
    index: usize,
    job: (&str, &str, bool),
    sources: &BTreeMap<String, String>,
    cache: &mut ReadCache,
    read: &mut impl FnMut(&str, u64) -> Result<Vec<u8>, E>,
) -> Result<(), E> {
    let (entry, dir, catalog_walk) = job;
    let target = graph
        .targets
        .get(index)
        .ok_or_else(|| invalid("missing target"))?;
    let build = target.scope == Scope::BuildScript;
    let test = matches!(target.scope, Scope::Test | Scope::Bench | Scope::Doc);
    let mut queue = VecDeque::from([(entry.to_owned(), Kind::Source, None)]);
    let mut seen = BTreeSet::new();
    while let Some((path, kind, site)) = queue.pop_front() {
        let Some(source) = sources.get(&path) else {
            continue;
        };
        graph.inputs.push(binding(&target.id, source, kind, site));
        if !seen.insert(path.clone()) {
            continue;
        }
        let at_root = path == entry || kind == Kind::PathModule;
        let lookup = (path.clone(), dir.to_owned(), build, at_root);
        if !cache.contains_key(&lookup) {
            let body = read(&path, MAX_SOURCE_BYTES)?;
            let rust = std::str::from_utf8(&body).map_err(invalid)?;
            cache.insert(lookup.clone(), rust_reads(&path, dir, rust, build, at_root));
        }
        let Some(reads) = cache.get(&lookup) else {
            continue;
        };
        let mut gap = |reason| {
            graph.unresolved.push(UnresolvedInput {
                source_id: source.clone(),
                target_id: Some(target.id.clone()),
                reason,
            });
        };
        for &(reason, only_test) in &reads.gaps {
            if (!only_test || test)
                && !(catalog_walk && path == entry && reason == GapKind::Dynamic)
            {
                gap(reason);
            }
        }
        for (file, kind, line, only_test, parse) in &reads.paths {
            if *only_test && !test {
                continue;
            }
            let site = Some((source.as_str(), *line));
            if *kind == Kind::Source {
                let mut matches = 0;
                for k in [format!("{file}.rs"), format!("{file}/mod.rs")] {
                    if sources.contains_key(&k) {
                        queue.push_back((k, *kind, site));
                        matches += 1;
                    }
                }
                if matches != 1 {
                    gap(if matches == 0 {
                        GapKind::Missing
                    } else {
                        GapKind::Ambiguous
                    });
                }
            } else if let Some(id) = sources.get(file) {
                if *parse {
                    queue.push_back((file.clone(), *kind, site));
                } else {
                    graph.inputs.push(binding(&target.id, id, *kind, site));
                }
            } else if build {
                let prefix = format!("{file}/");
                let mut found = false;
                for (path, id) in sources
                    .range(prefix.clone()..)
                    .take_while(|(path, _)| path.starts_with(&prefix))
                {
                    found = true;
                    graph.inputs.push(binding(&target.id, id, *kind, site));
                    let _ = path;
                }
                if !found {
                    gap(GapKind::Missing);
                }
            } else {
                gap(GapKind::Missing);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn binary_units_follow_inline_paths_and_test_embeds() -> Result<(), Box<dyn std::error::Error>> {
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    fs::create_dir_all(dir.join("src/nested/custom"))?;
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='app'\nversion='1.0.0'\n[[bin]]\nname='tool'\npath='src/tool.rs'\nrequired-features=['extra']\n",
    )?;
    fs::write(
        dir.join("src/main.rs"),
        r#"
        mod nested {
            #[path="explicit.rs"] mod external;
            #[path="custom"] mod group { mod child; }
            #[path=concat!(env!("CARGO_MANIFEST_DIR"),"/src/rooted.rs")] mod rooted;
        }
        #[cfg(test)] mod tests { fn bytes(){include_bytes!("bytes.bin");} }
        fn main() {}
    "#,
    )?;
    fs::write(
        dir.join("src/tool.rs"),
        "#[cfg(test)] mod checks; fn main() {}",
    )?;
    fs::write(
        dir.join("src/checks.rs"),
        r#"fn read(){include_str!("data.txt");}"#,
    )?;
    for file in [
        "nested/explicit.rs",
        "nested/custom/child.rs",
        "rooted.rs",
        "bytes.bin",
        "data.txt",
    ] {
        fs::write(dir.join("src").join(file), "")?;
    }
    let root = crate::RepositoryRoot::open_absolute(dir)?;
    let g = super::scan::build_graph(&root)?.observed;
    let reads = |name: &str, scope, key: &str| {
        g.targets.iter().any(|t| {
            t.name == name
                && t.scope == scope
                && g.inputs.iter().any(|i| {
                    i.target_id == t.id
                        && g.nodes.iter().any(|n| {
                            n.id == i.source_id
                                && n.source.as_ref().is_some_and(|s| s.key.as_str() == key)
                        })
                })
        })
    };
    for key in [
        "src/nested/explicit.rs",
        "src/nested/custom/child.rs",
        "src/rooted.rs",
    ] {
        assert!(reads("app", Scope::Bin, key), "{key}");
    }
    for (name, key) in [("app", "src/bytes.bin"), ("tool", "src/data.txt")] {
        assert!(
            reads(&format!("{name}-bin-unit"), Scope::Test, key),
            "{key}"
        );
        assert!(!reads(name, Scope::Bin, key));
    }
    assert!(
        g.targets
            .iter()
            .any(|t| t.name == "tool-bin-unit" && t.features == ["extra"])
    );
    Ok(())
}
