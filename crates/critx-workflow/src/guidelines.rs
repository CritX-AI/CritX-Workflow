//! Update a consumer's policy lock and lint tables from a selected Guidelines checkout.
use crate::{
    RepositoryRoot,
    lifecycle::{
        Result,
        git::{git, head, object},
    },
};
use critx_wire::{Bytes, Key, Limits, inventory_bytes, sha256_hex};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table};

pub(crate) fn source_unavailable(source: &Path) -> String {
    format!(
        "cannot select guidelines checkout {}: for --from, supply an existing directory; for MCP, select a checkout beneath the attached root using a relative path without links or parent components",
        source.display()
    )
}
fn references(v: &Value, keys: &mut BTreeSet<Key>) -> Result<()> {
    match v {
        Value::String(s) => {
            keys.insert(Key::parse(s)?);
        }
        Value::Array(a) => {
            for v in a {
                references(v, keys)?;
            }
        }
        Value::Object(m) => {
            for v in m.values() {
                references(v, keys)?;
            }
        }
        _ => return Err("write indexed file names as paths".into()),
    }
    Ok(())
}
struct Policy {
    lock: Value,
    lints: String,
    justifications: Option<Vec<u8>>,
    #[cfg(feature = "graph")]
    ids: BTreeSet<String>,
}

fn regular_blobs(source: &Path, rev: &str) -> Result<BTreeSet<Key>> {
    let mut files = BTreeSet::new();
    for row in git(source, &["ls-tree", "-rz", rev])?
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
    {
        let (mode, name) = std::str::from_utf8(row)?
            .split_once('\t')
            .ok_or("invalid Git tree")?;
        if mode.starts_with("100644 blob ") || mode.starts_with("100755 blob ") {
            files.insert(Key::parse(name)?);
        }
    }
    Ok(files)
}

fn policy(
    source: &Path,
    rev: &str,
    checkout: Option<&RepositoryRoot>,
    working_tree: bool,
) -> Result<Policy> {
    let files = if working_tree {
        None
    } else {
        Some(regular_blobs(source, rev)?)
    };
    indexed_policy(rev, working_tree, |key| {
        if let Some(files) = &files {
            if !files.contains(key) {
                if key.as_str() == "guidelines.json" {
                    return Err("supply a checkout with a regular committed guidelines.json".into());
                }
                return Err(format!("guidelines index names missing or non-regular {key}; commit a regular file there").into());
            }
            if let Some(root) = checkout {
                root.resolve(Path::new(key.as_str()))?;
            }
            return object(source, rev, key);
        }
        let root = checkout.ok_or("missing working tree")?;
        crate::lifecycle::store::regular(root, key)
    })
}

fn policy_paths(
    data: &Value,
    index: Key,
    justifications_path: Option<&str>,
) -> Result<(BTreeSet<Key>, BTreeSet<Key>)> {
    let mut normative = BTreeSet::new();
    for field in [
        "/records/rules",
        "/records/justifications",
        "/records/verification",
        "/release_policy",
        "/profiles",
        "/lints",
        "/checks/policy",
        "/upstream/file",
        "/upstream/decisions",
        "/records/tailorings",
        "/tailorings",
    ] {
        if let Some(v) = data.pointer(field) {
            references(v, &mut normative)?;
        }
    }
    if let Some(path) = justifications_path {
        normative.insert(Key::parse(path)?);
    }
    let mut keys = normative.clone();
    keys.insert(index);
    for field in [
        "/records",
        "/chapters",
        "/checks",
        "/schemas",
        "/upstream/licence_file",
    ] {
        if let Some(v) = data.pointer(field) {
            references(v, &mut keys)?;
        }
    }
    Ok((keys, normative))
}

fn indexed_policy(
    rev: &str,
    working_tree: bool,
    read: impl Fn(&Key) -> Result<Vec<u8>>,
) -> Result<Policy> {
    let index = Key::parse("guidelines.json")?;
    let mut index_bytes = read(&index)?;
    let data = critx_wire::parse_bounded_json(&index_bytes, Limits::default().json)?;
    if data.get("format").and_then(Value::as_str) != Some("critx.guidelines/2") {
        return Err("unsupported guidelines format".into());
    }
    let version = data
        .get("version")
        .and_then(Value::as_str)
        .ok_or("missing policy version")?;
    let justifications_path = data
        .pointer("/records/justifications")
        .and_then(Value::as_str)
        .or_else(|| {
            data.get("records")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|s| *s == "justifications.json")
        });
    let (keys, normative) = policy_paths(&data, index.clone(), justifications_path)?;
    #[cfg(feature = "graph")]
    let mut ids = BTreeSet::new();
    #[cfg(feature = "graph")]
    let mut rules = BTreeSet::new();
    #[cfg(feature = "graph")]
    if let Some(paths) = data.pointer("/records/rules") {
        references(paths, &mut rules)?;
    }
    let mut all = Vec::new();
    let mut policy = Vec::new();
    let mut lint = None;
    let mut justifications = None;
    for key in keys {
        // Hash the very index that selected this closure, even in a mutable checkout.
        let bytes = if key == index {
            std::mem::take(&mut index_bytes)
        } else {
            read(&key)?
        };
        #[cfg(feature = "graph")]
        if (rules.contains(&key) || key.as_str() == "goals.json")
            && let Ok(value) = critx_wire::parse_bounded_json(&bytes, Limits::default().json)
        {
            collect_ids(&value, &mut ids);
        }
        let b = Bytes::of(key, &bytes);
        let s = b.key.as_str();
        if Some(s) == data.get("lints").and_then(Value::as_str) {
            lint = Some(String::from_utf8(bytes)?);
        } else if Some(s) == justifications_path {
            justifications = Some(bytes);
        }
        if normative.contains(&b.key) {
            policy.push(b.clone());
        }
        all.push(b);
    }
    let digest = |entries: &[Bytes]| -> Result<_> {
        Ok(sha256_hex(&inventory_bytes(entries, &Limits::default())?))
    };
    let mut lock = json!({"commit":rev,"version":version,"inventory_sha256":digest(&all)?,"policy_sha256":digest(&policy)?});
    if working_tree {
        lock.as_object_mut()
            .ok_or("expected lock object")?
            .insert("working_tree".into(), true.into());
    }
    Ok(Policy {
        lock,
        lints: lint.ok_or("missing lint baseline")?,
        justifications,
        #[cfg(feature = "graph")]
        ids,
    })
}

#[cfg(feature = "graph")]
pub(crate) fn collect_ids(value: &Value, ids: &mut BTreeSet<String>) {
    match value {
        Value::Array(rows) => {
            for row in rows {
                collect_ids(row, ids);
            }
        }
        Value::Object(fields) => {
            if let Some(id) = fields.get("id").and_then(Value::as_str)
                && (id.starts_with("AoU-") || id.starts_with("CX-"))
                && id.len() <= 128
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            {
                ids.insert(id.into());
            }
            for field in fields.values() {
                collect_ids(field, ids);
            }
        }
        _ => {}
    }
}

#[cfg(feature = "graph")]
pub(crate) fn locked_rules(source: &Path, lock: &[u8]) -> Result<BTreeSet<String>> {
    Ok(locked_policy(source, lock)?.ids)
}

fn locked_policy(source: &Path, lock: &[u8]) -> Result<Policy> {
    let lock = critx_wire::parse_bounded_json(lock, Limits::default().json)?;
    let rev = lock
        .get("commit")
        .and_then(Value::as_str)
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("expected a full guidelines commit in the trusted lock")?;
    let working_tree = lock.get("working_tree") == Some(&Value::Bool(true));
    let checkout = working_tree
        .then(|| RepositoryRoot::open_absolute(source))
        .transpose()?;
    if let Some(root) = &checkout {
        root.resolve(Path::new(".git"))?;
    }
    // Do not let Git discover an enclosing consumer repository for a plain directory.
    if !git(source, &["rev-parse", "--show-prefix"]).is_ok_and(|prefix| prefix == b"\n")
        || (!working_tree
            && !git(source, &["cat-file", "-t", rev]).is_ok_and(|kind| kind == b"commit\n"))
    {
        return Err(format!("supply a guidelines_source Git checkout containing locked commit {rev}; unpacked bundles are not supported by the committed-object reader").into());
    }
    let verified = if working_tree {
        policy(source, &head(source)?, checkout.as_ref(), true)?
    } else {
        policy(source, rev, None, false)?
    };
    if verified.lock != lock {
        let expected = lock
            .as_object()
            .ok_or("expected a guidelines lock object")?;
        let actual = verified
            .lock
            .as_object()
            .ok_or("expected a computed lock object")?;
        let fields = actual
            .keys()
            .filter(|k| actual.get(*k) != expected.get(*k))
            .chain(expected.keys().filter(|k| !actual.contains_key(*k)))
            .map(|k| format!("{k:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("guidelines_source at locked commit {rev} differs from the trusted lock in {fields}; regenerate critx-guidelines.lock from that checkout and land it on the target").into());
    }
    Ok(verified)
}

/// Reproduce the exact policy and closure before admitting any justification classes.
pub(crate) fn locked_classes(source: &Path, lock: &[u8]) -> Result<BTreeSet<String>> {
    classes(
        locked_policy(source, lock)?
            .justifications
            .as_deref()
            .ok_or("justifications.json missing from locked inventory")?,
    )
}
fn classes(bytes: &[u8]) -> Result<BTreeSet<String>> {
    let document = critx_wire::parse_bounded_json(bytes, Limits::default().json)?;
    document
        .get("classes")
        .and_then(Value::as_array)
        .ok_or("expected justifications.json classes")?
        .iter()
        .map(|c| {
            Ok(c.get("id")
                .and_then(Value::as_str)
                .ok_or("missing justification class id")?
                .to_owned())
        })
        .collect()
}
fn table<'a>(doc: &'a DocumentMut, route: &[&str]) -> Option<&'a dyn toml_edit::TableLike> {
    let mut t: &dyn toml_edit::TableLike = doc.as_table();
    for k in route {
        t = t.get(k)?.as_table_like()?;
    }
    Some(t)
}
fn has_library(root: &RepositoryRoot, manifest: &Path, member: &DocumentMut) -> Result<bool> {
    if member.contains_key("lib") {
        return Ok(true);
    }
    if table(member, &["package"])
        .and_then(|package| package.get("autolib"))
        .and_then(Item::as_bool)
        == Some(false)
    {
        return Ok(false);
    }
    let source = manifest
        .strip_prefix(root.canonical_path())?
        .with_file_name("src")
        .join("lib.rs");
    Ok(root
        .resolve(&crate::workspace::portable_relative(&source)?)?
        .is_file())
}

fn composed(
    base: &Table,
    adjustment: Option<&dyn toml_edit::TableLike>,
    doc: &DocumentMut,
    classes: &BTreeSet<String>,
) -> Result<Table> {
    let mut out = base.clone();
    if let Some(groups) = adjustment {
        for (group, rows) in groups.iter() {
            let target = out
                .entry(group)
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or("expected baseline lint group")?;
            for (lint, value) in rows
                .as_table_like()
                .ok_or("expected binary-only lint group")?
                .iter()
            {
                target.insert(lint, value.clone());
            }
        }
    }
    if let Some(deviations) = table(
        doc,
        &["package", "metadata", "critx-guidelines", "deviations"],
    ) {
        for (group, rows) in deviations.iter() {
            for (lint, entry) in rows.as_table_like().ok_or("expected lint group")?.iter() {
                let justified = entry
                    .get("reason")
                    .and_then(Item::as_str)
                    .and_then(|s| s.split_once(':'))
                    .is_some_and(|(id, reason)| classes.contains(id) && !reason.trim().is_empty());
                if !justified {
                    return Err(format!("{group}.{lint}: start reason with an indexed justification class followed by ': ' and a specific reason").into());
                }
                out[group][lint] = entry.get("value").ok_or("missing deviation value")?.clone();
            }
        }
    }
    Ok(out)
}
type Settings = BTreeMap<(String, String), Value>;

fn values(table: &dyn toml_edit::TableLike) -> Result<Settings> {
    let mut values = BTreeMap::new();
    for (group, rows) in table.iter() {
        for (lint, value) in rows
            .as_table_like()
            .ok_or_else(|| format!("invalid lint group {group}"))?
            .iter()
        {
            let setting = if let Some(level) = value.as_str() {
                json!({"level":level,"priority":0})
            } else {
                let row = value
                    .as_table_like()
                    .ok_or_else(|| format!("invalid {group}.{lint}"))?;
                if row
                    .iter()
                    .any(|(k, _)| !matches!(k, "level" | "priority" | "check-cfg"))
                {
                    return Err(format!("unknown lint property at {group}.{lint}").into());
                }
                let mut v = json!({"level":row.get("level").and_then(Item::as_str).ok_or("missing lint level")?,"priority":row.get("priority").map(|v|v.as_integer().ok_or("invalid priority")).transpose()?.unwrap_or(0)});
                if let Some(cfg) = row.get("check-cfg") {
                    v["check-cfg"] = json!(
                        cfg.as_array()
                            .ok_or("invalid check-cfg")?
                            .iter()
                            .map(|v| v.as_str().ok_or("invalid check-cfg string"))
                            .collect::<std::result::Result<Vec<_>, _>>()?
                    );
                }
                v
            };
            values.insert((group.to_owned(), lint.to_owned()), setting);
        }
    }
    Ok(values)
}

fn binary_adjustments<'a>(
    policy: &'a DocumentMut,
    baseline: &Settings,
) -> Result<Option<&'a dyn toml_edit::TableLike>> {
    let Some(groups) = table(
        policy,
        &[
            "workspace",
            "metadata",
            "critx-guidelines",
            "binary-only",
            "lints",
        ],
    ) else {
        return Ok(None);
    };
    let rank = |setting: &Value| {
        let current = setting.get("level")?.as_str()?;
        ["allow", "warn", "deny", "forbid"]
            .iter()
            .position(|level| *level == current)
    };
    for (key, adjusted) in values(groups)? {
        if let Some(base) = baseline.get(&key)
            && let Some((lower, upper)) = rank(&adjusted).zip(rank(base))
            && lower < upper
            && adjusted.get("priority") == base.get("priority")
            && adjusted.get("check-cfg") == base.get("check-cfg")
        {
            continue;
        }
        let (group, lint) = key;
        return Err(format!("{group}.{lint}: a binary-only adjustment may only lower a workspace lint setting; keep its priority and other properties unchanged").into());
    }
    Ok(Some(groups))
}

fn lint_differences(path: &Path, a: &Settings, e: &Settings) -> String {
    let mut differences = Vec::new();
    for k in a.keys().chain(e.keys()).collect::<BTreeSet<_>>() {
        if a.get(k) != e.get(k) {
            differences.push(format!(
                "{} {}.{}: expected {:?}, found {:?}",
                path.display(),
                k.0,
                k.1,
                e.get(k),
                a.get(k)
            ));
        }
    }
    differences.join("; ")
}
fn workspace_paths<'a>(
    workspace: &'a dyn toml_edit::TableLike,
    field: &str,
) -> Result<Vec<&'a str>> {
    workspace
        .get(field)
        .map(|v| {
            v.as_array()
                .ok_or_else(|| format!("write workspace.{field} as an array of paths"))
        })
        .transpose()?
        .into_iter()
        .flatten()
        .map(|v| {
            v.as_str()
                .ok_or_else(|| format!("write each workspace.{field} entry as a path").into())
        })
        .collect()
}

fn matcher(pattern: &str) -> Result<globset::GlobMatcher> {
    Ok(globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()?
        .compile_matcher())
}

fn workspace_excludes(workspace: &dyn toml_edit::TableLike) -> Result<Vec<globset::GlobMatcher>> {
    workspace_paths(workspace, "exclude")?
        .into_iter()
        .map(matcher)
        .collect()
}

fn glob_members(
    root: &RepositoryRoot,
    pattern: &str,
    excluded: &[globset::GlobMatcher],
    members: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let mut pending = vec![(PathBuf::new(), pattern)];
    while let Some((dir, rest)) = pending.pop() {
        if !dir.as_os_str().is_empty() && excluded.iter().any(|p| p.is_match(&dir)) {
            continue;
        }
        if rest.is_empty() {
            let manifest = crate::workspace::portable_relative(&dir.join("Cargo.toml"))?;
            if root.resolve(&manifest)?.try_exists()? {
                members.insert(root.require_file(&manifest)?);
            }
            continue;
        }
        let (component, tail) = rest.split_once('/').unwrap_or((rest, ""));
        if component == "." {
            pending.push((dir, tail));
            continue;
        }
        if !component.contains(['*', '?', '[']) {
            let next = dir.join(component);
            let path = root.resolve(&crate::workspace::portable_relative(&next)?)?;
            if path.is_dir() {
                pending.push((next, tail));
            }
            continue;
        }
        let glob = matcher(component)?;
        if component == "**" {
            pending.push((dir.clone(), tail));
        }
        for entry in root.canonical_path().join(&dir).read_dir()? {
            let entry = entry?;
            let name = entry.file_name();
            if glob.is_match(Path::new(&name)) {
                let next = dir.join(name);
                if excluded.iter().any(|p| p.is_match(&next)) {
                    continue;
                }
                let key = crate::workspace::portable_relative(&next)?;
                if root.resolve(&key)?.is_dir() {
                    pending.push((next, if component == "**" { rest } else { tail }));
                }
            }
        }
    }
    Ok(())
}

fn member_manifests(
    root: &RepositoryRoot,
    doc: &DocumentMut,
    workspace: &dyn toml_edit::TableLike,
    manifest: &Path,
) -> Result<BTreeSet<PathBuf>> {
    let mut members = BTreeSet::new();
    if doc.contains_key("package") {
        members.insert(manifest.to_owned());
    } else if workspace.get("members").is_none() {
        return Err("Cargo.toml: write workspace.members for a virtual workspace".into());
    }
    let excluded = workspace_excludes(workspace)?;
    for member in workspace_paths(workspace, "members")? {
        if member.contains(['*', '?', '[']) {
            glob_members(root, member, &excluded, &mut members)?;
        } else if !excluded.iter().any(|p| p.is_match(member)) {
            if member == "." {
                members.insert(manifest.to_owned());
            } else {
                members.insert(root.require_file(Path::new(&format!("{member}/Cargo.toml")))?);
            }
        }
    }
    Ok(members)
}

fn copied_lints<'a>(
    path: &Path,
    member: &'a DocumentMut,
) -> Result<Option<&'a dyn toml_edit::TableLike>> {
    let actual = table(member, &["lints"]).ok_or_else(|| {
        format!(
            "{}: write [lints] with workspace = true or the complete lint tables",
            path.display()
        )
    })?;
    if actual.len() == 1 && actual.get("workspace").and_then(Item::as_bool) == Some(true) {
        if table(
            member,
            &["package", "metadata", "critx-guidelines", "deviations"],
        )
        .is_some_and(|deviations| !deviations.is_empty())
        {
            return Err(format!("{}: replace workspace = true with complete member lint tables to apply declared deviations", path.display()).into());
        }
        Ok(None)
    } else {
        Ok(Some(actual))
    }
}

// Independent workspaces use the same policy with their own member paths.
// Skip generated, third-party and deliberately isolated test/proof inputs.
fn nested_workspaces(root: &RepositoryRoot) -> Result<Vec<RepositoryRoot>> {
    let manifest = root.require_file(Path::new("Cargo.toml"))?;
    let doc: DocumentMut = std::fs::read_to_string(manifest)?.parse()?;
    let excluded = table(&doc, &["workspace"])
        .map(workspace_excludes)
        .transpose()?
        .unwrap_or_default();
    let mut pending = vec![root.canonical_path().to_path_buf()];
    let mut workspaces = BTreeSet::new();
    let mut remaining = 65_536_usize;
    let mut budget = Limits::default().artifacts.max_total_bytes;
    while let Some(dir) = pending.pop() {
        for entry in dir.read_dir()? {
            let entry = entry?;
            remaining = remaining
                .checked_sub(1)
                .ok_or("nested manifest scan exceeds 65536 entries")?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            if kind.is_dir() {
                let name = name.to_string_lossy();
                let path = entry.path();
                let relative = path.strip_prefix(root.canonical_path())?;
                if !name.starts_with('.')
                    && !matches!(
                        name.as_ref(),
                        "target"
                            | "fixtures"
                            | "examples"
                            | "tests"
                            | "fuzz"
                            | "vendor"
                            | "node_modules"
                            | "proofs"
                            | "build"
                            | "dist"
                            | "out"
                    )
                    && !excluded.iter().any(|pattern| pattern.is_match(relative))
                    && !path.join(".git").try_exists()?
                {
                    pending.push(path);
                }
            } else if name == "Cargo.toml" && dir != root.canonical_path() {
                if !kind.is_file() {
                    return Err(
                        format!("expected regular manifest {}", entry.path().display()).into(),
                    );
                }
                let size = entry.metadata()?.len();
                if size > 2 * 1024 * 1024 {
                    return Err(format!("{} exceeds 2 MiB", entry.path().display()).into());
                }
                budget = budget
                    .checked_sub(size)
                    .ok_or("nested manifests exceed total byte budget")?;
                let doc = std::fs::read_to_string(entry.path())?
                    .parse::<DocumentMut>()
                    .map_err(|e| format!("{}: {e}", entry.path().display()))?;
                if doc.contains_key("workspace") {
                    workspaces.insert(dir.clone());
                }
            }
        }
    }
    workspaces
        .iter()
        .map(|dir| Ok(RepositoryRoot::open_absolute(dir)?))
        .collect()
}

fn lint_edits(
    root: &RepositoryRoot,
    lints: &str,
    classes: &BTreeSet<String>,
    inherited_old: Option<&Table>,
    check: bool,
    differences: &mut Vec<String>,
    edits: &mut Vec<(PathBuf, String)>,
) -> Result<Option<Table>> {
    let manifest = root.require_file(Path::new("Cargo.toml"))?;
    let text = std::fs::read_to_string(&manifest)?;
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("Cargo.toml: {e}"))?;
    let baseline: DocumentMut = lints.parse()?;
    let new = baseline
        .get("workspace")
        .and_then(|v| v.get("lints"))
        .and_then(Item::as_table)
        .ok_or("missing workspace baseline")?;
    let workspace = table(&doc, &["workspace"]).ok_or("Cargo.toml: add [workspace] with [workspace.lints] from the policy baseline and [lints] workspace = true for the package")?;
    let own_old = workspace
        .get("lints")
        .cloned()
        .and_then(|item| item.into_table().ok());
    let baseline_settings = values(new)?;
    let binary_only = binary_adjustments(&baseline, &baseline_settings)?;
    let mut replace_workspace = false;
    if let Some(ws_old) = &own_old {
        let workspace_settings = values(ws_old)?;
        replace_workspace = !check && workspace_settings != baseline_settings;
        if check && workspace_settings != baseline_settings {
            differences.push(lint_differences(
                &manifest,
                &workspace_settings,
                &baseline_settings,
            ));
        }
    } else if workspace.get("lints").is_some()
        || !doc.contains_key("package")
        || workspace.get("members").is_some()
        || !matches!(copied_lints(&manifest, &doc), Ok(Some(_)))
    {
        return Err("Cargo.toml: write [workspace.lints] from the policy baseline".into());
    }
    let old_ref = own_old.as_ref().or(inherited_old);
    let mut root_lints = None;
    for path in member_manifests(root, &doc, workspace, &manifest)? {
        let prior = std::fs::read_to_string(&path)?;
        let mut member: DocumentMut = prior
            .parse()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let Some(actual) = copied_lints(&path, &member)? else {
            continue;
        };
        let library = has_library(root, &path, &member)?;
        let kind = if library { "library" } else { "binary-only" };
        let adjustment = if library { None } else { binary_only };
        let compose = |base, overlay| {
            composed(base, overlay, &member, classes).map_err(|e| format!("{} ({kind} baseline): {e}; write value and reason in package.metadata.critx-guidelines.deviations", path.display()))
        };
        let settings = values(actual)?;
        let target = compose(new, adjustment)?;
        let expected = values(&target)?;
        if settings == expected {
            continue;
        }
        // Keep a complete workspace copy on that baseline, even when migrating stale settings.
        let plain = if adjustment.is_some() {
            Some(compose(new, None)?)
        } else {
            None
        };
        if let Some(plain) = &plain
            && settings == values(plain)?
        {
            continue;
        }
        let replacement = match (check, old_ref, plain) {
            (false, Some(old), Some(plain)) if settings == values(&compose(old, None)?)? => plain,
            (false, Some(old), _) if settings == values(&compose(old, adjustment)?)? => target,
            _ => {
                let diff = lint_differences(&path, &settings, &expected);
                differences.push(format!("{kind} baseline: {diff}; use the expected setting or write value and reason under [package.metadata.critx-guidelines.deviations.<group>.<lint>]"));
                continue;
            }
        };
        if path == manifest {
            root_lints = Some(replacement);
        } else {
            member.insert("lints", Item::Table(replacement));
            edits.push((path, member.to_string()));
        }
    }
    if replace_workspace || root_lints.is_some() {
        if let Some(target) = root_lints {
            doc.insert("lints", Item::Table(target));
        }
        if replace_workspace {
            doc.get_mut("workspace")
                .and_then(Item::as_table_like_mut)
                .ok_or("missing workspace")?
                .insert("lints", Item::Table(new.clone()));
        }
        edits.push((manifest, doc.to_string()));
    }
    Ok(own_old)
}

/// Check mode compares without rewriting. Update commits the lock last.
///
/// # Errors
/// Returns an error for unreadable policy or consumer files, invalid lint settings,
/// or differences in check mode.
pub fn update(root: &RepositoryRoot, source: &Path, check: bool) -> Result<Value> {
    update_from(root, source, check, false)
}

pub(crate) fn update_from(
    root: &RepositoryRoot,
    source: &Path,
    check: bool,
    working_tree: bool,
) -> Result<Value> {
    let checkout = RepositoryRoot::open_absolute(source)?;
    checkout.resolve(Path::new(".git"))?;
    if git(source, &["rev-parse", "--show-prefix"])? != b"\n" {
        return Err("select the root of the guidelines Git checkout".into());
    }
    let Policy {
        mut lock,
        lints,
        justifications,
        ..
    } = policy(source, &head(source)?, Some(&checkout), working_tree)?;
    let mut edits = Vec::new();
    let mut differences = Vec::new();
    let has_manifest = !root.is_overlay() && root.resolve(Path::new("Cargo.toml"))?.try_exists()?;
    if has_manifest {
        let classes = justifications
            .as_deref()
            .map(classes)
            .transpose()?
            .unwrap_or_default();
        let mut plan = |workspace: &RepositoryRoot, inherited_old: Option<&Table>| {
            lint_edits(
                workspace,
                &lints,
                &classes,
                inherited_old,
                check,
                &mut differences,
                &mut edits,
            )
            .map_err(|e| format!("{}: {e}", workspace.canonical_path().display()))
        };
        let root_old = plan(root, None)?;
        for workspace in nested_workspaces(root)? {
            plan(&workspace, root_old.as_ref())?;
        }
    }
    let lock_root = if check { root } else { root.state() };
    let lockfile = lock_root.resolve(Path::new("critx-guidelines.lock"))?;
    if lockfile.try_exists()? {
        lock_root.require_file(Path::new("critx-guidelines.lock"))?;
    }
    if check {
        if std::fs::read(&lockfile)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .as_ref()
            != Some(&lock)
        {
            let selected = if working_tree {
                "working-tree"
            } else {
                "committed"
            };
            differences.push(format!(
                "critx-guidelines.lock differs from {selected} policy; omit --check to update it"
            ));
        }
    } else {
        if !differences.is_empty() {
            return Err(differences.join("; ").into());
        }
        let mut b = critx_wire::canonical_json_bytes(&lock)?;
        b.push(b'\n');
        edits.push((lockfile, String::from_utf8(b)?));
        let staged = edits
            .into_iter()
            .map(|(path, data)| -> Result<_> {
                use std::io::Write;
                let mut tmp =
                    tempfile::NamedTempFile::new_in(path.parent().ok_or("missing parent")?)?;
                if let Ok(meta) = path.metadata() {
                    tmp.as_file().set_permissions(meta.permissions())?;
                }
                tmp.write_all(data.as_bytes())?;
                tmp.as_file().sync_all()?;
                Ok((tmp, path))
            })
            .collect::<Result<Vec<_>>>()?;
        for (tmp, path) in staged {
            tmp.persist(path)?;
        }
    }
    if !differences.is_empty() {
        return Err(differences.join("; ").into());
    }
    lock.as_object_mut()
        .ok_or("expected policy lock object")?
        .insert(
            "lints".into(),
            json!(if has_manifest {
                "compared workspace and member settings"
            } else if root.is_overlay() {
                "external overlay: only the policy lock was compared or written"
            } else {
                "not checked: no root Cargo.toml; only the lock was compared or written"
            }),
        );
    Ok(lock)
}
