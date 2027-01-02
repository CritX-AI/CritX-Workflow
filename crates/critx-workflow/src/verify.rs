//! Offline campaign selection and reconciliation. The catalog owns executable definitions.
use crate::RepositoryRoot;
use crate::repo_graph::{
    self as graph, GraphError, GraphView, digest,
    impact::{Network, Set},
    invalid, scan,
    snapshot::{self, Snapshot},
};
use critx_runners::catalog::{self, Suite};
use critx_wire::{Sha256Hex, canonical_json_bytes, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[cfg(feature = "verify-engine")]
mod bootstrap;
#[cfg(feature = "verify-engine")]
mod execution;
#[cfg(feature = "verify-engine")]
mod guard;

const PLATFORMS: [(&str, &str); 7] = [
    ("linux-x64", "x86_64-unknown-linux-gnu"),
    ("container-x64", "x86_64-unknown-linux-gnu"),
    ("winboat-win11-x64", "x86_64-pc-windows-msvc"),
    ("macos-arm64", "aarch64-apple-darwin"),
    ("linux-arm64", "aarch64-unknown-linux-gnu"),
    ("windows-arm64", "aarch64-pc-windows-msvc"),
    ("container-arm64", "aarch64-unknown-linux-gnu"),
];
const GATES: &[&str] = &[
    "rustfmt",
    "clippy",
    "cargo-deny",
    "linux-nextest",
    "miri",
    "kani-wire",
    "kani-protocol",
    "kani-regen-route",
    "lean-build",
    "lean-rust-agreement",
    "trace",
    "gsn-completeness",
    "add-bundle",
    "fuzz",
    "native-portable",
    "native-extended",
    "vscodium",
    "chromium",
    "firefox",
];
pub(crate) fn guard_path(root: &RepositoryRoot) -> PathBuf {
    std::env::var_os("CRITX_GUARD_SCRIPT").map_or_else(
        || {
            root.canonical_path()
                .join("tools/scripts/guarded-validation.py")
        },
        PathBuf::from,
    )
}
pub(crate) const GUARD: &str = "bd52638aef701cdde7308e2f6864509048ef1460d9fc372519653a3797a63bad";
pub(crate) const MEMORY: u64 = 8192;
pub(crate) const SECONDS: u64 = 1800;
const LIMIT: u64 = 16 << 20;
const STATE: &str = ".critx/verify";
type Result<T> = std::result::Result<T, GraphError>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
pub enum Action {
    Plan,
    Run,
    Status,
}

/// Machine configuration and release mode are deliberately absent.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars", extend(
        "if" = {"properties":{"action":{"const":"status"}}},
        "then" = {
            "required":["run_id"],
            "properties":{
                "run_id":{"type":"string"},
                "incremental":{"type":"null"}, "base":{"type":"null"}, "resume_from":{"type":"null"},
                "targets":{"type":"null"}, "stages":{"type":"null"}, "suites":{"type":"null"},
                "keep_build_cache":{"const":false}, "durable":{"const":false}
            }
        },
        "else" = {"properties":{"run_id":{"type":"null"}}}
    ))
)]
pub struct VerifyRequest {
    pub action: Action,
    /// Omit or set to true for plan and run. Release mode is CLI-only.
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(extend("enum" = [true, null])))]
    pub incremental: Option<bool>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(extend("pattern" = "^(latest|[0-9a-fA-F]{64})$")))]
    pub resume_from: Option<String>,
    #[serde(default)]
    pub keep_build_cache: bool,
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(length(min = 1, max = 64), extend("uniqueItems" = true)))]
    pub targets: Option<Vec<String>>,
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(length(min = 1, max = 64), extend("uniqueItems" = true)))]
    pub stages: Option<Vec<String>>,
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(length(min = 1, max = 256), extend("uniqueItems" = true)))]
    pub suites: Option<Vec<String>>,
    #[serde(default)]
    pub durable: bool,
    /// Required for status only. Supply latest or the 64 hexadecimal digits of the run ID.
    #[serde(default)]
    #[cfg_attr(feature = "mcp", schemars(extend("pattern" = "^(latest|[0-9a-fA-F]{64})$")))]
    pub run_id: Option<String>,
}
impl VerifyRequest {
    /// Decode closed, unique-key JSON within the request budget.
    ///
    /// # Errors
    /// Malformed, duplicate, inconsistent and oversized filters are rejected.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 1 << 20 {
            return Err(invalid("verification request exceeds 1 MiB"));
        }
        let req: Self =
            serde_json::from_value(critx_wire::parse_unique_json(bytes).map_err(invalid)?)
                .map_err(invalid)?;
        req.validate(false)?;
        Ok(req)
    }
    fn validate(&self, release: bool) -> Result<()> {
        if serde_json::to_vec(self).map_err(invalid)?.len() > 1 << 20 {
            return Err(invalid("request exceeds 1 MiB"));
        }
        for (f, n) in [(&self.targets, 64), (&self.stages, 64), (&self.suites, 256)] {
            if let Some(keys) = f
                && (keys.is_empty()
                    || keys.len() > n
                    || keys.iter().any(|k| k.is_empty() || k.len() > 128)
                    || keys.iter().collect::<BTreeSet<_>>().len() != keys.len())
            {
                return Err(invalid("empty, duplicate or excessive filter"));
            }
        }
        let narrowed = self.base.is_some()
            || self.resume_from.is_some()
            || self.keep_build_cache
            || self.targets.is_some()
            || self.stages.is_some()
            || self.suites.is_some();
        let status = self.action == Action::Status;
        if status != self.run_id.is_some()
            || status && (narrowed || self.incremental.is_some() || self.durable || release)
            || release && (narrowed || self.incremental.is_some())
            || self.incremental == Some(false)
        {
            return Err(invalid(
                "inconsistent status, release or incremental options",
            ));
        }
        for id in self.run_id.iter().chain(&self.resume_from) {
            safe_id(id)?;
        }
        Ok(())
    }
}

#[cfg(feature = "cli")]
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: the CLI parses these flags in a separate binary"
    )
)]
#[derive(Debug, clap::Args)]
#[command(
    after_help = "Use --plan-only to preview checks, omit it to run, or use status RUN to inspect an attempt. Exit 0 indicates a plan or settled result, 1 means pending or incomplete, and 2 indicates refusal or invalid input."
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "J-INTERFACE: independent CLI flags, validated together before selection"
)]
pub struct Options {
    #[command(subcommand)]
    command: Option<Operation>,
    #[arg(long)]
    incremental: bool,
    #[arg(long,value_parser=["incremental","release"])]
    mode: Option<String>,
    #[arg(long)]
    base: Option<String>,
    #[arg(long)]
    resume_from: Option<String>,
    #[arg(long)]
    keep_build_cache: bool,
    #[arg(long, value_delimiter = ',')]
    targets: Option<Vec<String>>,
    #[arg(long, value_delimiter = ',')]
    stages: Option<Vec<String>>,
    #[arg(long, value_delimiter = ',')]
    suites: Option<Vec<String>>,
    /// Preview the campaign without writing a journal or dispatching checks.
    #[arg(long)]
    plan_only: bool,
    #[arg(long)]
    durable: bool,
    #[arg(long, global = true)]
    json: bool,
}
#[cfg(feature = "cli")]
#[derive(Debug, clap::Subcommand)]
enum Operation {
    /// Reopen a private journal without dispatch.
    Status { run: String },
    #[command(hide = true)]
    Worker { run: String, unit: String },
    #[command(hide = true)]
    Bootstrap,
}
#[cfg(feature = "cli")]
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: the CLI dispatches these options outside libtest"
    )
)]
impl Options {
    pub fn execute(self, root: &RepositoryRoot) -> std::process::ExitCode {
        let run_id = match self.command {
            Some(Operation::Bootstrap) => {
                let (record, code) = bootstrap::resume(root).unwrap_or_else(refusal);
                return std::process::ExitCode::from(crate::terminal::deliver(record, code));
            }
            Some(Operation::Worker { run, unit }) => {
                return match execution::worker(root, &run, &unit) {
                    Ok(()) => std::process::ExitCode::SUCCESS,
                    Err(e) => {
                        crate::terminal::diagnostic(format_args!("{e}"));
                        std::process::ExitCode::from(2)
                    }
                };
            }
            Some(Operation::Status { run }) => Some(run),
            None => None,
        };
        let request = VerifyRequest {
            action: if run_id.is_some() {
                Action::Status
            } else if self.plan_only {
                Action::Plan
            } else {
                Action::Run
            },
            incremental: self.incremental.then_some(true),
            base: self.base,
            resume_from: self.resume_from,
            keep_build_cache: self.keep_build_cache,
            targets: self.targets,
            stages: self.stages,
            suites: self.suites,
            durable: self.durable,
            run_id,
        };
        let (record, code) = execute(root, &request, self.mode.as_deref() == Some("release"));
        std::process::ExitCode::from(crate::terminal::deliver(record, code))
    }
}

fn safe_id(id: &str) -> Result<()> {
    if id != "latest" && (id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit())) {
        return Err(invalid("invalid run ID"));
    }
    Ok(())
}
fn read(path: &Path) -> Result<Value> {
    let bytes = scan::read_bounded_regular(path, LIMIT, "campaign")?;
    critx_wire::parse_unique_json(&bytes).map_err(invalid)
}
fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let bytes = canonical_json_bytes(value).map_err(invalid)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid("oversized campaign record"));
    }
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| invalid("missing parent"))?)
            .map_err(invalid)?;
    tmp.write_all(&bytes).map_err(invalid)?;
    tmp.persist(path).map_err(invalid)?;
    Ok(())
}
fn prior(state: &Path, id: &str) -> Result<(PathBuf, Value)> {
    safe_id(id)?;
    let id = if id == "latest" {
        read(&state.join("latest.json"))?
            .as_str()
            .ok_or_else(|| invalid("invalid latest reference"))?
            .to_owned()
    } else {
        id.to_owned()
    };
    safe_id(&id)?;
    let dir = state.join(&id);
    let mut plan = read(&dir.join("campaign.json"))?;
    if plan.as_object_mut().and_then(|o| o.remove("run_id")) != Some(json!(id))
        || digest(&plan)?.as_str() != id
    {
        return Err(invalid("campaign binding mismatch"));
    }
    crate::repo_graph::put(&mut plan, "run_id", json!(id))?;
    Ok((dir, plan))
}

fn include(list: Option<&[String]>, key: &str) -> bool {
    list.is_none_or(|v| v.iter().any(|s| s == key))
}

// An absent overlay has a stable empty closure. An unresolved overlay has
// no pin and therefore cannot be used to settle a later campaign.
pub(crate) fn providers(dir: &Path) -> Option<Sha256Hex> {
    let path = dir.join("ci/cargo-siblings.toml");
    if path.try_exists().ok()? {
        critx_runners::provider_digest(dir, &path).ok()
    } else {
        Some(sha256_hex(b""))
    }
}

#[cfg(all(feature = "durable-release", unix))]
pub(crate) fn mission_source(snapshot: &str, providers: &Sha256Hex) -> critx_wire::Digest {
    // Preserve the original registration for workspaces without an overlay.
    if providers == &sha256_hex(b"") {
        critx_wire::Digest::from_bytes(snapshot.as_bytes())
    } else {
        critx_wire::Digest::from_bytes(format!("{snapshot}:{providers}").as_bytes())
    }
}

fn inputs(suite: &Suite, g: &GraphView, snap: &Snapshot, net: &Network) -> Set {
    let mut selected = Set::new();
    let mut backwards = BTreeMap::<String, Set>::new();
    for (provider, consumers) in &net.next {
        for consumer in consumers {
            backwards
                .entry(consumer.clone())
                .or_default()
                .insert(provider.clone());
        }
    }
    let mut queue: Vec<_> = suite
        .packages
        .iter()
        .map(|p| format!("check:{p}"))
        .collect();
    let mut visited = Set::new();
    queue.extend(net.shipping.iter().cloned());
    while let Some(k) = queue.pop() {
        if !visited.insert(k.clone()) {
            continue;
        }
        if let Some(key) = k.strip_prefix("file:") {
            selected.insert(key.into());
        }
        queue.extend(backwards.get(&k).into_iter().flatten().cloned());
    }
    let local = suite.workspace == g.workspace_name;
    let full = net.incomplete || !local || selected.is_empty();
    for key in snap.files.keys() {
        if full
            || key.ends_with("/Cargo.toml")
            || key.starts_with("ci/")
            || key.starts_with(".cargo/")
            || key.starts_with(".config/")
            || key.starts_with("crates/critx-runners/src/")
            || matches!(
                key.as_str(),
                "Cargo.toml"
                    | "Cargo.lock"
                    | "rust-toolchain.toml"
                    | "critx-guidelines.lock"
                    | "deny.toml"
                    | "crates/critx-runners/build.rs"
            )
            || suite.fixtures.iter().any(|f| key.starts_with(f))
        {
            selected.insert(key.clone());
        }
    }
    selected
}

fn definitions(s: &Suite, target: &str) -> Result<Value> {
    let mut roles = vec![];
    for role in &s.stages {
        let tool = catalog::tool(role).map_err(invalid)?;
        let selection = catalog::selection(s, &tool, target).map_err(invalid)?;
        let mut keys = vec![format!("tools/{role}.toml"), selection.policy.to_string()];
        if let Some(k) = &selection.mapping {
            keys.push(k.to_string());
        }
        let mut pins = BTreeMap::new();
        for key in keys {
            pins.insert(
                key.clone(),
                sha256_hex(catalog::entry(&key).map_err(invalid)?),
            );
        }
        roles.push(json!({"role":role,"pins":pins,"selection":selection}));
    }
    Ok(json!(roles))
}

fn plan(
    root: &RepositoryRoot,
    r: &VerifyRequest,
    release: bool,
    state: &Path,
    handoff: Option<&Value>,
) -> Result<(Value, u8)> {
    let dir = root.canonical_path();
    let (snap, g, snapshot) = planning_inputs(root, release)?;
    let mut net = Network::default();
    net.include(&g);
    let manifest = snap.manifest();
    let mut comparison = compare(r, release, state, dir, &snap, &mut net, &g)?;
    let (mut seeds, gaps) = net.seeds(&comparison.changes);
    comparison.fallback.extend(gaps);
    // When ownership cannot be reconstructed, a narrowed dependency hash
    // cannot establish equality. Bind every key, including new members.
    net.incomplete |= !comparison.fallback.is_empty();
    let runner = net.propagate(&[seeds.clone()]);
    comparison.latch |= net.shipping.iter().any(|k| runner.reaches(k));
    let overlay = g.overlay.as_ref().map(digest).transpose()?;
    let planner = planner_pin()?;
    let catalog = catalog::capabilities();
    let providers = providers(dir);
    #[cfg(feature = "verify-engine")]
    if r.action == Action::Run {
        let basis = json!({"snapshot":snapshot,"overlay_sha256":overlay,"base":comparison.base,
            "predecessor":comparison.predecessor,"workspace":g.workspace_name,"selection":r,"release":release});
        if let Some(record) = handoff {
            bootstrap::agree(record, &basis, &catalog, &planner)?;
            comparison.latch = true;
        } else if comparison.latch || bootstrap::mismatch(&catalog)? {
            return bootstrap::delegate(root, state, &basis);
        }
    }
    if !comparison.fallback.is_empty() || release || comparison.latch {
        net.widen(&mut seeds);
    }
    let affected = net.propagate(&[seeds]);
    let no_changes = !comparison.latch
        && !release
        && r.resume_from.is_none()
        && comparison.changes.is_empty()
        && comparison.fallback.is_empty();
    let identity = Identity {
        release,
        providers: providers.as_ref(),
        bootstrap: comparison.latch,
        planner: &planner,
        catalog: &catalog,
        overlay: overlay.as_ref(),
    };
    let Selection {
        cells,
        omitted,
        closures,
    } = identity.select(r, &g, &snap, &net, &affected, &comparison)?;
    let Comparison {
        changes,
        base,
        predecessor,
        latch,
        fallback,
    } = comparison;
    let active = active_stages(&cells);
    let gates = choose_gates(r, no_changes, release || !fallback.is_empty(), &affected);
    let skipped: Vec<_> = GATES.iter().filter(|s| !gates.contains(**s)).collect();
    let mut plan = json!({"mode":if release{"release"}else{"incremental"},"incremental":!release,"base":base,"predecessor":predecessor,
        "manifest":manifest,"snapshot":snapshot,"providers_sha256":providers,"tree":snap.tree,"graph_sha256":digest(&g.observed)?,"overlay_sha256":overlay,
        "planner_sha256":planner,"catalog":catalog,"workspace":g.workspace_name,"selection":r,"changed":changes,"fallbacks":fallback,
        "cells":cells,"active_stages":active,"stage_inputs":closures,"gates":gates,"omitted_gates":skipped,"omitted":omitted,
        "no_changes":no_changes,"force_runner_bootstrap":latch,"release_authorized":false,"domain_acceptance":false});
    if let Some(record) = handoff {
        graph::put(&mut plan, "bootstrap", record["bootstrap"].clone())?;
    }
    let run = digest(&plan)?;
    graph::put(&mut plan, "run_id", json!(run))?;
    if r.action == Action::Plan {
        if let Some(m) = plan.as_object_mut() {
            m.remove("manifest");
        }
        return Ok((plan, 0));
    }
    #[cfg(feature = "verify-engine")]
    {
        execution::run(root, state, &plan)
    }
    #[cfg(not(feature = "verify-engine"))]
    Err(invalid("runner backend unavailable"))
}
fn request(root: &RepositoryRoot, r: &VerifyRequest, release: bool) -> Result<(Value, u8)> {
    r.validate(release)?;
    let state = root.state().resolve(Path::new(STATE)).map_err(invalid)?;
    if let Some(id) = &r.run_id {
        let (dir, plan) = prior(&state, id)?;
        if !dir.join("summary.json").is_file() {
            return Ok((json!({"state":"pending","run_id":plan.get("run_id")}), 1));
        }
        let summary = read(&dir.join("summary.json"))?;
        if summary.get("run_id") != plan.get("run_id")
            || summary.get("release_authorized") != Some(&Value::Bool(false))
            || summary.get("domain_acceptance") != Some(&Value::Bool(false))
        {
            return Err(invalid("summary binding mismatch"));
        }
        #[cfg(feature = "verify-engine")]
        execution::check_inventory(&dir, &summary)?;
        let code = u8::from(summary.get("result").and_then(Value::as_str) == Some("incomplete"));
        return Ok((summary, code));
    }
    plan(root, r, release, &state, None)
}
#[must_use]
pub fn execute(root: &RepositoryRoot, r: &VerifyRequest, release: bool) -> (Value, u8) {
    request(root, r, release).unwrap_or_else(refusal)
}

fn refusal(e: GraphError) -> (Value, u8) {
    let mut refusal = e.outcome("verify");
    if let Some(fields) = refusal.record.as_object_mut() {
        fields.insert("release_authorized".into(), false.into());
        fields.insert("domain_acceptance".into(), false.into());
    }
    (refusal.record, refusal.exit_code)
}

struct Comparison {
    changes: Set,
    base: Option<String>,
    predecessor: Value,
    latch: bool,
    fallback: Set,
}
fn compare(
    r: &VerifyRequest,
    release: bool,
    state: &Path,
    dir: &Path,
    snap: &Snapshot,
    net: &mut Network,
    g: &GraphView,
) -> Result<Comparison> {
    let mut fallback = Set::new();
    let mut predecessor = Value::Null;
    let mut latch = false;
    let mut base: Option<String> = None;
    let manifest = snap.manifest();
    let changes = if let Some(id) = &r.resume_from {
        let (_, previous) = prior(state, id)?;
        if previous.get("incremental") != Some(&Value::Bool(true)) {
            return Err(invalid("resume requires an incremental predecessor"));
        }
        if let Some(rev) = &r.base
            && previous.get("tree").and_then(Value::as_str)
                != Some(snapshot::revision(dir, rev, "tree")?.as_str())
        {
            return Err(invalid("base differs from predecessor tree"));
        }
        latch = previous.get("force_runner_bootstrap") == Some(&Value::Bool(true));
        if previous.get("overlay_sha256")
            != Some(&json!(g.overlay.as_ref().map(digest).transpose()?))
        {
            fallback.insert("overlay_changed".into());
        }
        predecessor = json!({"id":previous.get("run_id"),"plan_sha256":digest(&previous)?,"manifest_sha256":previous.get("snapshot")});
        let rows: Vec<(String, String, String, u64, Sha256Hex)> = serde_json::from_value(
            previous
                .get("manifest")
                .cloned()
                .ok_or_else(|| invalid("missing predecessor manifest"))?,
        )
        .map_err(invalid)?;
        if digest(&rows)?
            != serde_json::from_value(
                previous
                    .get("snapshot")
                    .cloned()
                    .ok_or_else(|| invalid("missing predecessor pin"))?,
            )
            .map_err(invalid)?
        {
            return Err(invalid("predecessor manifest changed"));
        }
        let now = serde_json::to_value(&manifest).map_err(invalid)?;
        let mut old: BTreeMap<_, _> = rows.iter().map(|v| (v.1.clone(), json!(v))).collect();
        let mut changed = Set::new();
        for v in now.as_array().ok_or_else(|| invalid("manifest"))? {
            let k = v[1].as_str().ok_or_else(|| invalid("key"))?;
            if old.remove(k).as_ref() != Some(v) {
                changed.insert(k.to_owned());
            }
        }
        changed.extend(old.into_keys());
        changed
    } else if release {
        Set::new()
    } else {
        let rev = r.base.as_deref().unwrap_or("HEAD");
        match snapshot::at(dir, rev) {
            Ok((s, old)) => {
                net.include(&old);
                base.clone_from(&s.tree);
                if old.overlay != g.overlay {
                    fallback.insert("overlay_changed".into());
                }
                snapshot::changed(&s, snap)
            }
            Err(e) if r.base.is_some() => return Err(e),
            Err(_) => {
                fallback.insert("no_comparison_basis".into());
                Set::new()
            }
        }
    };
    Ok(Comparison {
        changes,
        base,
        predecessor,
        latch,
        fallback,
    })
}

fn choose_gates(
    r: &VerifyRequest,
    no_changes: bool,
    all: bool,
    affected: &graph::impact::Closure,
) -> Set {
    let mut gates = Set::new();
    if r.suites.is_none()
        && include(r.stages.as_deref(), "linux-x64")
        && include(r.targets.as_deref(), "x86_64-unknown-linux-gnu")
        && !no_changes
    {
        if all || r.resume_from.is_some() {
            gates.extend(GATES.iter().map(|s| String::from(*s)));
        }
        gates.extend(affected.project("gate:"));
    }
    gates
}

fn planner_pin() -> Result<String> {
    let executable = std::env::current_exe().map_err(invalid)?;
    let mut h = sha2::Sha256::default();
    std::io::copy(&mut fs::File::open(executable).map_err(invalid)?, &mut h).map_err(invalid)?;
    let planner = format!("{:x}", sha2::Digest::finalize(h));
    Ok(planner)
}

fn check_selection(r: &VerifyRequest, seen: &[Set; 3]) -> Result<()> {
    for (keys, chosen) in seen.iter().zip([&r.targets, &r.stages, &r.suites]) {
        if chosen
            .as_ref()
            .is_some_and(|ids| ids.iter().any(|k| !keys.contains(k)))
        {
            return Err(invalid("unavailable or inconsistent verification filters"));
        }
    }
    Ok(())
}

fn active_stages(cells: &[Value]) -> BTreeMap<String, Set> {
    let mut active = BTreeMap::<String, Set>::new();
    for cell in cells {
        if let (Some(stage), Some(suite)) = (cell["stage"].as_str(), cell["suite"].as_str()) {
            active.entry(stage.into()).or_default().insert(suite.into());
        }
    }
    active
}

#[cfg(test)]
#[test]
fn closed_requests_never_expose_release_or_machine_selection()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    for raw in [
        r#"{"action":"plan","mode":"release"}"#,
        r#"{"action":"run","incremental":false}"#,
        r#"{"action":"plan","action":"run"}"#,
        r#"{"action":"run","targets":["a","a"]}"#,
        r#"{"action":"run","stages":[]}"#,
        r#"{"action":"run","machine":"local"}"#,
        r#"{"action":"status","run_id":"../bad"}"#,
        r#"{"action":"status","run_id":"latest","durable":true}"#,
    ] {
        assert!(VerifyRequest::decode(raw.as_bytes()).is_err());
    }
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    let req = VerifyRequest::decode(br#"{"action":"status","run_id":"latest"}"#)?;
    assert_eq!(execute(&root, &req, false).1, 2);
    Ok(())
}

// Keep the cell calculation independent of any proposed receipt. The merge
// planner uses it a second time over the disposable joint Git tree.
struct Identity<'a> {
    providers: Option<&'a Sha256Hex>,
    release: bool,
    bootstrap: bool,
    planner: &'a str,
    catalog: &'a Value,
    overlay: Option<&'a Sha256Hex>,
}
struct Selection {
    cells: Vec<Value>,
    omitted: Vec<Value>,
    closures: BTreeMap<String, BTreeSet<usize>>,
}
impl Identity<'_> {
    fn select(
        &self,
        r: &VerifyRequest,
        g: &GraphView,
        snap: &Snapshot,
        net: &Network,
        affected: &graph::impact::Closure,
        comparison: &Comparison,
    ) -> Result<Selection> {
        let manifest = snap.manifest();
        let mut cells = vec![];
        let mut closures = BTreeMap::<String, BTreeSet<usize>>::new();
        let mut omitted = vec![];
        let mut seen = [Set::new(), Set::new(), Set::new()];
        let suites = catalog::suites()
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(invalid)?;
        for suite in &suites {
            if !matches!(suite.profile.as_str(), "portable" | "extended")
                && r.suites.as_ref().is_none_or(|v| !v.contains(&suite.id))
            {
                continue;
            }
            let keys = inputs(suite, g, snap, net);
            let scope: Vec<_> = manifest.iter().filter(|row| keys.contains(row.1)).collect();
            let inputs_sha256 = digest(&scope)?;
            for (stage, target) in PLATFORMS {
                if !suite.targets.iter().any(|t| t == target) {
                    continue;
                }
                let key = format!("{stage}/{}", suite.id);
                let applicable = include(r.stages.as_deref(), stage)
                    && include(r.targets.as_deref(), target)
                    && include(r.suites.as_deref(), &suite.id);
                if applicable {
                    for (set, id) in seen.iter_mut().zip([target, stage, suite.id.as_str()]) {
                        set.insert(id.into());
                    }
                }
                let impacted = self.bootstrap
                    || self.release
                    || r.resume_from.is_some()
                    || !comparison.fallback.is_empty()
                    || affected.reaches(&format!("suite:{}", suite.id))
                    || comparison
                        .changes
                        .iter()
                        .any(|k| keys.contains(k) && suite.workspace == g.workspace_name);
                if !applicable || !impacted {
                    omitted.push(
                        json!({"key":key,"reason":if applicable{"unaffected"}else{"filter"}}),
                    );
                    continue;
                }
                closures.entry(stage.into()).or_default().extend(
                    manifest
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| keys.contains(r.1))
                        .map(|(i, _)| i),
                );
                cells.push(self.cell(suite, stage, target, &inputs_sha256, scope.len())?);
            }
        }
        check_selection(r, &seen)?;
        cells.sort_by_key(|row| row["key"].as_str().map(str::to_owned));

        Ok(Selection {
            cells,
            omitted,
            closures,
        })
    }
    fn cell(
        &self,
        suite: &Suite,
        stage: &str,
        target: &str,
        inputs: &Sha256Hex,
        count: usize,
    ) -> Result<Value> {
        let id = catalog::cell_id(suite, target);
        let definition = format!("suites/{}.toml", suite.id);
        let inputs = digest(&(inputs, self.providers))?;
        let identity = json!({"id":id,"stage":stage,"target":target,"suite":suite,"roles":definitions(suite,target)?,
            "definition":sha256_hex(catalog::entry(&definition).map_err(invalid)?),
            "inputs":inputs,"overlay":self.overlay,"catalog":self.catalog.get("catalog_sha256"),"planner":self.planner,
            "bootstrap":self.bootstrap,"nextest":sha256_hex(catalog::NEXT),"environment":stage,"memory_mib":MEMORY,"seconds":SECONDS,"offline":true,
            "mode":if self.release{"release"}else{"incremental"}});
        Ok(
            json!({"key":format!("{stage}/{}",suite.id),"input_sha256":digest(&identity)?,"cell_id":id,"suite":suite.id,"stage":stage,"target":target,
                "roles":suite.stages,"input_count":count,"providers_sha256":self.providers,"inputs_sha256":inputs,"workspace":suite.workspace}),
        )
    }
}

#[cfg(feature = "verify-engine")]
pub(crate) fn compose(
    source: &Path,
    original: &str,
    joint: &(Snapshot, GraphView),
    checks: &Set,
) -> Result<Vec<Value>> {
    let root = RepositoryRoot::open_absolute(source).map_err(invalid)?;
    let (dir, plan) = prior(&source.join(STATE), "latest")?;
    let summary = read(&dir.join("summary.json"))?;
    execution::check_inventory(&dir, &summary)?;
    let (snap, g) = joint;
    let planner = planner_pin()?;
    let catalog = catalog::capabilities();
    let overlay = g.overlay.as_ref().map(digest).transpose()?;
    let providers = providers(source);
    let identity = Identity {
        providers: providers.as_ref(),
        release: false,
        bootstrap: false,
        planner: &planner,
        catalog: &catalog,
        overlay: overlay.as_ref(),
    };
    let working = snapshot::working(&root, &[])?;
    if working.tree.as_deref() != Some(original)
        || plan.get("tree") != Some(&json!(original))
        || plan.get("snapshot") != Some(&json!(working.digest()?))
        || plan.get("incremental") != Some(&json!(true))
        || summary.get("result") != Some(&json!("incremental_passed"))
        || summary.get("run_id") != plan.get("run_id")
        || plan.get("catalog") != Some(&catalog)
        || summary.get("force_runner_bootstrap") != Some(&json!(false))
        || plan.get("overlay_sha256") != Some(&json!(overlay))
        || snap.tree.is_none()
        || !g.observed.complete
    {
        return Err(invalid("receipt basis differs from the planned tree"));
    }
    let mut net = Network::default();
    net.include(g);
    let manifest = snap.manifest();
    let cells = plan
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("missing cells"))?;
    let mut rows = vec![];
    for suite in catalog::suites() {
        let suite = suite.map_err(invalid)?;
        if suite.workspace != g.workspace_name || !checks.contains(&format!("suite:{}", suite.id)) {
            continue;
        }
        let keys = inputs(&suite, g, snap, &net);
        let scope: Vec<_> = manifest.iter().filter(|r| keys.contains(r.1)).collect();
        let pin = digest(&scope)?;
        for (stage, target) in PLATFORMS {
            if target != catalog::HOST
                || stage.starts_with("container-")
                || !suite.targets.iter().any(|t| t == target)
            {
                continue;
            }
            let cell = identity.cell(&suite, stage, target, &pin, scope.len())?;
            if !cells
                .iter()
                .filter(|c| c.get("key") == cell.get("key"))
                .eq([&cell])
            {
                continue;
            }
            if let Some(record) = execution::recover(&root, &dir, &plan, &cell, &summary)? {
                rows.push(
                    json!({"tree":snap.tree,"source_tree":original,"cell":cell,"original":record}),
                );
            }
        }
    }
    Ok(rows)
}

fn planning_inputs(
    root: &RepositoryRoot,
    release: bool,
) -> Result<(Snapshot, GraphView, Sha256Hex)> {
    let snap = snapshot::working(root, &[])?;
    let g = graph::load_or_build_graph(root, None)?;
    let snapshot = snap.digest()?;
    if snapshot != g.observed.manifest_sha256 {
        return Err(invalid("snapshot changed during planning"));
    }
    if release
        && (!snap.untracked.is_empty()
            || snap.tree.is_none()
            || !g.observed.complete
            || !g.observed.unresolved.is_empty())
    {
        return Err(invalid("release requires a clean complete Git tree"));
    }
    Ok((snap, g, snapshot))
}
