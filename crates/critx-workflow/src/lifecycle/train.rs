//! Local combined-candidate inputs and snapshot checks. No promotion or publication.
use super::{
    Bodies, Bytes, Deserialize, Key, Limits, Path, RecordRef, RepositoryRoot, Result, Serialize,
    Store, bind, canonical_json_bytes, git, input_key, parse, plan, protocol, store,
};
#[cfg(feature = "cli")]
use super::{journal, json};
use crate::release_description::ReleaseDescription;
use protocol::{Decision, Plan, Record};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(any(feature = "cli", test))]
use std::{fs, path::PathBuf};
pub mod credit;
mod description;
mod evidence;
mod graph;
const FORMAT: &str = "critx.release-train/1";
const FORMAT_V2: &str = "critx.release-train/2";
const REPOS: [&str; 6] = [
    "critx-cert",
    "critx-foundation",
    "critx-guidelines",
    "critx-integrations",
    "critx-workflow",
    "regen",
];

#[cfg(feature = "cli")]
#[derive(Debug, clap::Subcommand)]
pub enum Operation {
    /// Derive the candidate; print its immutable local path.
    Prepare {
        #[arg(long)]
        plan: PathBuf,
        /// Common parent of the pinned Git checkouts.
        #[arg(long, default_value = ".")]
        checkouts: PathBuf,
        /// Optional path map for a legacy six-checkout plan.
        #[arg(long)]
        config: Option<PathBuf>,
        /// Coordinator containing the plan's logical keys.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long, default_value = "runs")]
        runs: PathBuf,
    },
    /// Show current, missing, failed and stale support for each planned cell.
    Assess {
        train: PathBuf,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// Optional receiver package-verification result (informational, not native support).
        #[arg(long)]
        package_check: Vec<PathBuf>,
    },
    /// Recheck the decision snapshot against these checkouts and actual outgoing files.
    Check {
        train: PathBuf,
        #[arg(long)]
        decision: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long, default_value = ".")]
        checkouts: PathBuf,
        /// Optional patch paths to validate for a plan without a description.
        #[arg(long)]
        config: Option<PathBuf>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub id: String,
    pub commit: String,
    pub tree: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub id: String,
    pub repo: String,
    pub path: Key,
    pub version: String,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
pub enum Resolution {
    Provider(Provider),
    Legacy { version: String, commit: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Provider {
    Source {
        version: String,
        commit: String,
        tree: String,
        manifest: Key,
    },
    Registry {
        registry: String,
        name: String,
        version: String,
        checksum: critx_wire::Sha256Hex,
        lock: Key,
        lock_commit: String,
        /// Same package name and version, not evidence of archive provenance.
        #[serde(skip_serializing_if = "Option::is_none")]
        matched_source: Option<Key>,
    },
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub consumer: String,
    pub provider: String,
    pub purpose: String,
    pub resolution: Resolution,
    pub features: Vec<String>,
    pub cells: BTreeSet<String>,
}

/// Logical keys are relative to the checkout parent. Relocating the entire set
/// changes neither the patch identities nor the manifest and lock digests.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerInputs {
    pub toolchain: String,
    pub toolchain_pinned: bool,
    pub overrides: BTreeMap<String, Key>,
    pub files: BTreeMap<Key, critx_wire::Sha256Hex>,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolverInputs {
    pub consumers: BTreeMap<Key, ConsumerInputs>,
    pub cell_locks: BTreeMap<String, BTreeSet<Key>>,
    pub package_needs: BTreeMap<String, BTreeSet<String>>,
    pub package_order: Vec<String>,
    pub step_needs: BTreeMap<String, BTreeSet<String>>,
}

impl ResolverInputs {
    /// Rehash checkout inputs by logical key, independently of local path layout.
    /// # Errors
    /// A frozen input is absent, moved, or no longer has the bound digest.
    pub fn recheck(&self, parent: &RepositoryRoot) -> Result<()> {
        let mut seen = BTreeMap::new();
        for c in self.consumers.values() {
            for (key, expected) in &c.files {
                let actual = match seen.entry(key) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(critx_wire::sha256_hex(&store::regular(parent, key)?))
                    }
                };
                if actual != expected {
                    return Err(format!("{key}: expected resolver digest {expected}, found {actual}; restore the pinned checkouts").into());
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct ResolvedRelease {
    pub units: Vec<Unit>,
    pub cells: Vec<protocol::Cell>,
    pub edges: Vec<Edge>,
    pub resolver: ResolverInputs,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Train {
    format: String,
    plan: RecordRef,
    policy_sha256: critx_wire::Sha256Hex,
    repos: Vec<Repo>,
    units: Vec<Unit>,
    cells: Vec<protocol::Cell>,
    edges: Vec<Edge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<Bytes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolver: Option<ResolverInputs>,
}
fn root(p: &Path) -> Result<RepositoryRoot> {
    Ok(RepositoryRoot::open_absolute(&std::path::absolute(p)?)?)
}
fn logical(root: &Path, path: &Path) -> Result<Key> {
    let relative = path
        .strip_prefix(root)?
        .components()
        .map(|c| match c {
            std::path::Component::Normal(n) => n.to_str().ok_or("non-UTF-8 path"),
            _ => Err("expected normal path component"),
        })
        .collect::<std::result::Result<Vec<_>, _>>()?
        .join("/");
    input_key(&relative)
}
#[cfg(any(feature = "cli", test))]
fn record(root: &RepositoryRoot, path: &Path) -> Result<(Key, Vec<u8>)> {
    let abs = std::path::absolute(path)?;
    let parent =
        RepositoryRoot::open_absolute(abs.parent().ok_or("expected a plan or decision path")?)?;
    let key = logical(
        root.canonical_path(),
        &parent
            .canonical_path()
            .join(abs.file_name().ok_or("missing filename")?),
    )?;
    let body = store::regular(root, &key)?;
    Ok((key, body))
}
fn local_file(path: &Path) -> Result<Vec<u8>> {
    let abs = std::path::absolute(path)?;
    let dir = root(abs.parent().ok_or("expected a file")?)?;
    let key = input_key(
        abs.file_name()
            .and_then(|s| s.to_str())
            .ok_or("expected UTF-8 filename")?,
    )?;
    store::regular(&dir, &key)
}
fn checkout_set(parent: &RepositoryRoot, pins: &BTreeMap<String, String>) -> Result<Vec<Repo>> {
    let mut repos = Vec::new();
    for (id, expected) in pins {
        input_key(id)?;
        if id.contains('/') {
            return Err("select a checkout by its source name".into());
        }
        let dir = parent.resolve(Path::new(id))?;
        if !git::git(&dir, &["rev-parse", "--show-prefix"])?
            .trim_ascii()
            .is_empty()
        {
            return Err(format!("{id}: expected a checkout root").into());
        }
        let commit = git::head(&dir)?;
        if &commit != expected {
            return Err(format!(
                "release plan: expected provider {id} at {expected}, checkout is {commit}"
            )
            .into());
        }
        if !git::git(
            &dir,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "--",
                ".",
                ":(exclude).critx/work",
            ],
        )?
        .is_empty()
        {
            return Err(format!("{id}: clean this checkout before checking its commit").into());
        }
        let tree = String::from_utf8(git::git(&dir, &["rev-parse", "HEAD^{tree}"])?)?
            .trim()
            .to_owned();
        repos.push(Repo {
            id: id.into(),
            commit,
            tree,
        });
    }
    // The pinned commit identifies the tree even for legacy plans without a separate tree field.
    Ok(repos)
}
fn plan_record(key: Key, bytes: &[u8]) -> Result<(RecordRef, Plan)> {
    let Record::Plan(p) = protocol::decode(Plan::FORMAT, bytes, &Limits::default())? else {
        return Err("expected release plan".into());
    };
    if p.release.is_none() {
        return Err("select a frozen release plan".into());
    }
    Ok((bind(key, bytes, Plan::FORMAT), *p))
}
pub(super) fn described_cells(description: &ReleaseDescription) -> Result<Vec<protocol::Cell>> {
    let checks = description
        .intent()
        .get("checks")
        .and_then(Value::as_object)
        .ok_or("missing checks")?;
    checks
        .iter()
        .map(|(id, check)| {
            Ok(protocol::Cell {
                id: id.clone(),
                suite: String::deserialize(&check["suite"])?,
                units: Vec::deserialize(&check["units"])?,
                features: Vec::deserialize(&check["features"])?,
                target: String::deserialize(&check["target"])?,
            })
        })
        .collect()
}

pub(super) fn bound_description<'a>(
    p: &'a Plan,
    base: &Bodies,
) -> Result<Option<(&'a Bytes, ReleaseDescription)>> {
    let mut found = None;
    for subject in &p.scope.subjects {
        let body = base
            .get(&subject.key)
            .ok_or_else(|| format!("missing frozen subject {}", subject.key))?;
        if Bytes::of(subject.key.clone(), body) != *subject {
            return Err(format!("{}: subject differs from the frozen plan", subject.key).into());
        }
        if parse(body).is_ok_and(|v| {
            v.get("format").and_then(Value::as_str) == Some(ReleaseDescription::FORMAT)
        }) {
            if found.is_some() {
                return Err("bind exactly one release description".into());
            }
            found = Some((subject, ReleaseDescription::read(body)?));
        }
    }
    Ok(found)
}

fn require_pins(description: &ReleaseDescription, repos: &[Repo]) -> Result<()> {
    let names = BTreeSet::<String>::deserialize(&description.intent()["sources"])?;
    if names.len() != repos.len() || !repos.iter().all(|r| names.contains(&r.id)) {
        return Err("pin exactly the sources named in the release description".into());
    }
    Ok(())
}

/// Resolve the declared checks without changing a checkout. `policy_lock` is
/// the operator-anchored lock from the frozen plan, not a vote by consumers.
/// # Errors
/// Refuses a changed commit or tree, policy drift, or unresolved obligations.
pub fn resolve_description(
    checkouts: &RepositoryRoot,
    description: &ReleaseDescription,
    pins: &[Repo],
    policy_lock: &[u8],
) -> Result<ResolvedRelease> {
    require_pins(description, pins)?;
    let commits = pins
        .iter()
        .map(|r| (r.id.clone(), r.commit.clone()))
        .collect();
    let repos = checkout_set(checkouts, &commits)?;
    if !repos.iter().all(|r| pins.contains(r)) || repos.len() != pins.len() {
        return Err(
            "checkout tree differs from the supplied pins; restore the pinned checkouts".into(),
        );
    }
    let cells = described_cells(description)?;
    let result = graph::described(checkouts, &repos, description, cells, &parse(policy_lock)?)?;
    checkout_set(checkouts, &commits)?;
    Ok(result)
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Prepared {
    Train(Train),
    Product {
        plan: RecordRef,
        description: Bytes,
        repos: Vec<Repo>,
        resolution: ResolvedRelease,
    },
}

pub(super) fn plan_inputs(p: &Plan, description: &ReleaseDescription) -> Result<()> {
    let pins = p
        .observed_commits
        .as_ref()
        .ok_or("freeze the checkout commits")?;
    let sources = BTreeSet::<String>::deserialize(&description.intent()["sources"])?;
    if !pins.keys().eq(sources.iter()) {
        return Err("pin exactly the sources named in the release description".into());
    }
    let release = p.release.as_ref().ok_or("missing release")?;
    let declared = description.intent().get("train");
    if declared.and_then(|t| t["key"].as_str()) != release.train.as_ref().map(Key::as_str)
        || ![&release.argument, &release.candidate]
            .into_iter()
            .chain(release.train.iter())
            .all(|k| p.scope.outputs.contains(k))
    {
        return Err("bind the inventory, argument and declared train as plan outputs".into());
    }
    let cells = p.cells.as_deref().unwrap_or_default();
    if !described_cells(description)?.iter().all(|check| {
        cells.iter().any(|c| {
            c.id == check.id
                && c.suite == check.suite
                && c.target == check.target
                && c.features == check.features
                && check.units.iter().all(|u| c.units.contains(u))
        })
    }) {
        return Err("freeze the description's checks in the release plan".into());
    }
    Ok(())
}

fn described_train(
    parent: &RepositoryRoot,
    repos: Vec<Repo>,
    plan: RecordRef,
    p: &Plan,
    subject: &Bytes,
    description: &ReleaseDescription,
    policy: &Value,
) -> Result<Prepared> {
    plan_inputs(p, description)?;
    let declared = description.intent().get("train");
    let cells = p.cells.clone().unwrap_or_default();
    let mut result = graph::described(parent, &repos, description, cells, policy)?;
    let Some(format) = declared.and_then(|d| d["format"].as_str()) else {
        return Ok(Prepared::Product {
            plan,
            description: subject.clone(),
            repos,
            resolution: result,
        });
    };
    if format == FORMAT {
        require_legacy(&repos)?;
        result.legacy_edges()?;
    }
    Ok(Prepared::Train(Train {
        format: format.into(),
        plan,
        policy_sha256: critx_wire::Sha256Hex::deserialize(&policy["policy_sha256"])?,
        description: (format == FORMAT_V2).then(|| subject.clone()),
        resolver: (format == FORMAT_V2).then_some(result.resolver),
        repos,
        cells: result.cells,
        edges: result.edges,
        units: result.units,
    }))
}

fn require_legacy(repos: &[Repo]) -> Result<()> {
    if !repos.iter().map(|r| r.id.as_str()).eq(REPOS) {
        return Err("train /1 requires its six named sources; bind critx.release-train/2 for other combinations".into());
    }
    Ok(())
}

fn derive(
    parent: &RepositoryRoot,
    plan: RecordRef,
    p: &Plan,
    base: &Bodies,
    config: Option<&Path>,
) -> Result<Prepared> {
    let policy = base
        .get(&p.context.guidelines.key)
        .ok_or("missing frozen policy lock")?;
    if Bytes::of(p.context.guidelines.key.clone(), policy) != p.context.guidelines {
        return Err("expected the guidelines lock bound by the plan".into());
    }
    let lock = parse(policy)?;
    let policy_sha256 =
        critx_wire::Sha256Hex::deserialize(lock.get("policy_sha256").unwrap_or(&Value::Null))?;
    let pins = p
        .observed_commits
        .as_ref()
        .ok_or("freeze the checkout commits")?;
    let repos = checkout_set(parent, pins)?;
    if let Some((subject, description)) = bound_description(p, base)? {
        if config.is_some() {
            return Err("omit --config: the description and committed locks select each consumer's overrides".into());
        }
        let result = described_train(parent, repos, plan, p, subject, &description, &lock)?;
        checkout_set(parent, pins)?;
        return Ok(result);
    }
    require_legacy(&repos)?;
    if !p
        .release
        .as_ref()
        .is_some_and(|r| r.scope == "combined" && r.train.is_some())
    {
        return Err("bind the release description as a plan subject".into());
    }
    let cells = p
        .cells
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or("freeze at least one release cell")?;
    let (units, edges) = graph::resolve(parent, &repos, &cells, &policy_sha256, config)?;
    checkout_set(parent, pins)?;
    Ok(Prepared::Train(Train {
        description: None,
        resolver: None,
        format: FORMAT.into(),
        plan,
        policy_sha256,
        repos,
        units,
        cells,
        edges,
    }))
}
#[cfg(any(feature = "cli", test))]
fn prepare(
    workspace: &RepositoryRoot,
    parent: &RepositoryRoot,
    path: &Path,
    runs: &Path,
    config: Option<&Path>,
) -> Result<PathBuf> {
    let (key, b) = record(workspace, path)?;
    let (pr, p) = plan_record(key, &b)?;
    let base = if pr.key.as_str().starts_with(".critx/work/") {
        let w = Store::open(workspace, &p.work_id, false)?;
        plan::baseline(&w, &pr.key)?
    } else {
        std::iter::once(&p.context.guidelines)
            .chain(&p.scope.subjects)
            .map(|b| Ok((b.key.clone(), store::regular(workspace, &b.key)?)))
            .collect::<Result<_>>()?
    };
    let train = derive(parent, pr, &p, &base, config)?;
    let name = match &train {
        Prepared::Train(_) => "train.json",
        Prepared::Product { .. } => "resolution.json",
    };
    let bytes = canonical_json_bytes(&train)?;
    let runs = std::path::absolute(runs)?;
    let ancestor = root(runs.parent().ok_or("expected a runs directory")?)?;
    let runs = ancestor.resolve(Path::new(
        runs.file_name().ok_or("expected a runs directory")?,
    ))?;
    if p.observed_commits
        .iter()
        .flat_map(|pins| pins.keys())
        .any(|r| runs.starts_with(parent.canonical_path().join(r)))
    {
        return Err("select a runs directory outside the checkouts".into());
    }
    fs::create_dir_all(&runs)?;
    let id = critx_wire::sha256_hex(&bytes);
    let dir = root(&runs)?.resolve(Path::new(id.as_str()))?;
    fs::create_dir_all(&dir)?;
    let path = root(&dir)?.resolve(Path::new(name))?;
    match store::atomic(&path, &bytes, false) {
        Ok(()) => (),
        Err(e)
            if e.downcast_ref::<tempfile::PersistError>()
                .is_some_and(|e| e.error.kind() == std::io::ErrorKind::AlreadyExists) =>
        {
            if local_file(&path)? != bytes {
                return Err(format!("{} exists with other bytes and is not this candidate; remove it or select another --runs directory", git::display_path(&path)).into());
            }
        }
        Err(e) => return Err(e),
    }
    Ok(path)
}
#[cfg(any(feature = "cli", test))]
fn read_train(path: &Path) -> Result<(Train, Vec<u8>)> {
    let bytes = local_file(path)?;
    let train: Train = serde_json::from_value(parse(&bytes)?)?;
    let valid = match train.format.as_str() {
        FORMAT => {
            train.description.is_none()
                && train.resolver.is_none()
                && train
                    .edges
                    .iter()
                    .all(|e| matches!(e.resolution, Resolution::Legacy { .. }))
        }
        FORMAT_V2 => {
            train.description.is_some()
                && train.resolver.is_some()
                && train
                    .edges
                    .iter()
                    .all(|e| matches!(e.resolution, Resolution::Provider(_)))
        }
        _ => false,
    };
    if !valid || canonical_json_bytes(&train)? != bytes {
        return Err("supply canonical release train bytes".into());
    }
    Ok((train, bytes))
}
#[cfg(feature = "cli")]
impl Operation {
    /// # Errors
    /// Returns an error if inputs cannot be read or bound to the frozen plan,
    /// the candidate cannot be saved, or the judged evidence or outgoing files fail their checks.
    pub fn execute(self) -> Result<String> {
        let result = match self {
            Self::Prepare {
                plan,
                workspace,
                checkouts,
                runs,
                config,
            } => {
                let path = prepare(
                    &root(&workspace)?,
                    &root(&checkouts)?,
                    &plan,
                    &runs,
                    config.as_deref(),
                )?;
                return Ok(git::display_path(&path).to_string());
            }
            Self::Assess {
                train,
                workspace,
                package_check,
            } => {
                let (t, _) = read_train(&train)?;
                if t.format == FORMAT_V2 && !t.repos.iter().map(|r| r.id.as_str()).eq(REPOS) {
                    return Err("assessing a train for these sources needs their registered suites; not available in this build".into());
                }
                let workspace = root(&workspace)?;
                let (pr, p) = plan_record(
                    t.plan.key.clone(),
                    &store::regular(&workspace, &t.plan.key)?,
                )?;
                if pr != t.plan || p.cells.as_ref() != Some(&t.cells) {
                    return Err("train does not match the frozen plan".into());
                }
                evidence::assess(&workspace, &p, &t, &package_check)?
            }
            Self::Check {
                train,
                workspace,
                checkouts,
                decision,
                out,
                config,
            } => {
                let (_, bytes) = read_train(&train)?;
                let workspace = root(&workspace)?;
                let (key, body) = record(&workspace, &decision)?;
                let Record::Decision(d) =
                    protocol::decode(Decision::FORMAT, &body, &Limits::default())?
                else {
                    return Err("expected decision".into());
                };
                let w = Store::open(&workspace, &d.work_id, false)?;
                let r = bind(key, &body, Decision::FORMAT);
                if !journal::contains(&w, &r, &[], None)? {
                    return Err("use the decision recorded by Workflow".into());
                }
                let del = w.load_view(&d.snapshot)?;
                let checked = checked_with_config(
                    &w,
                    &journal::local(&w)?,
                    &d,
                    &del,
                    &bytes,
                    (&root(&checkouts)?, config.as_deref()),
                    &out,
                )?;
                json!({"stage_journal":"local","decision":r,"train":checked,"snapshot":d.snapshot,"checked":true})
            }
        };
        Ok(serde_json::to_string_pretty(&result)?)
    }
}
pub(super) fn checked(
    w: &Store<'_>,
    journal: &critx_state::store::FileStore,
    d: &Decision,
    del: &Bodies,
    bytes: &[u8],
    parent: &RepositoryRoot,
    out: &Path,
) -> Result<RecordRef> {
    checked_with_config(w, journal, d, del, bytes, (parent, None), out)
}
fn checked_with_config(
    w: &Store<'_>,
    journal: &critx_state::store::FileStore,
    d: &Decision,
    del: &Bodies,
    bytes: &[u8],
    (parent, config): (&RepositoryRoot, Option<&Path>),
    out: &Path,
) -> Result<RecordRef> {
    if d.state != protocol::State::Fulfilled {
        return Err("use a fulfilled decision".into());
    }
    let (pr, p) = plan_record(
        d.plan.key.clone(),
        del.get(&d.plan.key).ok_or("missing judged plan")?,
    )?;
    if pr != d.plan || d.observed_commits != p.observed_commits {
        return Err("decision checkout or plan bindings differ".into());
    }
    let rel = p.release.as_ref().ok_or("missing release")?;
    let key = rel.train.as_ref().ok_or("no planned train key")?;
    if del.get(key).map(Vec::as_slice) != Some(bytes) {
        return Err(format!("expected the judged train at {key}").into());
    }
    let base = plan::baseline(w, &pr.key)?;
    let judged: Train = serde_json::from_value(parse(bytes)?)?;
    if let Some(inputs) = judged.resolver {
        inputs.recheck(parent)?;
    }
    let Prepared::Train(t) = derive(parent, pr, &p, &base, config)? else {
        return Err("the judged plan has no combined train".into());
    };
    if canonical_json_bytes(&t)? != bytes {
        return Err("train differs from these checkouts or plan revision; prepare again".into());
    }
    evidence::check(w, journal, d, del, &t, &p, out)?;
    Ok(bind(key.clone(), bytes, &t.format))
}
#[cfg(test)]
mod tests;
