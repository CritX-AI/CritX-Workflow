use super::{
    ConsumerInputs, Edge, Provider, ReleaseDescription, Repo, RepositoryRoot, Resolution,
    ResolvedRelease, ResolverInputs, Result, Unit, git, input_key, local_file, logical, parse,
    protocol,
};
use critx_wire::Key;
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use toml_edit::DocumentMut;

fn cell_suite(selection: &str) -> Result<critx_runners::catalog::Suite> {
    let id = selection.split('@').next().unwrap_or(selection);
    match critx_runners::catalog::suite(id) {
        Err(critx_runners::Error::Refused {
            code: "missing_body",
            key,
            ..
        }) => Err(
            format!("missing {key}: select an installed runner suite for the release cell").into(),
        ),
        result => Ok(result?),
    }
}

#[derive(Deserialize)]
struct Package {
    id: String,
    source: Option<String>,
    name: String,
    version: String,
    manifest_path: PathBuf,
    features: BTreeMap<String, Vec<String>>,
    dependencies: Vec<Dependency>,
}
#[derive(Deserialize)]
struct Dependency {
    name: String,
    req: String,
    rename: Option<String>,
    target: Option<String>,
    kind: Option<String>,
    path: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}
#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
}
#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}
#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
    target: Option<String>,
}

fn cargo_command(pin: Option<&str>, scratch: &Path) -> Result<Command> {
    // Cargo walks cwd's ancestors for .cargo/config even with a separate CARGO_HOME.
    // The manifest and patch paths are absolute; scratch is only for our diagnostic file.
    let absolute = std::path::absolute(scratch)?;
    let mut cmd = Command::new("cargo");
    cmd.current_dir(absolute.ancestors().last().ok_or("missing volume root")?)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null());
    if let Some(channel) = pin {
        cmd.env("RUSTUP_TOOLCHAIN", channel);
    }
    Ok(cmd)
}

fn observe(pin: Option<&str>, scratch: &Path) -> Result<String> {
    let mut cmd = cargo_command(pin, scratch)?;
    cmd.arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let expected = pin.unwrap_or("the checkout's Cargo");
    let next = || {
        pin.map_or_else(|| "install Cargo and put it on PATH".into(),
        |v| format!("install Rust {v} with Cargo, then put its cargo or the rustup Cargo proxy on PATH"))
    };
    let child = cmd
        .spawn()
        .map_err(|e| format!("cargo --version: {e}; next: {}", next()))?;
    let (status, bytes) = git::bounded_child(child, 4096, std::time::Duration::from_secs(10))?;
    let actual = std::str::from_utf8(&bytes)?
        .strip_prefix("cargo ")
        .and_then(|v| v.split_whitespace().next());
    match actual {
        Some(version) if status.success() && pin.is_none_or(|p| p == version) => Ok(version.into()),
        _ => Err(format!(
            "expected {expected}, observed {}; next: {}",
            actual.unwrap_or("no Cargo release"),
            next()
        )
        .into()),
    }
}
#[derive(Deserialize)]
struct Compat {
    format: String,
    id: String,
    version: String,
    required: Vec<Tool>,
    optional: Vec<Tool>,
}
#[derive(Deserialize)]
struct Tool {
    product: String,
    range: Value,
}

fn cargo(
    toolchain: Option<&str>,
    repo: &Path,
    scratch: &Path,
    extra: &[String],
    args: &[&str],
) -> Result<Vec<u8>> {
    // Don't load executable Cargo configuration from a candidate checkout. Only the
    // explicitly selected path patches cross this boundary. Never run a build script.
    let mut cmd = cargo_command(toolchain, scratch)?;
    cmd.args(extra)
        .args(args)
        .args(["--locked", "--offline", "--manifest-path"])
        .arg(repo.join("Cargo.toml"));
    let mut diagnostic = tempfile::tempfile_in(scratch)?;
    cmd.stdout(Stdio::piped()).stderr(diagnostic.try_clone()?);
    let (s, b) = git::bounded_child(cmd.spawn()?, 64 << 20, std::time::Duration::from_secs(120))?;
    if !s.success() {
        use std::io::{Read, Seek, SeekFrom};
        let len = diagnostic.metadata()?.len();
        diagnostic.seek(SeekFrom::Start(len.saturating_sub(4096)))?;
        let mut tail = Vec::new();
        diagnostic.take(4096).read_to_end(&mut tail)?;
        return Err(format!(
            "{}: locked offline resolution: {}",
            git::display_path(repo),
            String::from_utf8_lossy(&tail).trim()
        )
        .into());
    }
    Ok(b)
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("expected string {k}").into())
}
fn doc(p: &Path) -> Result<DocumentMut> {
    Ok(std::str::from_utf8(&local_file(p)?)?.parse()?)
}
type Uses = BTreeMap<(String, String, String, Vec<String>), BTreeSet<String>>;
fn add_use(
    uses: &mut Uses,
    c: &str,
    p: &str,
    purpose: &str,
    f: Vec<String>,
    cells: impl IntoIterator<Item = String>,
) {
    uses.entry((c.into(), p.into(), purpose.into(), f))
        .or_default()
        .extend(cells);
}
fn legacy_overlay(
    repo: &Path,
    root: &Path,
    inputs: &Inputs,
    workspace: &str,
    config: Option<&Path>,
) -> Result<Vec<String>> {
    let config = match config {
        Some(path) => Some(std::path::absolute(path)?),
        None => [repo, root]
            .into_iter()
            .map(|p| p.join(".cargo/config.toml"))
            .find(|p| p.is_file()),
    };
    if let Some(path) = config {
        let cfg = doc(&path)?;
        // Cargo resolves config-relative paths from the parent of the config directory.
        let base = path
            .parent()
            .and_then(Path::parent)
            .ok_or("expected a Cargo configuration directory")?;
        for (name, patch) in cfg
            .get("patch")
            .and_then(|p| p.get("crates-io"))
            .and_then(|p| p.as_table_like())
            .ok_or("expected path overlay [patch.crates-io]")?
            .iter()
        {
            let unit = inputs.units.get(name).ok_or_else(|| {
                format!(
                    "{}: unknown overlay provider {name}",
                    git::display_path(repo)
                )
            })?;
            let actual = patch
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or("expected overlay path")?;
            let expect = root.join(&unit.repo).join(unit.path.as_str());
            let actual = base.join(actual).join("Cargo.toml");
            if actual.canonicalize().ok() != Some(expect.canonicalize()?) {
                return Err(format!(
                    "{}: expected provider {name} at {}",
                    git::display_path(repo),
                    git::display_path(&expect)
                )
                .into());
            }
        }
    }
    let lock = lock_packages(inputs.locks.get(workspace).ok_or("missing consumer lock")?)?;
    let mut patches = BTreeMap::new();
    for row in lock.values().flatten() {
        for dep in &row.dependencies {
            let p = locked_dep(&lock, dep)?;
            if p.source.is_none()
                && let Some(u) = inputs.units.get(p.name)
                && inputs.packages.get(row.name).is_some_and(|pkg| {
                    pkg.dependencies
                        .iter()
                        .any(|d| d.name == p.name && d.path.is_none())
                })
            {
                patches.insert(
                    p.name.to_owned(),
                    input_key(&format!("{}/{}", u.repo, u.path))?,
                );
            }
        }
    }
    patch_args(root, &patches)
}
fn package_path(s: &str) -> Result<(&str, &str, Option<&str>)> {
    let (name, rest) = s
        .split_once(" v")
        .ok_or("unexpected Cargo package identity")?;
    let (version, path) = rest
        .split_once(" (")
        .map_or((rest, None), |(v, p)| (v, p.strip_suffix(')')));
    Ok((name, version, path))
}
fn selected_edges(
    tree: &[u8],
    cell: &protocol::Cell,
    root: &Path,
    packages: &BTreeMap<String, Package>,
    units: &BTreeMap<String, Unit>,
    uses: &mut Uses,
) -> Result<()> {
    let mut stack = Vec::<&str>::new();
    for line in std::str::from_utf8(tree)?.lines().filter(|l| !l.is_empty()) {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let n = line
            .find(|c: char| !c.is_ascii_digit())
            .ok_or("missing Cargo package name")?;
        let (depth, row) = line.split_at(n);
        let depth = depth.parse::<usize>()?;
        let (identity, flags) = row.split_once('|').ok_or("unexpected Cargo tree row")?;
        let (name, version, path) = package_path(identity)?;
        if depth > stack.len() {
            return Err("incomplete Cargo tree".into());
        }
        stack.truncate(depth);
        if let Some(u) = units.get(name) {
            let manifest = root.join(&u.repo).join(u.path.as_str());
            let expected = manifest
                .parent()
                .ok_or("manifest directory")?
                .canonicalize()?;
            if version != u.version
                || path.and_then(|p| Path::new(p).canonicalize().ok()) != Some(expected)
            {
                return Err(format!(
                    "{}: expected provider {} {} at {}",
                    stack.last().unwrap_or(&cell.id.as_str()),
                    name,
                    u.version,
                    git::display_path(&manifest)
                )
                .into());
            }
            if let Some(c) = stack.last().and_then(|c| packages.get(*c)) {
                let deps = c
                    .dependencies
                    .iter()
                    .filter(|d| d.name == name)
                    .collect::<Vec<_>>();
                if deps.is_empty() {
                    return Err(format!("{}: missing declaration for {name}", c.name).into());
                }
                let mut features: Vec<String> = flags
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                features.sort();
                features.dedup();
                for dep in deps {
                    add_use(
                        uses,
                        &c.name,
                        name,
                        if dep.kind.as_deref() == Some("dev") {
                            "test"
                        } else {
                            "build"
                        },
                        features.clone(),
                        [cell.id.clone()],
                    );
                }
            }
        }
        stack.push(name);
    }
    Ok(())
}
#[derive(Default)]
struct Inputs {
    units: BTreeMap<String, Unit>,
    packages: BTreeMap<String, Package>,
    tools: BTreeMap<String, Vec<Tool>>,
    locks: BTreeMap<String, DocumentMut>,
    policies: BTreeMap<String, Value>,
}

fn toolchain(root: &Path, repos: &[Repo]) -> Result<String> {
    let workflow = repos
        .iter()
        .find(|r| r.id == "critx-workflow")
        .ok_or("missing Workflow checkout")?;
    let pin = git::object(
        &root.join(&workflow.id),
        &workflow.commit,
        &input_key("rust-toolchain.toml")?,
    )?;
    let pin: DocumentMut = std::str::from_utf8(&pin)?.parse()?;
    let toolchain = pin
        .get("toolchain")
        .and_then(|t| t.get("channel"))
        .and_then(|v| v.as_str())
        .filter(|s| {
            s.split('.').count() == 3 && s.split('.').all(|part| part.parse::<u32>().is_ok())
        })
        .ok_or("expected a pinned Rust version in Workflow's rust-toolchain.toml")?;
    Ok(toolchain.to_owned())
}

fn inputs(root: &Path, repos: &[Repo], toolchain: &str, scratch: &Path) -> Result<Inputs> {
    let mut inputs = Inputs::default();
    let Inputs {
        units,
        packages,
        tools,
        locks,
        policies,
    } = &mut inputs;
    let mut insert = |id: String, repo: &str, path: Key, version: String| -> Result<()> {
        if units
            .insert(
                id.clone(),
                Unit {
                    id: id.clone(),
                    repo: repo.into(),
                    path,
                    version,
                },
            )
            .is_some()
        {
            return Err(format!("duplicate shipped unit {id}").into());
        }
        Ok(())
    };
    for r in repos {
        let repo = root.join(&r.id);
        match r.id.as_str() {
            "critx-integrations" => {
                let files = git::git(
                    &repo,
                    &[
                        "ls-tree",
                        "-rz",
                        "--name-only",
                        &r.commit,
                        "--",
                        "plugins",
                        "themes",
                        "browser",
                    ],
                )?;
                for path in std::str::from_utf8(&files)?
                    .split('\0')
                    .filter(|p| p.ends_with("/compat.json") && p.split('/').count() == 3)
                {
                    let key = input_key(path)?;
                    let c: Compat =
                        serde_json::from_value(parse(&git::object(&repo, &r.commit, &key)?)?)?;
                    if c.format != "critx.integration-compat/1" {
                        return Err(format!("unexpected integration declaration at {path}").into());
                    }
                    tools.insert(
                        c.id.clone(),
                        c.required.into_iter().chain(c.optional).collect::<Vec<_>>(),
                    );
                    insert(c.id, &r.id, key, c.version)?;
                }
            }
            "critx-guidelines" => {
                let key = input_key("guidelines.json")?;
                let v = parse(&git::object(&repo, &r.commit, &key)?)?;
                insert(r.id.clone(), &r.id, key, text(&v, "version")?.into())?;
            }
            _ => {
                let require_committed = |key: &Key| -> Result<()> {
                    if local_file(&repo.join(key.as_str()))? != git::object(&repo, &r.commit, key)?
                    {
                        return Err(format!(
                            "{}: {key} differs from the committed resolver input",
                            r.id
                        )
                        .into());
                    }
                    Ok(())
                };
                require_committed(&input_key("Cargo.toml")?)?;
                require_committed(&input_key("Cargo.lock")?)?;
                let m: Metadata = serde_json::from_slice(&cargo(
                    Some(toolchain),
                    &repo,
                    scratch,
                    &[],
                    &["metadata", "--no-deps", "--format-version", "1"],
                )?)?;
                for p in m.packages {
                    let key = logical(&repo, &p.manifest_path.canonicalize()?)?;
                    require_committed(&key)?;
                    insert(p.name.clone(), &r.id, key, p.version.clone())?;
                    packages.insert(p.name.clone(), p);
                }
                locks.insert(r.id.clone(), doc(&repo.join("Cargo.lock"))?);
                let lock = git::object(&repo, &r.commit, &input_key("critx-guidelines.lock")?)?;
                policies.insert(r.id.clone(), parse(&lock)?);
            }
        }
    }
    Ok(inputs)
}

impl Inputs {
    fn unit(&self, name: &str) -> Result<&Unit> {
        self.units
            .get(name)
            .ok_or_else(|| format!("missing provider {name}").into())
    }

    fn declarations(
        &self,
        root: &Path,
        cells: &[protocol::Cell],
        pins: &Pins<'_>,
        policy: &critx_wire::Sha256Hex,
        uses: &mut Uses,
        faults: &mut BTreeSet<String>,
    ) -> Result<()> {
        for (consumer, package) in &self.packages {
            let u = self.unit(consumer)?;
            let lock = self
                .locks
                .get(&u.repo)
                .and_then(|l| l.get("package"))
                .and_then(|v| v.as_array_of_tables())
                .ok_or("missing Cargo.lock package population")?;
            for d in &package.dependencies {
                let Some(provider) = self.units.get(&d.name) else {
                    continue;
                };
                let expected = root.join(&provider.repo).join(provider.path.as_str());
                let exact = format!("={}", provider.version);
                let mut found = lock
                    .iter()
                    .filter(|t| t.get("name").and_then(|v| v.as_str()) == Some(&provider.id));
                let pinned = found.next().is_some_and(|entry| {
                    entry.get("version").and_then(|v| v.as_str()) == Some(&provider.version)
                        && !entry.contains_key("source")
                }) && found.next().is_none();
                if (provider.repo != u.repo || d.path.is_none()) && d.req != exact
                    || !pinned
                    || d.path.as_ref().is_some_and(|p| {
                        p.join("Cargo.toml").canonicalize().ok() != expected.canonicalize().ok()
                    })
                {
                    faults.insert(format!("{consumer}: expected provider {} {} from {} ({}) in manifest, overlay and lock",provider.id,exact,provider.repo,pins.commit(&provider.repo)?));
                }
            }
            add_use(
                uses,
                consumer,
                "critx-guidelines",
                "policy",
                vec![],
                cells
                    .iter()
                    .filter(|c| c.units.contains(consumer))
                    .map(|c| c.id.clone()),
            );
        }
        let guide = self.unit("critx-guidelines")?;
        let commit = pins.commit(&guide.repo)?;
        for (consumer, lock) in &self.policies {
            let version = lock.get("version").unwrap_or(&Value::Null);
            let locked_commit = lock.get("commit").unwrap_or(&Value::Null);
            if lock.get("policy_sha256").and_then(Value::as_str) != Some(policy.as_str())
                || version != &guide.version
                || locked_commit != commit
            {
                faults.insert(format!("{consumer}: guidelines lock pins {version} at {locked_commit}; expected provider critx-guidelines {} at {commit} and policy {policy}; in {consumer} run `critx-workflow guidelines update --from {}`, commit the correction and freeze successor pins",guide.version,git::display_path(&root.join(&guide.repo))));
            }
        }
        for (consumer, list) in &self.tools {
            for t in list {
                let name = if t.product == "regen" {
                    "regen-cli"
                } else {
                    &t.product
                };
                let u = self
                    .units
                    .get(name)
                    .ok_or_else(|| format!("{consumer}: missing tool provider {name}"))?;
                if t.range.get("exact").and_then(Value::as_str) != Some(u.version.as_str()) {
                    faults.insert(format!("{consumer}: expected tool {name} ={}", u.version));
                }
                add_use(
                    uses,
                    consumer,
                    name,
                    "tool",
                    vec![],
                    cells
                        .iter()
                        .filter(|c| c.units.contains(consumer))
                        .map(|c| c.id.clone()),
                );
            }
        }
        Ok(())
    }
}

struct Pins<'a>(BTreeMap<&'a str, &'a str>);
impl Pins<'_> {
    fn commit(&self, repo: &str) -> Result<&str> {
        self.0
            .get(repo)
            .copied()
            .ok_or_else(|| format!("missing checkout {repo}").into())
    }
}

struct Resolver<'a> {
    inputs: &'a Inputs,
    root: &'a Path,
    scratch: &'a Path,
    toolchain: &'a str,
    config: Option<&'a Path>,
    pins: Pins<'a>,
}
impl Resolver<'_> {
    fn cells(
        &self,
        cells: &[protocol::Cell],
        uses: &mut Uses,
        faults: &mut BTreeSet<String>,
    ) -> Result<()> {
        let Inputs {
            units, packages, ..
        } = self.inputs;
        let mut cell_ids = BTreeSet::new();
        let mut bound_suites = BTreeSet::new();
        for c in cells {
            let suite = cell_suite(&c.suite)?;
            if bound_suites.insert(suite.id.clone()) {
                let path = format!("suites/{}.toml", suite.id);
                let workflow = &units
                    .get("critx-workflow")
                    .ok_or("missing Workflow package")?
                    .repo;
                let key = input_key(&format!("crates/critx-runners/catalog/{path}"))?;
                if git::object(&self.root.join(workflow), self.pins.commit(workflow)?, &key)?
                    != critx_runners::catalog::entry(&path)?
                {
                    return Err(format!(
                        "{}: use the suite catalog at the plan's Workflow commit",
                        c.id
                    )
                    .into());
                }
            }
            if !cell_ids.insert(&c.id)
                || c.id != critx_runners::catalog::cell_id(&suite, &c.target)
                || c.suite.contains('@') && c.suite != format!("{}@{}", suite.id, suite.revision)
                || !suite.targets.contains(&c.target)
                || c.features.iter().collect::<BTreeSet<_>>() != suite.features.iter().collect()
                || !c.units.iter().all(|u| units.contains_key(u))
                || !suite.packages.iter().all(|u| c.units.contains(u))
            {
                return Err(format!(
                    "{}: expected the installed suite's cell ID, units, target and features",
                    c.id
                )
                .into());
            }
            let members = c
                .units
                .iter()
                .filter_map(|id| packages.get(id))
                .collect::<Vec<_>>();
            if members.is_empty() || suite.packages.is_empty() {
                continue;
            }
            let mut missing_feature = false;
            for feature in &c.features {
                if !members.iter().any(|p| p.features.contains_key(feature)) {
                    for package in &members {
                        let u = self.inputs.unit(&package.name)?;
                        faults.insert(format!(
                            "{}: suite feature {feature} is not declared by {} {} at {}",
                            c.id,
                            u.id,
                            u.version,
                            self.pins.commit(&u.repo)?
                        ));
                    }
                    missing_feature = true;
                }
            }
            if missing_feature {
                continue;
            }
            let repo = self.root.join(&suite.workspace);
            let mut args = vec![
                "tree", "--prefix", "depth", "--format", "{p}|{f}", "--target", &c.target,
            ];
            if !suite.default_features {
                args.push("--no-default-features");
            }
            let features = c.features.join(",");
            if !features.is_empty() {
                args.extend(["--features", &features]);
            }
            for package in members {
                let id = &package.name;
                if self.inputs.unit(id)?.repo != suite.workspace {
                    return Err(format!("{}: {id} outside suite workspace", c.id).into());
                }
                args.extend(["-p", id]);
            }
            let resolved = (|| -> Result<()> {
                let tree = cargo(
                    Some(self.toolchain),
                    &repo,
                    self.scratch,
                    &legacy_overlay(&repo, self.root, self.inputs, &suite.workspace, self.config)?,
                    &args,
                )?;
                selected_edges(&tree, c, self.root, packages, units, uses)
            })();
            if let Err(e) = resolved {
                faults.insert(format!("{}: {e}", c.id));
            }
        }
        Ok(())
    }
}

pub(super) fn resolve(
    parent: &RepositoryRoot,
    repos: &[Repo],
    cells: &[protocol::Cell],
    policy: &critx_wire::Sha256Hex,
    config: Option<&Path>,
) -> Result<(Vec<Unit>, Vec<Edge>)> {
    let root = parent.canonical_path();
    let toolchain = toolchain(root, repos)?;
    let scratch = tempfile::tempdir()?;
    observe(Some(&toolchain), scratch.path())?;
    let inputs = inputs(root, repos, &toolchain, scratch.path())?;
    let resolver = Resolver {
        inputs: &inputs,
        root,
        scratch: scratch.path(),
        toolchain: &toolchain,
        config,
        pins: Pins(
            repos
                .iter()
                .map(|r| (r.id.as_str(), r.commit.as_str()))
                .collect(),
        ),
    };
    let mut uses = Uses::new();
    let mut faults = BTreeSet::new();
    inputs.declarations(root, cells, &resolver.pins, policy, &mut uses, &mut faults)?;
    resolver.cells(cells, &mut uses, &mut faults)?;
    let edges = uses
        .into_iter()
        .map(
            |((consumer, provider, purpose, features), cells)| -> Result<_> {
                let u = inputs.unit(&provider)?;
                Ok(Edge {
                    consumer,
                    provider,
                    purpose,
                    features,
                    cells,
                    resolution: Resolution::Legacy {
                        version: u.version.clone(),
                        commit: resolver.pins.commit(&u.repo)?.into(),
                    },
                })
            },
        )
        .collect::<Result<Vec<_>>>()?;
    if !faults.is_empty() {
        return Err(format!("candidate not written: {}",json!({"mismatches":faults,"units":inputs.units.values().collect::<Vec<_>>(),"edges":edges,"cells":cells})).into());
    }
    Ok((inputs.units.into_values().collect(), edges))
}

struct Locked<'a> {
    name: &'a str,
    version: &'a str,
    source: Option<&'a str>,
    checksum: Option<&'a str>,
    dependencies: Vec<&'a str>,
}

type Lock<'a> = BTreeMap<&'a str, Vec<Locked<'a>>>;

fn lock_packages(doc: &DocumentMut) -> Result<Lock<'_>> {
    let rows = doc
        .get("package")
        .and_then(toml_edit::Item::as_array_of_tables)
        .ok_or("missing locked package population")?;
    let mut result = Lock::new();
    for row in rows {
        let field = |key| row.get(key).and_then(toml_edit::Item::as_str);
        let name = field("name").ok_or("missing locked name")?;
        result.entry(name).or_default().push(Locked {
            name,
            version: field("version").ok_or("missing locked version")?,
            source: field("source"),
            checksum: field("checksum"),
            dependencies: row
                .get("dependencies")
                .and_then(toml_edit::Item::as_array)
                .into_iter()
                .flatten()
                .map(|v| v.as_str().ok_or("invalid locked dependency"))
                .collect::<std::result::Result<_, _>>()?,
        });
    }
    Ok(result)
}

fn locked_dep<'a>(lock: &'a Lock<'a>, dep: &str) -> Result<&'a Locked<'a>> {
    let mut words = dep.split_ascii_whitespace();
    let name = words.next().ok_or("empty lock dependency")?;
    let version = words.next();
    let source = words.next().map(|s| s.trim_matches(['(', ')']));
    let mut hits = lock.get(name).into_iter().flatten().filter(|p| {
        version.is_none_or(|v| v == p.version) && source.is_none_or(|s| p.source == Some(s))
    });
    let hit = hits
        .next()
        .ok_or_else(|| format!("unresolved lock identity {dep}"))?;
    if hits.next().is_some() || words.next().is_some() {
        return Err(format!("ambiguous lock identity {dep}").into());
    }
    Ok(hit)
}

struct CheckoutFiles<'a> {
    parent: &'a RepositoryRoot,
    repos: &'a [Repo],
}

impl CheckoutFiles<'_> {
    fn owner(&self, key: &Key) -> Result<(&Repo, Key)> {
        let (id, path) = key.as_str().split_once('/').ok_or("expected source/path")?;
        let pin = self
            .repos
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("{key}: outside the pinned sources"))?;
        Ok((pin, input_key(path)?))
    }

    fn bytes(&self, key: &Key) -> Result<Vec<u8>> {
        let (pin, path) = self.owner(key)?;
        let actual = super::store::regular(self.parent, key)?;
        if actual
            != git::object(
                &self.parent.canonical_path().join(&pin.id),
                &pin.commit,
                &path,
            )?
        {
            return Err(format!("{key}: restore the committed resolver input").into());
        }
        Ok(actual)
    }

    fn key(&self, path: &Path) -> Result<Key> {
        let key = logical(self.parent.canonical_path(), &path.canonicalize()?)?;
        self.owner(&key)?;
        Ok(key)
    }

    fn provider(&self, key: &Key, version: &str) -> Result<Provider> {
        let (pin, _) = self.owner(key)?;
        Ok(Provider::Source {
            manifest: key.clone(),
            version: version.into(),
            commit: pin.commit.clone(),
            tree: pin.tree.clone(),
        })
    }
}

fn beside(key: &Key, name: &str) -> Result<Key> {
    let (parent, _) = key
        .as_str()
        .rsplit_once('/')
        .ok_or("missing checkout name")?;
    input_key(&format!("{parent}/{name}"))
}

struct Manifests<'a> {
    files: CheckoutFiles<'a>,
    scratch: &'a Path,
    packages: BTreeMap<Key, Package>,
    workspace: BTreeMap<Key, Key>,
    digests: BTreeMap<Key, critx_wire::Sha256Hex>,
    channels: BTreeMap<String, (String, bool)>,
    selected: BTreeMap<String, Key>,
    locks: BTreeMap<Key, DocumentMut>,
}

impl Manifests<'_> {
    fn capture(&mut self, key: &Key) -> Result<Vec<u8>> {
        let bytes = self.files.bytes(key)?;
        self.digests
            .insert(key.clone(), critx_wire::sha256_hex(&bytes));
        Ok(bytes)
    }

    fn channel(&mut self, key: &Key) -> Result<Option<&str>> {
        let id = self.files.owner(key)?.0.id.clone();
        if !self.channels.contains_key(&id) {
            let pin = input_key(&format!("{id}/rust-toolchain.toml"))?;
            let channel = if self.files.parent.resolve(Path::new(pin.as_str()))?.exists() {
                let doc: DocumentMut = std::str::from_utf8(&self.capture(&pin)?)?.parse()?;
                Some(
                    doc.get("toolchain")
                        .and_then(|v| v.get("channel"))
                        .and_then(toml_edit::Item::as_str)
                        .filter(|s| {
                            s.split('.').count() == 3
                                && s.split('.').all(|v| v.parse::<u32>().is_ok())
                        })
                        .ok_or("select a pinned numeric Rust toolchain")?
                        .to_owned(),
                )
            } else {
                None
            };
            let observed = observe(channel.as_deref(), self.scratch)?;
            self.channels
                .insert(id.clone(), (observed, channel.is_some()));
        }
        self.channels
            .get(&id)
            .map(|(release, pinned)| pinned.then_some(release.as_str()))
            .ok_or_else(|| "missing consumer toolchain".into())
    }

    // Cargo expands workspace inheritance, renamed, optional and target-specific
    // declarations. This query does not resolve or activate any dependencies.
    fn load(&mut self, key: &Key) -> Result<()> {
        if self.packages.contains_key(key) {
            return Ok(());
        }
        self.capture(key)?;
        let manifest = self.files.parent.require_file(Path::new(key.as_str()))?;
        let scratch = self.scratch;
        let m: Metadata = serde_json::from_slice(&cargo(
            self.channel(key)?,
            manifest.parent().ok_or("manifest directory")?,
            scratch,
            &[],
            &["metadata", "--no-deps", "--format-version", "1"],
        )?)?;
        let workspace = self.files.key(&m.workspace_root.join("Cargo.toml"))?;
        self.capture(&workspace)?;
        for pkg in m.packages {
            let path = self.files.key(&pkg.manifest_path)?;
            self.capture(&path)?;
            self.workspace.insert(path.clone(), workspace.clone());
            self.packages.insert(path, pkg);
        }
        if !self.packages.contains_key(key) {
            return Err(
                format!("{key}: select a package manifest, not a virtual workspace").into(),
            );
        }
        Ok(())
    }

    fn select(&mut self, id: &str, key: &Key) -> Result<String> {
        self.load(key)?;
        if self.package(key)?.name != id {
            return Err(format!(
                "{key}: name manifest unit {id} after its Cargo package {}",
                self.package(key)?.name
            )
            .into());
        }
        let workspace = self
            .workspace
            .get(key)
            .ok_or("missing workspace manifest")?;
        let lock = beside(workspace, "Cargo.lock")?;
        if !self.locks.contains_key(&lock) {
            let document = std::str::from_utf8(&self.capture(&lock)?)?.parse()?;
            self.locks.insert(lock, document);
        }
        self.selected.insert(id.into(), key.clone());
        Ok(self.package(key)?.version.clone())
    }

    fn package(&self, key: &Key) -> Result<&Package> {
        self.packages
            .get(key)
            .ok_or_else(|| format!("{key}: missing committed package declaration").into())
    }
}

type Deps = BTreeMap<(String, String, String), BTreeSet<(String, Provider)>>;
type BoundUses = BTreeMap<(String, String, String, Provider, Vec<String>), BTreeSet<String>>;

struct Consumer {
    inputs: ConsumerInputs,
    deps: Deps,
    args: Vec<String>,
}

fn patch_args(root: &Path, overrides: &BTreeMap<String, Key>) -> Result<Vec<String>> {
    let mut args = Vec::new();
    for (name, manifest) in overrides {
        let path = root.join(manifest.as_str());
        let dir = path
            .parent()
            .and_then(Path::to_str)
            .ok_or("non-UTF-8 manifest directory")?;
        args.extend([
            "--config".into(),
            format!(
                "patch.crates-io.{}.path={}",
                toml_edit::Value::from(name.as_str()),
                toml_edit::Value::from(dir)
            ),
        ]);
    }
    Ok(args)
}

// Bootstrap only the patches needed to open the lock. Cargo's resolve nodes,
// not the lock's untyped dependency strings, supply the graph below.
fn overrides(m: &Manifests<'_>, lock: &Lock<'_>) -> Result<BTreeMap<String, Key>> {
    let mut patches = BTreeMap::new();
    for row in lock.values().flatten() {
        let parent = m
            .packages
            .values()
            .find(|p| row.source.is_none() && p.name == row.name && p.version == row.version);
        for dep in &row.dependencies {
            let to = locked_dep(lock, dep)?;
            if to.source.is_some()
                || parent.is_some_and(|p| {
                    !p.dependencies
                        .iter()
                        .any(|d| d.name == to.name && d.path.is_none())
                })
            {
                continue;
            }
            if let Some((path, _)) = m
                .packages
                .iter()
                .find(|(_, p)| p.name == to.name && p.version == to.version)
            {
                patches.insert(
                    to.name.into(),
                    m.selected.get(to.name).unwrap_or(path).clone(),
                );
            }
        }
    }
    Ok(patches)
}

fn provider(m: &Manifests<'_>, key: &Key, p: &Package, lock: &Lock<'_>) -> Result<Provider> {
    let Some(source) = p.source.as_deref() else {
        let manifest = m.files.key(&p.manifest_path)?;
        if m.selected
            .get(&p.name)
            .is_some_and(|selected| selected != &manifest)
        {
            return Err(format!(
                "{key}: bind one source manifest for {}, resolved {manifest}",
                p.name
            )
            .into());
        }
        return m.files.provider(&manifest, &p.version);
    };
    let registry = source
        .strip_prefix("registry+")
        .or_else(|| source.strip_prefix("sparse+"))
        .ok_or_else(|| {
            format!(
                "{key}: bind {} from a checkout or checksum-bearing registry",
                p.name
            )
        })?;
    let checksum = lock
        .get(p.name.as_str())
        .into_iter()
        .flatten()
        .find(|row| row.version == p.version && row.source == Some(source))
        .and_then(|row| row.checksum)
        .ok_or("registry package without locked checksum")?;
    Ok(Provider::Registry {
        registry: registry.into(),
        name: p.name.clone(),
        version: p.version.clone(),
        checksum: critx_wire::Sha256Hex::parse(checksum)?,
        lock: key.clone(),
        lock_commit: m.files.owner(key)?.0.commit.clone(),
        matched_source: m
            .selected
            .get(&p.name)
            .filter(|k| {
                m.packages
                    .get(*k)
                    .is_some_and(|pkg| pkg.version == p.version)
            })
            .cloned(),
    })
}

fn bind_file(m: &Manifests<'_>, inputs: &mut ConsumerInputs, key: &Key) -> Result<()> {
    if !inputs.files.contains_key(key) {
        inputs.files.insert(
            key.clone(),
            match m.digests.get(key) {
                Some(digest) => digest.clone(),
                None => critx_wire::sha256_hex(&m.files.bytes(key)?),
            },
        );
    }
    Ok(())
}

type EdgeKinds = BTreeMap<(String, String), BTreeSet<&'static str>>;

// Metadata normalizes an omitted requirement and an explicit "*" to the
// same string. Only the former is stripped from a published dev dependency.
fn versioned_dev(m: &Manifests<'_>, from: &Package, d: &Dependency) -> Result<bool> {
    if d.path.is_none() || d.req != "*" {
        return Ok(true);
    }
    let key = m.files.key(&from.manifest_path)?;
    let doc: DocumentMut = std::str::from_utf8(&m.files.bytes(&key)?)?.parse()?;
    let alias = d.rename.as_ref().unwrap_or(&d.name);
    let table = if let Some(target) = &d.target {
        doc.get("target")
            .and_then(|t| t.get(target))
            .and_then(toml_edit::Item::as_table_like)
    } else {
        Some(doc.as_table() as &dyn toml_edit::TableLike)
    };
    let spec = table
        .and_then(|t| {
            t.get("dev-dependencies")
                .or_else(|| t.get("dev_dependencies"))
        })
        .and_then(|t| t.get(alias))
        .ok_or_else(|| format!("{key}: cannot locate dev declaration {alias}"))?;
    if spec.get("workspace").and_then(toml_edit::Item::as_bool) == Some(true) {
        let ws = m
            .workspace
            .get(&key)
            .ok_or("missing workspace for inherited dev dependency")?;
        let ws: DocumentMut = std::str::from_utf8(&m.files.bytes(ws)?)?.parse()?;
        return Ok(ws
            .get("workspace")
            .and_then(|t| t.get("dependencies"))
            .and_then(|t| t.get(alias))
            .is_some_and(|spec| spec.get("version").is_some()));
    }
    Ok(spec.get("version").is_some())
}

// Cargo rejects a normal/build cycle before returning resolve nodes. Keep
// its cycle path and the declared kinds of the participating member edges.
fn metadata_error(m: &Manifests<'_>, message: String) -> String {
    if !message.contains("cyclic package dependency") {
        return message;
    }
    let members: BTreeMap<_, _> = m
        .packages
        .values()
        .filter(|p| message.contains(&format!("package `{} v{} (", p.name, p.version)))
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut edges = BTreeSet::new();
    for (name, p) in &members {
        for d in &p.dependencies {
            if members.contains_key(d.name.as_str()) && d.kind.as_deref() != Some("dev") {
                edges.insert(format!(
                    "{name} requires {} ({})",
                    d.name,
                    d.kind.as_deref().unwrap_or("normal")
                ));
            }
        }
    }
    format!(
        "{message}; {}; remove the conflicting dependency or split the cycle",
        edges.into_iter().collect::<Vec<_>>().join(", ")
    )
}

struct LockGraph<'a> {
    m: &'a Manifests<'a>,
    key: &'a Key,
    inputs: ConsumerInputs,
    deps: Deps,
}

impl LockGraph<'_> {
    fn source_inputs(&mut self, p: &Package) -> Result<()> {
        let m = self.m;
        let key = m.files.key(&p.manifest_path)?;
        bind_file(m, &mut self.inputs, &key)?;
        if let Some(ws) = m.workspace.get(&key) {
            bind_file(m, &mut self.inputs, ws)?;
        }
        let pin = input_key(&format!(
            "{}/rust-toolchain.toml",
            m.files.owner(&key)?.0.id
        ))?;
        if m.digests.contains_key(&pin) {
            bind_file(m, &mut self.inputs, &pin)?;
        }
        Ok(())
    }

    fn edge(
        &mut self,
        from: &Package,
        to: &Package,
        kinds: &[DepKind],
        resolution: &Provider,
        labels: &mut EdgeKinds,
    ) -> Result<()> {
        let uses = self
            .deps
            .entry((from.name.clone(), to.name.clone(), to.version.clone()))
            .or_default();
        for d in from.dependencies.iter().filter(|d| d.name == to.name) {
            let active = kinds
                .iter()
                .any(|k| k.kind == d.kind && k.target == d.target);
            // A transitive package's dev dependencies are not activated. When
            // it declares this exact path for tests too, retain that purpose,
            // not an additional ordering requirement or a test result.
            let same_path = d
                .path
                .as_deref()
                .is_some_and(|p| Some(p) == to.manifest_path.parent());
            if !active && !same_path {
                continue;
            }
            let dev = d.kind.as_deref() == Some("dev");
            uses.insert((
                if dev { "test" } else { "build" }.into(),
                resolution.clone(),
            ));
            if active && let Provider::Source { manifest, .. } = resolution {
                if d.path.is_none() {
                    self.inputs
                        .overrides
                        .insert(to.name.clone(), manifest.clone());
                }
                if from.source.is_none() && (!dev || versioned_dev(self.m, from, d)?) {
                    let label = match d.kind.as_deref() {
                        Some("dev") => "versioned dev",
                        Some("build") => "build",
                        _ => "normal",
                    };
                    labels
                        .entry((from.name.clone(), to.name.clone()))
                        .or_default()
                        .insert(label);
                }
            }
        }
        if uses.is_empty() {
            return Err(format!(
                "{}: no declaration for resolved edge {} to {}",
                self.key, from.name, to.name
            )
            .into());
        }
        Ok(())
    }

    fn resolve(
        mut self,
        doc: &DocumentMut,
        needs: &mut Needs,
        labels: &mut EdgeKinds,
    ) -> Result<Consumer> {
        let m = self.m;
        bind_file(m, &mut self.inputs, self.key)?;
        let lock = lock_packages(doc)?;
        let root = m.files.parent.canonical_path();
        let args = patch_args(root, &overrides(m, &lock)?)?;
        let path = root.join(self.key.as_str());
        let data: Metadata = serde_json::from_slice(
            &cargo(
                self.inputs
                    .toolchain_pinned
                    .then_some(self.inputs.toolchain.as_str()),
                path.parent().ok_or("consumer directory")?,
                m.scratch,
                &args,
                &["metadata", "--format-version", "1", "--all-features"],
            )
            .map_err(|e| metadata_error(m, e.to_string()))?,
        )?;
        let packages: BTreeMap<_, _> = data.packages.iter().map(|p| (p.id.as_str(), p)).collect();
        let get = |id: &str| {
            packages
                .get(id)
                .copied()
                .ok_or("missing Cargo resolve package")
        };
        for node in data.resolve.ok_or("missing Cargo resolve graph")?.nodes {
            let from = get(&node.id)?;
            if from.source.is_none() {
                self.source_inputs(from)?;
                needs.entry(from.name.clone()).or_default();
            }
            for dep in node.deps {
                let to = get(&dep.pkg)?;
                if from.source.is_some() && to.source.is_some() {
                    continue;
                }
                self.edge(
                    from,
                    to,
                    &dep.dep_kinds,
                    &provider(m, self.key, to, &lock)?,
                    labels,
                )?;
            }
        }
        let args = patch_args(root, &self.inputs.overrides)?;
        Ok(Consumer {
            deps: self.deps,
            inputs: self.inputs,
            args,
        })
    }
}

type Needs = BTreeMap<String, BTreeSet<String>>;

fn ordered(needs: &Needs, labels: Option<&EdgeKinds>) -> Result<Vec<String>> {
    let mut remaining = BTreeMap::new();
    let mut children = BTreeMap::<&str, Vec<&str>>::new();
    let mut ready = BTreeSet::new();
    for (name, deps) in needs {
        remaining.insert(name.as_str(), deps.len());
        if deps.is_empty() {
            ready.insert(name.as_str());
        }
        for dep in deps {
            if !needs.contains_key(dep) {
                return Err(format!("{name}: missing prerequisite {dep}").into());
            }
            children.entry(dep).or_default().push(name);
        }
    }
    let mut order = Vec::new();
    while let Some(name) = ready.pop_first() {
        order.push(name.to_owned());
        for child in children.get(name).into_iter().flatten() {
            let count = remaining.get_mut(child).ok_or("missing dependent")?;
            *count -= 1;
            if *count == 0 {
                ready.insert(child);
            }
        }
    }
    if order.len() != needs.len() {
        let mut edges = Vec::new();
        for (from, deps) in needs {
            for to in deps
                .iter()
                .filter(|to| remaining.get(to.as_str()).is_some_and(|n| *n > 0))
            {
                let kinds = labels
                    .and_then(|l| l.get(&(from.clone(), to.clone())))
                    .map_or_else(
                        || "step".into(),
                        |k| k.iter().copied().collect::<Vec<_>>().join("/"),
                    );
                edges.push(format!("{from} requires {to} ({kinds})"));
            }
        }
        return Err(format!(
            "order conflicts: {}; remove the conflicting prerequisite or split the cycle",
            edges.join(", ")
        )
        .into());
    }
    Ok(order)
}

impl ResolverInputs {
    /// # Errors
    /// The proposed order omits, repeats or precedes a required provider.
    pub fn check_order(&self, order: &[String]) -> Result<()> {
        let mut seen = BTreeSet::new();
        for name in order {
            let deps = self
                .package_needs
                .get(name)
                .ok_or_else(|| format!("unbound package {name}"))?;
            if let Some(dep) = deps.iter().find(|dep| !seen.contains(*dep)) {
                return Err(format!("place provider {dep} before {name}").into());
            }
            if !seen.insert(name.clone()) {
                return Err(format!("duplicate package {name}").into());
            }
        }
        if seen.len() != self.package_needs.len() {
            return Err("include every resolved source package in the order".into());
        }
        Ok(())
    }
}

fn order_steps(
    description: &ReleaseDescription,
    m: &Manifests<'_>,
    inputs: &mut ResolverInputs,
) -> Result<()> {
    inputs.step_needs.clone_from(description.needs());
    for kind in ["lock.resolve", "crate.upload"] {
        let mut steps = BTreeMap::new();
        for step in description.intent()["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s.get("kind").and_then(Value::as_str) == Some(kind))
        {
            if let Some(key) = step
                .pointer("/params/unit")
                .and_then(Value::as_str)
                .and_then(|u| m.selected.get(u))
            {
                steps
                    .entry(&m.package(key)?.name)
                    .or_insert_with(Vec::new)
                    .push(text(step, "id")?);
            }
        }
        let mut frontier = BTreeMap::<&str, BTreeSet<String>>::new();
        for name in &inputs.package_order {
            let prior: BTreeSet<_> = inputs
                .package_needs
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|dep| frontier.get(dep.as_str()))
                .flatten()
                .cloned()
                .collect();
            if let Some(rows) = steps.get(name) {
                for id in rows {
                    inputs
                        .step_needs
                        .entry((*id).into())
                        .or_default()
                        .extend(prior.iter().cloned());
                }
                frontier.insert(name, rows.iter().map(|id| (*id).into()).collect());
            } else {
                frontier.insert(name, prior);
            }
        }
    }
    ordered(&inputs.step_needs, None)?;
    Ok(())
}

type ToolUses = BTreeMap<String, Vec<Tool>>;

fn unit_rows(
    description: &ReleaseDescription,
    m: &mut Manifests<'_>,
) -> Result<(Vec<Unit>, ToolUses)> {
    let mut units = Vec::new();
    let mut tools = BTreeMap::new();
    for (id, unit) in description.intent()["units"]
        .as_object()
        .ok_or("missing units")?
    {
        let repo = text(unit, "repo")?;
        let path = input_key(text(unit, "path")?)?;
        let key = input_key(&format!("{repo}/{path}"))?;
        let version = match text(unit, "kind")? {
            "manifest" => m.select(id, &key)?,
            "compatibility" => {
                let c: Compat = serde_json::from_value(parse(&m.capture(&key)?)?)?;
                if c.format != "critx.integration-compat/1" || &c.id != id {
                    return Err(format!("{key}: compatibility identity differs from {id}").into());
                }
                tools.insert(
                    id.clone(),
                    c.required.into_iter().chain(c.optional).collect(),
                );
                c.version
            }
            "policy" => text(&parse(&m.capture(&key)?)?, "version")?.into(),
            "artifact" => {
                let (pin, local) = m.files.owner(&key)?;
                let kind = git::git(
                    &m.files.parent.canonical_path().join(repo),
                    &["cat-file", "-t", &format!("{}:{local}", pin.commit)],
                )?;
                if kind != b"tree\n" && kind != b"blob\n" {
                    return Err(format!("{key}: select a committed file or directory").into());
                }
                if kind == b"tree\n" && unit.get("bytes").is_some() {
                    return Err(format!(
                        "{key}: omit bytes for a directory or select a regular file"
                    )
                    .into());
                }
                m.files.parent.resolve(Path::new(key.as_str()))?;
                text(description.intent(), "version")?.into()
            }
            other => return Err(format!("{key}: unsupported unit selector {other}").into()),
        };
        if let Some(bound) = unit.get("bytes") {
            let bound: super::Bytes = Deserialize::deserialize(bound)?;
            if super::Bytes::of(key.clone(), &m.files.bytes(&key)?) != bound {
                return Err(
                    format!("{key}: bind this file's logical key, length and digest").into(),
                );
            }
        }
        units.push(Unit {
            id: id.clone(),
            repo: repo.into(),
            path,
            version,
        });
    }
    Ok((units, tools))
}

fn policy_faults(
    m: &Manifests<'_>,
    policy: Option<&Value>,
    anchor: &Value,
) -> Result<BTreeSet<String>> {
    let mut faults = BTreeSet::new();
    let Some(policy) = policy else {
        return Ok(faults);
    };
    let source = text(policy, "source")?;
    let key = input_key(&format!("{source}/{}", text(policy, "path")?))?;
    let (pin, _) = m.files.owner(&key)?;
    let index = parse(&m.files.bytes(&key)?)?;
    let version = text(&index, "version")?;
    let checkout = m.files.parent.canonical_path().join(source);
    if text(policy, "path")? != "guidelines.json" {
        return Err("select the guidelines.json index used by guidelines update".into());
    }
    let mut verified = None;
    for (repo, path) in policy["locks"]
        .as_object()
        .ok_or("missing policy lock selections")?
    {
        let key = input_key(&format!(
            "{repo}/{}",
            path.as_str().ok_or("policy lock key")?
        ))?;
        let repair = || {
            format!(
                "in {repo} run `critx-workflow guidelines update --from {}`, commit the correction and freeze successor pins",
                git::display_path(&checkout)
            )
        };
        let bytes = match m.files.bytes(&key) {
            Ok(body) => body,
            Err(e) => {
                faults.insert(format!("{key}: {e}; {}", repair()));
                continue;
            }
        };
        let lock = match parse(&bytes) {
            Ok(lock) => lock,
            Err(e) => {
                faults.insert(format!("{key}: {e}; {}", repair()));
                continue;
            }
        };
        let locked_version = lock.get("version").and_then(Value::as_str);
        let commit = lock.get("commit").and_then(Value::as_str);
        if commit != Some(&pin.commit) || locked_version != Some(version) {
            faults.insert(format!(
                "{key}: pins {} at {}; expected {version} at {}; {}",
                locked_version.unwrap_or("(missing version)"),
                commit.unwrap_or("(missing commit)"),
                pin.commit,
                repair()
            ));
        } else if verified.as_ref() != Some(&lock) {
            match crate::guidelines::locked_classes(&checkout, &bytes) {
                Ok(_) => verified = Some(lock),
                Err(e) => {
                    faults.insert(format!("{key}: {e}; {}", repair()));
                }
            }
        }
    }
    if anchor.get("commit").and_then(Value::as_str) != Some(&pin.commit)
        || anchor.get("version").and_then(Value::as_str) != Some(version)
        || verified.as_ref().is_some_and(|lock| lock != anchor)
    {
        faults.insert(format!("frozen plan policy lock differs from {source} at {}; freeze successor pins with the corrected operator-anchored lock",pin.commit));
    } else if verified.is_none() {
        crate::guidelines::locked_classes(&checkout, &super::canonical_json_bytes(anchor)?)?;
    }
    Ok(faults)
}

fn unit_edges(
    m: &Manifests<'_>,
    units: &[Unit],
    tools: BTreeMap<String, Vec<Tool>>,
    policy: Option<&Value>,
    cells: &[protocol::Cell],
    uses: &mut BoundUses,
) -> Result<()> {
    let mut add = |consumer: &str, u: &Unit, purpose: &str| -> Result<()> {
        let path = input_key(&format!("{}/{}", u.repo, u.path))?;
        uses.entry((
            consumer.into(),
            u.id.clone(),
            purpose.into(),
            m.files.provider(&path, &u.version)?,
            vec![],
        ))
        .or_default()
        .extend(
            cells
                .iter()
                .filter(|c| c.units.iter().any(|id| id == consumer))
                .map(|c| c.id.clone()),
        );
        Ok(())
    };
    if let Some(policy) = policy {
        let guide = units
            .iter()
            .find(|u| policy["source"] == u.repo && policy["path"] == u.path.as_str());
        if let Some(guide) = guide {
            for u in units
                .iter()
                .filter(|u| policy["locks"].get(&u.repo).is_some())
            {
                add(&u.id, guide, "policy")?;
            }
        }
    }
    for (consumer, list) in tools {
        for tool in list {
            let product = &tool.product;
            let u = units
                .iter()
                .find(|u| &u.id == product)
                .or_else(|| {
                    units
                        .iter()
                        .find(|u| &u.repo == product && u.id.strip_suffix("-cli") == Some(product))
                })
                .ok_or_else(|| format!("{consumer}: bind compatibility provider {product}"))?;
            if tool.range.get("exact").and_then(Value::as_str) != Some(&u.version) {
                return Err(format!("{consumer}: expected tool {} ={}", u.id, u.version).into());
            }
            add(&consumer, u, "tool")?;
        }
    }
    Ok(())
}

struct SuiteSelection {
    defaults: bool,
    cargo_packages: bool,
}

fn suite_selection(
    m: &Manifests<'_>,
    cell: &protocol::Cell,
    locks: &mut BTreeMap<Key, Consumer>,
) -> Result<SuiteSelection> {
    let Some(runners) = m
        .packages
        .iter()
        .find(|(_, p)| p.name == "critx-runners")
        .map(|(key, _)| key)
    else {
        // A product description can select Cargo inputs without installing a native suite.
        return Ok(SuiteSelection {
            defaults: true,
            cargo_packages: true,
        });
    };
    let suite = cell.suite.split('@').next().unwrap_or(&cell.suite);
    let key = beside(runners, &format!("catalog/suites/{suite}.toml"))?;
    let body = m.files.bytes(&key)?;
    let doc: DocumentMut = std::str::from_utf8(&body)?.parse()?;
    let list = |field| -> Result<BTreeSet<&str>> {
        doc.get(field)
            .and_then(toml_edit::Item::as_array)
            .ok_or("missing catalog selection")?
            .iter()
            .map(|s| s.as_str().ok_or_else(|| "invalid suite selection".into()))
            .collect()
    };
    let workspace = doc
        .get("workspace")
        .and_then(toml_edit::Item::as_str)
        .ok_or("missing suite workspace")?;
    let revision = doc
        .get("revision")
        .and_then(toml_edit::Item::as_str)
        .ok_or("missing suite revision")?;
    let selected: BTreeSet<_> = cell
        .units
        .iter()
        .filter_map(|id| m.selected.get(id))
        .map(|path| m.package(path).map(|p| p.name.as_str()))
        .collect::<Result<_>>()?;
    let packages = list("packages")?;
    if cell
        .suite
        .split_once('@')
        .is_some_and(|(_, r)| r != revision)
        || !list("targets")?.contains(cell.target.as_str())
        || list("features")? != cell.features.iter().map(String::as_str).collect()
        || !packages.is_subset(&selected)
    {
        return Err(format!(
            "{}: target, features, revision or packages differ from {key}",
            cell.id
        )
        .into());
    }
    for id in &cell.units {
        if let Some(manifest) = m.selected.get(id) {
            if m.files.owner(manifest)?.0.id != workspace {
                return Err(
                    format!("{}: {id} outside suite workspace {workspace}", cell.id).into(),
                );
            }
            let lock = beside(
                m.workspace.get(manifest).ok_or("missing suite workspace")?,
                "Cargo.lock",
            )?;
            locks
                .get_mut(&lock)
                .ok_or("missing selected lock")?
                .inputs
                .files
                .insert(key.clone(), critx_wire::sha256_hex(&body));
        }
    }
    let defaults = doc
        .get("default_features")
        .and_then(toml_edit::Item::as_bool)
        .ok_or("missing suite default_features")?;
    Ok(SuiteSelection {
        defaults,
        cargo_packages: !packages.is_empty(),
    })
}

fn tree_uses(
    tree: &[u8],
    consumer: &Consumer,
    cell: &str,
    root: &Path,
    uses: &mut BoundUses,
) -> Result<()> {
    let mut stack = Vec::new();
    for line in std::str::from_utf8(tree)?.lines().filter(|s| !s.is_empty()) {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let (depth, row) = line.split_at(
            line.find(|c: char| !c.is_ascii_digit())
                .ok_or("missing Cargo identity")?,
        );
        let depth: usize = depth.parse()?;
        let (identity, flags) = row.split_once('|').ok_or("missing Cargo features")?;
        let (name, rest) = identity.split_once(" v").ok_or("missing Cargo version")?;
        let version = rest
            .split_ascii_whitespace()
            .next()
            .ok_or("empty Cargo version")?;
        if depth > stack.len() {
            return Err("incomplete Cargo tree".into());
        }
        stack.truncate(depth);
        if let Some(parent) = stack.last() {
            let deps = consumer
                .deps
                .get(&(String::from(*parent), name.into(), version.into()));
            for (purpose, provider) in deps.into_iter().flatten() {
                if let Provider::Source { manifest, .. } = provider {
                    let path = root.join(manifest.as_str());
                    let dir = path.parent().ok_or("manifest directory")?;
                    let label = git::ordinary_path(
                        dir.to_str().ok_or("non-UTF-8 manifest directory")?,
                        cfg!(windows),
                    );
                    if !identity.ends_with(&format!(" ({label})"))
                        && !identity.contains(&format!(" ({label}) "))
                    {
                        return Err(format!(
                            "{cell}: {name} {version} did not resolve to {manifest}: {identity}"
                        )
                        .into());
                    }
                }
                let mut features: Vec<_> = flags
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                features.sort();
                uses.entry((
                    String::from(*parent),
                    name.into(),
                    purpose.clone(),
                    provider.clone(),
                    features,
                ))
                .or_default()
                .insert(cell.into());
            }
        }
        stack.push(name);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn tree_uses_rejects_the_same_package_at_a_different_path() -> Result<()> {
    let root = Path::new(if cfg!(windows) {
        r"\\?\C:\work\releases"
    } else {
        "/work/releases"
    });
    let consumer = Consumer {
        inputs: ConsumerInputs::default(),
        deps: BTreeMap::from([(
            ("atlas".into(), "support".into(), "1.0.0".into()),
            BTreeSet::from([(
                "normal".into(),
                Provider::Source {
                    version: "1.0.0".into(),
                    commit: "a".repeat(40),
                    tree: "b".repeat(40),
                    manifest: input_key("support/Cargo.toml")?,
                },
            )]),
        )]),
        args: Vec::new(),
    };
    let sibling = root.join("support-alternate");
    let other_drive = cfg!(windows).then(|| Path::new(r"D:\work\releases\support"));
    for path in std::iter::once(sibling.as_path()).chain(other_drive) {
        let row = format!(
            "0atlas v1.0.0|\n1support v1.0.0 ({})|\n",
            git::display_path(path)
        );
        let error = tree_uses(
            row.as_bytes(),
            &consumer,
            "atlas-test",
            root,
            &mut BoundUses::new(),
        )
        .err()
        .ok_or("accepted a different provider path")?;
        assert!(
            error
                .to_string()
                .contains("did not resolve to support/Cargo.toml"),
            "{error}"
        );
    }
    Ok(())
}

fn resolve_cell(
    m: &Manifests<'_>,
    cell: &protocol::Cell,
    consumers: &mut BTreeMap<Key, Consumer>,
    keys: &mut BTreeSet<Key>,
    uses: &mut BoundUses,
) -> Result<()> {
    let mut selections = BTreeMap::<Key, Vec<&Package>>::new();
    for id in &cell.units {
        if let Some(manifest) = m.selected.get(id) {
            let lock = beside(
                m.workspace
                    .get(manifest)
                    .ok_or("missing manifest workspace")?,
                "Cargo.lock",
            )?;
            keys.insert(lock.clone());
            selections
                .entry(lock)
                .or_default()
                .push(m.package(manifest)?);
        }
    }
    let suite = suite_selection(m, cell, consumers)?;
    for (lock, members) in selections {
        let c = consumers.get(&lock).ok_or("missing consumer")?;
        let mut args = vec![
            "tree",
            "--prefix",
            "depth",
            "--format",
            "{p}|{f}",
            "--target",
            &cell.target,
        ];
        if !suite.defaults {
            args.push("--no-default-features");
        }
        let features = cell.features.join(",");
        if !features.is_empty() {
            args.extend(["--features", &features]);
        }
        for pkg in members {
            args.extend(["-p", &pkg.name]);
        }
        let path = m.files.parent.require_file(Path::new(lock.as_str()))?;
        let tree = cargo(
            c.inputs
                .toolchain_pinned
                .then_some(c.inputs.toolchain.as_str()),
            path.parent().ok_or("workspace directory")?,
            m.scratch,
            &c.args,
            &args,
        )?;
        // A data-only suite resolves its backing lock but does not exercise a Rust package.
        if suite.cargo_packages {
            tree_uses(&tree, c, &cell.id, m.files.parent.canonical_path(), uses)?;
        }
    }
    Ok(())
}

fn consumers(
    m: &Manifests<'_>,
    inputs: &mut ResolverInputs,
    uses: &mut BoundUses,
) -> Result<BTreeMap<Key, Consumer>> {
    let mut consumers = BTreeMap::new();
    let mut labels = EdgeKinds::new();
    for (key, doc) in &m.locks {
        let id = &m.files.owner(key)?.0.id;
        let (toolchain, toolchain_pinned) = m
            .channels
            .get(id)
            .ok_or("missing consumer toolchain")?
            .clone();
        let c = LockGraph {
            m,
            key,
            inputs: ConsumerInputs {
                toolchain,
                toolchain_pinned,
                ..Default::default()
            },
            deps: Deps::new(),
        }
        .resolve(doc, &mut inputs.package_needs, &mut labels)?;
        for ((from, to, _), deps) in &c.deps {
            for (purpose, resolution) in deps {
                uses.entry((
                    from.clone(),
                    to.clone(),
                    purpose.clone(),
                    resolution.clone(),
                    vec![],
                ))
                .or_default();
            }
        }
        consumers.insert(key.clone(), c);
    }
    for (from, to) in labels.keys() {
        inputs
            .package_needs
            .entry(from.clone())
            .or_default()
            .insert(to.clone());
    }
    inputs.package_order = ordered(&inputs.package_needs, Some(&labels))?;
    Ok(consumers)
}

pub(super) fn described(
    parent: &RepositoryRoot,
    repos: &[Repo],
    description: &ReleaseDescription,
    cells: Vec<protocol::Cell>,
    anchor: &Value,
) -> Result<ResolvedRelease> {
    let scratch = tempfile::tempdir()?;
    let mut m = Manifests {
        files: CheckoutFiles { parent, repos },
        scratch: scratch.path(),
        packages: BTreeMap::new(),
        workspace: BTreeMap::new(),
        digests: BTreeMap::new(),
        channels: BTreeMap::new(),
        selected: BTreeMap::new(),
        locks: BTreeMap::new(),
    };
    let (units, tools) = unit_rows(description, &mut m)?;
    let policy = description.intent().get("policy");
    let mut faults = policy_faults(&m, policy, anchor)?;
    let mut resolver = ResolverInputs::default();
    let mut uses = BoundUses::new();
    let mut consumers = consumers(&m, &mut resolver, &mut uses)?;
    order_steps(description, &m, &mut resolver)?;
    unit_edges(&m, &units, tools, policy, &cells, &mut uses)?;
    let mut refused = BTreeMap::new();
    for c in &cells {
        if !c.units.iter().all(|id| units.iter().any(|u| &u.id == id)) {
            return Err(
                format!("{}: bind every cell unit in the release description", c.id).into(),
            );
        }
        let keys = resolver.cell_locks.entry(c.id.clone()).or_default();
        if let Err(e) = resolve_cell(&m, c, &mut consumers, keys, &mut uses) {
            refused.insert(&c.id, e.to_string());
        }
    }
    resolver.consumers = consumers
        .into_iter()
        .map(|(key, c)| (key, c.inputs))
        .collect();
    resolver.recheck(parent)?;
    if !refused.is_empty() || !faults.is_empty() {
        if !refused.is_empty() {
            faults.insert("restore the named locked inputs and prepare again".into());
        }
        return Err(format!(
            "candidate not written: {}",
            json!({"mismatches":faults,"cell_refusals":refused,"resolver":resolver})
        )
        .into());
    }
    let edges = uses
        .into_iter()
        .map(
            |((consumer, provider, purpose, resolution, features), cells)| Edge {
                consumer,
                provider,
                purpose,
                resolution: Resolution::Provider(resolution),
                features,
                cells,
            },
        )
        .collect();
    Ok(ResolvedRelease {
        units,
        cells,
        edges,
        resolver,
    })
}

impl ResolvedRelease {
    pub(super) fn legacy_edges(&mut self) -> Result<()> {
        let units: BTreeSet<_> = self.units.iter().map(|u| u.id.as_str()).collect();
        let mut edges = BTreeSet::new();
        for mut edge in self.edges.drain(..) {
            if !units.contains(edge.consumer.as_str()) || !units.contains(edge.provider.as_str()) {
                continue;
            }
            let Resolution::Provider(Provider::Source {
                version, commit, ..
            }) = edge.resolution
            else {
                return Err(format!(
                    "{}: mixed registry resolution needs critx.release-train/2",
                    edge.provider
                )
                .into());
            };
            if !edge.cells.is_empty() || matches!(edge.purpose.as_str(), "policy" | "tool") {
                edge.resolution = Resolution::Legacy { version, commit };
                edges.insert(edge);
            }
        }
        self.edges.extend(edges);
        Ok(())
    }
}
