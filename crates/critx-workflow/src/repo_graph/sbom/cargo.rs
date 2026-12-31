//! Cargo's lock graph does not record dependency kinds. Replace outgoing
//! edges of local packages with the manifest-selected subset of lock edges.
use super::{Inventory, Package, Result, Scope, Sources, UNKNOWN, dir, invalid, relative};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use semver::{Version, VersionReq};
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{DocumentMut, Item, TableLike};

struct Workspace<'a> {
    path: &'a str,
    table: &'a dyn TableLike,
    members: GlobSet,
    excludes: GlobSet,
}

fn patterns(table: &dyn TableLike, field: &str, path: &str) -> Result<GlobSet> {
    let bad = || invalid(path, "invalid workspace member pattern");
    let mut set = GlobSetBuilder::new();
    if let Some(values) = table.get(field) {
        let values = values.as_array().ok_or_else(bad)?;
        if values.len() > 4096 {
            return Err(bad());
        }
        for item in values {
            let pattern = item
                .as_str()
                .ok_or_else(bad)?
                .trim_start_matches("./")
                .trim_end_matches('/');
            set.add(
                GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|_glob| bad())?,
            );
        }
    }
    set.build().map_err(|_patterns| bad())
}

fn nearest<'a, T>(mut path: &str, items: &'a BTreeMap<&str, T>) -> Option<&'a T> {
    loop {
        if let Some(item) = items.get(path) {
            return Some(item);
        }
        if path.is_empty() {
            return None;
        }
        path = dir(path);
    }
}

struct Manifest<'a> {
    path: &'a str,
    package: Package,
    document: &'a DocumentMut,
    workspace: Option<&'a Workspace<'a>>,
    member: bool,
    vendor: bool,
}

impl<'a> Manifest<'a> {
    fn parse(
        path: &'a str,
        document: &'a DocumentMut,
        sources: &Sources,
        workspace: Option<&'a Workspace<'a>>,
    ) -> Result<Self> {
        let table = document
            .get("package")
            .ok_or_else(|| invalid(path, "missing package"))?;
        let name = table
            .get("name")
            .and_then(Item::as_str)
            .ok_or_else(|| invalid(path, "missing package name"))?;
        let vendor = path.split('/').any(|part| part == "vendor");
        let workspace =
            workspace.filter(|ws| !vendor || ws.path.split('/').any(|part| part == "vendor"));
        let inherited = |field: &str| {
            let item = table.get(field)?;
            if item.get("workspace").and_then(Item::as_bool) == Some(true) {
                let ws = workspace?;
                Some((dir(ws.path), ws.table.get("package")?.get(field)?.as_str()?))
            } else {
                Some((dir(path), item.as_str()?))
            }
        };
        let version = inherited("version").map_or(UNKNOWN, |(_, value)| value);
        let license = inherited("license")
            .map(|(_, value)| value.to_owned())
            .or_else(|| {
                inherited("license-file").and_then(|(base, file)| sources.license(base, Some(file)))
            })
            .or_else(|| sources.license(dir(path), None))
            .or_else(|| workspace.and_then(|ws| sources.license(dir(ws.path), None)));
        let member = !vendor
            && workspace.is_none_or(|ws| {
                let suffix = dir(path)
                    .strip_prefix(dir(ws.path))
                    .unwrap_or_default()
                    .trim_start_matches('/');
                suffix.is_empty() || (ws.members.is_match(suffix) && !ws.excludes.is_match(suffix))
            });
        let origin = if vendor { "vendored" } else { "workspace" };
        let text = sources
            .0
            .get(path)
            .ok_or_else(|| invalid(path, "missing manifest"))?;
        let package = Package::new("cargo", name, version, path, origin)
            .local(text, license.filter(|s| !super::unknown(s)));
        Ok(Self {
            path,
            package,
            document,
            workspace,
            member,
            vendor,
        })
    }
}

struct Locked {
    id: String,
    version: Version,
    source: Option<String>,
    dependencies: Vec<String>,
}

#[derive(Default)]
struct Lock {
    rows: BTreeMap<String, Vec<Locked>>,
}

impl Lock {
    fn parse(path: &str, text: &str, inventory: &mut Inventory) -> Result<Self> {
        let bad = || invalid(path, "invalid Cargo.lock package or dependency");
        let doc = text.parse::<DocumentMut>().map_err(|_toml| bad())?;
        if !matches!(doc.get("version").and_then(Item::as_integer), Some(3 | 4)) {
            return Err(invalid(path, "expected Cargo.lock version 3 or 4"));
        }
        let mut lock = Self::default();
        for row in doc
            .get("package")
            .and_then(Item::as_array_of_tables)
            .ok_or_else(bad)?
        {
            let field = |key| row.get(key).and_then(Item::as_str);
            let name = field("name").ok_or_else(bad)?;
            let raw = field("version").ok_or_else(bad)?;
            let version = Version::parse(raw).map_err(|_version| bad())?;
            let source = row
                .get("source")
                .map(|s| s.as_str().map(str::to_owned).ok_or_else(bad))
                .transpose()?;
            let mut package = Package::new("cargo", name, raw, path, "locked");
            if let Some(item) = row.get("checksum") {
                let hash = item
                    .as_str()
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(bad)?;
                package.hash = Some(("SHA-256", hash.to_ascii_lowercase()));
            }
            let mut dependencies = Vec::new();
            if let Some(deps) = row.get("dependencies") {
                let list = deps.as_array().ok_or_else(bad)?;
                if list.len() > 4096 {
                    return Err(bad());
                }
                for dep in list {
                    let token = dep.as_str().filter(|s| !s.is_empty()).ok_or_else(bad)?;
                    dependencies.push(token.to_owned());
                }
            }
            let id = inventory.insert(package, false)?;
            let rows = lock.rows.entry(name.to_owned()).or_default();
            if rows.len() >= 256
                || rows
                    .iter()
                    .any(|r| r.version == version && r.source == source)
            {
                return Err(bad());
            }
            rows.push(Locked {
                id,
                version,
                source,
                dependencies,
            });
        }
        Ok(lock)
    }

    fn resolve(&self, token: &str) -> Option<&Locked> {
        let mut pieces = token.splitn(3, ' ');
        let name = pieces.next()?;
        let version = pieces.next();
        let source = pieces.next().map(|s| s.trim_matches(['(', ')']));
        unique(self.rows.get(name)?.iter().filter(|row| {
            version.is_none_or(|v| row.version.to_string() == v)
                && source.is_none_or(|s| row.source.as_deref() == Some(s))
        }))
    }
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

struct Local<'a> {
    id: String,
    path: &'a str,
    document: &'a DocumentMut,
    workspace: Option<&'a Workspace<'a>>,
    locked: Option<&'a Locked>,
    lock: Option<&'a Lock>,
}

impl Local<'_> {
    fn dependencies(
        &self,
        inventory: &mut Inventory,
        locals: &BTreeMap<&str, String>,
        dev: bool,
    ) -> Result<()> {
        let mut sections = vec![self.document.as_table() as &dyn TableLike];
        if let Some(targets) = self.document.get("target").and_then(Item::as_table_like) {
            sections.extend(targets.iter().filter_map(|(_, item)| item.as_table_like()));
        }
        for section in sections {
            for (key, scope) in [
                ("dependencies", Scope::Runtime),
                ("build-dependencies", Scope::Build),
                ("dev-dependencies", Scope::Dev),
            ] {
                if scope == Scope::Dev && !dev {
                    continue;
                }
                let Some(item) = section.get(key) else {
                    continue;
                };
                let deps = item
                    .as_table_like()
                    .ok_or_else(|| invalid(self.path, "invalid dependency table"))?;
                for (alias, spec) in deps.iter() {
                    let (base, spec) =
                        if spec.get("workspace").and_then(Item::as_bool) == Some(true) {
                            let ws = self
                                .workspace
                                .ok_or_else(|| invalid(self.path, "missing parent workspace"))?;
                            (
                                dir(ws.path),
                                ws.table
                                    .get("dependencies")
                                    .and_then(|d| d.get(alias))
                                    .ok_or_else(|| {
                                        invalid(self.path, "missing inherited dependency")
                                    })?,
                            )
                        } else {
                            (dir(self.path), spec)
                        };
                    let name = spec.get("package").and_then(Item::as_str).unwrap_or(alias);
                    let path = spec.get("path").and_then(Item::as_str);
                    let requirement = spec
                        .as_str()
                        .or_else(|| spec.get("version").and_then(Item::as_str));
                    let req =
                        requirement
                            .map(VersionReq::parse)
                            .transpose()
                            .map_err(|_requirement| {
                                invalid(self.path, "invalid Cargo version requirement")
                            })?;
                    let target = path
                        .and_then(|p| relative(base, p))
                        .and_then(|p| locals.get(p.as_str()))
                        .or_else(|| self.select(name, req.as_ref()));
                    if target.is_none()
                        && self.locked.is_some()
                        && spec.get("optional").and_then(Item::as_bool) == Some(true)
                    {
                        continue;
                    }
                    let to = if let Some(id) = target {
                        id.clone()
                    } else {
                        inventory.declared(
                            "cargo",
                            name,
                            requirement
                                .and_then(|v| v.strip_prefix('='))
                                .unwrap_or(UNKNOWN),
                            self.path,
                        )?
                    };
                    inventory.link(&self.id, &to, scope)?;
                }
            }
        }
        Ok(())
    }

    fn select(&self, name: &str, req: Option<&VersionReq>) -> Option<&String> {
        let lock = self.lock?;
        let rows = lock.rows.get(name)?;
        unique(rows.iter().filter(|candidate| {
            req.is_none_or(|v| v.matches(&candidate.version))
                && self.locked.is_none_or(|parent| {
                    parent.dependencies.iter().any(|token| {
                        token.split(' ').next() == Some(name)
                            && lock.resolve(token).is_some_and(|r| r.id == candidate.id)
                    })
                })
        }))
        .map(|r| &r.id)
    }
}

pub(super) fn collect(
    sources: &Sources,
    inventory: &mut Inventory,
    roots: &[String],
    dev: bool,
) -> Result<()> {
    let mut docs = BTreeMap::new();
    for (path, text) in sources.files("Cargo.toml") {
        docs.insert(
            path,
            text.parse::<DocumentMut>()
                .map_err(|_manifest| invalid(path, "invalid Cargo manifest"))?,
        );
    }
    let mut workspaces = BTreeMap::new();
    for (&path, doc) in &docs {
        if let Some(table) = doc.get("workspace").and_then(Item::as_table_like) {
            workspaces.insert(
                dir(path),
                Workspace {
                    path,
                    table,
                    members: patterns(table, "members", path)?,
                    excludes: patterns(table, "exclude", path)?,
                },
            );
        }
    }
    let mut locks = BTreeMap::new();
    for (path, text) in sources.files("Cargo.lock") {
        if !path.split('/').any(|s| s == "vendor") {
            locks.insert(dir(path), Lock::parse(path, text, inventory)?);
        }
    }
    let mut locals = BTreeMap::new();
    let mut manifests = Vec::new();
    let mut evidence = Evidence::new();
    for (&path, doc) in &docs {
        if !doc.contains_key("package") {
            continue;
        }
        let Manifest {
            path,
            package,
            document,
            workspace,
            member,
            vendor,
        } = Manifest::parse(path, doc, sources, nearest(dir(path), &workspaces))?;
        let member = member
            && (roots.is_empty()
                || roots
                    .iter()
                    .any(|root| std::path::Path::new(path).starts_with(root)));
        let key = (package.name.clone(), package.version.clone());
        if let Some(license) = &package.license {
            evidence
                .entry(key)
                .or_default()
                .insert((license.clone(), vendor, path));
        }
        if vendor {
            continue;
        }
        let lock = nearest(dir(path), &locks);
        let locked = lock
            .and_then(|l| l.rows.get(&package.name))
            .and_then(|rows| {
                unique(rows.iter().filter(|row| {
                    row.source.is_none() && row.version.to_string() == package.version
                }))
            });
        let id = if let Some(row) = locked {
            if member {
                inventory.roots.insert(row.id.clone());
            }
            if inventory
                .packages
                .get(&row.id)
                .is_some_and(|p| p.origin == "workspace")
            {
                return Err(invalid(
                    path,
                    "multiple manifests claim the same local lock entry",
                ));
            }
            inventory.packages.insert(row.id.clone(), package);
            row.id.clone()
        } else {
            inventory.insert(package, member)?
        };
        locals.insert(dir(path), id.clone());
        manifests.push(Local {
            id,
            path,
            document,
            workspace,
            locked,
            lock,
        });
    }
    link_locked(inventory, &locks, &evidence)?;
    for manifest in manifests {
        manifest.dependencies(inventory, &locals, dev)?;
    }
    Ok(())
}

type Evidence<'a> = BTreeMap<(String, String), BTreeSet<(String, bool, &'a str)>>;

fn link_locked(
    inventory: &mut Inventory,
    locks: &BTreeMap<&str, Lock>,
    evidence: &Evidence<'_>,
) -> Result<()> {
    for lock in locks.values() {
        for row in lock.rows.values().flatten() {
            let package = inventory
                .packages
                .get_mut(&row.id)
                .ok_or_else(|| invalid(&row.id, "missing lock entry"))?;
            if package.origin == "workspace" {
                continue;
            }
            if let Some(matches) = evidence.get(&(package.name.clone(), package.version.clone()))
                && let Some((license, vendor, path)) = matches.first()
                && matches.iter().all(|(value, _, _)| value == license)
            {
                package.license = Some(license.clone());
                if *vendor {
                    package.origin = "vendored";
                    (*path).clone_into(&mut package.manifest);
                }
            }
            for token in &row.dependencies {
                let target = lock.resolve(token).ok_or_else(|| {
                    invalid(&row.id, "ambiguous or missing Cargo.lock dependency")
                })?;
                inventory.link(&row.id, &target.id, Scope::Runtime)?;
            }
        }
    }
    Ok(())
}
