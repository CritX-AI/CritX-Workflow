//! Select local packages from the consumer lock. Manifests supply paths, not package-name guesses.
use crate::{
    Result,
    files::{Files, key, read, require_source},
    invalid,
};
use critx_wire::Limits;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

fn table(root: &Path, file: &str, l: &Limits) -> Result<toml::Table> {
    require_source(root, file, l)?;
    toml::from_slice(&read(root, file, l.artifacts.max_file_bytes)?)
        .map_err(|e| invalid(format!("{file}: {e}")))
}

// A lock may contain a registry package and a local package of the same name.
#[derive(serde::Deserialize)]
struct Locked {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}
#[derive(serde::Deserialize)]
struct Lock {
    package: Vec<Locked>,
}

fn inherited_files(
    package: &toml::Value,
    workspace: &toml::Value,
    ws: &Path,
    group: &str,
    base: &mut Files,
    left: &mut u64,
    l: &Limits,
) -> Result<()> {
    for field in ["license-file", "readme"] {
        if package
            .get(field)
            .and_then(|v| v.get("workspace"))
            .and_then(toml::Value::as_bool)
            == Some(true)
            && let Some(file) = workspace
                .get("package")
                .and_then(|p| p.get(field))
                .and_then(toml::Value::as_str)
            && let std::collections::btree_map::Entry::Vacant(slot) =
                base.entry(format!("{group}/{file}"))
        {
            require_source(ws, file, l)?;
            let bytes = read(ws, file, (*left).min(l.artifacts.max_file_bytes))?;
            *left -= bytes.len() as u64;
            slot.insert(bytes);
        }
    }
    Ok(())
}
fn dependency_tables(member: &toml::Table) -> impl Iterator<Item = &toml::Table> {
    let targets = member
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|t| t.values().filter_map(toml::Value::as_table));
    std::iter::once(member).chain(targets).flat_map(|scope| {
        ["dependencies", "build-dependencies", "dev-dependencies"]
            .into_iter()
            .filter_map(move |kind| scope.get(kind)?.as_table())
    })
}
// Without a workspace manifest, keep siblings of a standalone path provider in place too.
pub(crate) fn needs_sibling_layout(root: &Path, l: &Limits) -> Result<bool> {
    if !root.join("Cargo.toml").try_exists()? {
        return Ok(false);
    }
    let member = table(root, "Cargo.toml", l)?;
    Ok(dependency_tables(&member).any(|deps| {
        deps.values()
            .any(|d| d.get("path").is_some() || d.get("workspace").is_some())
    }))
}
fn locked_paths(
    member: &toml::Table,
    workspace: &toml::Value,
    root: &Path,
    ws: &Path,
    locked: &Locked,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for (alias, spec) in dependency_tables(member).flatten() {
        let (parent, spec) = if spec.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            (
                ws,
                workspace
                    .get("dependencies")
                    .and_then(|d| d.get(alias))
                    .ok_or_else(|| {
                        invalid(format!(
                            "{}: missing workspace dependency {alias}",
                            locked.name
                        ))
                    })?,
            )
        } else {
            (root, spec)
        };
        let Some(path) = spec.get("path").and_then(toml::Value::as_str) else {
            continue;
        };
        let dependency = spec
            .get("package")
            .and_then(toml::Value::as_str)
            .unwrap_or(alias);
        if locked
            .dependencies
            .iter()
            .any(|d| d.split_whitespace().next() == Some(dependency) && !d.contains(" ("))
        {
            if Path::new(path).is_absolute() {
                return Err(invalid(format!(
                    "{dependency}: expected relative provider path"
                )));
            }
            paths.push(parent.join(path).canonicalize().map_err(|e| {
                invalid(format!(
                    "{}: locked path dependency {dependency} ({path}): {e}",
                    locked.name
                ))
            })?);
        }
    }
    Ok(paths)
}
pub(crate) fn expand(
    consumer: &Path,
    groups: &BTreeMap<PathBuf, String>,
    patches: &mut BTreeMap<String, PathBuf>,
    base: &mut Files,
    left: &mut u64,
    l: &Limits,
) -> Result<()> {
    if groups.is_empty() {
        return Ok(());
    }
    let lock: Lock = toml::from_slice(&read(consumer, "Cargo.lock", l.artifacts.max_file_bytes)?)
        .map_err(|e| invalid(format!("Cargo.lock: {e}")))?;
    for (ws, group) in groups {
        let manifest = base
            .get(&format!("{group}/Cargo.toml"))
            .map(|bytes| toml::from_slice::<toml::Table>(bytes))
            .transpose()
            .map_err(|e| invalid(format!("{group}/Cargo.toml: {e}")))?;
        let empty = toml::Value::Table(toml::Table::new());
        let inherited = manifest
            .as_ref()
            .and_then(|m| m.get("workspace"))
            .unwrap_or(&empty);
        let mut pending = patches
            .iter()
            .filter(|(k, _)| k.starts_with(&format!("{group}/")))
            .map(|(_, root)| root.clone())
            .collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        while let Some(root) = pending.pop() {
            if !seen.insert(root.clone()) {
                continue;
            }
            let member = table(&root, "Cargo.toml", l).map_err(|e| {
                invalid(format!(
                    "{}: {e}",
                    root.strip_prefix(ws).unwrap_or(&root).display()
                ))
            })?;
            let (workspace, origin) = member
                .get("workspace")
                .map_or((inherited, ws), |local| (local, &root));
            let package = member
                .get("package")
                .ok_or_else(|| invalid("expected provider package"))?;
            let name = package
                .get("name")
                .and_then(toml::Value::as_str)
                .ok_or_else(|| invalid("missing package name"))?;
            let version = package
                .get("version")
                .and_then(toml::Value::as_str)
                .or_else(|| workspace.get("package")?.get("version")?.as_str());
            let Some(locked) = lock.package.iter().find(|p| {
                p.source.is_none() && p.name == name && Some(p.version.as_str()) == version
            }) else {
                continue;
            };
            // A standalone root already contributes the files under its own manifest.
            if origin == ws {
                inherited_files(package, workspace, ws, group, base, left, l)?;
            }
            for path in locked_paths(&member, workspace, &root, origin, locked)? {
                let sub = path
                    .strip_prefix(ws)
                    .map_err(|e| {
                        invalid(format!(
                            "{}: path outside provider workspace: {e}",
                            locked.name
                        ))
                    })?
                    .to_str()
                    .ok_or_else(|| invalid("provider path encoding"))?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                let dest = format!("{group}/{sub}");
                key(&dest)?;
                if !seen.contains(&path) {
                    pending.push(path.clone());
                }
                if !Path::new(&dest)
                    .ancestors()
                    .filter_map(Path::to_str)
                    .any(|p| patches.contains_key(p))
                {
                    patches.insert(dest, path);
                }
            }
        }
    }
    Ok(())
}
