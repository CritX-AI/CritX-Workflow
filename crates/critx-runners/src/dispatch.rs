//! Freeze a cell, then retain one lifecycle run for each attempted stage.
use crate::{
    Report, Result,
    catalog::{self, HOST, Suite, Tool},
    files::*,
    invalid,
    package::Replay,
    stage::{self, Invocation},
};
use critx_protocol as p;
use critx_wire::{INVENTORY_FORMAT, Limits};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::Duration,
};
#[derive(Debug, Clone, Copy)]
pub struct PlanlessWork<'a> {
    pub id: &'a str,
    pub requirements: &'a [critx_wire::RecordRef],
    pub subjects: &'a [critx_wire::Bytes],
}
#[derive(Debug, Clone)]
pub struct RunOptions<'a> {
    pub workspace: &'a Path,
    pub output: &'a Path,
    pub basis: crate::Basis<'a>,
    /// Frozen originals, when different from the source workspace being verified.
    pub plan_root: Option<&'a Path>,
    pub planless: Option<PlanlessWork<'a>>,
    pub sink: Option<&'a dyn StageSink>,
    pub dispatch_basis: Option<&'a critx_wire::RecordRef>,
    pub observed_commits: Option<&'a BTreeMap<String, String>>,
    pub cells: Option<&'a [String]>,
    /// Workspace-relative changed keys; None means no baseline, Some([]) a legitimate empty diff.
    pub changed: Option<&'a [String]>,
    pub scratch: Option<&'a Path>,
    /// How the caller chooses `scratch`, named in a remedy (`--scratch` on the command line);
    /// None where the caller offers no such choice.
    pub scratch_option: Option<&'a str>,
    /// Tests only: replaces the process launch of `run_selected`, and nothing else, so a test
    /// can drive the production selection, admission, examination and sink without a tool.
    /// `run` and `run_with` do not read it. Never set it to run untrusted code.
    pub launch: Option<fn(Invocation<'_>) -> std::io::Result<stage::Exit>>,
    /// An explicit ceiling is never lowered. None admits the host default when the cell freezes.
    pub memory_bytes: Option<u64>,
    #[cfg(test)]
    default_memory: fn() -> u64,
    pub cargo_config: Option<&'a Path>,
    pub(crate) replay: Option<&'a Replay<'a>>,
    single: Option<SingleStage<'a>>,
    pub deadline: Duration,
    pub limits: Limits,
}
impl<'a> RunOptions<'a> {
    pub fn new(workspace: &'a Path, output: &'a Path) -> Self {
        Self {
            workspace,
            output,
            basis: Default::default(),
            plan_root: None,
            planless: None,
            sink: None,
            dispatch_basis: None,
            cells: None,
            observed_commits: None,
            changed: None,
            scratch: None,
            scratch_option: Some("--scratch"),
            launch: None,
            memory_bytes: None,
            #[cfg(test)]
            default_memory: stage::default_memory,
            cargo_config: None,
            replay: None,
            single: None,
            deadline: Duration::from_secs(1800),
            limits: Limits::default(),
        }
    }
}
/// Receives the checked original and the in-memory examination, never a reread verdict.
pub trait StageSink: std::fmt::Debug {
    /// # Errors
    /// Returns an error if the sink cannot bind the original or retain the examination.
    fn stage(&self, root: &Path, record: &str, run: &p::Run, checked: &Report) -> Result<()>;
}
pub trait Dispatch {
    fn admit(&mut self, cell: &str, attempt: &str, stage: &str) -> Result<()>;
    fn launch(&mut self, i: Invocation<'_>) -> std::io::Result<stage::Exit>;
}
struct Local<F> {
    seen: std::collections::BTreeSet<(String, String, String)>,
    launch: F,
}
impl<F: FnMut(Invocation<'_>) -> std::io::Result<stage::Exit>> Dispatch for Local<F> {
    fn admit(&mut self, c: &str, a: &str, s: &str) -> Result<()> {
        if self.seen.insert((c.into(), a.into(), s.into())) {
            Ok(())
        } else {
            Err(invalid("stage already admitted"))
        }
    }
    fn launch(&mut self, i: Invocation<'_>) -> std::io::Result<stage::Exit> {
        (self.launch)(i)
    }
}
pub fn run(id: &str, o: &RunOptions<'_>) -> Result<Report> {
    execute(id, o, None)
}
pub fn run_selected(o: &RunOptions<'_>) -> Result<Report> {
    let plan = crate::basis::PlanBasis::load(o)?;
    let frozen = plan.as_ref().map(|p| {
        p.plan
            .cells
            .iter()
            .flatten()
            .filter(|c| c.target == HOST)
            .map(|c| c.id.clone())
            .collect::<Vec<_>>()
    });
    let suites = selected(o.cells.or(frozen.as_deref()), o.changed, HOST)?;
    if let Some(plan) = &plan {
        for suite in &suites {
            plan.admit(o, suite)?;
        }
    }
    run_suites(o, suites, plan.as_ref())
}
fn selected(
    cells: Option<&[String]>,
    changed: Option<&[String]>,
    host: &str,
) -> Result<Vec<Suite>> {
    let mut suites = catalog::suites().collect::<Result<Vec<_>>>()?;
    suites.retain(|s| s.targets.iter().any(|t| t == host));
    if suites.is_empty() {
        return Err(crate::refusal(
            "unsupported_target",
            host,
            "/target",
            "run on a catalog target",
        ));
    }
    suites.retain(|s| match cells {
        Some(ids) => ids.contains(&catalog::cell_id(s, host)),
        None => {
            s.profile == "portable"
                && changed.is_none_or(|paths| paths.iter().any(|p| affected(p, &s.workspace)))
        }
    });
    if let Some(ids) = cells
        && (ids.is_empty() || ids.len() != suites.len())
    {
        return Err(invalid("unknown, non-native or duplicate cell"));
    }
    if suites.is_empty() && changed.is_none() {
        return Err(invalid("empty selection without a change baseline"));
    }
    Ok(suites)
}
fn run_suites(
    o: &RunOptions<'_>,
    suites: Vec<Suite>,
    plan: Option<&crate::basis::PlanBasis>,
) -> Result<Report> {
    fs::create_dir(o.output)?;
    let mut rows = vec![];
    let mut exit = 0;
    for s in suites {
        let out = o.output.join(&s.id);
        let opts = RunOptions {
            output: &out,
            ..o.clone()
        };
        if s.workspace != "."
            && !o.workspace.join(&s.workspace).is_dir()
            && !o.workspace.canonicalize()?.ends_with(&s.workspace)
        {
            exit = 2;
            rows.push(json!({"cell_id":catalog::cell_id(&s,HOST),"suite":s.id,"blocked":"component workspace not available","workspace":s.workspace}));
            continue;
        }
        let mut local = Local {
            seen: std::collections::BTreeSet::new(),
            launch: o.launch.unwrap_or(stage::launch),
        };
        match execute_dispatch(&s, &opts, None, &mut local, o.output, plan) {
            Ok(r) => {
                exit = exit.max(r.exit);
                rows.push(json!({"suite":s.id,"report":r}));
            }
            Err(e) => {
                exit = 2;
                rows.push(json!({"suite":s.id,"error":e.diagnostic()}));
            }
        }
    }
    Ok(Report {
        exit,
        detail: json!({"scope":if rows.is_empty(){"not_required"}else{"selected"},"cells":rows}),
    })
}
pub(crate) fn cargo_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// A local diagnostic copy (standard output, standard error, the reason's detail): a failed
/// write never prevents the run from being recorded.
fn keep_local(out: &Path, key: &str, bytes: &[u8]) -> bool {
    put(out, key, bytes).is_ok()
}

/// Report bodies are text (including JSON and XML). Substitute before binding on every exit.
fn portable_output(
    raw: &[u8],
    attempt: &Path,
    retained_attempt: Option<&Path>,
    key: &str,
) -> Result<Vec<u8>> {
    let home = std::env::home_dir();
    let env_home = std::env::var_os("HOME").map(PathBuf::from);
    crate::report_paths::substitute(
        key,
        raw,
        [
            (Some(attempt), "{attempt}"),
            (retained_attempt, "{attempt}"),
            (home.as_deref(), "{home}"),
            (env_home.as_deref(), "{home}"),
        ],
    )
}

fn patch_workspace(root: &Path, limits: &Limits) -> Result<Option<(PathBuf, Vec<u8>)>> {
    if !root.is_dir() {
        return Ok(None);
    }
    // A member can inherit metadata, lints and dependency paths from its workspace manifest.
    for dir in root.ancestors() {
        if !dir.join("Cargo.toml").is_file() {
            continue;
        }
        require_source(dir, "Cargo.toml", limits)?;
        let bytes = read(dir, "Cargo.toml", limits.artifacts.max_file_bytes)?;
        let manifest: toml::Table = toml::from_str(
            std::str::from_utf8(&bytes).map_err(|_| invalid("patch manifest encoding"))?,
        )
        .map_err(|_| invalid("patch manifest TOML"))?;
        if manifest.contains_key("workspace") {
            return Ok((dir != root).then(|| (dir.to_owned(), bytes)));
        }
    }
    Ok(None)
}
/// Resolve and inventory the same path providers for planning and execution.
/// Only execution retains copies. The portable manifest also binds inherited
/// workspace files and the layout used for transitive path dependencies.
struct Providers {
    config: String,
    base: Files,
    entries: Vec<critx_wire::Bytes>,
    modes: BTreeMap<String, String>,
    omissions: Vec<String>,
    linked: Vec<String>,
}

#[derive(Default)]
struct CargoOverlay {
    portable: BTreeMap<String, toml::Table>,
    groups: BTreeMap<PathBuf, String>,
    patches: BTreeMap<String, PathBuf>,
    base: Files,
    left: u64,
    omissions: Vec<String>,
    linked: Vec<String>,
}

impl CargoOverlay {
    fn parse(path: &Path, l: &Limits, left: u64) -> Result<(Self, toml::Table)> {
        let raw = read(
            path.parent().unwrap_or(Path::new(".")),
            crate::simple_key(path)?,
            l.artifacts.max_file_bytes,
        )?;
        let mut config: toml::Table = toml::from_str(
            std::str::from_utf8(&raw).map_err(|_e| invalid("Cargo configuration encoding"))?,
        )
        .map_err(|_e| invalid("Cargo configuration TOML"))?;
        if config
            .keys()
            .any(|k| !matches!(k.as_str(), "paths" | "source" | "patch"))
        {
            return Err(invalid(
                "supplied Cargo config supports only paths, source and patch",
            ));
        }
        let config_dir = path.canonicalize()?;
        let relative = config_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("Cargo config parent"))?;
        let mut omissions = Vec::new();
        if let Some(paths) = config.get_mut("paths").and_then(|v| v.as_array_mut()) {
            for value in paths {
                let path = value
                    .as_str()
                    .ok_or_else(|| invalid("Cargo paths override"))?;
                omissions.push("paths: source not captured".into());
                *value = relative.join(path).to_string_lossy().into_owned().into();
            }
        }
        for (id, spec) in config
            .get_mut("source")
            .and_then(|v| v.as_table_mut())
            .into_iter()
            .flatten()
        {
            if !cargo_name(id) {
                return Err(invalid("expected a named Cargo source"));
            }
            omissions.push(format!("source.{id}: source not captured"));
            for kind in ["directory", "local-registry"] {
                if let Some(value) = spec.get_mut(kind) {
                    let path = value.as_str().ok_or_else(|| invalid("Cargo source path"))?;
                    *value = relative.join(path).to_string_lossy().into_owned().into();
                }
            }
        }

        let mut providers = Self {
            left,
            omissions,
            ..Self::default()
        };
        providers.select(&mut config, relative, l)?;
        Ok((providers, config))
    }

    fn select(&mut self, config: &mut toml::Table, relative: &Path, l: &Limits) -> Result<()> {
        for (registry, table) in config
            .get_mut("patch")
            .and_then(|v| v.as_table_mut())
            .into_iter()
            .flatten()
        {
            if !cargo_name(registry) {
                return Err(invalid("expected a named patch registry"));
            }
            for (name, spec) in table
                .as_table_mut()
                .ok_or_else(|| invalid("Cargo patch table"))?
            {
                if !cargo_name(name) {
                    return Err(invalid("expected a named Cargo patch"));
                }
                if let Some(path) = spec.get("path").and_then(|v| v.as_str()) {
                    let definition = spec
                        .as_table()
                        .ok_or_else(|| invalid("Cargo path patch table"))?;
                    if definition
                        .keys()
                        .any(|k| !matches!(k.as_str(), "package" | "path"))
                        || definition
                            .get("package")
                            .is_some_and(|v| !v.as_str().is_some_and(cargo_name))
                    {
                        return Err(invalid("path patch supports only path and package name"));
                    }
                    let prefix = self.register(&relative.join(path), registry, name, l)?;
                    spec["path"] = prefix.into();
                    let mut entry = toml::Table::new();
                    entry.insert("path".into(), spec["path"].clone());
                    if let Some(package) = spec.get("package") {
                        entry.insert("package".into(), package.clone());
                    }
                    self.portable
                        .entry(registry.clone())
                        .or_default()
                        .insert(name.clone(), entry.into());
                } else {
                    self.omissions.push(format!(
                        "patch.{registry}.{name}: non-path source not captured"
                    ));
                }
            }
        }
        Ok(())
    }

    fn register(&mut self, path: &Path, registry: &str, name: &str, l: &Limits) -> Result<String> {
        // Look at the configured final component, without trailing path syntax,
        // before resolving it: a linked provider root is not followed or copied.
        let root = path.components().collect::<PathBuf>();
        let linked = root
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink());
        if linked {
            self.omissions.push(format!(
                            "patch.{registry}.{name}: the configured provider root is a symbolic link and is not followed; set the patch path to the directory it points to"
                        ));
            self.linked.push(format!("patch.{registry}.{name}"));
        }
        let root = if !linked && root.is_dir() {
            root.canonicalize()?
        } else {
            root
        };
        let mut prefix = format!("overlay/{registry}/{name}");
        key(&prefix)?;
        // Keep Cargo workspace inheritance and sibling path dependencies in their
        // original relative positions, without collecting unselected sibling trees.
        let grouped = if linked {
            None
        } else {
            patch_workspace(&root, l)?
        };
        if let Some((parent, manifest)) = grouped {
            let group = self
                .groups
                .entry(parent.clone())
                .or_insert_with(|| prefix.clone());
            let mk = format!("{group}/Cargo.toml");
            if let std::collections::btree_map::Entry::Vacant(slot) = self.base.entry(mk) {
                self.left = self
                    .left
                    .checked_sub(manifest.len() as u64)
                    .ok_or_else(|| invalid("overlay byte limit"))?;
                slot.insert(manifest);
            }
            let sub = root
                .strip_prefix(&parent)
                .map_err(|_e| invalid("patch workspace path"))?;
            prefix = format!(
                "{group}/{}",
                sub.to_str()
                    .ok_or_else(|| invalid("patch path encoding"))?
                    .replace(std::path::MAIN_SEPARATOR, "/")
            );
            key(&prefix)?;
        } else if !linked && crate::overlay::needs_sibling_layout(&root, l)? {
            let parent = root
                .parent()
                .ok_or_else(|| invalid("missing provider parent"))?;
            let group = self
                .groups
                .entry(parent.to_owned())
                .or_insert_with(|| prefix.clone());
            prefix = format!(
                "{group}/{}",
                root.file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| invalid("provider name encoding"))?
            );
            key(&prefix)?;
        }
        if !linked {
            self.patches.insert(prefix.clone(), root);
        }
        Ok(prefix)
    }

    fn resolve(&mut self, work: &Path, config: &mut toml::Table, l: &Limits) -> Result<()> {
        crate::overlay::expand(
            work,
            &self.groups,
            &mut self.patches,
            &mut self.base,
            &mut self.left,
            l,
        )?;
        let grouped_prefixes: Vec<String> = self
            .groups
            .values()
            .map(|group| format!("{group}/"))
            .collect();
        let mut canonical_prefix_by_root = BTreeMap::<PathBuf, String>::new();
        for (prefix, root) in &self.patches {
            let prefer_new = canonical_prefix_by_root.get(root).is_none_or(|existing| {
                let new_grouped = grouped_prefixes.iter().any(|g| prefix.starts_with(g));
                let old_grouped = grouped_prefixes.iter().any(|g| existing.starts_with(g));
                new_grouped && !old_grouped
            });
            if prefer_new {
                canonical_prefix_by_root.insert(root.clone(), prefix.clone());
            }
        }
        let mut alias_map = BTreeMap::<String, String>::new();
        self.patches.retain(|prefix, root| {
            if let Some(winner) = canonical_prefix_by_root.get(root)
                && winner != prefix
            {
                alias_map.insert(prefix.clone(), winner.clone());
                return false;
            }
            true
        });
        if !alias_map.is_empty() {
            if let Some(registries) = config.get_mut("patch").and_then(toml::Value::as_table_mut) {
                for (_, table) in registries {
                    if let Some(table) = table.as_table_mut() {
                        for (_, spec) in table {
                            if let Some(spec) = spec.as_table_mut()
                                && let Some(current) =
                                    spec.get("path").and_then(toml::Value::as_str)
                                && let Some(winner) = alias_map.get(current)
                            {
                                spec.insert("path".into(), winner.clone().into());
                            }
                        }
                    }
                }
            }
            for table in self.portable.values_mut() {
                for (_, spec) in table {
                    if let Some(spec) = spec.as_table_mut()
                        && let Some(current) = spec.get("path").and_then(toml::Value::as_str)
                        && let Some(winner) = alias_map.get(current)
                    {
                        spec.insert("path".into(), winner.clone().into());
                    }
                }
            }
        }
        Ok(())
    }
}

impl Providers {
    fn capture(
        path: &Path,
        work: &Path,
        l: &Limits,
        left: u64,
        max_files: usize,
        exclude: &[&Path],
        mut retain: impl FnMut(&str, &[u8]) -> Result<()>,
    ) -> Result<Self> {
        let (mut selected, mut config) = CargoOverlay::parse(path, l, left)?;
        selected.resolve(work, &mut config, l)?;
        let CargoOverlay {
            portable,
            patches,
            mut base,
            mut left,
            linked,
            mut omissions,
            ..
        } = selected;
        let mut provider_modes = BTreeMap::new();
        let mut source_entries = Vec::new();
        for (prefix, root) in patches {
            let result = (|| -> Result<()> {
                provider_modes.insert(
                    format!("source_selection:{prefix}"),
                    source_selection(&root)?.to_owned(),
                );
                for k in names_excluding(&root, l, true, exclude)? {
                    if source_entries.len() >= max_files {
                        return Err(invalid("patch inventory limit"));
                    }
                    let b = read(&root, &k, left.min(l.artifacts.max_file_bytes))?;
                    left -= b.len() as u64;
                    let k = format!("{prefix}/{k}");
                    retain(&k, &b)?;
                    source_entries.push(binding(&k, &b)?);
                }
                Ok(())
            })();
            if result.is_err() {
                omissions.push(format!("{prefix}: incomplete provider snapshot; missing, linked, or beyond the selected limits"));
            }
        }
        let effective = BTreeMap::from([("patch", portable)]);
        base.insert(
            "effective-overlay.toml".into(),
            toml::to_string(&effective)
                .map_err(|e| invalid(e.to_string()))?
                .into_bytes(),
        );
        Ok(Self {
            config: toml::to_string(&config).map_err(|e| invalid(e.to_string()))?,
            base,
            entries: source_entries,
            modes: provider_modes,
            omissions,
            linked,
        })
    }
}

/// Digest the external inputs selected by a Cargo overlay without running Cargo.
///
/// # Errors
/// Incomplete inventories and unsupported source overrides cannot establish reuse.
pub fn provider_digest(workspace: &Path, config: &Path) -> Result<critx_wire::Sha256Hex> {
    let limits = Limits::default();
    let mut providers = Providers::capture(
        config,
        workspace,
        &limits,
        limits.artifacts.max_total_bytes,
        limits.artifacts.max_files,
        &[&config.canonicalize()?],
        |_, _| Ok(()),
    )?;
    if !providers.omissions.is_empty() {
        return Err(invalid("incomplete Cargo provider inventory"));
    }
    for (name, body) in providers.base {
        providers.entries.push(binding(&name, &body)?);
    }
    providers.entries.sort_by(|a, b| a.key.cmp(&b.key));
    let inventory = critx_wire::inventory_bytes(&providers.entries, &limits)?;
    Ok(critx_wire::sha256_hex(&critx_wire::canonical_json_bytes(
        &(providers.modes, critx_wire::sha256_hex(&inventory)),
    )?))
}

fn affected(path: &str, workspace: &str) -> bool {
    if path.split('/').any(|p| {
        matches!(
            p,
            "Cargo.lock"
                | "Cargo.toml"
                | "rust-toolchain.toml"
                | "vendor"
                | ".github"
                | "scripts"
                | ".critx"
        )
    }) {
        return true;
    }
    let root = path.split('/').next().unwrap_or("");
    let dependencies = ["critx-foundation", "regen", "critx-cert", "critx-workflow"];
    match (
        dependencies.iter().position(|p| *p == root),
        dependencies.iter().position(|p| *p == workspace),
    ) {
        (Some(a), Some(b)) => a <= b,
        _ => true,
    }
}
pub fn run_with(id: &str, o: &RunOptions<'_>, dispatch: &mut impl Dispatch) -> Result<Report> {
    let s = catalog::suite(id)?;
    let plan = crate::basis::PlanBasis::load(o)?;
    if let Some(plan) = &plan {
        plan.admit(o, &s)?;
    }
    execute_dispatch(&s, o, None, dispatch, o.output, plan.as_ref())
}
pub(crate) fn execute(id: &str, o: &RunOptions<'_>, manifest: Option<&[u8]>) -> Result<Report> {
    execute_with(id, o, manifest, stage::launch)
}
fn execute_with(
    id: &str,
    o: &RunOptions<'_>,
    manifest: Option<&[u8]>,
    launch: impl FnMut(Invocation<'_>) -> std::io::Result<stage::Exit>,
) -> Result<Report> {
    let s = catalog::suite(id)?;
    let plan = crate::basis::PlanBasis::load(o)?;
    if let Some(plan) = &plan {
        plan.admit(o, &s)?;
    }
    execute_dispatch(
        &s,
        o,
        manifest,
        &mut Local {
            seen: std::collections::BTreeSet::new(),
            launch,
        },
        o.output,
        plan.as_ref(),
    )
}
#[derive(Clone, Copy, Debug)]
struct SingleStage<'a> {
    stage: &'a str,
    work_id: &'a str,
    number: u32,
    scratch: &'a Path,
}

// Reuse only byte-identical frozen inputs when separate activities share a cell.
fn freeze_file(root: &Path, key: &str, bytes: &[u8], shared: bool) -> Result<()> {
    if shared && root.join(key).try_exists()? {
        if read(root, key, bytes.len() as u64)? != bytes {
            return Err(invalid("frozen stage inputs changed"));
        }
        Ok(())
    } else {
        put(root, key, bytes)
    }
}

// Windows headroom varies between activities. Reuse the default frozen by
// the first stage. The complete matrix must still match in freeze_file, and
// job admission checks the ceiling against current headroom on every launch.
fn cell_memory(o: &RunOptions<'_>, out: &Path, shared: bool) -> Result<u64> {
    if let Some(bytes) = o.memory_bytes {
        return Ok(bytes);
    }
    if shared && out.join("matrix.json").try_exists()? {
        let limits = o.limits.json;
        let bytes = read(out, "matrix.json", limits.max_bytes as u64)?;
        return critx_wire::parse_bounded_json(&bytes, limits)?
            .get("memory_bytes")
            .and_then(serde_json::Value::as_u64)
            .filter(|n| (1..=stage::DEFAULT_MEMORY).contains(n))
            .ok_or_else(|| invalid("invalid frozen memory ceiling"));
    }
    #[cfg(test)]
    let default_memory = o.default_memory;
    #[cfg(not(test))]
    let default_memory = stage::default_memory;
    Ok(default_memory())
}

#[cfg(feature = "engine")]
pub(crate) fn run_single(
    suite: &Suite,
    options: &RunOptions<'_>,
    plan: Option<&crate::basis::PlanBasis>,
    stage: &str,
    work_id: &str,
    number: u32,
    root: &Path,
) -> Result<Report> {
    let out = root.join("evidence");
    // Keep the shared build tree and Cargo home out of the evidence inventory
    // when the caller provides a private scratch root for the whole cell.
    let staging = options.scratch.map(|path| path.join(work_id));
    let scratch = std::path::absolute(staging.as_deref().unwrap_or(root))?.join("scratch");
    fs::create_dir_all(&scratch)?;
    let opts = RunOptions {
        output: &out,
        single: Some(SingleStage {
            stage,
            work_id,
            number,
            scratch: &scratch,
        }),
        ..options.clone()
    };
    let mut local = Local {
        seen: std::collections::BTreeSet::new(),
        launch: options.launch.unwrap_or(stage::launch),
    };
    execute_dispatch(suite, &opts, None, &mut local, options.output, plan)
}

fn restore_members(
    out: &Path,
    attempt: &str,
    members: &str,
    l: &Limits,
    with_sink: bool,
    cell: &str,
) -> Result<(critx_wire::Bytes, critx_wire::RecordRef)> {
    let (producer, role) = members
        .split_once('/')
        .ok_or_else(|| invalid("stage/output required"))?;
    let key = format!("{attempt}-{producer}.json");
    let raw = read(out, &key, l.json.max_bytes as u64)?;
    let p::Record::Run(run) = p::decode(p::Run::FORMAT, &raw, l)? else {
        return Err(invalid("producer run required"));
    };
    let expected = if with_sink {
        format!("stage-outputs/{cell}/{producer}/{role}")
    } else {
        format!("{attempt}-{members}")
    };
    let output = run
        .outputs
        .iter()
        .find(|b| b.key.as_str() == expected)
        .ok_or_else(|| crate::needed(&expected))?;
    if run.outcome != p::Outcome::Completed
        || binding(&expected, &read(out, &expected, output.byte_len)?)? != *output
    {
        return Err(invalid("changed or incomplete producer output"));
    }
    Ok((output.clone(), reference(&key, &raw, p::Run::FORMAT)?))
}

fn execute_dispatch(
    s: &Suite,
    o: &RunOptions<'_>,
    manifest: Option<&[u8]>,
    dispatch: &mut impl Dispatch,
    evidence_root: &Path,
    plan: Option<&crate::basis::PlanBasis>,
) -> Result<Report> {
    let replay = o.replay;
    let id = &s.id;
    if !s.targets.iter().any(|v| v == HOST) {
        return Err(crate::refusal(
            "unsupported_target",
            HOST,
            "/target",
            "run on a catalog target",
        ));
    }
    let l = &o.limits;
    let mut base = Files::new();
    let cell = catalog::cell_id(s, HOST);
    if o.cells.is_some_and(|ids| !ids.contains(&cell)) {
        return Err(invalid("suite not in frozen cells"));
    }
    let basis = crate::basis::resolve(o, plan, &mut base)?;
    let out = std::path::absolute(o.output)?;
    let scratch_root = o
        .scratch
        .unwrap_or(out.parent().ok_or_else(|| invalid("evidence parent"))?);
    let canonical_root = scratch_root.canonicalize()?;
    let stages = s
        .stages
        .iter()
        .map(|st| catalog::tool(st))
        .collect::<Result<Vec<_>>>()?;
    let uses_cargo = stages.iter().any(|t| t.executable == "cargo");
    let scratch = tempfile::Builder::new()
        .prefix("local-")
        .tempdir_in(&canonical_root)?;
    let work_id = scratch
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("attempt identity"))?;
    let given_attempt = std::path::absolute(scratch_root)?.join(work_id);
    let work_id = o.single.map_or(work_id, |one| one.work_id);
    let shared = o.single.is_some();
    let work = scratch.path().join("workspace");
    fs::create_dir(&work)?;
    let nested = o.workspace.join(&s.workspace);
    let root = if nested.is_dir() {
        nested.as_path()
    } else {
        o.workspace
    };
    let selection_mode = if replay.is_some() {
        "package"
    } else {
        source_selection(root)?
    };
    let mut provider_modes = BTreeMap::new();
    let mut source_entries = Vec::new();
    let mut workspace = false;
    let mut overlay_omissions = Vec::new();
    let mut linked_patches = Vec::new();
    let mut excluded_home = BTreeMap::new();
    // Cargo discovers configuration above the copied workspace, even with --config.
    // Name these omissions rather than exporting an operator's possibly private config.
    if uses_cargo {
        // The per-attempt CARGO_HOME contains a registry link only. A home config can
        // still be read by ancestor discovery when the scratch directory is under HOME.
        let home_config = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".cargo")));
        if let Some(home) = home_config {
            for name in ["config", "config.toml"] {
                if home.join(name).try_exists()? {
                    let config = home.join(name).canonicalize()?;
                    if scratch.path().ancestors().any(|p| {
                        p.join(".cargo")
                            .join(name)
                            .canonicalize()
                            .is_ok_and(|p| p == config)
                    }) {
                        continue;
                    }
                    excluded_home.insert(
                        format!("user_cargo_{name}"),
                        "excluded: isolated CARGO_HOME".to_owned(),
                    );
                }
            }
        }
    }
    for t in &stages {
        for selector in t.inputs.values() {
            if selector == "workspace" {
                workspace = true;
            } else if selector == crate::cargo_config::SELECTOR {
                // Listed for each stage when it runs, not read from the workspace.
            } else if basis.plan.is_some() || !base.contains_key(selector) {
                if replay.is_none() {
                    require_source(root, selector, l)?;
                }
                base.insert(
                    selector.clone(),
                    read(root, selector, l.json.max_bytes as u64)?,
                );
            }
        }
    }
    // List before creating evidence. Scratch may be beside evidence inside the workspace.
    let evidence_root = std::path::absolute(evidence_root)?;
    let selected_config = o.cargo_config.map(Path::canonicalize).transpose()?;
    let mut exclude = vec![evidence_root.as_path(), scratch.path()];
    exclude.extend(selected_config.as_deref());
    let source_names = if workspace && replay.is_none() {
        names_excluding(root, l, true, &exclude)?
    } else {
        vec![]
    };
    if shared {
        fs::create_dir_all(&out)?;
    } else {
        fs::create_dir(&out)?;
    }
    let mut left = l.artifacts.max_total_bytes;
    for k in source_names {
        let b = read(root, &k, left.min(l.artifacts.max_file_bytes))?;
        left -= b.len() as u64;
        put(&work, &k, &b)?;
        let key = format!("source/{k}");
        freeze_file(&out, &key, &b, shared)?;
        source_entries.push(binding(&key, &b)?);
    }
    if let Some(package) = replay {
        for b in &package.cargo_inputs {
            let k = b.key.as_str();
            let bytes = body(package.files, k)?;
            if let Some(path) = k.strip_prefix("source/") {
                put(&work, path, bytes)?;
                source_entries.push(b.clone());
            }
            put(&out, k, bytes)?;
        }
    }
    if workspace {
        base.insert(
            "workspace-inventory.json".into(),
            critx_wire::inventory_bytes(&source_entries, l)?,
        );
    }
    let overlay = if let Some(package) = replay.filter(|_| workspace) {
        source_entries.extend(
            package
                .cargo_inputs
                .iter()
                .filter(|b| !b.key.as_str().starts_with("source/"))
                .cloned(),
        );
        fs::create_dir_all(work.join("vendor"))?;
        Some(package.cargo_config(&work)?)
    } else if let Some(path) = o.cargo_config {
        let providers = Providers::capture(
            path,
            &work,
            l,
            left,
            l.artifacts.max_files.saturating_sub(source_entries.len()),
            &exclude,
            |k, b| freeze_file(&out, k, b, shared),
        )?;
        base.extend(providers.base);
        source_entries.extend(providers.entries);
        provider_modes = providers.modes;
        overlay_omissions = providers.omissions;
        linked_patches = providers.linked;
        Some(providers.config)
    } else {
        None
    };
    let sk = format!("suites/{id}.toml");
    base.insert(sk.clone(), catalog::entry(&sk)?.to_vec());
    base.insert("nextest.toml".into(), catalog::NEXT.to_vec());
    if let Some(bytes) = manifest {
        base.insert("verification/manifest.json".into(), bytes.into());
    }
    for st in &s.stages {
        let t = catalog::tool(st)?;
        for k in [
            format!("tools/{st}.toml"),
            format!("tools/{}.policy.json", t.policy),
        ]
        .into_iter()
        .chain(t.assets())
        .chain(t.mapping.iter().map(|m| format!("tools/{m}")))
        {
            base.insert(k.clone(), catalog::entry(&k)?.into());
        }
    }
    let catalog_pin = catalog::pin(l)?;
    base.insert(
        catalog::ENVIRONMENT.into(),
        catalog::environment_request(HOST)?,
    );
    let memory_bytes = cell_memory(o, &out, shared)?;
    let lowered_default = o.memory_bytes.is_none() && memory_bytes < stage::DEFAULT_MEMORY;
    let max_attempts = if shared { 1 } else { 3 };
    let mut freeze = json!({"catalog_sha256":catalog_pin,"cell_id":cell,"suite":s,"target":HOST,"max_attempts":max_attempts,"plan":basis.plan,"context":basis.context,"memory_bytes":memory_bytes,"deadline_ms":o.deadline.as_millis()});
    if lowered_default {
        freeze["default_memory_bytes"] = stage::DEFAULT_MEMORY.into();
    }
    base.insert(
        "matrix.json".into(),
        critx_wire::canonical_json_bytes(&freeze)?,
    );
    if shared {
        for (key, bytes) in &base {
            freeze_file(&out, key, bytes, true)?;
        }
    } else {
        materialize(&out, &base)?;
    }
    let mut inputs = base
        .iter()
        .filter(|(k, _)| {
            plan.is_none_or(|p| !p.frozen(k))
                || stages.iter().any(|t| t.inputs.values().any(|v| v == *k))
                || catalog::entry(k).is_ok()
        })
        .map(|(k, b)| binding(k, b))
        .collect::<Result<Vec<_>>>()?;
    inputs.extend(source_entries);
    drop(base);
    // A copied source file is already an input: the listing skips an unchanged copy.
    let bound_sources = inputs
        .iter()
        .filter_map(|entry| {
            entry
                .key
                .as_str()
                .strip_prefix("source/")
                .map(|rel| (rel.to_owned(), entry.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    let mut rows = Vec::new();
    let mut exit = 0;
    let first = o.single.map_or(1, |one| one.number);
    'attempt: for number in first..=o.single.map_or(3, |one| one.number) {
        let attempt = if shared || basis.plan.is_some() || replay.is_some() {
            format!("{}-a{number}", work_id.to_ascii_lowercase())
        } else {
            format!("a{number}")
        };
        let tmp = tempfile::tempdir_in(scratch.path())?;
        let attempt_dir = o.single.map_or(tmp.path(), |one| one.scratch);
        if let Some(execution_config) = &overlay {
            freeze_file(
                attempt_dir,
                ".cargo/host-overlay.toml",
                execution_config.as_bytes(),
                shared,
            )?;
            for b in inputs
                .iter()
                .filter(|b| b.key.as_str().starts_with("overlay/"))
            {
                let k = b.key.as_str();
                let bytes = read(&out, k, b.byte_len)?;
                if binding(k, &bytes)? != *b {
                    return Err(invalid("overlay capture changed"));
                }
                freeze_file(attempt_dir, k, &bytes, shared)?;
            }
        }
        let mut previous = BTreeMap::new();
        let mut producers = BTreeMap::new();
        for st in &s.stages {
            if o.single.is_some_and(|one| one.stage != st) {
                continue;
            }
            let t = catalog::tool(st)?;
            let rid = format!("{attempt}-{st}");
            let sk = format!("{rid}-selection.json");
            let mut sel = catalog::selection(s, &t, HOST)?;
            sel.inputs
                .insert("environment".into(), vec![key(catalog::ENVIRONMENT)?]);
            let mut entries = inputs.clone();
            if let Some(m) = &t.members {
                if shared {
                    let (output, run) =
                        restore_members(&out, &attempt, m, l, o.sink.is_some(), &cell)?;
                    previous.insert(m.clone(), output);
                    producers.insert(
                        m.split_once('/')
                            .ok_or_else(|| invalid("stage/output required"))?
                            .0
                            .to_owned(),
                        run,
                    );
                }
                let b: &critx_wire::Bytes = previous.get(m).ok_or_else(|| crate::needed(m))?;
                entries.push(b.clone());
                sel.expected_members = Some(vec![b.key.clone()]);
            }
            // List the Cargo configuration this stage reads from its own working directory up,
            // and bind each file outside the sources by a carried descriptor.
            let stage_cwd = work.join(t.cwd.as_deref().unwrap_or(""));
            let cargo_home = attempt_dir.join("cargo-home");
            let listed_before = if t.executable == "cargo" {
                Some(crate::cargo_config::list(
                    &stage_cwd,
                    scratch.path(),
                    &work,
                    &cargo_home,
                    &bound_sources,
                )?)
            } else {
                None
            };
            if let Some(listing) = &listed_before {
                if replay.is_some() && !(listing.files.is_empty() && listing.problems.is_empty()) {
                    return Err(invalid(
                        "package replay: Cargo would read a .cargo/config or .cargo/config.toml the package does not carry; select --out where no parent directory has one, for example under the system temporary directory",
                    ));
                }
                let mut listed_keys = Vec::new();
                for listed in &listing.files {
                    // Content-addressed: an earlier stage may have written the same descriptor.
                    match read(&out, &listed.key, l.artifacts.max_file_bytes) {
                        Ok(existing) if existing == listed.descriptor => {}
                        _ => put(&out, &listed.key, &listed.descriptor)?,
                    }
                    entries.push(binding(&listed.key, &listed.descriptor)?);
                    listed_keys.push(key(&listed.key)?);
                }
                if !listed_keys.is_empty() && t.declares_listed_configuration() {
                    sel.inputs
                        .insert(crate::cargo_config::ROLE.into(), listed_keys);
                }
            }
            put(&out, &sk, &critx_wire::canonical_json_bytes(&sel)?)?;
            let ik = format!("{rid}-inputs.json");
            let ib = critx_wire::inventory_bytes(&entries, l)?;
            put(&out, &ik, &ib)?;
            let inv = reference(&ik, &ib, INVENTORY_FORMAT)?;
            let (args, portable) = arguments(&t, s, overlay.is_some(), &out, attempt_dir)?;
            let cwd = work.join(t.cwd.as_deref().unwrap_or(""));
            let stdout = attempt_dir.join(format!("{rid}.stdout"));
            let stderr = attempt_dir.join(format!("{rid}.stderr"));
            let mut retry = false;
            let mut receipt = None;
            let mut outputs = vec![];
            let mut reason = None;
            let mut elapsed_us = None;
            let mut stage_configuration = Vec::new();
            // The file the runner wrote and passes with --config, as it is before the stage.
            let overlay_file = attempt_dir.join(".cargo/host-overlay.toml");
            let overlay_before = overlay
                .as_ref()
                .filter(|_| t.executable == "cargo")
                .and_then(|written| {
                    crate::cargo_config::written_file(
                        &overlay_file,
                        written.as_bytes(),
                        "<host-overlay>",
                    )
                });
            let mut outcome = p::Outcome::Blocked;
            let start = (|| -> Result<_> {
                let scanner = (t.executable == "{native:json-scan}")
                    .then(|| stage::helper(attempt_dir, stage::SCANNER))
                    .transpose()?;
                let executable;
                let exe = if let Some(path) = scanner.as_deref() {
                    path
                } else {
                    executable = if let Some(p) = placeholder(&t.executable, "built") {
                        built(attempt_dir, p)
                    } else {
                        stage::executable(&t.executable)?
                    };
                    &executable
                };
                let python_launcher = stage::uses_python_launcher(&t.executable, exe);
                let identity = if let Some(k) = &t.identity {
                    critx_wire::sha256_hex(catalog::entry(k)?)
                } else {
                    let digest = critx_wire::Digest::from_reader(File::open(exe)?)?;
                    critx_wire::Sha256Hex::parse(digest.as_str().trim_start_matches("sha256:"))?
                };
                let version = if t.identity.is_some() {
                    t.tool.clone()
                } else if placeholder(&t.executable, "built").is_none() {
                    stage::version(
                        exe,
                        python_launcher,
                        attempt_dir,
                        &rid,
                        memory_bytes,
                        replay.is_some(),
                    )?
                } else {
                    // A binary built by this suite is not probed with extra subject code.
                    format!("build:{}", identity.as_str())
                };
                if let Some(package) = replay {
                    package.match_tool(st, &identity, &version)?;
                }
                let stdin = t
                    .stdin
                    .as_ref()
                    .map(|k| File::open(out.join(k)))
                    .transpose()?;
                let mut config = stage::recorded_environment();
                if scanner.is_some() {
                    config.insert(
                        "scanner_binary_sha256".into(),
                        critx_wire::sha256_hex(stage::SCANNER).to_string(),
                    );
                }
                if python_launcher {
                    config.insert("python_launcher".into(), "py.exe -3".into());
                }
                config.insert("source_selection".into(), selection_mode.into());
                config.extend(provider_modes.clone());
                for n in t.argv.iter().filter_map(|a| placeholder(a, "exe")) {
                    let p = stage::executable(n)?;
                    config.insert(
                        format!("{n}_sha256"),
                        critx_wire::Digest::from_reader(File::open(&p)?)?.to_string(),
                    );
                    config.insert(
                        format!("{n}_version"),
                        stage::version(
                            &p,
                            stage::uses_python_launcher(n, &p),
                            attempt_dir,
                            n,
                            memory_bytes,
                            replay.is_some(),
                        )?,
                    );
                }
                dispatch.admit(&cell, &format!("{work_id}-{number}"), st)?;
                Ok((
                    (identity, version, config, std::time::Instant::now()),
                    dispatch.launch(Invocation {
                        exe,
                        python_launcher,
                        argv: &args,
                        cwd: &cwd,
                        scratch: attempt_dir,
                        package_replay: replay.is_some(),
                        stdin,
                        stdout: &stdout,
                        stderr: &stderr,
                        timeout: o.deadline,
                        memory_bytes,
                        max_output: l.artifacts.max_file_bytes,
                    }),
                ))
            })();
            match start {
                Ok(((digest, version, mut config, started), Ok(mut result))) => {
                    elapsed_us =
                        Some(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
                    if lowered_default {
                        result.containment.push_str(&format!(
                            "; default {} lowered by host admission",
                            stage::DEFAULT_MEMORY
                        ));
                    }
                    let mut roles = BTreeMap::new();
                    let mut report_refused = false;
                    // The kept record names a fixed category per role; the detail (a reader's
                    // message, a rejected fragment, a local file name) stays local.
                    let mut kept_omissions = Vec::new();
                    let mut details = Vec::new();
                    for (role, loc) in &t.outputs {
                        let k = if o.sink.is_some() {
                            format!("stage-outputs/{cell}/{st}/{role}")
                        } else {
                            format!("{rid}/{role}")
                        };
                        let raw = if loc.from == "stdout" {
                            read(
                                attempt_dir,
                                &format!("{rid}.stdout"),
                                l.artifacts.max_file_bytes,
                            )
                        } else {
                            read(&work, &loc.from, l.artifacts.max_file_bytes)
                        };
                        let raw = match raw {
                            Ok(raw) => raw,
                            Err(error) => {
                                kept_omissions.push(crate::omission::missing(role));
                                details.push(format!("{role}: {error}"));
                                continue;
                            }
                        };
                        // A report is bound as the tool wrote it; the discovery list keeps only
                        // its population, as before.
                        let report = if loc.dialect == "nextest-population" {
                            put(&out, &format!("{rid}/local-discovery.json"), &raw)?;
                            match crate::check::discovery_population(&raw, l) {
                                Ok(population) => population,
                                Err(error) => {
                                    kept_omissions.push(crate::omission::unreadable(role));
                                    details.push(format!(
                                        "{role}: {error}; original kept in {rid}/local-discovery.json"
                                    ));
                                    continue;
                                }
                            }
                        } else {
                            raw
                        };
                        match portable_output(
                            &report,
                            &given_attempt,
                            o.single.and_then(|one| one.scratch.parent()),
                            &k,
                        ) {
                            Ok(data) => {
                                put(&out, &k, &data)?;
                                let b = binding(&k, &data)?;
                                previous.insert(format!("{st}/{role}"), b.clone());
                                roles.insert(role.clone(), vec![b.key.clone()]);
                                outputs.push(b);
                            }
                            Err(error) => {
                                report_refused = true;
                                let local = format!("{rid}/local-{role}");
                                put(&out, &local, &report)?;
                                kept_omissions.push(crate::omission::not_portable(role));
                                details.push(format!("{role}: {error}; original kept in {local}; the run evidence is intact. Report the emitting tool's output form"));
                            }
                        }
                    }
                    // A tool whose report is a file keeps its standard output locally too.
                    if !t.outputs.values().any(|loc| loc.from == "stdout")
                        && let Ok(stdout) = read(
                            attempt_dir,
                            &format!("{rid}.stdout"),
                            l.artifacts.max_file_bytes,
                        )
                        && !stdout.is_empty()
                    {
                        keep_local(&out, &format!("{rid}/stdout"), &stdout);
                    }
                    if let Ok(b) = read(
                        attempt_dir,
                        &format!("{rid}.stderr"),
                        l.artifacts.max_file_bytes,
                    ) && !b.is_empty()
                    {
                        // A tool's standard error is not part of the record.
                        if keep_local(&out, &format!("{rid}/stderr"), &b) {
                            let name = if t.executable == "cargo" {
                                "cargo_stderr"
                            } else {
                                "stderr"
                            };
                            config.insert(name.into(), "retained locally".into());
                        }
                        #[cfg(windows)]
                        if t.executable == "cargo"
                            && String::from_utf8_lossy(&b).contains("linker `link.exe` not found")
                        {
                            let remedy = "install MSVC x64 Build Tools and the Windows SDK; see the retained compiler stderr";
                            kept_omissions.push(remedy.to_owned());
                            details.push(remedy.to_owned());
                        }
                    }
                    let observation = critx_wire::canonical_json_bytes(&json!({"observed":{
                        "target":HOST,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                        "pointer_bits":usize::BITS, "endian":if cfg!(target_endian="little") {"little"} else {"big"}
                    }}))?;
                    let env_key = format!("{rid}/environment-observation.json");
                    put(&out, &env_key, &observation)?;
                    let observed = binding(&env_key, &observation)?;
                    roles.insert("environment-observation".into(), vec![observed.key.clone()]);
                    outputs.push(observed);
                    // The containment field holds fixed categories and numbers only.
                    #[cfg(windows)]
                    if result.termination == p::Termination::Incomplete {
                        kept_omissions.push(result.containment.clone());
                        details.push(result.containment.clone());
                    }
                    // Written once every detail is known.
                    if !details.is_empty() {
                        let detail = details.join("; ");
                        keep_local(&out, &format!("{rid}/local-reason"), detail.as_bytes());
                        reason = Some(detail);
                    }
                    config.insert("containment".into(), result.containment);
                    outcome = match result.termination {
                        _ if report_refused => p::Outcome::Blocked,
                        p::Termination::Code(0) if reason.is_none() => p::Outcome::Completed,
                        p::Termination::Code(0)
                        | p::Termination::Incomplete
                        | p::Termination::Signal(_) => p::Outcome::Uncertain,
                        _ => p::Outcome::Failed,
                    };
                    if t.executable == "cargo" {
                        config.extend(excluded_home.clone());
                    }
                    if let Some(before) = &listed_before {
                        let after = crate::cargo_config::list(
                            &stage_cwd,
                            scratch.path(),
                            &work,
                            &cargo_home,
                            &bound_sources,
                        )?;
                        stage_configuration = crate::cargo_config::omissions(before, &after);
                        let overlay_after = overlay.as_ref().and_then(|written| {
                            crate::cargo_config::written_file(
                                &overlay_file,
                                written.as_bytes(),
                                "<host-overlay>",
                            )
                        });
                        for problem in overlay_before.iter().chain(overlay_after.iter()) {
                            if !stage_configuration.contains(problem) {
                                stage_configuration.push(problem.clone());
                            }
                        }
                        config.insert(
                            "cargo_configuration".into(),
                            "listed before and after the stage; files outside the sources bound by length and digest under cargo-configuration/, their bytes not carried".into(),
                        );
                    }
                    receipt = Some(p::ToolReceipt {
                        tool: p::Tool {
                            id: t.id.clone(),
                            version,
                            sha256: digest,
                        },
                        argv: portable,
                        configuration: config,
                        inputs: sel.inputs.clone(),
                        outputs: roles,
                        termination: result.termination,
                        coverage: vec![],
                        omissions: overlay_omissions
                            .iter()
                            .cloned()
                            .chain(stage_configuration.iter().cloned())
                            .chain(kept_omissions)
                            .collect(),
                    });
                }
                Ok((_, Err(e))) => {
                    retry = matches!(
                        e.kind(),
                        std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                    );
                    reason = Some(e.to_string());
                }
                Err(e) => reason = Some(e.to_string()),
            }
            let run = p::Run {
                work_id: basis.work_id.clone().unwrap_or_else(|| work_id.to_owned()),
                id: rid.clone(),
                revision: NonZeroU64::MIN,
                activity: st.clone(),
                role: t.run_role(),
                target: HOST.into(),
                inputs: inv,
                outputs,
                outcome,
                plan: basis.plan.clone(),
                context: basis
                    .context
                    .clone()
                    .map(|mut c| {
                        if matches!(o.basis, crate::Basis::Workspace) {
                            c.catalog.push(binding(
                                &sk_for_stage(st),
                                catalog::entry(&sk_for_stage(st))?,
                            )?);
                            let policy = format!("tools/{}.policy.json", t.policy);
                            c.catalog.push(binding(&policy, catalog::entry(&policy)?)?);
                        }
                        Ok::<_, crate::Error>(c)
                    })
                    .transpose()?,
                requirements: o
                    .planless
                    .filter(|w| !w.requirements.is_empty())
                    .map(|w| w.requirements.to_vec()),
                subjects: o
                    .planless
                    .filter(|w| !w.subjects.is_empty())
                    .map(|w| w.subjects.to_vec()),
                cell_id: Some(cell.clone()),
                stage_id: Some(st.clone()),
                dispatch_basis: o
                    .dispatch_basis
                    .filter(|_| t.run_role() == p::Role::Build)
                    .cloned(),
                selection: Some(sel),
                tool_receipt: receipt,
                native: t
                    .members
                    .as_deref()
                    .map(|m| {
                        let (stage, _) = m
                            .split_once('/')
                            .ok_or_else(|| invalid("stage/output required"))?;
                        Ok::<_, crate::Error>(vec![
                            producers
                                .get(stage)
                                .cloned()
                                .ok_or_else(|| crate::needed(stage))?,
                        ])
                    })
                    .transpose()?,
                observed_commits: o.observed_commits.cloned(),
            };
            let rk = format!("{rid}.json");
            let rec = p::Record::Run(Box::new(run));
            let bytes = p::encode(&rec)?;
            put(&out, &rk, &bytes)?;
            producers.insert(st.clone(), reference(&rk, &bytes, p::Run::FORMAT)?);
            // The check examines the record written here, not whatever is at its key later.
            let written = binding(&rk, &bytes)?;
            let checked =
                crate::check::check_stage(&out.join(&rk), Some(&out), l, plan, Some(&written))
                    .unwrap_or_else(|error| Report {
                        exit: 2,
                        detail: json!({"error":error.diagnostic()}),
                    });
            let (code, detail) = (checked.exit, &checked.detail);
            let refused = detail.get("error").is_some() || detail.get("refusals").is_some();
            let examination_outcome = match (refused, code) {
                (true, _) => "refused",
                (_, 0) => "pass",
                (_, 1) => "fail",
                _ => "unknown",
            };
            let issue = [detail.get("examination"), detail.get("policy")]
                .into_iter()
                .flatten()
                .filter_map(|exam| exam["obligations"].as_array())
                .flatten()
                .find(|row| row["required"] == true && row["outcome"] != "pass");
            let next = if code == 0 {
                None
            } else {
                let linked_remedy = (!linked_patches.is_empty()).then(|| {
                    format!(
                        "{} points at a symbolic link, which the runner does not follow or copy, so Cargo may not find that provider; set the patch path in the Cargo configuration to the directory the link points to and rerun.",
                        linked_patches.join(", ")
                    )
                });
                detail
                    .pointer("/error/next")
                    .or_else(|| detail.pointer("/refusals/0/next"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .or(linked_remedy)
                    .or_else(|| detail.get("next").and_then(|v| v.as_str()).map(str::to_owned))
                    .or_else(|| {
                        (!stage_configuration.is_empty())
                            .then(|| crate::cargo_config::remedy(o.scratch_option))
                    })
                    .or_else(|| {
                        Some(
                            if code == 1 {
                                "Inspect the failed obligation and correct its inputs before rerunning."
                            } else {
                                "Supply the missing stage evidence and rerun this selection."
                            }
                            .to_owned(),
                        )
                    })
            };
            put(
                &out,
                &format!("{rid}-check.json"),
                &critx_wire::canonical_json_bytes(
                    &json!({"exit":code,"outcome":examination_outcome,"next":next,"elapsed_us":elapsed_us,"detail":detail}),
                )?,
            )?;
            if !refused && let (Some(sink), p::Record::Run(run)) = (o.sink, &rec) {
                sink.stage(&out, &rk, run, &checked)?;
            }
            // The process reason, the examination's reason and a refusal stay separate fields.
            let refusal = refusal_reason(detail);
            let examination_reason = (code != 0 && refusal.is_none()).then(|| {
                let limitation = detail.get("limitation").filter(|v| v.is_string());
                let deciding = detail.pointer("/deciding_row/reason");
                // A failure is named by its row; an unknown stage by its limitation first.
                if code == 1 {
                    deciding.or(limitation)
                } else {
                    limitation.or(deciding)
                }
                .or_else(|| issue.and_then(|row| row.get("reason")))
                .and_then(|v| v.as_str())
                .unwrap_or("stage examination did not pass; see check")
                .to_owned()
            });
            let row = json!({"cell_id":cell,"attempt":attempt,"work_id":basis.work_id.as_deref().unwrap_or(work_id),"stage":st,"run":rk,"run_binding":written,"outcome":outcome,"examination_outcome":examination_outcome,"reason":reason,"examination_reason":examination_reason,"refusal":refusal,"next":next,"elapsed_us":elapsed_us,"check":detail});
            rows.push(row);
            if retry && !shared && number < 3 {
                continue 'attempt;
            }
            exit = exit.max(code);
            if outcome != p::Outcome::Completed || code == 1 {
                break 'attempt;
            }
        }
        break;
    }
    Ok(Report {
        exit,
        detail: json!({"matrix":freeze,"attempted_stages":rows,"evidence":out}),
    })
}
/// A refused examination names what is wrong and where, for example `missing_body at /native`;
/// the full diagnostic stays in the stage's `check`.
fn refusal_reason(detail: &serde_json::Value) -> Option<String> {
    let error = detail
        .get("error")
        .or_else(|| detail.pointer("/refusals/0"))?;
    let code = error.get("code").and_then(serde_json::Value::as_str)?;
    let site = ["pointer", "where"]
        .into_iter()
        .filter_map(|field| error.get(field).and_then(serde_json::Value::as_str))
        .find(|site| !site.is_empty());
    Some(
        match (
            site,
            error.get("message").and_then(serde_json::Value::as_str),
        ) {
            (Some(site), _) => format!("{code} at {site}"),
            (None, Some(message)) => format!("{code}: {message}"),
            (None, None) => code.to_owned(),
        },
    )
}
fn sk_for_stage(st: &str) -> String {
    format!("tools/{st}.toml")
}
fn placeholder<'a>(s: &'a str, kind: &str) -> Option<&'a str> {
    s.strip_prefix('{')?
        .strip_prefix(kind)?
        .strip_prefix(':')?
        .strip_suffix('}')
}
fn built(tmp: &Path, name: &str) -> PathBuf {
    tmp.join("target")
        .join(HOST)
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
fn arguments(
    t: &Tool,
    s: &Suite,
    has_overlay: bool,
    out: &Path,
    tmp: &Path,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut resolved = Vec::new();
    let mut portable = Vec::new();
    for a in &t.argv {
        match a.as_str() {
            "{common}" | "{cli-common}" => {
                let mut flags = vec![
                    "--locked".into(),
                    "--offline".into(),
                    "--target".into(),
                    HOST.into(),
                ];
                if a == "{common}" {
                    for p in &s.packages {
                        flags.extend(["-p".into(), p.clone()]);
                    }
                }
                if !s.default_features {
                    flags.push("--no-default-features".into())
                }
                if !s.features.is_empty() {
                    flags.extend(["--features".into(), s.features.join(",")]);
                }
                if has_overlay {
                    resolved.extend([
                        "--config".into(),
                        tmp.join(".cargo/host-overlay.toml")
                            .to_string_lossy()
                            .into_owned(),
                    ]);
                    portable.extend(["--config".into(), "<host-overlay>".into()])
                }
                resolved.extend(flags.clone());
                portable.extend(flags);
            }
            _ => {
                portable.push(a.clone());
                resolved.push(
                    match a.as_str() {
                        "{config}" => out.join("nextest.toml"),
                        v if placeholder(v, "tool").is_some() => {
                            out.join("tools").join(placeholder(v, "tool").unwrap())
                        }
                        v if placeholder(v, "exe").is_some() => {
                            stage::executable(placeholder(v, "exe").unwrap())?
                        }
                        v if placeholder(v, "built").is_some() => {
                            built(tmp, placeholder(v, "built").unwrap())
                        }
                        v if placeholder(v, "param").is_some() => PathBuf::from(
                            s.parameters
                                .get(placeholder(v, "param").unwrap())
                                .or_else(|| t.parameters.get(placeholder(v, "param").unwrap()))
                                .ok_or_else(|| invalid("suite parameter"))?,
                        ),
                        _ => PathBuf::from(a),
                    }
                    .to_string_lossy()
                    .into_owned(),
                )
            }
        }
    }
    Ok((resolved, portable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cert_changes_select_workflow_suites_but_not_the_reverse() -> Result<()> {
        let cert = selected(None, Some(&["critx-cert/src/lib.rs".into()]), HOST)?;
        let writer = ["critx-workflow/crates/critx-review/src/lib.rs".into()];
        let workflow = selected(None, Some(&writer), HOST)?;
        for suite in selected(None, None, HOST)? {
            let in_workflow = suite.workspace == "critx-workflow";
            assert_eq!(
                cert.iter().any(|s| s.id == suite.id),
                in_workflow || suite.workspace == "critx-cert",
                "CERT change: {}",
                suite.id
            );
            assert_eq!(
                workflow.iter().any(|s| s.id == suite.id),
                in_workflow,
                "Workflow change: {}",
                suite.id
            );
        }
        Ok(())
    }

    /// Inject only the pre-spawn admission error; the
    /// second attempt executes the installed tool and goes through CERT.
    #[test]
    fn unsupported_target_is_not_an_empty_diff() {
        for diff in [None, Some([].as_slice())] {
            let e = selected(None, diff, "unlisted").unwrap_err().diagnostic();
            assert_eq!(e["code"], "unsupported_target");
            assert_eq!(e["key"], "unlisted");
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn unconfirmed_scope_is_blocked_without_receipt() -> Result<()> {
        use std::{
            io::Write,
            os::{
                fd::AsRawFd,
                unix::net::{UnixListener, UnixStream},
            },
        };
        for authenticated in [false, true] {
            let d = tempfile::tempdir().unwrap();
            // Address the socket inside d without putting d's pathname in sockaddr_un.
            let dir = File::open(d.path())?;
            let sock = format!("/proc/self/fd/{}/scope", dir.as_raw_fd());
            let listener = UnixListener::bind(&sock).unwrap();
            listener.set_nonblocking(true).unwrap();
            let mut peer = UnixStream::connect(&sock).unwrap();
            peer.write_all(if authenticated {
                b"blocked: ceiling unavailable"
            } else {
                b"systemd scope memory.max=1 pids.max=1"
            })
            .unwrap();
            drop(peer);
            let pid = if authenticated {
                rustix::process::getpid()
            } else {
                rustix::process::Pid::INIT
            };
            let out = d.path().join("evidence");
            put(d.path(), "subject.json", b"{}").unwrap();
            let r = execute_with("json-keys", &RunOptions::new(d.path(), &out), None, |_| {
                stage::scope_exit(&listener, pid, p::Termination::Code(125))
            })
            .unwrap();
            assert_eq!(r.detail["attempted_stages"][0]["outcome"], "blocked");
            let run: serde_json::Value =
                serde_json::from_slice(&fs::read(out.join("a1-json-keys.json")).unwrap()).unwrap();
            assert!(run.get("tool_receipt").is_none());
        }
        Ok(())
    }
    #[test]
    fn never_started_interruption_keeps_both_attempts() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "subject.json", b"{}").unwrap();
        let out = d.path().join("evidence");
        let mut first = true;
        let r = execute_with("json-keys", &RunOptions::new(d.path(), &out), None, |i| {
            if std::mem::take(&mut first) {
                Err(std::io::ErrorKind::Interrupted.into())
            } else {
                stage::launch(i)
            }
        })
        .unwrap();
        assert_eq!(r.exit, 0, "{}", r.detail);
        let rows = r.detail["attempted_stages"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["outcome"], "blocked");
        assert_eq!(rows[1]["outcome"], "completed");
        for (i, launched) in [(1, false), (2, true)] {
            let original = fs::read(out.join(format!("a{i}-json-keys.json"))).unwrap();
            let p::Record::Run(run) =
                p::decode(p::Run::FORMAT, &original, &Limits::default()).unwrap()
            else {
                panic!("expected a run")
            };
            assert!(run.selection.is_some());
            assert_eq!(run.tool_receipt.is_some(), launched);
        }
    }
    type Tested = std::result::Result<(), Box<dyn std::error::Error>>;
    /// Run one stage whose tool prints `stdout` (given the attempt's name), and return the
    /// evidence directory, the stage row and the kept run record.
    fn stage_printing(
        suite: &str,
        record: &str,
        stdout: impl Fn(&str) -> String,
    ) -> std::result::Result<
        (tempfile::TempDir, u8, serde_json::Value, serde_json::Value),
        Box<dyn std::error::Error>,
    > {
        let d = tempfile::tempdir()?;
        put(d.path(), "subject.json", b"{}")?;
        fs::create_dir_all(d.path().join("regen/scripts"))?;
        let out = d.path().join("evidence");
        let r = execute_with(suite, &RunOptions::new(d.path(), &out), None, |i| {
            let attempt = i
                .scratch
                .parent()
                .and_then(Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .ok_or_else(|| std::io::Error::other("attempt name"))?;
            fs::write(i.stdout, stdout(attempt))?;
            Ok(stage::Exit {
                termination: p::Termination::Code(0),
                containment: "test".into(),
            })
        })?;
        let row = r
            .detail
            .pointer("/attempted_stages/0")
            .cloned()
            .ok_or("stage row")?;
        let kept = serde_json::from_slice(&fs::read(out.join(record))?)?;
        Ok((d, r.exit, row, kept))
    }
    fn text<'v>(value: &'v serde_json::Value, pointer: &str) -> &'v str {
        value
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    }
    /// The path guard refuses a kept identifier that names this machine: the kept record holds
    /// the fixed category only; the rejected fragment and the local file stay local.
    #[test]
    fn refused_spelling_stays_local_and_blocks_the_stage() -> Tested {
        let (d, exit, row, kept) =
            stage_printing("regen-python", "a1-python-guards.json", |attempt| {
                json!({"tests":1,"members":[format!("/another/{attempt}/file")],"cfg_absent":[],
                   "failures":0,"errors":0,"skipped":[],"complete":true})
                .to_string()
            })?;
        assert_eq!(exit, 2, "{row}");
        assert_eq!(text(&row, "/outcome"), "blocked");
        assert_eq!(
            kept.pointer("/tool_receipt/omissions"),
            Some(&json!(["output report: not portable"]))
        );
        let record = kept.to_string();
        assert!(
            !record.contains("another") && !record.contains("/local-"),
            "{record}"
        );
        // The detail is in the command's output and the local directory.
        assert!(text(&row, "/reason").contains("a1-python-guards/local-report"));
        let out = d.path().join("evidence");
        assert!(!out.join("a1-python-guards/report").exists());
        assert!(
            fs::read_to_string(out.join("a1-python-guards/local-reason"))?.contains("local-report")
        );
        assert!(
            fs::read_to_string(out.join("a1-python-guards/local-report"))?
                .contains("/another/local-")
        );
        Ok(())
    }
    /// The outputs a native Cargo suite writes; nothing else of the run is replaced.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "J-INTERFACE: the signature is the runner's launch boundary, which takes the invocation by value."
    )]
    fn fixture_stage(i: Invocation<'_>) -> std::io::Result<stage::Exit> {
        let argv = i.argv.join(" ");
        let binary = "critx-test-chain-smoke";
        let name = "tests::ordinary_unit_test";
        if argv.contains("nextest list") {
            let list = json!({"rust-suites":{binary:{"binary-id":binary,"status":"listed",
                "testcases":{name:{"filter-match":{"status":"matches"},"ignored":false,"kind":"test"}}}},
                "test-count":1});
            fs::write(i.stdout, list.to_string())?;
        } else if argv.contains("nextest run") {
            let report = i.cwd.join(".test-chain-nextest/ci/junit.xml");
            fs::create_dir_all(
                report
                    .parent()
                    .ok_or_else(|| std::io::Error::other("parent"))?,
            )?;
            fs::write(
                report,
                format!(
                    "<testsuites tests=\"1\" failures=\"0\"><testsuite name=\"{binary}\" tests=\"1\" failures=\"0\"><testcase classname=\"{binary}\" name=\"{name}\"></testcase></testsuite></testsuites>"
                ),
            )?;
        } else {
            fs::write(i.stdout, b"fixture stage\n")?;
        }
        Ok(stage::Exit {
            termination: p::Termination::Code(0),
            containment: "fixture".into(),
        })
    }
    #[cfg(feature = "engine")]
    #[test]
    fn separate_stage_activities_bind_the_same_discovery_attempt() -> Tested {
        use crate::engine::{StageAttemptId, StageExecutor};
        let d = tempfile::tempdir()?;
        for (name, bytes) in [
            (
                "Cargo.toml",
                include_bytes!("../catalog/fixtures/rust-smoke/Cargo.toml").as_slice(),
            ),
            (
                "Cargo.lock",
                include_bytes!("../catalog/fixtures/rust-smoke/Cargo.lock"),
            ),
            (
                "expected.txt",
                include_bytes!("../catalog/fixtures/rust-smoke/expected.txt"),
            ),
            (
                "src/lib.rs",
                include_bytes!("../catalog/fixtures/rust-smoke/src/lib.rs"),
            ),
        ] {
            put(&d.path().join("rust-smoke"), name, bytes)?;
        }
        let out = d.path().join("evidence");
        let mut opts = RunOptions::new(d.path(), &out);
        opts.launch = Some(fixture_stage);
        opts.default_memory = || 256 << 20;
        let executor = StageExecutor::new(opts.clone());
        let test = StageAttemptId {
            suite: "infrastructure-smoke".into(),
            stage: "test".into(),
            attempt: 1,
            intent_sha256: critx_wire::sha256_hex(b"input"),
        };
        let discover = StageAttemptId {
            stage: "discover".into(),
            ..test.clone()
        };
        assert!(executor.execute_once(&test).is_err());
        let receipt = executor.execute_once(&discover)?;
        assert_eq!(receipt.exit, 0);
        opts.default_memory = || 128 << 20;
        let executor = StageExecutor::new(opts);
        let run = executor.execute_once(&test)?;
        assert_eq!(run.exit, 0);
        assert_eq!(executor.execute_once(&test)?, run);
        Ok(())
    }

    /// The cited discovery run is examined on the bytes the test binds by digest: a record put
    /// at the same key after the producer was identified is not examined, and the test gains
    /// no credit.
    #[test]
    fn replaced_producer_at_its_key_gives_no_credit() -> Tested {
        let d = tempfile::tempdir()?;
        for (name, bytes) in [
            (
                "Cargo.toml",
                include_bytes!("../catalog/fixtures/rust-smoke/Cargo.toml").as_slice(),
            ),
            (
                "Cargo.lock",
                include_bytes!("../catalog/fixtures/rust-smoke/Cargo.lock"),
            ),
            (
                "expected.txt",
                include_bytes!("../catalog/fixtures/rust-smoke/expected.txt"),
            ),
            (
                "src/lib.rs",
                include_bytes!("../catalog/fixtures/rust-smoke/src/lib.rs"),
            ),
        ] {
            put(&d.path().join("rust-smoke"), name, bytes)?;
        }
        let out = d.path().join("evidence");
        let r = execute_with(
            "infrastructure-smoke",
            &RunOptions::new(d.path(), &out),
            None,
            fixture_stage,
        )?;
        assert_eq!(r.exit, 0, "{}", r.detail);
        // A kept pair whose cited discovery record lacks its environment-observation role.
        let passing = fs::read(out.join("a1-discover.json"))?;
        let mut failing: serde_json::Value = serde_json::from_slice(&passing)?;
        failing
            .pointer_mut("/tool_receipt/outputs")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("roles")?
            .remove("environment-observation");
        let failing = critx_wire::canonical_json_bytes(&failing)?;
        fs::write(out.join("a1-discover.json"), &failing)?;
        let mut test: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("a1-test.json"))?)?;
        test.as_object_mut().ok_or("test record")?.insert(
            "native".into(),
            json!([critx_cert::reference(
                &critx_wire::Bytes::of(critx_wire::Key::parse("a1-discover.json")?, &failing),
                "critx.run/1"
            )]),
        );
        fs::write(
            out.join("a1-test.json"),
            critx_wire::canonical_json_bytes(&test)?,
        )?;
        let limits = Limits::default();
        let check = || {
            crate::check::check_stage(&out.join("a1-test.json"), Some(&out), &limits, None, None)
        };
        assert_eq!(check()?.exit, 2);
        // Once the producer is identified, the passing record is put back at its key.
        let target = out.canonicalize()?.join("a1-discover.json");
        let swapped = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran = std::rc::Rc::clone(&swapped);
        crate::check::BEFORE_STAGE_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path: &Path| {
                if path == target && !ran.get() {
                    ran.set(fs::write(path, &passing).is_ok());
                }
            }));
        });
        let report = check();
        crate::check::BEFORE_STAGE_READ.with(|hook| *hook.borrow_mut() = None);
        let report = report?;
        assert!(
            swapped.get(),
            "the passing record was not put at the cited key"
        );
        assert_eq!(report.exit, 2, "{}", report.detail);
        assert!(
            text(&report.detail, "/limitation")
                .starts_with("the test does not cite exactly one discovery run"),
            "{}",
            report.detail
        );
        Ok(())
    }
    fn copy_records(from: &Path, to: &Path) -> std::io::Result<()> {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                fs::create_dir_all(&target)?;
                copy_records(&entry.path(), &target)?;
            } else if !entry.file_name().to_string_lossy().ends_with("-check.json") {
                fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }
    /// A new run's own check examines the record dispatch wrote: a passing run's evidence put
    /// at the same keys between the write and the check is refused, and the failed stage does
    /// not pass.
    #[test]
    fn replaced_own_record_does_not_pass() -> Tested {
        let d = tempfile::tempdir()?;
        put(d.path(), "subject.json", b"{}")?;
        let printing = |findings: &'static str| {
            move |i: Invocation<'_>| {
                fs::write(i.stdout, findings)?;
                Ok(stage::Exit {
                    termination: p::Termination::Code(0),
                    containment: "test".into(),
                })
            }
        };
        let passing = d.path().join("passing");
        let r = execute_with(
            "json-keys",
            &RunOptions::new(d.path(), &passing),
            None,
            printing("{\"findings\":[]}\n"),
        )?;
        assert_eq!(r.exit, 0, "{}", r.detail);
        let failing = d.path().join("failing");
        let target = d
            .path()
            .canonicalize()?
            .join("failing")
            .join("a1-json-keys.json");
        let swapped = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran = std::rc::Rc::clone(&swapped);
        crate::check::BEFORE_STAGE_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path: &Path| {
                if path == target && !ran.get() {
                    ran.set(copy_records(&passing, path.parent().unwrap_or(path)).is_ok());
                }
            }));
        });
        let r = execute_with(
            "json-keys",
            &RunOptions::new(d.path(), &failing),
            None,
            printing("{\"findings\":[{\"code\":\"duplicate-key\",\"count\":1}]}\n"),
        );
        crate::check::BEFORE_STAGE_READ.with(|hook| *hook.borrow_mut() = None);
        let r = r?;
        assert!(
            swapped.get(),
            "the passing evidence was not put at the failed run's keys"
        );
        let row = r.detail.pointer("/attempted_stages/0").ok_or("row")?;
        assert_ne!(r.exit, 0, "{row}");
        assert_ne!(text(row, "/examination_outcome"), "pass", "{row}");
        Ok(())
    }
    /// A failed write of the local reason never prevents the run from being recorded: an
    /// incomplete termination keeps the release branch's outcome.
    #[test]
    fn failed_local_reason_write_keeps_the_run() -> Tested {
        let d = tempfile::tempdir()?;
        put(d.path(), "subject.json", b"{}")?;
        let out = d.path().join("evidence");
        let blocked = out.join("a1-json-keys/local-reason");
        let mut options = RunOptions::new(d.path(), &out);
        options.memory_bytes = Some(128 << 20);
        let r = execute_with("json-keys", &options, None, |_| {
            // The local reason cannot be written: its key is taken by a directory.
            fs::create_dir_all(&blocked)?;
            Ok(stage::Exit {
                termination: p::Termination::Incomplete,
                containment: "test".into(),
            })
        })?;
        let row = r.detail.pointer("/attempted_stages/0").ok_or("row")?;
        assert_eq!(text(row, "/outcome"), "uncertain", "{row}");
        let kept: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("a1-json-keys.json"))?)?;
        assert_eq!(text(&kept, "/outcome"), "uncertain");
        let omissions = if cfg!(windows) {
            // An incomplete Windows job also retains its containment reason.
            json!(["output diagnostics: not produced", "test"])
        } else {
            json!(["output diagnostics: not produced"])
        };
        assert_eq!(kept.pointer("/tool_receipt/omissions"), Some(&omissions));
        assert!(blocked.is_dir());
        Ok(())
    }
    #[test]
    fn incomplete_stage_records_the_lowered_default() -> Tested {
        let d = tempfile::tempdir()?;
        put(d.path(), "subject.json", b"{}")?;
        let out = d.path().join("evidence");
        let mut options = RunOptions::new(d.path(), &out);
        options.default_memory = || 128 << 20;
        execute_with("json-keys", &options, None, |_| {
            Ok(stage::Exit {
                termination: p::Termination::Incomplete,
                containment: "test".into(),
            })
        })?;
        let matrix: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("matrix.json"))?)?;
        assert_eq!(matrix.pointer("/memory_bytes"), Some(&json!(128 << 20)));
        assert_eq!(
            matrix.pointer("/default_memory_bytes"),
            Some(&json!(8_u64 << 30))
        );
        let kept: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("a1-json-keys.json"))?)?;
        let note = "test; default 8589934592 lowered by host admission";
        assert_eq!(text(&kept, "/outcome"), "uncertain");
        assert_eq!(text(&kept, "/tool_receipt/configuration/containment"), note);
        let omissions = if cfg!(windows) {
            json!(["output diagnostics: not produced", note])
        } else {
            json!(["output diagnostics: not produced"])
        };
        assert_eq!(kept.pointer("/tool_receipt/omissions"), Some(&omissions));
        Ok(())
    }
    #[test]
    fn failed_and_uncertain_stages_are_not_retried() {
        for (termination, outcome) in [
            (p::Termination::Code(1), "failed"),
            (p::Termination::Incomplete, "uncertain"),
        ] {
            let d = tempfile::tempdir().unwrap();
            put(d.path(), "subject.json", b"{}").unwrap();
            let out = d.path().join("e");
            let mut calls = 0;
            let r = execute_with("json-keys", &RunOptions::new(d.path(), &out), None, |i| {
                calls += 1;
                fs::write(i.stdout, b"{\"findings\":[]}")?;
                Ok(stage::Exit {
                    termination: termination.clone(),
                    containment: "test".into(),
                })
            })
            .unwrap();
            assert_eq!(calls, 1);
            let rows = r.detail["attempted_stages"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["outcome"], outcome);
            assert_ne!(r.exit, 0);
        }
    }
    #[test]
    fn encoded_file_urls_hide_unix_and_drive_prefixes() {
        for (attempt, home, url) in [
            ("/work/é x/tmp", "/work/é x", "file:///work/%C3%A9%20x"),
            (
                r"C:\Users\é x\tmp",
                r"C:\Users\é x",
                "file:///C:/Users/%C3%A9%20x",
            ),
        ] {
            let text = format!("{url}/tmp/report {url}/config");
            let clean = crate::report_paths::substitute(
                "report",
                text.as_bytes(),
                [
                    (Some(Path::new(attempt)), "{attempt}"),
                    (Some(Path::new(home)), "{home}"),
                ],
            )
            .unwrap();
            let clean = String::from_utf8(clean).unwrap();
            assert!(
                clean.contains("{attempt}/report")
                    && clean.contains("{home}/config")
                    && !clean.contains("%C3%A9"),
                "{clean}"
            );
        }
    }
    #[test]
    fn registered_arguments_and_population_do_not_depend_on_stage_id() -> Result<()> {
        let suite = catalog::suite("infrastructure-smoke").unwrap();
        let mut tool = catalog::tool("test").unwrap();
        tool.id = "renamed-tests".into();
        assert_eq!(
            catalog::selection(&suite, &tool, HOST)
                .unwrap()
                .expected_members
                .unwrap(),
            [key("discover/report").unwrap()]
        );
        let mut tool = catalog::tool("python-guards")?;
        tool.id = "renamed-tests".into();
        let d = tempfile::tempdir()?;
        let (resolved, portable) = arguments(&tool, &suite, false, d.path(), d.path())?;
        assert_eq!(
            resolved.last().map(Path::new),
            Some(d.path().join("tools/python-guards.py").as_path())
        );
        assert_eq!(
            portable.last().map(String::as_str),
            Some("{tool:python-guards.py}")
        );
        Ok(())
    }
    #[test]
    fn captured_patch_or_explicit_omission_is_bound_to_the_receipt() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        fs::create_dir(&root).unwrap();
        let provider = d.path().join("provider");
        fs::create_dir(&provider).unwrap();
        put(&provider, "src/lib.rs", b"pub fn changed() {}\n").unwrap();
        let overlay = d.path().join(".cargo");
        fs::create_dir(&overlay).unwrap();
        put(
            &overlay,
            "config.toml",
            b"paths=['other']\n[source.crates-io]\nreplace-with='vendored'\n[source.vendored]\ndirectory='vendor'\n[patch.crates-io]\nprovider={path='provider'}\nabsent={path='absent'}\nremote={git='https://example.invalid/source'}\n",
        )
        .unwrap();
        let cfg = overlay.join("config.toml");
        assert!(provider_digest(&root, &cfg).is_err());
        let out = d.path().join("out");
        let mut opts = RunOptions::new(&root, &out);
        opts.cargo_config = Some(&cfg);
        let report = execute_with("clippy-fixture", &opts, None, |i| {
            fs::write(&cfg, b"# replaced")?;
            fs::write(provider.join("src/lib.rs"), b"changed after capture")?;
            let path = Path::new(&i.argv[i.argv.iter().position(|a| a == "--config").unwrap() + 1]);
            assert!(path.starts_with(i.scratch));
            let config: toml::Table = toml::from_str(&fs::read_to_string(path)?).unwrap();
            let patch = config["patch"]["crates-io"]["provider"]["path"]
                .as_str()
                .unwrap();
            assert_eq!(
                fs::read(i.scratch.join(patch).join("src/lib.rs"))?,
                b"pub fn changed() {}\n"
            );
            fs::write(i.stdout, b"{}\n")?;
            Ok(stage::Exit {
                termination: p::Termination::Code(0),
                containment: "fixture".into(),
            })
        })
        .unwrap();
        assert_ne!(report.exit, 0);
        let r: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("a1-clippy.json")).unwrap()).unwrap();
        assert_eq!(
            r["tool_receipt"]["configuration"]["source_selection"],
            "directory"
        );
        assert!(
            r["tool_receipt"]["omissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s.as_str().unwrap().contains("/absent"))
        );
        for omitted in [
            "patch.crates-io.remote",
            "paths: source not captured",
            "source.crates-io",
            "source.vendored",
        ] {
            assert!(
                r["tool_receipt"]["omissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s.as_str().unwrap().contains(omitted))
            );
        }
        let entries = critx_wire::read_inventory(
            &fs::read(out.join("a1-clippy-inputs.json")).unwrap(),
            &opts.limits,
        )
        .unwrap();
        let captured = entries
            .iter()
            .find(|b| b.key.as_str().ends_with("/provider/src/lib.rs"))
            .unwrap();
        assert_eq!(
            captured.sha256,
            critx_wire::sha256_hex(b"pub fn changed() {}\n")
        );
        assert_eq!(
            fs::read(out.join(captured.key.as_str())).unwrap(),
            b"pub fn changed() {}\n"
        );
    }
}
