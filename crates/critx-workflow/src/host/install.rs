//! `host plan`, `install`, `uninstall`, `enable` and `disable`: one
//! description of what an installation writes, one reconciliation with what
//! is already there, one record.
//!
//! Every planned target is reconciled before anything is written:
//!
//! - absent, or written by this installer's earlier installation: written;
//! - already holding exactly the planned bytes: verified and left alone;
//! - holding other bytes someone else wrote: a deviation. It is kept and
//!   reported with its mitigation; `--fix` backs it up, writes the planned
//!   bytes and records the backup so that uninstalling restores it.
//!
//! A JSON file the installation does not own receives entries beside the
//! existing ones; the earlier bytes are kept so that uninstalling an
//! untouched installation restores them exactly.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde_json::{Map, Value, json};

use super::{
    Arguments, HOST_FILE, HOST_FORMAT, Host, RECORD_FILE, RECORD_FORMAT, TOOLS, agy, claude,
    executable_in, herdr, on_path, pretty, probe, read_bounded, read_json,
    record::{
        Addition, Edit, FileEntry, Installer, Record, Registration, RequestRecord, Source, Tool,
    },
    sha256, sha256_file, substitute, substitute_json,
};

const HOST_TEMPLATE: &str = include_str!("../../assets/hosts/critx-host.json");
pub(super) const BACKUP_DIR: &str = "host-backup";
const WORKFLOW_SKILLS: [&str; 2] = ["critx", "critx-assurance"];
const MAX_SKILL_DEPTH: usize = 16;
const MAX_SKILL_ENTRIES: usize = 256;
const MAX_TOTAL_SKILL_ENTRIES: usize = 2_048;
const MAX_SKILL_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TOTAL_SKILL_BYTES: u64 = 32 * 1024 * 1024;
const PROBE_LIMIT: Duration = Duration::from_secs(10);
const OPTIONS: [&str; 8] = [
    "--host",
    "--scope",
    "--root",
    "--source-root",
    "--tools",
    "--state",
    "--critic-model",
    "--permissions",
];
const SWITCHES: [&str; 3] = ["--apply", "--fix", "--list"];
/// The parts of an installation `host enable` and `host disable` switch.
pub(super) const COMPONENTS: [&str; 3] = ["hooks", "permissions", "mcp"];

struct Request {
    hosts: Vec<Host>,
    root: PathBuf,
    tools: PathBuf,
    /// State directory relative to the root.
    state: String,
    sources: BTreeMap<String, PathBuf>,
    critic_model: String,
    /// Which permission rules join the hooks in the settings file.
    permissions: claude::Permissions,
    /// Replace deviating targets instead of keeping them.
    fix: bool,
}

impl Request {
    fn has_host(&self, host: Host) -> bool {
        self.hosts.contains(&host)
    }

    fn host_names(&self) -> Vec<String> {
        self.hosts
            .iter()
            .map(|host| host.name().to_owned())
            .collect()
    }
}

/// How a planned file relates to what is on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disposition {
    /// Nothing there: written.
    New,
    /// Written by this installer's earlier installation: replaced.
    Ours,
    /// Already the planned bytes, written by someone else: verified, left alone.
    Present,
    /// Other bytes, written by someone else: kept, or replaced under `--fix`.
    Differs,
}

struct PlannedFile {
    path: String,
    bytes: Arc<[u8]>,
    origin: String,
    disposition: Disposition,
}

struct PlannedEdit {
    path: String,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    added: Vec<Addition>,
    /// Wanted entries the file already holds.
    present: usize,
}

/// Something already there that differs from the plan, and what resolves it.
struct Deviation {
    target: String,
    found: String,
    planned: String,
    /// What `--fix` does, when it resolves this deviation.
    fix: Option<String>,
    /// What the owner can do instead.
    otherwise: String,
}

struct Planned {
    files: Vec<PlannedFile>,
    edits: Vec<PlannedEdit>,
    tools: Vec<Tool>,
    sources: Vec<Source>,
    registrations: Vec<Registration>,
    skipped: Vec<String>,
    /// Targets nothing can be written to; they stop the installation.
    refusals: Vec<String>,
    deviations: Vec<Deviation>,
    /// Facts worth knowing that need no decision.
    notes: Vec<String>,
    /// Every settings entry the widest permission choice would add here, so a
    /// plan can show what each choice writes and what it leaves.
    settings_entries: Vec<Addition>,
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
    (!relative.is_empty()).then_some(relative)
}

fn request(args: &Arguments) -> Result<Request, String> {
    let mut hosts = Vec::new();
    for raw in args.all("--host") {
        let host = Host::parse(raw)?;
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if hosts.is_empty() {
        return Err("name --host claude-code or --host agy".into());
    }
    // One scope in this release; another scope is one more arm here and in the templates.
    match args.one("--scope")?.unwrap_or("project") {
        "project" => {}
        other => {
            return Err(format!(
                "scope {other:?} is not offered in this release; use --scope project"
            ));
        }
    }
    let root = args.root()?;
    let tools = args.one("--tools")?.ok_or("--tools DIR is required")?;
    let tools =
        fs::canonicalize(tools).map_err(|error| format!("tools directory {tools:?}: {error}"))?;
    let mut sources = BTreeMap::new();
    for value in args.all("--source-root") {
        let (name, path) = value.split_once('=').ok_or("use --source-root NAME=PATH")?;
        if !["workflow", "cert", "regen", "guidelines"].contains(&name) {
            return Err(format!(
                "source {name:?} is not one of workflow, cert, regen, guidelines"
            ));
        }
        let path =
            fs::canonicalize(path).map_err(|error| format!("source root {path:?}: {error}"))?;
        if sources.insert(name.to_owned(), path).is_some() {
            return Err(format!("source {name:?} is named twice"));
        }
    }
    let state = match args.one("--state")? {
        Some(state) => {
            let state = if Path::new(state).is_absolute() {
                PathBuf::from(state)
            } else {
                root.join(state)
            };
            relative(&root, &state).ok_or("--state must lie inside the root")?
        }
        // Beside the tools when they live in the project, otherwise the project's local output.
        None => tools
            .parent()
            .and_then(|parent| relative(&root, parent))
            .unwrap_or_else(|| ".critx/host".to_owned()),
    };
    if state.split('/').any(|part| part == ".." || part == ".") {
        return Err("--state must be a plain directory inside the root".into());
    }
    Ok(Request {
        hosts,
        root,
        tools,
        state,
        sources,
        critic_model: args.one("--critic-model")?.unwrap_or("inherit").to_owned(),
        permissions: claude::Permissions::parse(args.one("--permissions")?.unwrap_or("none"))?,
        fix: args.switch("--fix"),
    })
}

impl Request {
    fn record(&self) -> RequestRecord {
        RequestRecord {
            hosts: self.host_names(),
            tools: self.tools.display().to_string(),
            sources: self
                .sources
                .iter()
                .map(|(name, path)| (name.clone(), path.display().to_string()))
                .collect(),
            state: self.state.clone(),
            critic_model: self.critic_model.clone(),
            permissions: self.permissions.name().to_owned(),
        }
    }
}

/// The `install` arguments that reproduce a recorded installation.
fn arguments_of(root: &Path, recorded: &RequestRecord) -> Vec<String> {
    let mut args = Vec::new();
    for host in &recorded.hosts {
        args.extend(["--host".to_owned(), host.clone()]);
    }
    args.extend([
        "--root".to_owned(),
        root.display().to_string(),
        "--tools".to_owned(),
        recorded.tools.clone(),
    ]);
    for (name, path) in &recorded.sources {
        args.extend(["--source-root".to_owned(), format!("{name}={path}")]);
    }
    args.extend([
        "--state".to_owned(),
        recorded.state.clone(),
        "--critic-model".to_owned(),
        recorded.critic_model.clone(),
        "--permissions".to_owned(),
        recorded.permissions.clone(),
    ]);
    args
}

/// `HEAD` of a checkout, when `git` is present and the path is a work tree.
fn commit(path: &Path) -> Option<String> {
    let argv = ["-C", &path.display().to_string(), "rev-parse", "HEAD"].map(String::from);
    let result = probe(Path::new("git"), &argv, PROBE_LIMIT)?;
    let line = result.stdout.lines().next()?.trim().to_owned();
    (result.code == Some(0) && line.len() >= 40).then_some(line)
}

/// Digest, version and observable features of one tool, from the declarative
/// probe table. A probe is an argv; a feature is present when it exits 0.
pub(super) fn describe_tool(name: &str, path: &Path, probes: &Value) -> Result<Tool, String> {
    let (digest, bytes) = sha256_file(path)?;
    let argv = |value: &Value| -> Option<Vec<String>> {
        value.as_array().map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    };
    let version = argv(&probes[name]["version"])
        .filter(|argv| !argv.is_empty())
        .and_then(|argv| probe(path, &argv, PROBE_LIMIT))
        .filter(|result| result.code == Some(0))
        .and_then(|result| {
            result
                .stdout
                .lines()
                .next()
                .map(|line| line.trim().to_owned())
        });
    let mut features = BTreeMap::new();
    for feature in probes[name]["features"].as_array().into_iter().flatten() {
        let Some(feature_name) = feature["name"].as_str() else {
            continue;
        };
        let state = if let Some(argv) = argv(&feature["argv"]) {
            match probe(path, &argv, PROBE_LIMIT) {
                Some(result) if result.code == Some(0) => "present".to_owned(),
                Some(_) => "absent".to_owned(),
                None => "not observed: the probe did not finish".to_owned(),
            }
        } else if let Some(tool) = feature["mcp_tool"].as_str() {
            format!("see host check: MCP tool {tool}")
        } else {
            feature["note"]
                .as_str()
                .unwrap_or("not observable")
                .to_owned()
        };
        features.insert(feature_name.to_owned(), state);
    }
    Ok(Tool {
        name: name.to_owned(),
        path: path.display().to_string(),
        sha256: digest,
        bytes,
        version,
        features,
    })
}

#[derive(Default)]
struct SkillBudget {
    total_entries: usize,
    total_bytes: u64,
}

fn walk_skill(
    base: &Path,
    budget: &mut SkillBudget,
    out: &mut Vec<(String, Arc<[u8]>)>,
) -> Result<(), String> {
    let mut stack = vec![(base.to_path_buf(), 0_usize)];
    let mut skill_entries = 0_usize;
    while let Some((directory, depth)) = stack.pop() {
        let mut entries = Vec::new();
        for entry in
            fs::read_dir(&directory).map_err(|error| format!("{}: {error}", directory.display()))?
        {
            let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
            skill_entries += 1;
            budget.total_entries += 1;
            if skill_entries > MAX_SKILL_ENTRIES || budget.total_entries > MAX_TOTAL_SKILL_ENTRIES {
                return Err(format!("{} exceeds the skill entry bound", base.display()));
            }
            entries.push(entry);
        }
        entries.sort_by_key(fs::DirEntry::file_name);
        let mut subdirs = Vec::new();
        for entry in entries {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "{} is a symbolic link; a skill is copied from regular files only",
                    path.display()
                ));
            }
            if meta.is_dir() {
                if depth >= MAX_SKILL_DEPTH {
                    return Err(format!("{} exceeds the skill depth bound", path.display()));
                }
                subdirs.push((path, depth + 1));
            } else if meta.is_file() {
                let remaining = MAX_TOTAL_SKILL_BYTES.saturating_sub(budget.total_bytes);
                if meta.len() > MAX_SKILL_FILE_BYTES || meta.len() > remaining {
                    return Err(format!("{} exceeds the skill byte bound", path.display()));
                }
                let bytes = read_bounded(&path, MAX_SKILL_FILE_BYTES.min(remaining))?;
                budget.total_bytes = budget.total_bytes.saturating_add(bytes.len() as u64);
                let name = relative(base, &path)
                    .ok_or_else(|| format!("{} is not UTF-8", path.display()))?;
                out.push((name, Arc::from(bytes)));
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    Ok(())
}

fn count_extra_files(
    base: &Path,
    prefix: &str,
    planned: &BTreeSet<&str>,
    owned: &impl Fn(&str) -> bool,
) -> usize {
    let (mut count, mut seen, mut stack) = (0_usize, 0_usize, vec![(base.to_path_buf(), 0_usize)]);
    while let Some((directory, depth)) = stack.pop() {
        let Ok(read) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in read.filter_map(Result::ok) {
            seen += 1;
            if seen > MAX_TOTAL_SKILL_ENTRIES {
                return count;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() && !meta.file_type().is_symlink() && depth < MAX_SKILL_DEPTH {
                stack.push((path, depth + 1));
            } else if meta.is_file()
                && let Some(file) = relative(base, &path)
            {
                let full = format!("{prefix}/{file}");
                count += usize::from(!planned.contains(full.as_str()) && !owned(&full));
            }
        }
    }
    count
}

fn check_destination_collisions(
    files: &[(String, Arc<[u8]>, String)],
    edits: &[PlannedEdit],
    record_path: &str,
) -> Result<(), String> {
    let mut seen: BTreeMap<String, (&str, &str)> = BTreeMap::new();
    let entries = files
        .iter()
        .map(|(path, _, origin)| (path.as_str(), origin.as_str()))
        .chain(edits.iter().map(|edit| (edit.path.as_str(), "host edit")))
        .chain([(record_path, "install record")]);
    for (path, origin) in entries {
        let key = path.replace('\\', "/").to_lowercase();
        if let Some((first_path, first_origin)) = seen.insert(key, (path, origin)) {
            return Err(format!(
                "planned destination collision: {first_path} ({first_origin}) and {path} ({origin}); nothing was written"
            ));
        }
    }
    for (key, &(path, origin)) in &seen {
        let mut prefix = key.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if let Some(&(ancestor_path, ancestor_origin)) = seen.get(parent) {
                return Err(format!(
                    "planned destination collision: {ancestor_path} ({ancestor_origin}) and {path} ({origin}); nothing was written"
                ));
            }
            prefix = parent;
        }
    }
    Ok(())
}

/// Skill directories of the named sources: name, source name, directory.
fn skill_sources(
    request: &Request,
    budget: &mut SkillBudget,
) -> Result<Vec<(String, String, String)>, String> {
    let mut skills = Vec::new();
    if let Some(workflow) = request.sources.get("workflow") {
        for name in WORKFLOW_SKILLS {
            let directory = format!("skills/{name}");
            if !destination(workflow, &directory)?
                .join("SKILL.md")
                .is_file()
            {
                return Err(format!(
                    "workflow source has no {directory}/SKILL.md; restore the complete Workflow source"
                ));
            }
            skills.push((name.to_owned(), "workflow".to_owned(), directory));
        }
    }
    for source in ["cert", "regen", "guidelines"] {
        let Some(root) = request.sources.get(source) else {
            continue;
        };
        let skills_dir = root.join("skills");
        let entries = match fs::read_dir(&skills_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "{source} skills directory {}: {error}",
                    skills_dir.display()
                ));
            }
        };
        let mut names = Vec::new();
        let mut scanned = 0_usize;
        for entry in entries {
            let entry = entry.map_err(|error| {
                format!(
                    "{source} skills directory {}: {error}",
                    skills_dir.display()
                )
            })?;
            scanned += 1;
            budget.total_entries += 1;
            if scanned > MAX_SKILL_ENTRIES || budget.total_entries > MAX_TOTAL_SKILL_ENTRIES {
                return Err(format!(
                    "{source} skills directory {} exceeds the skill entry bound",
                    skills_dir.display()
                ));
            }
            let ft = entry.file_type().map_err(|error| {
                format!(
                    "{source} skills directory {}: {error}",
                    skills_dir.display()
                )
            })?;
            if !ft.is_dir() && !ft.is_symlink() {
                continue;
            }
            let marker = entry.path().join("SKILL.md");
            match fs::metadata(&marker) {
                Ok(meta) if meta.is_file() => {
                    let name = entry.file_name().into_string().map_err(|raw| {
                        format!(
                            "{source} skills directory {} contains a non-UTF-8 entry: {}",
                            skills_dir.display(),
                            raw.to_string_lossy()
                        )
                    })?;
                    names.push(name);
                }
                Ok(_) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(err) => {
                    return Err(format!("{source} skill marker {}: {err}", marker.display()));
                }
            }
        }
        names.sort();
        skills.extend(
            names
                .into_iter()
                .map(|name| (name.clone(), source.to_owned(), format!("skills/{name}"))),
        );
    }
    let mut seen = BTreeSet::new();
    match skills
        .iter()
        .find(|(name, _, _)| !seen.insert(name.clone()))
    {
        Some((name, _, _)) => Err(format!(
            "two sources provide a skill named {name}; remove the conflicting source"
        )),
        None => Ok(skills),
    }
}

pub(super) fn destination(root: &Path, rel: impl AsRef<Path>) -> Result<PathBuf, String> {
    crate::RepositoryRoot::open_absolute(root)
        .and_then(|r| r.resolve(rel.as_ref()))
        .map_err(|e| e.to_string())
}

/// Bind exactly the selected Workflow directories, from HEAD or a source package.
fn inventory(workflow: &Path) -> Result<BTreeMap<String, (u64, String)>, String> {
    if workflow.join(".git").exists() {
        use crate::lifecycle::git::{git, head, object};
        let load = || -> crate::lifecycle::Result<_> {
            let rev = head(workflow)?;
            let mut rows = BTreeMap::new();
            let mut remaining = MAX_TOTAL_SKILL_BYTES;
            for skill in WORKFLOW_SKILLS {
                let directory = format!("skills/{skill}");
                let tree = git(workflow, &["ls-tree", "-rzl", &rev, "--", &directory])?;
                for (index, row) in std::str::from_utf8(&tree)?
                    .split_terminator('\0')
                    .enumerate()
                {
                    if index >= MAX_SKILL_ENTRIES {
                        return Err(format!("{directory} exceeds the skill entry bound").into());
                    }
                    let (mode, name) = row.split_once('\t').ok_or("invalid skill entry")?;
                    if !mode.starts_with("100644 blob ") && !mode.starts_with("100755 blob ") {
                        return Err(format!("expected regular skill source: {name}").into());
                    }
                    let size = mode
                        .split_ascii_whitespace()
                        .next_back()
                        .ok_or("missing skill size")?
                        .parse::<u64>()?;
                    if size > MAX_SKILL_FILE_BYTES.min(remaining) {
                        return Err(format!("{name} exceeds the skill byte bound").into());
                    }
                    remaining -= size;
                    let bytes = object(workflow, &rev, &critx_wire::Key::parse(name)?)?;
                    rows.insert(name.to_owned(), (size, sha256(&bytes)));
                }
            }
            Ok(rows)
        };
        return load().map_err(|e| e.to_string());
    }
    let package = destination(workflow, "source-inventory.json")?;
    let raw = read_bounded(
        &package,
        critx_wire::Limits::default().json.max_bytes as u64,
    )?;
    critx_wire::read_inventory(&raw, &critx_wire::Limits::default())
        .map(|rows| {
            rows.into_iter()
                .filter(|b| {
                    b.key
                        .as_str()
                        .strip_prefix("skills/")
                        .and_then(|path| path.split_once('/'))
                        .is_some_and(|(skill, _)| WORKFLOW_SKILLS.contains(&skill))
                })
                .map(|b| {
                    (
                        b.key.to_string(),
                        (b.byte_len, b.sha256.to_artifact_digest().to_string()),
                    )
                })
                .collect()
        })
        .map_err(|e| e.to_string())
}

fn short(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.len() > 200 {
        format!(
            "{}…",
            &text[..text
                .char_indices()
                .nth(200)
                .map_or(text.len(), |(index, _)| index)]
        )
    } else {
        text
    }
}

struct SkillFile {
    skill: String,
    file: String,
    bytes: Arc<[u8]>,
    origin: String,
}

fn collect_skill_files(request: &Request) -> Result<Vec<SkillFile>, String> {
    let workflow = request
        .sources
        .get("workflow")
        .ok_or("--source-root workflow=PATH is required for the Workflow skills")?;
    let mut bound = inventory(workflow)?;
    let mut collected = Vec::new();
    let mut budget = SkillBudget::default();
    for (name, source, directory) in skill_sources(request, &mut budget)? {
        let base = request
            .sources
            .get(&source)
            .ok_or_else(|| format!("missing source root {source}"))?
            .join(&directory);
        let mut copied = Vec::new();
        walk_skill(&base, &mut budget, &mut copied)?;
        for (file, bytes) in copied {
            let origin = format!("{directory}/{file}");
            if source == "workflow" {
                match bound.remove(&origin) {
                    Some((size, digest))
                        if size == bytes.len() as u64 && digest == sha256(&bytes) => {}
                    Some(_) => {
                        return Err(format!("{origin} differs from the bound skill source"));
                    }
                    None => return Err(format!("{origin} is not a bound skill source")),
                }
            }
            collected.push(SkillFile {
                skill: name.clone(),
                file,
                bytes,
                origin: format!("{source}:{origin}"),
            });
        }
    }
    if let Some(missing) = bound.keys().next() {
        return Err(format!("missing bound skill source: {missing}"));
    }
    Ok(collected)
}

fn examination_root(workspace: &Path) -> Result<Option<String>, String> {
    let Some(value) = std::env::var_os("CRITX_EXAMINATION_ROOT") else {
        return Ok(None);
    };
    let path = Path::new(&value);
    let root = path
        .canonicalize()
        .map_err(|e| format!("CRITX_EXAMINATION_ROOT: {e}"))?;
    if !path.is_absolute()
        || !root.is_dir()
        || root.starts_with(workspace)
        || workspace.starts_with(&root)
    {
        return Err(
            "CRITX_EXAMINATION_ROOT must select an absolute directory disjoint from the workspace"
                .into(),
        );
    }
    root.into_os_string()
        .into_string()
        .map(Some)
        .map_err(|_path| "non-UTF8 examination root".into())
}

fn build(request: &Request, previous: Option<&Record>) -> Result<Planned, String> {
    let template: Value = serde_json::from_str(HOST_TEMPLATE).map_err(|error| error.to_string())?;
    let root_text = request.root.display().to_string();
    let mut values = BTreeMap::from([
        ("root".to_owned(), root_text.clone()),
        (
            "record".to_owned(),
            format!("{}/{RECORD_FILE}", request.state),
        ),
        ("version".to_owned(), env!("CARGO_PKG_VERSION").to_owned()),
        ("critic-model".to_owned(), request.critic_model.clone()),
    ]);
    let mut skipped = Vec::new();
    let mut notes = Vec::new();
    let mut deviations = Vec::new();
    let mut tools = Vec::new();
    for name in TOOLS {
        if let Some(path) = executable_in(&request.tools, name) {
            let tool = describe_tool(name, &path, &template["probes"])?;
            // A shell outside a session resolves the bare name through PATH.
            if let Some(first) = on_path(name)
                .filter(|first| fs::canonicalize(first).ok() != fs::canonicalize(&path).ok())
            {
                let same = sha256_file(&first).is_ok_and(|(digest, _)| digest == tool.sha256);
                notes.push(format!(
                    "PATH resolves {name} to {}{}; every installed file names {} by absolute path. In a shell, call it by that path or put {} first on PATH",
                    first.display(),
                    if same { " (the same bytes)" } else { ", another build" },
                    path.display(),
                    request.tools.display(),
                ));
            }
            tools.push(tool);
            values.insert(name.to_owned(), path.display().to_string());
        } else {
            skipped.push(format!("tool {name}: not in {}", request.tools.display()));
        }
    }
    let Some(workflow_cli) = values.get("critx-workflow").cloned() else {
        return Err(format!(
            "{} holds no critx-workflow; every host file names it",
            request.tools.display()
        ));
    };
    if request.has_host(Host::Agy) {
        values.insert(
            "root-sh".to_owned(),
            agy::shell_quote("--root", &root_text)?,
        );
        values.insert(
            "critx-workflow-sh".to_owned(),
            agy::shell_quote("critx-workflow", &workflow_cli)?,
        );
    }
    let mut sources = Vec::new();
    for (name, path) in &request.sources {
        values.insert(format!("source:{name}"), path.display().to_string());
        sources.push(Source {
            name: name.clone(),
            path: path.display().to_string(),
            commit: commit(path),
        });
    }

    if values.contains_key("critx-cert-mcp") {
        if let Some(examination) = examination_root(&request.root)? {
            values.insert("examination-root".into(), examination);
        } else {
            skipped.push("CERT file access: CRITX_EXAMINATION_ROOT is unset".into());
        }
    }

    // critx-host.json: the declarative table every other route reads.
    let filled = |value: &Value| -> Map<String, Value> {
        value
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, item)| Some((key.clone(), substitute_json(item, &values).ok()?)))
            .collect()
    };
    let mut profiles = Map::new();
    for (name, profile) in template["run"].as_object().into_iter().flatten() {
        profiles.insert(
            name.clone(),
            match substitute_json(profile, &values) {
                Ok(profile) => profile,
                Err(missing) => json!({"argv": null, "needs": format!("{missing} is not part of this installation")}),
            },
        );
    }
    let probes: Map<String, Value> = template["probes"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| values.contains_key(*name))
        .map(|(name, table)| (name.clone(), table.clone()))
        .collect();
    let claude_code = request.has_host(Host::ClaudeCode);
    let agy_host = request.has_host(Host::Agy);
    let mut recorded_servers = Map::new();
    let claude_mcp = if claude_code {
        let (servers, unregistered) = claude::mcp_servers(&values);
        recorded_servers.extend(servers.clone());
        Some((servers, unregistered))
    } else {
        None
    };
    let agy_mcp = if agy_host {
        let (servers, unregistered) = agy::mcp_servers(&values);
        recorded_servers.extend(servers.clone());
        Some((servers, unregistered))
    } else {
        None
    };
    let host = json!({
        "format": HOST_FORMAT,
        "root": values["root"],
        "state": request.state,
        "record": values["record"],
        "hosts": request.host_names(),
        "tools": filled(&template["tools"]),
        "sources": filled(&template["sources"]),
        "mcp_servers": Value::Object(recorded_servers),
        "permissions": if claude_code { json!(request.permissions.name()) } else { Value::Null },
        "probes": probes,
        "run": profiles,
    });
    let mut files: Vec<(String, Arc<[u8]>, String)> = vec![(
        HOST_FILE.to_owned(),
        Arc::from(pretty(&host)),
        "template:critx-host.json".to_owned(),
    )];
    let mut edits = Vec::new();
    let mut refusals = Vec::new();
    let registrations = Vec::new();
    let mut settings_entries = Vec::new();

    // Load and verify the selected skills once, then place them for each selected host.
    let skill_files = collect_skill_files(request)?;
    for host in &request.hosts {
        let skills_dir = host.skills_dir();
        for skill in &skill_files {
            files.push((
                format!("{skills_dir}/{}/{}", skill.skill, skill.file),
                Arc::clone(&skill.bytes),
                skill.origin.clone(),
            ));
        }
    }

    if let Some((servers, unregistered)) = claude_mcp {
        for name in &unregistered {
            let line = format!("MCP server {name}: its tool is not installed");
            if !skipped.contains(&line) {
                skipped.push(line);
            }
        }
        for (path, text, origin) in [
            (
                format!("{}/critx-status/SKILL.md", claude::SKILLS_DIR),
                claude::STATUS_SKILL,
                "template:claude-code/skills/critx-status/SKILL.md",
            ),
            (
                claude::CRITIC_PATH.to_owned(),
                claude::CRITIC_AGENT,
                "template:claude-code/agents/critx-critic.md",
            ),
        ] {
            let bytes = substitute(text, &values)
                .map_err(|missing| format!("{origin} needs {missing}"))?
                .into_bytes();
            files.push((path, Arc::from(bytes), origin.to_owned()));
        }
        let wanted = claude::settings(&values, &servers, request.permissions);
        let widest = claude::settings(&values, &servers, claude::Permissions::Full);
        if let Ok(all) = edit(&request.root, claude::SETTINGS_PATH, |document| {
            Ok((claude::add_entries(document, &widest)?, 0))
        }) {
            settings_entries = all.added;
        }
        // Another plugin that validates every edit would answer each one twice.
        let overlapping = claude::overlapping_plugins(&request.root);
        let mut plugins = Map::new();
        for (plugin, file) in &overlapping {
            if request.fix {
                plugins.insert(plugin.clone(), Value::Bool(false));
            } else {
                deviations.push(Deviation {
                    target: format!("plugin {plugin}"),
                    found: format!("enabled in {file}; its hooks also validate assurance-case edits"),
                    planned: "these hooks answer each edit once".to_owned(),
                    fix: Some(format!("disable it for this project in {} (uninstall enables it again)", claude::SETTINGS_PATH)),
                    otherwise: format!("keep both and read two answers per edit, or run: claude plugin disable {plugin} --scope project"),
                });
            }
        }
        let wanted_plugins = plugins;
        let fix = request.fix;
        let mut differing = Vec::new();
        let settings = edit(&request.root, claude::SETTINGS_PATH, |document| {
            let before = count_entries(document, &wanted);
            let mut added = claude::add_entries(document, &wanted)?;
            if !wanted_plugins.is_empty() {
                added.extend(
                    claude::add_members(document, "enabledPlugins", &wanted_plugins, true)?.0,
                );
            }
            Ok((added, before))
        });
        let mcp = edit(&request.root, claude::MCP_PATH, |document| {
            let present = document["mcpServers"].as_object().map_or(0, |map| {
                servers
                    .iter()
                    .filter(|(name, value)| map.get(*name) == Some(value))
                    .count()
            });
            let (added, found) = claude::add_members(document, "mcpServers", &servers, fix)?;
            differing = found;
            Ok((added, present))
        });
        for planned in [settings, mcp] {
            match planned {
                Ok(planned) => edits.push(planned),
                Err(reason) => refusals.push(reason),
            }
        }
        for member in differing {
            deviations.push(Deviation {
                target: format!("{} mcpServers.{}", claude::MCP_PATH, member.name),
                found: short(&member.existing),
                planned: short(&member.wanted),
                fix: Some("replace it with the planned server (uninstall restores this one)".to_owned()),
                otherwise: "keep it: sessions use the server as it is defined now; check reports the foreign definition without executing it".to_owned(),
            });
        }
        for settings in [claude::SETTINGS_PATH, claude::PROJECT_SETTINGS_PATH] {
            if let Ok(value) = read_json(&request.root.join(settings)) {
                for name in value["disabledMcpjsonServers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if servers.contains_key(name) {
                        notes.push(format!("MCP server {name} is listed in disabledMcpjsonServers of {settings}: sessions do not offer it. That is the owner's setting; remove the entry to offer it"));
                    }
                }
            }
        }
    }
    if let Some((servers, unregistered)) = agy_mcp {
        for name in &unregistered {
            let line = format!("MCP server {name}: its tool is not installed");
            if !skipped.contains(&line) {
                skipped.push(line);
            }
        }
        for (path, text, origin) in [
            (
                format!("{}/critx-status/SKILL.md", agy::SKILLS_DIR),
                agy::STATUS_SKILL,
                "template:agy/skills/critx-status/SKILL.md",
            ),
            (
                agy::CRITIC_PATH.to_owned(),
                agy::CRITIC_AGENT,
                "template:agy/agents/critx-critic/agent.md",
            ),
            (
                agy::PLUGIN_MANIFEST_PATH.to_owned(),
                agy::PLUGIN_MANIFEST,
                "template:agy/plugin.json",
            ),
        ] {
            let bytes = substitute(text, &values)
                .map_err(|missing| format!("{origin} needs {missing}"))?
                .into_bytes();
            files.push((path, Arc::from(bytes), origin.to_owned()));
        }
        let wanted_hooks = agy::hooks(&values);
        let hooks = edit(&request.root, agy::HOOKS_PATH, |document| {
            let before = count_entries(document, &wanted_hooks);
            let added = claude::add_entries(document, &wanted_hooks)?;
            Ok((added, before))
        });
        let fix = request.fix;
        let mut differing = Vec::new();
        let mcp = edit(&request.root, agy::MCP_PATH, |document| {
            let present = document
                .get("mcpServers")
                .and_then(Value::as_object)
                .map_or(0, |map| {
                    servers
                        .iter()
                        .filter(|(name, value)| map.get(*name) == Some(value))
                        .count()
                });
            let (added, found) = claude::add_members(document, "mcpServers", &servers, fix)?;
            differing = found;
            Ok((added, present))
        });
        for planned in [hooks, mcp] {
            match planned {
                Ok(planned) => edits.push(planned),
                Err(reason) => refusals.push(reason),
            }
        }
        for member in differing {
            deviations.push(Deviation {
                target: format!("{} mcpServers.{}", agy::MCP_PATH, member.name),
                found: short(&member.existing),
                planned: short(&member.wanted),
                fix: Some(
                    "replace it with the planned server (uninstall restores this one)".to_owned(),
                ),
                otherwise:
                    "keep it: sessions use the server as it is defined now; check reports the foreign definition without executing it"
                        .to_owned(),
            });
        }
        let here = crate::user_state::directory(&request.root, false).map_or_else(
            |_| String::new(),
            |directory| format!(" (here: {})", directory.display()),
        );
        notes.push(format!(
            "--host agy writes only project-local Antigravity files (never ~/.gemini). CritX Workflow keeps its per-user integrity digest for critx-host.json, which protects host run profiles, under $XDG_STATE_HOME/critx-workflow, or ~/.local/state/critx-workflow when XDG_STATE_HOME is unset (%USERPROFILE%\\.local\\state\\critx-workflow on Windows){here}; this is Workflow's own state, separate from Antigravity's ~/.gemini, and uninstall removes it"
        ));
        if !claude_code && request.permissions != claude::Permissions::None {
            notes.push(format!(
                "--permissions {} applies to project settings files; Antigravity stores tool permission presets in user settings (~/.gemini/antigravity-cli/settings.json), which host install does not modify",
                request.permissions.name()
            ));
        }
    }

    check_destination_collisions(&files, &edits, &format!("{}/{RECORD_FILE}", request.state))?;

    // Reconcile every file with what is on disk.
    let owned = |path: &str| previous.is_some_and(|record| record.owns(path));
    let mut planned_files = Vec::new();
    let mut foreign_directories = BTreeMap::<(&'static str, String), usize>::new();
    for (path, bytes, origin) in files {
        let target = destination(&request.root, &path)?;
        let disposition = if owned(&path) {
            Disposition::Ours
        } else if !target.exists() {
            Disposition::New
        } else if sha256_file(&target).is_ok_and(|(digest, _)| digest == sha256(&bytes)) {
            Disposition::Present
        } else {
            Disposition::Differs
        };
        if disposition == Disposition::Differs {
            if target.is_dir() {
                refusals.push(format!(
                    "{path} is a directory where a file is planned; move it away"
                ));
            } else if path == HOST_FILE && !request.fix {
                // Every route starts from this file; another one cannot stand beside it.
                refusals.push(format!("{HOST_FILE} exists and was not written by this installer; install --fix backs it up and replaces it"));
            } else if !request.fix {
                let (digest, size) = sha256_file(&target).unwrap_or_default();
                deviations.push(Deviation {
                    target: path.clone(),
                    found: format!("{size} bytes, {digest}"),
                    planned: format!("{} bytes, {} ({origin})", bytes.len(), sha256(&bytes)),
                    fix: Some(format!("back it up to {}/{BACKUP_DIR}/{path} and write the planned bytes (uninstall restores it)", request.state)),
                    otherwise: "keep it: the installation leaves it as it is and check reports it".to_owned(),
                });
            }
        }
        for host in &request.hosts {
            let skills_dir = host.skills_dir();
            if let Some(skill) = path
                .strip_prefix(&format!("{skills_dir}/"))
                .and_then(|rest| rest.split('/').next())
            {
                foreign_directories
                    .entry((skills_dir, skill.to_owned()))
                    .or_default();
            }
        }
        planned_files.push(PlannedFile {
            path,
            bytes,
            origin,
            disposition,
        });
    }
    // Files in a skill directory the plan does not name stay; say so once per directory.
    let planned_paths: BTreeSet<&str> = planned_files
        .iter()
        .map(|planned| planned.path.as_str())
        .collect();
    for ((skills_dir, skill), count) in &mut foreign_directories {
        let directory = request.root.join(*skills_dir).join(skill.as_str());
        if fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.is_dir()) {
            *count = count_extra_files(
                &directory,
                &format!("{skills_dir}/{skill}"),
                &planned_paths,
                &owned,
            );
        }
    }
    for ((skills_dir, skill), count) in foreign_directories
        .into_iter()
        .filter(|(_, count)| *count > 0)
    {
        notes.push(format!(
            "{skills_dir}/{skill} holds {count} file(s) the plan does not name; they stay as they are"
        ));
    }
    for path in planned_files
        .iter()
        .filter(|f| request.fix && f.disposition == Disposition::Differs)
        .map(|f| &f.path)
        .chain(
            edits
                .iter()
                .filter(|e| e.before.is_some() && !e.added.is_empty())
                .map(|e| &e.path),
        )
    {
        destination(
            &request.root,
            format!("{}/{BACKUP_DIR}/{path}", request.state),
        )?;
    }
    let record = destination(&request.root, Path::new(&request.state).join(RECORD_FILE))?;
    if record.exists() && previous.is_none() {
        refusals.push(format!(
            "{} exists and is not this installer's record; move it away",
            record.display()
        ));
    }
    Ok(Planned {
        files: planned_files,
        edits,
        tools,
        sources,
        registrations,
        skipped,
        refusals,
        deviations,
        notes,
        settings_entries,
    })
}

/// How many of the array entries in `wanted` `document` already holds.
fn count_entries(document: &Value, wanted: &Value) -> usize {
    let mut probe = document.clone();
    claude::add_entries(&mut probe, wanted).map_or(0, |added| {
        let mut all = Value::Null;
        claude::add_entries(&mut all, wanted)
            .map_or(0, |total| total.len().saturating_sub(added.len()))
    })
}

/// Plan one edit of a JSON file this installation does not own.
fn edit(
    root: &Path,
    path: &str,
    change: impl FnOnce(&mut Value) -> Result<(Vec<Addition>, usize), String>,
) -> Result<PlannedEdit, String> {
    let target = destination(root, path)?;
    let before = if target.exists() {
        Some(read_bounded(&target, 4 * 1024 * 1024)?)
    } else {
        None
    };
    let mut document = match &before {
        Some(bytes) => critx_wire::parse_unique_json(bytes).map_err(|_| format!("{path} is not JSON with unique keys; it is left as it is. Repair the file, then plan again"))?,
        None => Value::Null,
    };
    let (added, present) = change(&mut document).map_err(|reason| format!("{path}: {reason}"))?;
    Ok(PlannedEdit {
        path: path.to_owned(),
        before,
        after: pretty(&document),
        added,
        present,
    })
}

/// Per-user integrity digest binding a workspace's `critx-host.json` under
/// `$XDG_STATE_HOME/critx-workflow`, or `.local/state/critx-workflow` under
/// `HOME` (else `USERPROFILE`) when `XDG_STATE_HOME` is unset.
///
/// Kept active for both `--host claude-code` and `--host agy` so a tampered
/// workspace `critx-host.json` cannot escalate `host run` profiles. This is
/// Workflow's own user-state file (removed by `host uninstall`), never
/// Antigravity's user configuration (`~/.gemini`).
pub(super) fn user_binding(root: &Path) -> Result<PathBuf, String> {
    let dir = crate::user_state::directory(root, false)?;
    Ok(dir.join(format!(
        "host-{}.sha256",
        critx_wire::sha256_hex(root.as_os_str().as_encoded_bytes())
    )))
}

pub(super) fn installed(root: &Path) -> Result<Option<(PathBuf, Record)>, String> {
    destination(root, HOST_FILE)?;
    let Some(host) = super::host_file(root) else {
        return Ok(None);
    };
    let path = destination(
        root,
        host["record"]
            .as_str()
            .ok_or("critx-host.json names no record")?,
    )?;
    Ok(Some((path.clone(), Record::read(&path)?)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstallMode {
    Plan,
    Write,
    Apply,
}

fn describe(
    request: &Request,
    planned: &Planned,
    mode: InstallMode,
    list: bool,
) -> Result<(), String> {
    let count = |disposition: Disposition| {
        planned
            .files
            .iter()
            .filter(|file| file.disposition == disposition)
            .count()
    };
    let (new, ours, present, differs) = (
        count(Disposition::New),
        count(Disposition::Ours),
        count(Disposition::Present),
        count(Disposition::Differs),
    );
    let verb = if mode == InstallMode::Plan {
        "writes"
    } else {
        "wrote"
    };
    status_line!(
        "files  {verb} {}{}; {present} already present{}",
        new + ours + if request.fix { differs } else { 0 },
        if ours > 0 {
            format!(" ({ours} replace the earlier installation)")
        } else {
            String::new()
        },
        if differs > 0 && !request.fix {
            format!("; {differs} kept as they are")
        } else {
            String::new()
        },
    );
    for edit in &planned.edits {
        let state = match (edit.added.len(), edit.before.is_some()) {
            (0, _) => "nothing to add".to_owned(),
            (added, true) => {
                format!("+{added} beside the existing content; earlier bytes kept for uninstall")
            }
            (added, false) => format!("+{added}: new file"),
        };
        status_line!(
            "edit   {}  {state}{}",
            edit.path,
            if edit.present > 0 {
                format!("; {} already present", edit.present)
            } else {
                String::new()
            }
        );
    }
    if !planned.settings_entries.is_empty() {
        let count = |choice: claude::Permissions| {
            planned
                .settings_entries
                .iter()
                .filter(|entry| claude::Permissions::needed(&entry.pointer) <= choice)
                .count()
        };
        status_line!(
            "permissions {}  ({}: none writes {} entries, ask {}, full {})",
            request.permissions.name(),
            claude::SETTINGS_PATH,
            count(claude::Permissions::None),
            count(claude::Permissions::Ask),
            count(claude::Permissions::Full),
        );
    }
    if list {
        list_installation(request, planned)?;
    }
    describe_changes(planned, mode, list)
}

fn list_installation(request: &Request, planned: &Planned) -> Result<(), String> {
    status_line!("root   {}", request.root.display());
    status_line!("state  {}", request.state);
    status_line!("record {}/{RECORD_FILE} ({RECORD_FORMAT})", request.state);
    for file in &planned.files {
        let action = match file.disposition {
            Disposition::New | Disposition::Ours => "write  ",
            Disposition::Present => "present ",
            Disposition::Differs if request.fix => "replace ",
            Disposition::Differs => "keep   ",
        };
        status_line!(
            "{action}{}  {}  ({})",
            sha256(&file.bytes),
            file.path,
            file.origin
        );
    }
    for entry in &planned.settings_entries {
        let needed = claude::Permissions::needed(&entry.pointer);
        let value = serde_json::to_string(&entry.value).unwrap_or_default();
        if needed <= request.permissions {
            status_line!("entry  write  {}  {value}", entry.pointer.join("."));
        } else {
            let choices: Vec<&str> = claude::Permissions::ALL
                .into_iter()
                .filter(|choice| needed <= *choice)
                .map(claude::Permissions::name)
                .collect();
            status_line!(
                "entry  leave  {}  {value}  (written with --permissions {})",
                entry.pointer.join("."),
                choices.join(" or ")
            );
        }
    }
    for tool in &planned.tools {
        let features: Vec<String> = tool
            .features
            .iter()
            .map(|(name, state)| format!("{name}: {state}"))
            .collect();
        status_line!(
            "tool   {}  {}  {}  [{}]",
            tool.sha256,
            tool.path,
            tool.version.as_deref().unwrap_or("version not reported"),
            features.join("; ")
        );
    }
    for source in &planned.sources {
        status_line!(
            "source {}  {}  {}",
            source.name,
            source.path,
            source.commit.as_deref().unwrap_or("no commit reported")
        );
    }
    for skipped in &planned.skipped {
        status_line!("skip   {skipped}");
    }
    Ok(())
}

fn registration_status(registration: &Registration, mode: InstallMode) -> &'static str {
    if registration.disabled {
        "disabled"
    } else if registration.applied {
        "done"
    } else {
        match mode {
            InstallMode::Plan => "run by install --apply",
            InstallMode::Write => "not run; run it, or install --apply",
            InstallMode::Apply => "failed; inspect host registration before applying it again",
        }
    }
}

fn describe_changes(planned: &Planned, mode: InstallMode, list: bool) -> Result<(), String> {
    for registration in &planned.registrations {
        status_line!(
            "register {}  ({})",
            registration.register.join(" "),
            registration_status(registration, mode),
        );
    }
    for note in &planned.notes {
        status_line!("note   {note}");
    }
    for deviation in &planned.deviations {
        status_line!("deviation {}", deviation.target);
        status_line!("  found    {}", deviation.found);
        status_line!("  planned  {}", deviation.planned);
        if let Some(fix) = &deviation.fix {
            status_line!("  --fix    {fix}");
        }
        status_line!("  or       {}", deviation.otherwise);
    }
    if !planned.deviations.is_empty() {
        let fixable = planned
            .deviations
            .iter()
            .filter(|deviation| deviation.fix.is_some())
            .count();
        status_line!(
            "{} deviation(s) {}; {fixable} resolved by --fix",
            planned.deviations.len(),
            if mode == InstallMode::Plan {
                "would be kept as they are"
            } else {
                "kept as they are"
            },
        );
    }
    if !list {
        status_line!("--list shows every file, settings entry, tool and source.");
    }
    Ok(())
}

pub(super) fn plan(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &OPTIONS, &["--fix", "--list"])?;
    let request = request(&arguments)?;
    let previous = installed(&request.root)?;
    let planned = build(&request, previous.as_ref().map(|(_, record)| record))?;
    status_line!("critx-workflow host plan: nothing was written");
    describe(
        &request,
        &planned,
        InstallMode::Plan,
        arguments.switch("--list"),
    )?;
    if previous.is_some() {
        status_line!("note   an installation by this installer exists here; install replaces it");
    }
    for refusal in &planned.refusals {
        status_line!("refuse {refusal}");
    }
    Ok(u8::from(!planned.refusals.is_empty()))
}

pub(super) fn install(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &OPTIONS, &SWITCHES)?;
    let request = request(&arguments)?;
    let previous = installed(&request.root)?;
    let planned = build(&request, previous.as_ref().map(|(_, record)| record))?;
    if !planned.refusals.is_empty() {
        for refusal in &planned.refusals {
            crate::terminal::diagnostic(format_args!("host install: refused: {refusal}"));
        }
        return Err("nothing was written: resolve the listed targets, then install again".into());
    }
    let binding = user_binding(&request.root)?;
    let dir = binding.parent().ok_or("missing host state directory")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut planned = planned;
    // Parts the owner switched off stay off when the installation is replaced or repaired.
    let carried: Vec<&'static str> = previous
        .as_ref()
        .map(|(_, record)| {
            components(record)
                .into_iter()
                .filter(|(_, state)| *state == "disabled")
                .map(|(name, _)| name)
                .collect()
        })
        .unwrap_or_default();
    if let Some((path, record)) = &previous {
        // Replace our own earlier installation: back to the state before it, then anew.
        remove(&request.root, path, record, false)?;
        planned = build(&request, None)?;
        if !planned.refusals.is_empty() {
            return Err(format!(
                "the earlier installation was removed, and the new one is refused: {}",
                planned.refusals.join("; ")
            ));
        }
    }
    let state = destination(&request.root, &request.state)?;
    let mut directories = Vec::new();
    let mut ensure = |directory: &Path| -> Result<(), String> {
        let mut missing = Vec::new();
        let mut current = directory;
        while !current.exists() {
            missing.push(current.to_path_buf());
            current = current.parent().ok_or("target has no parent")?;
        }
        fs::create_dir_all(directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        directories.extend(
            missing
                .into_iter()
                .filter_map(|path| relative(&request.root, &path)),
        );
        Ok(())
    };
    let mut files = Vec::new();
    let mut present = Vec::new();
    for file in &planned.files {
        let target = destination(&request.root, &file.path)?;
        let entry = |backup: Option<String>| FileEntry {
            path: file.path.clone(),
            sha256: sha256(&file.bytes),
            bytes: file.bytes.len() as u64,
            origin: file.origin.clone(),
            backup,
        };
        let backup = match file.disposition {
            Disposition::Present => {
                present.push(entry(None));
                continue;
            }
            Disposition::Differs if !request.fix => continue,
            Disposition::Differs => {
                let backup = format!("{}/{BACKUP_DIR}/{}", request.state, file.path);
                let path = destination(&request.root, &backup)?;
                ensure(path.parent().ok_or("backup has no parent")?)?;
                fs::copy(&target, &path).map_err(|error| format!("{}: {error}", path.display()))?;
                Some(backup)
            }
            Disposition::New | Disposition::Ours => None,
        };
        ensure(target.parent().ok_or("target has no parent")?)?;
        fs::write(&target, &file.bytes)
            .map_err(|error| format!("{}: {error}", target.display()))?;
        files.push(entry(backup));
    }
    let mut edits = Vec::new();
    for edit in planned.edits.iter().filter(|edit| !edit.added.is_empty()) {
        let target = destination(&request.root, &edit.path)?;
        let backup = match &edit.before {
            Some(bytes) => {
                let backup = format!("{}/{BACKUP_DIR}/{}", request.state, edit.path);
                let path = destination(&request.root, &backup)?;
                ensure(path.parent().ok_or("backup has no parent")?)?;
                fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
                Some(backup)
            }
            None => None,
        };
        ensure(target.parent().ok_or("target has no parent")?)?;
        fs::write(&target, &edit.after)
            .map_err(|error| format!("{}: {error}", target.display()))?;
        edits.push(Edit {
            path: edit.path.clone(),
            existed: edit.before.is_some(),
            backup,
            before_sha256: edit.before.as_deref().map(sha256),
            after_sha256: sha256(&edit.after),
            added: edit.added.clone(),
        });
    }
    ensure(&state)?;
    directories.sort();
    directories.dedup();
    let mut record = Record {
        format: RECORD_FORMAT.to_owned(),
        installer: Installer {
            name: env!("CARGO_PKG_NAME").to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            release: "Hephaestus 0.1.0".to_owned(),
        },
        root: request.root.display().to_string(),
        scope: "project".to_owned(),
        hosts: request.host_names(),
        state: request.state.clone(),
        sources: planned.sources.clone(),
        tools: planned.tools.clone(),
        files,
        directories,
        edits,
        registrations: planned.registrations.clone(),
        present,
        request: Some(request.record()),
    };
    let record_path = destination(&request.root, Path::new(&request.state).join(RECORD_FILE))?;
    fs::write(&record_path, record.bytes())
        .map_err(|error| format!("{}: {error}", record_path.display()))?;
    let mode = if arguments.switch("--apply") {
        apply_registrations(&mut record.registrations);
        fs::write(&record_path, record.bytes())
            .map_err(|error| format!("{}: {error}", record_path.display()))?;
        planned.registrations.clone_from(&record.registrations);
        InstallMode::Apply
    } else {
        InstallMode::Write
    };
    let host_digest = record
        .files
        .iter()
        .chain(&record.present)
        .find(|f| f.path == HOST_FILE)
        .ok_or("missing installed host digest")?;
    let staged = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    fs::write(staged.path(), &host_digest.sha256).map_err(|e| e.to_string())?;
    staged.persist(binding).map_err(|e| e.to_string())?;
    for component in &carried {
        toggle(
            &[
                "--root".to_owned(),
                request.root.display().to_string(),
                (*component).to_owned(),
            ],
            false,
        )?;
    }
    status_line!(
        "critx-workflow host install: wrote {} files, verified {} present, edited {}; record {}",
        record.files.len(),
        record.present.len(),
        record.edits.len(),
        record_path.display()
    );
    describe(&request, &planned, mode, arguments.switch("--list"))?;
    let failed = mode == InstallMode::Apply
        && record
            .registrations
            .iter()
            .any(|registration| !registration.applied && !registration.disabled);
    if failed {
        crate::terminal::diagnostic(
            "host install: files installed but registration failed; check the listed host registration before applying it again",
        );
    }
    Ok(u8::from(failed))
}

fn apply_registrations(registrations: &mut [Registration]) {
    for registration in registrations.iter_mut().filter(|r| !r.disabled) {
        registration.applied = herdr::apply(&registration.register);
    }
}

/// `check --fix`: install again with the recorded arguments and `--fix`.
pub(super) fn repair(root: &Path, apply: bool) -> Result<u8, String> {
    let reinstall = "run critx-workflow host install --tools <DIR> ... with the intended --host and --source-root arguments explicitly";
    let record = match installed(root) {
        Ok(Some((_, record))) => record,
        Ok(None) => {
            return Err(format!(
                "{} holds no readable installation by this installer ({HOST_FILE} is absent or unreadable); {reinstall}",
                root.display()
            ));
        }
        Err(reason) => return Err(format!("{reason}; {reinstall}")),
    };
    let trusted = super::status::verified_host(root, &record)?;
    let recorded = record
        .request
        .ok_or("this record predates repair; run host install once with its original arguments")?;
    let trusted_tools = trusted
        .pointer("/tools/critx-workflow")
        .and_then(Value::as_str)
        .and_then(|path| Path::new(path).parent());
    let trusted_sources: BTreeMap<String, String> = trusted
        .get("sources")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect();
    if trusted_tools != Some(Path::new(&recorded.tools)) || trusted_sources != recorded.sources {
        return Err(format!(
            "the workspace record does not match this user's bound installation; {reinstall}"
        ));
    }
    let mut args = arguments_of(root, &recorded);
    args.push("--fix".to_owned());
    let applied = record
        .registrations
        .iter()
        .any(|registration| registration.applied && !registration.disabled);
    if apply || applied {
        args.push("--apply".to_owned());
    }
    install(&args)
}

/// Remove one recorded installation. A file changed since it was installed is
/// someone's work now: it stays, and the report says so.
fn remove(root: &Path, record_path: &Path, record: &Record, report: bool) -> Result<u8, String> {
    for path in record
        .files
        .iter()
        .map(|f| &f.path)
        .chain(record.edits.iter().map(|e| &e.path))
        .chain(record.files.iter().filter_map(|f| f.backup.as_ref()))
        .chain(record.edits.iter().filter_map(|e| e.backup.as_ref()))
        .chain(&record.directories)
        .chain([&record.state])
    {
        destination(root, path)?;
    }
    let mut kept = 0_u8;
    // Finish restoring the installation even when the reader stops early.
    let mut delivery = Ok(());
    let mut say = |line: String| {
        if report && delivery.is_ok() {
            delivery = crate::terminal::output(crate::terminal::line(line));
        }
    };
    for file in &record.files {
        let target = destination(root, &file.path)?;
        match sha256_file(&target) {
            Ok((digest, _)) if digest == file.sha256 => {
                if let Some(backup) = &file.backup {
                    fs::copy(destination(root, backup)?, &target)
                        .map_err(|error| format!("{}: {error}", target.display()))?;
                    let _ = fs::remove_file(destination(root, backup)?);
                    say(format!(
                        "restore {}  (the bytes it held before --fix)",
                        file.path
                    ));
                } else {
                    fs::remove_file(&target)
                        .map_err(|error| format!("{}: {error}", target.display()))?;
                    say(format!("remove {}", file.path));
                }
            }
            Ok(_) => {
                kept = 1;
                say(format!(
                    "keep   {}  (changed since installation)",
                    file.path
                ));
            }
            Err(_) => say(format!("gone   {}", file.path)),
        }
    }
    for edit in &record.edits {
        let target = destination(root, &edit.path)?;
        let untouched = sha256_file(&target).is_ok_and(|(digest, _)| digest == edit.after_sha256);
        if untouched {
            if let Some(backup) = &edit.backup {
                let bytes = read_bounded(&destination(root, backup)?, 4 * 1024 * 1024)?;
                fs::write(&target, bytes)
                    .map_err(|error| format!("{}: {error}", target.display()))?;
                say(format!("restore {}  (the exact earlier bytes)", edit.path));
            } else {
                fs::remove_file(&target)
                    .map_err(|error| format!("{}: {error}", target.display()))?;
                say(format!("remove {}", edit.path));
            }
        } else if let Ok(mut document) = read_json(&target) {
            // Changed since: take out exactly our entries and leave the rest as it now is.
            let removed = claude::remove_entries(&mut document, &edit.added);
            fs::write(&target, pretty(&document))
                .map_err(|error| format!("{}: {error}", target.display()))?;
            let enabled = edit
                .added
                .iter()
                .filter(|addition| !addition.disabled)
                .count();
            say(format!(
                "edit   {}  (changed since installation: removed {removed} of {enabled} recorded entries)",
                edit.path
            ));
        } else {
            say(format!("gone   {}", edit.path));
        }
        if let Some(backup) = &edit.backup {
            let _ = fs::remove_file(destination(root, backup)?);
        }
    }
    fs::remove_file(record_path).map_err(|error| format!("{}: {error}", record_path.display()))?;
    // Results the hook kept beside the record describe this installation only.
    let _ = fs::remove_file(destination(
        root,
        Path::new(&record.state).join(super::hook::RECEIPTS_FILE),
    )?);
    // Directories this installation created, deepest first; one that still holds something stays.
    let mut directories = record.directories.clone();
    directories.push(format!("{}/{BACKUP_DIR}", record.state));
    directories.sort_by_key(|path| std::cmp::Reverse(path.matches('/').count()));
    for _ in 0..2 {
        for directory in &directories {
            let mut current = destination(root, directory)?;
            // Backups mirror the edited paths; their emptied parents go with them.
            while current.starts_with(root.join(&record.state).join(BACKUP_DIR))
                || current == destination(root, directory)?
            {
                if fs::remove_dir(&current).is_err() {
                    break;
                }
                match current.parent() {
                    Some(parent) => current = parent.to_path_buf(),
                    None => break,
                }
            }
        }
    }
    delivery?;
    Ok(kept)
}

pub(super) fn uninstall(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &["--root"], &["--apply"])?;
    let root = arguments.root()?;
    let Some((path, record)) = installed(&root)? else {
        return Err(format!(
            "{} holds no installation by this installer ({HOST_FILE} is absent)",
            root.display()
        ));
    };
    let kept = remove(&root, &path, &record, true)?;
    let binding = user_binding(&root)?;
    if binding.exists() {
        fs::remove_file(binding).map_err(|e| e.to_string())?;
    }
    let mut failed = false;
    for registration in &record.registrations {
        let done = arguments.switch("--apply") && herdr::apply(&registration.unregister);
        failed |= arguments.switch("--apply") && !done;
        status_line!(
            "unregister {}  ({})",
            registration.unregister.join(" "),
            if done {
                "done"
            } else if arguments.switch("--apply") {
                "failed; inspect host registration before removing it manually"
            } else {
                "not run; run it to remove the registration"
            }
        );
    }
    if !record.present.is_empty() {
        status_line!(
            "kept   {} file(s) that were present before the installation",
            record.present.len()
        );
    }
    status_line!(
        "critx-workflow host uninstall: removed the installation recorded in {}",
        path.display()
    );
    Ok(kept.max(u8::from(failed)))
}

/// Which component a recorded addition belongs to.
pub(super) fn component(path: &str, addition: &Addition) -> Option<&'static str> {
    match (path, addition.pointer.first().map(String::as_str)) {
        (claude::SETTINGS_PATH, Some("hooks")) | (agy::HOOKS_PATH, Some("critx")) => Some("hooks"),
        (claude::SETTINGS_PATH, Some("permissions")) => Some("permissions"),
        (claude::MCP_PATH | agy::MCP_PATH, Some("mcpServers")) => Some("mcp"),
        _ => None,
    }
}

/// The state of each component: enabled, disabled, or absent from this installation.
pub(super) fn components(record: &Record) -> Vec<(&'static str, &'static str)> {
    COMPONENTS
        .into_iter()
        .map(|name| {
            let states: Vec<bool> = record
                .edits
                .iter()
                .flat_map(|edit| {
                    edit.added
                        .iter()
                        .filter(|a| component(&edit.path, a) == Some(name))
                        .map(|a| a.disabled)
                })
                .collect();
            let state = match (
                states.is_empty(),
                states.iter().all(|disabled| *disabled),
                states.iter().any(|disabled| *disabled),
            ) {
                (true, _, _) => "not installed",
                (false, true, _) => "disabled",
                (false, false, true) => "partly disabled",
                (false, false, false) => "enabled",
            };
            (name, state)
        })
        .collect()
}

struct StagedToggle {
    target: PathBuf,
    path: String,
    before: Option<Vec<u8>>,
    /// The existing file's access permissions; every replacement keeps them.
    permissions: Option<fs::Permissions>,
    after: Vec<u8>,
    count: usize,
}

/// Replaces one file with new bytes and given permissions; the seam the toggle
/// tests replace to fail a chosen write.
type WriteFile<'a> = &'a dyn Fn(&Path, &[u8], Option<&fs::Permissions>) -> Result<(), String>;

/// Prefix of the directory beside the record that holds the earlier bytes of
/// every file one toggle changes, until the toggle is complete.
const RECOVERY_PREFIX: &str = "host-toggle-recovery-";

/// Write `bytes` to a new file beside `target`, give it `permissions`, flush it
/// to disk and rename it over `target`.
fn write_atomic(
    target: &Path,
    bytes: &[u8],
    permissions: Option<&fs::Permissions>,
) -> Result<(), String> {
    use std::io::Write as _;

    let parent = target
        .parent()
        .ok_or_else(|| format!("{}: target has no parent directory", target.display()))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("{}: {error}", target.display()))?;
    staged
        .write_all(bytes)
        .and_then(|()| staged.flush())
        .map_err(|error| format!("{}: {error}", target.display()))?;
    if let Some(permissions) = permissions {
        staged
            .as_file()
            .set_permissions(permissions.clone())
            .map_err(|error| format!("{}: {error}", target.display()))?;
    }
    staged
        .as_file()
        .sync_all()
        .map_err(|error| format!("{}: {error}", target.display()))?;
    staged
        .persist(target)
        .map_err(|error| format!("{}: {}", target.display(), error.error))?;
    Ok(())
}

/// The permissions of an existing file a toggle replaces. A read-only file is
/// refused before anything is written, so its owner's protection stays.
fn writable_permissions(target: &Path, path: &str) -> Result<Option<fs::Permissions>, String> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.permissions().readonly() => Err(format!(
            "{path} is read-only and was left as it is; nothing was changed. Make it writable (for example chmod u+w {path}) and run the command again"
        )),
        Ok(metadata) => Ok(Some(metadata.permissions())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{path}: {error}")),
    }
}

fn prepare_toggle(
    root: &Path,
    record: &mut Record,
    name: &str,
    enable: bool,
) -> Result<Vec<StagedToggle>, String> {
    let mut staged = Vec::new();
    for edit in &mut record.edits {
        let count = edit
            .added
            .iter()
            .filter(|addition| {
                component(&edit.path, addition) == Some(name) && addition.disabled == enable
            })
            .count();
        if count == 0 {
            continue;
        }
        let target = destination(root, &edit.path)?;
        let permissions = writable_permissions(&target, &edit.path)?;
        let before = if permissions.is_some() {
            Some(read_bounded(&target, super::MAX_JSON_BYTES)?)
        } else {
            None
        };
        let untouched = before
            .as_deref()
            .is_some_and(|bytes| sha256(bytes) == edit.after_sha256);
        let mut document = match &before {
            Some(bytes) => critx_wire::parse_unique_json(bytes).map_err(|error| {
                format!("{} is not JSON with unique keys: {error}", target.display())
            })?,
            None => Value::Null,
        };
        for addition in edit.added.iter_mut().filter(|addition| {
            component(&edit.path, addition) == Some(name) && addition.disabled == enable
        }) {
            if enable {
                if let Some(key) = &addition.key {
                    let existing = addition
                        .pointer
                        .iter()
                        .try_fold(&document, |value, segment| value.get(segment))
                        .and_then(|container| container.get(key));
                    if let Some(current) = existing
                        && current != &addition.value
                        && addition.replaced.as_ref() != Some(current)
                    {
                        return Err(format!(
                            "{} {}.{key} already holds another entry; nothing was changed. Move or remove that entry before running host enable {name}",
                            edit.path,
                            addition.pointer.join(".")
                        ));
                    }
                }
                addition.disabled = false;
                claude::insert_entry(&mut document, addition)
                    .map_err(|reason| format!("{}: {reason}", edit.path))?;
            } else {
                claude::remove_entries(&mut document, std::slice::from_ref(&*addition));
                addition.disabled = true;
            }
        }
        let after = pretty(&document);
        // An untouched file stays restorable exactly; a file the owner changed keeps his changes.
        if untouched {
            edit.after_sha256 = sha256(&after);
        }
        staged.push(StagedToggle {
            target,
            path: edit.path.clone(),
            before,
            permissions,
            after,
            count,
        });
    }
    Ok(staged)
}

/// Durable copies of the earlier bytes of every file a toggle changes, in one
/// new directory beside the record, written before any target is.
struct Recovery {
    directory: PathBuf,
    copies: BTreeMap<String, PathBuf>,
}

impl Recovery {
    fn stage(root: &Path, state: &str, staged: &[StagedToggle]) -> Result<Self, String> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let relative = format!("{state}/{RECOVERY_PREFIX}{}-{stamp}", std::process::id());
        let directory = destination(root, &relative)?;
        fs::create_dir(&directory).map_err(|error| format!("{}: {error}", directory.display()))?;
        let mut recovery = Self {
            directory,
            copies: BTreeMap::new(),
        };
        let mut copy_all = || -> Result<(), String> {
            for item in staged {
                let Some(bytes) = &item.before else { continue };
                let copy = destination(root, format!("{relative}/{}", item.path))?;
                let parent = copy.parent().ok_or("recovery copy has no parent")?;
                fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
                write_atomic(&copy, bytes, item.permissions.as_ref())?;
                recovery.copies.insert(item.path.clone(), copy);
            }
            Ok(())
        };
        if let Err(error) = copy_all() {
            return Err(match recovery.discard() {
                Ok(()) => format!("{error}; nothing was changed"),
                Err(left) => format!("{error}; nothing was changed; {left}"),
            });
        }
        Ok(recovery)
    }

    fn discard(&self) -> Result<(), String> {
        fs::remove_dir_all(&self.directory).map_err(|error| {
            format!(
                "the recovery copies in {} could not be removed ({error}); they are no longer needed and may be deleted",
                self.directory.display()
            )
        })
    }
}

/// Write every staged target and then the record. When a write fails, each
/// target already written gets its earlier bytes and permissions back; a target
/// that cannot be restored keeps its recovery copy, and the error names both.
fn commit_toggle(
    root: &Path,
    staged: &[StagedToggle],
    record_path: &Path,
    record: &Record,
    write: WriteFile<'_>,
) -> Result<(), String> {
    let record_permissions = writable_permissions(record_path, &record.state)?;
    let recovery = Recovery::stage(root, &record.state, staged)?;
    let mut written: Vec<&StagedToggle> = Vec::with_capacity(staged.len());
    let mut failure = None;
    for item in staged {
        match write(&item.target, &item.after, item.permissions.as_ref()) {
            Ok(()) => written.push(item),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    if failure.is_none()
        && let Err(error) = write(record_path, &record.bytes(), record_permissions.as_ref())
    {
        failure = Some(format!("the record was not updated: {error}"));
    }
    let Some(error) = failure else {
        // Every target and the record are on disk; the copies have served their purpose.
        if let Err(left) = recovery.discard() {
            crate::terminal::diagnostic(format_args!(
                "warning: host changes saved but recovery cleanup failed; inspect retained copies: {left}"
            ));
        }
        return Ok(());
    };
    let mut unrestored = Vec::new();
    for item in written.iter().rev() {
        let restored = match &item.before {
            Some(bytes) => write(&item.target, bytes, item.permissions.as_ref()),
            None => fs::remove_file(&item.target)
                .map_err(|error| format!("{}: {error}", item.target.display())),
        };
        if let Err(reason) = restored {
            unrestored.push(match recovery.copies.get(&item.path) {
                Some(copy) => format!(
                    "{} ({reason}); its earlier bytes and permissions are kept in {}",
                    item.path,
                    copy.display()
                ),
                None => format!("{} ({reason}); it did not exist before", item.path),
            });
        }
    }
    if unrestored.is_empty() {
        let restored = "nothing was changed: every file written before the failure has its earlier bytes and permissions again";
        return Err(match recovery.discard() {
            Ok(()) => format!("{error}; {restored}"),
            Err(left) => format!("{error}; {restored}; {left}"),
        });
    }
    Err(format!(
        "{error}; restoring failed for {}: {}. The record still describes the state before this command. Put each kept copy back at its path (or remove a file that did not exist before), then run host check",
        unrestored.len(),
        unrestored.join("; ")
    ))
}

/// `host enable|disable COMPONENT`: take a component's recorded entries out of
/// the files that hold them, or put them back, and record which.
///
/// All selected host edits are prepared and validated in memory before any file
/// is written; a read-only target is refused then. The earlier bytes of every
/// target are copied beside the record first, and if any write fails before the
/// record is committed, the files already written get their earlier bytes and
/// permissions back.
pub(super) fn toggle(args: &[String], enable: bool) -> Result<u8, String> {
    let arguments = Arguments::parse(args, &["--root"], &[])?;
    let root = arguments.root()?;
    let [name] = arguments.positionals.as_slice() else {
        return Err(format!("name one component: {}", COMPONENTS.join(", ")));
    };
    if !COMPONENTS.contains(&name.as_str()) {
        return Err(format!(
            "{name:?} is not one of {}; the PostgreSQL service is switched with host service enable|disable postgres",
            COMPONENTS.join(", ")
        ));
    }
    let Some((record_path, mut next_record)) = installed(&root)? else {
        return Err(format!(
            "{} holds no installation by this installer ({HOST_FILE} is absent)",
            root.display()
        ));
    };
    let verb = if enable { "enable" } else { "disable" };
    let staged = prepare_toggle(&root, &mut next_record, name, enable)?;
    if staged.is_empty() {
        status_line!("critx-workflow host {verb} {name}: nothing to change");
        return Ok(0);
    }
    commit_toggle(&root, &staged, &record_path, &next_record, &write_atomic)?;
    let mut changed = 0;
    for item in &staged {
        changed += item.count;
        status_line!(
            "edit   {}  {verb}d {} entr{}",
            item.path,
            item.count,
            if item.count == 1 { "y" } else { "ies" }
        );
    }
    status_line!(
        "critx-workflow host {verb} {name}: {changed} change(s); a new session picks them up"
    );
    Ok(0)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CLAUDE: &str = ".claude/settings.local.json";
    const AGY: &str = ".agents/plugins/critx/hooks.json";
    const RECORD: &str = "state/host-install.json";

    #[test]
    fn disabled_registration_is_not_a_failed_attempt() -> TestResult {
        const CHILD: &str = "CRITX_TEST_REGISTRATION";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir()?;
            let tool = dir.path().join("herdr");
            fs::write(&tool, "#!/bin/sh\necho \"$1\" >> calls\nexit 1\n")?;
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "host::install::tests::disabled_registration_is_not_a_failed_attempt",
                ])
                .current_dir(dir.path())
                .env(CHILD, "1")
                .env("HERDR_BIN_PATH", tool)
                .status()?;
            assert!(status.success());
            assert_eq!(fs::read_to_string(dir.path().join("calls"))?, "enabled\n");
            return Ok(());
        }
        let registration = |name: &str, disabled| Registration {
            host: "herdr".into(),
            register: vec!["herdr".into(), name.into()],
            unregister: Vec::new(),
            applied: false,
            disabled,
        };
        let mut pair = [
            registration("disabled", true),
            registration("enabled", false),
        ];
        let [_, enabled] = &pair;
        assert!(registration_status(enabled, InstallMode::Write).starts_with("not run"));
        apply_registrations(&mut pair);
        let [disabled, attempted] = &pair;
        assert_eq!(
            registration_status(disabled, InstallMode::Apply),
            "disabled"
        );
        let failure = registration_status(attempted, InstallMode::Apply);
        assert!(failure.starts_with("failed; inspect") && !failure.contains("--apply"));
        Ok(())
    }

    /// Two host files and a record, each with its own bytes and mode, and the
    /// toggle that would replace both host files.
    struct Scene {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        staged: Vec<StagedToggle>,
        record: Record,
    }

    impl Scene {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let scratch = tempfile::tempdir()?;
            let root = scratch.path().canonicalize()?;
            let mut staged = Vec::new();
            for (path, mode) in [(CLAUDE, 0o640), (AGY, 0o600)] {
                let target = root.join(path);
                fs::create_dir_all(target.parent().ok_or("no parent")?)?;
                fs::write(&target, format!("{path} before\n"))?;
                fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
                staged.push(StagedToggle {
                    permissions: Some(fs::metadata(&target)?.permissions()),
                    target,
                    path: path.to_owned(),
                    before: Some(format!("{path} before\n").into_bytes()),
                    after: format!("{path} after\n").into_bytes(),
                    count: 1,
                });
            }
            fs::create_dir_all(root.join("state"))?;
            fs::write(root.join(RECORD), b"record before\n")?;
            fs::set_permissions(root.join(RECORD), fs::Permissions::from_mode(0o644))?;
            let record = serde_json::from_value(json!({
                "format": RECORD_FORMAT,
                "installer": {"name": "critx-workflow", "version": "0", "release": "test"},
                "root": root.display().to_string(),
                "scope": "project",
                "hosts": ["claude-code", "agy"],
                "state": "state",
                "sources": [],
                "tools": [],
                "files": [],
                "directories": [],
                "edits": [],
                "registrations": [],
            }))?;
            Ok(Self {
                _scratch: scratch,
                root,
                staged,
                record,
            })
        }

        fn commit(&self, write: WriteFile<'_>) -> Result<(), String> {
            commit_toggle(
                &self.root,
                &self.staged,
                &self.root.join(RECORD),
                &self.record,
                write,
            )
        }

        fn file(&self, path: &str) -> Result<(Vec<u8>, u32), Box<dyn std::error::Error>> {
            let target = self.root.join(path);
            Ok((
                fs::read(&target)?,
                fs::metadata(&target)?.permissions().mode() & 0o7777,
            ))
        }

        /// What the state directory holds besides the record.
        fn leftovers(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
            let mut names = Vec::new();
            for entry in fs::read_dir(self.root.join("state"))? {
                let name = entry?.file_name().to_string_lossy().into_owned();
                if name != "host-install.json" {
                    names.push(name);
                }
            }
            Ok(names)
        }
    }

    #[test]
    fn a_completed_toggle_keeps_each_files_permissions_and_leaves_no_copies() -> TestResult {
        let scene = Scene::new()?;
        scene.commit(&write_atomic)?;
        assert_eq!(
            scene.file(CLAUDE)?,
            (format!("{CLAUDE} after\n").into(), 0o640)
        );
        assert_eq!(scene.file(AGY)?, (format!("{AGY} after\n").into(), 0o600));
        assert_eq!(scene.file(RECORD)?, (scene.record.bytes(), 0o644));
        assert!(scene.leftovers()?.is_empty(), "{:?}", scene.leftovers()?);
        Ok(())
    }

    #[test]
    fn a_failed_second_host_write_restores_the_first_and_keeps_the_record() -> TestResult {
        let scene = Scene::new()?;
        let agy = scene.root.join(AGY);
        let write = |path: &Path, bytes: &[u8], permissions: Option<&fs::Permissions>| {
            if path == agy {
                return Err(format!("{}: injected failure", path.display()));
            }
            write_atomic(path, bytes, permissions)
        };
        let error = scene.commit(&write).err().ok_or("the toggle must fail")?;
        assert!(
            error.contains("injected failure") && error.contains("nothing was changed"),
            "{error}"
        );
        assert_eq!(
            scene.file(CLAUDE)?,
            (format!("{CLAUDE} before\n").into(), 0o640)
        );
        assert_eq!(scene.file(AGY)?, (format!("{AGY} before\n").into(), 0o600));
        assert_eq!(scene.file(RECORD)?, (b"record before\n".to_vec(), 0o644));
        assert!(scene.leftovers()?.is_empty(), "{:?}", scene.leftovers()?);
        Ok(())
    }

    #[test]
    fn a_failed_record_commit_restores_every_host_file() -> TestResult {
        let scene = Scene::new()?;
        let record = scene.root.join(RECORD);
        let write = |path: &Path, bytes: &[u8], permissions: Option<&fs::Permissions>| {
            if path == record {
                return Err(format!("{}: injected failure", path.display()));
            }
            write_atomic(path, bytes, permissions)
        };
        let error = scene.commit(&write).err().ok_or("the toggle must fail")?;
        assert!(
            error.contains("the record was not updated") && error.contains("nothing was changed"),
            "{error}"
        );
        assert_eq!(
            scene.file(CLAUDE)?,
            (format!("{CLAUDE} before\n").into(), 0o640)
        );
        assert_eq!(scene.file(AGY)?, (format!("{AGY} before\n").into(), 0o600));
        assert_eq!(scene.file(RECORD)?, (b"record before\n".to_vec(), 0o644));
        assert!(scene.leftovers()?.is_empty(), "{:?}", scene.leftovers()?);
        Ok(())
    }

    #[test]
    fn a_failed_restoration_names_the_file_and_keeps_its_recovery_copy() -> TestResult {
        let scene = Scene::new()?;
        let (claude, agy) = (scene.root.join(CLAUDE), scene.root.join(AGY));
        let claude_before = format!("{CLAUDE} before\n").into_bytes();
        let write = |path: &Path, bytes: &[u8], permissions: Option<&fs::Permissions>| {
            if path == agy || (path == claude && bytes == claude_before.as_slice()) {
                return Err(format!("{}: injected failure", path.display()));
            }
            write_atomic(path, bytes, permissions)
        };
        let error = scene.commit(&write).err().ok_or("the toggle must fail")?;
        let leftovers = scene.leftovers()?;
        let [directory] = leftovers.as_slice() else {
            return Err(format!("expected one recovery directory, found {leftovers:?}").into());
        };
        assert!(directory.starts_with(RECOVERY_PREFIX), "{directory}");
        let copy = scene.root.join("state").join(directory).join(CLAUDE);
        assert!(
            error.contains("restoring failed for 1")
                && error.contains(&format!("{CLAUDE} ("))
                && error.contains(&copy.display().to_string())
                && error.contains("The record still describes the state before this command"),
            "{error}"
        );
        assert_eq!(fs::read(&copy)?, claude_before);
        assert_eq!(fs::metadata(&copy)?.permissions().mode() & 0o7777, 0o640);
        // The first file holds the new bytes it could not be moved back from; the rest is as before.
        assert_eq!(
            scene.file(CLAUDE)?.0,
            format!("{CLAUDE} after\n").into_bytes()
        );
        assert_eq!(scene.file(AGY)?, (format!("{AGY} before\n").into(), 0o600));
        assert_eq!(scene.file(RECORD)?, (b"record before\n".to_vec(), 0o644));
        Ok(())
    }

    #[test]
    fn a_read_only_target_is_refused_before_anything_is_written() -> TestResult {
        let scene = Scene::new()?;
        let agy = scene.root.join(AGY);
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o444))?;
        let error = writable_permissions(&agy, AGY)
            .err()
            .ok_or("a read-only file must be refused")?;
        assert!(
            error.contains("is read-only") && error.contains("chmod u+w"),
            "{error}"
        );
        assert!(writable_permissions(&scene.root.join(CLAUDE), CLAUDE)?.is_some());
        assert!(writable_permissions(&scene.root.join("absent.json"), "absent.json")?.is_none());
        Ok(())
    }

    #[test]
    fn walk_skill_stops_reading_directory_when_entry_budget_is_exceeded() -> TestResult {
        let scratch = tempfile::tempdir()?;
        let base = scratch.path().join("wide");
        fs::create_dir(&base)?;
        std::os::unix::fs::symlink(scratch.path().join("missing"), base.join("000-link"))?;
        for i in 0..MAX_SKILL_ENTRIES + 8 {
            fs::write(base.join(format!("f{i:03}")), b"x")?;
        }
        for (start, limit) in [
            (0, MAX_SKILL_ENTRIES),
            (MAX_TOTAL_SKILL_ENTRIES - 2, MAX_TOTAL_SKILL_ENTRIES),
        ] {
            let (mut b, mut out) = (SkillBudget::default(), Vec::new());
            b.total_entries = start;
            let err = walk_skill(&base, &mut b, &mut out).err().ok_or("refuse")?;
            assert!(err.contains("entry bound") && b.total_entries == limit + 1 && out.is_empty());
        }
        Ok(())
    }
}
