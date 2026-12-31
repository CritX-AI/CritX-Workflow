use super::{Inventory, Package, Result, Scope, Sources, UNKNOWN, dir, invalid, join};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;
use toml_edit::{DocumentMut, Item};

pub(super) fn collect(sources: &Sources, inventory: &mut Inventory, dev: bool) -> Result<()> {
    for (path, text) in sources.files("package.json") {
        if !path.split('/').any(|s| s == "vendor") {
            npm(sources, inventory, path, text, dev)?;
        }
    }
    for (path, text) in sources.files("pyproject.toml") {
        python(sources, inventory, path, text)?;
    }
    for (path, text) in sources.files("CMakeLists.txt") {
        cmake(sources, inventory, path, text)?;
    }
    Ok(())
}

fn parse_json(path: &str, text: &str) -> Result<Value> {
    critx_wire::parse_unique_json(text.as_bytes())
        .map_err(|_json| invalid(path, "invalid JSON manifest or lockfile"))
}

fn npm(
    sources: &Sources,
    inventory: &mut Inventory,
    path: &str,
    text: &str,
    dev: bool,
) -> Result<()> {
    let doc = parse_json(path, text)?;
    if !doc.is_object() {
        return Err(invalid(path, "expected a package object"));
    }
    let base = dir(path);
    let name = doc.get("name").and_then(Value::as_str).unwrap_or_else(|| {
        base.rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace")
    });
    let lock_path = join(base, "package-lock.json");
    let lock = sources
        .0
        .get(&lock_path)
        .map(|t| parse_json(&lock_path, t))
        .transpose()?;
    let mut ids = BTreeMap::new();
    let mut rows = Vec::new();
    let mut root = Package::new(
        "npm",
        name,
        doc.get("version")
            .and_then(Value::as_str)
            .unwrap_or(UNKNOWN),
        path,
        "workspace",
    )
    .local(
        text,
        doc.get("license")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| sources.license(base, None)),
    );
    if let Some(lock) = &lock {
        let bad = || invalid(&lock_path, "expected package-lock v2 or v3 with packages");
        if !matches!(lock["lockfileVersion"].as_u64(), Some(2 | 3)) {
            return Err(bad());
        }
        let packages = lock
            .get("packages")
            .and_then(Value::as_object)
            .ok_or_else(bad)?;
        for (location, row) in packages {
            if location.is_empty() {
                if root.license.is_none() {
                    root.license = row
                        .get("license")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
                if root.version == UNKNOWN {
                    row.get("version")
                        .and_then(Value::as_str)
                        .unwrap_or(UNKNOWN)
                        .clone_into(&mut root.version);
                }
                continue;
            }
            if !row.is_object() || location.len() > 2048 {
                return Err(bad());
            }
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| location.rsplit("node_modules/").next())
                .ok_or_else(bad)?;
            let mut package = Package::new(
                "npm",
                name,
                row.get("version")
                    .and_then(Value::as_str)
                    .unwrap_or(UNKNOWN),
                &lock_path,
                "locked",
            );
            package.license = row
                .get("license")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(integrity) = row.get("integrity") {
                package.hash = integrity_hash(integrity.as_str().ok_or_else(bad)?, &lock_path)?;
            }
            let id = inventory.insert(package, false)?;
            ids.insert(location.as_str(), id.clone());
            rows.push((location.as_str(), row, id));
        }
    }
    let root = inventory.insert(root, true)?;
    rows.push(("", &doc, root));
    for (location, row, id) in rows {
        npm_dependencies(inventory, &ids, location, row, &id, path, dev)?;
    }
    Ok(())
}

fn npm_dependencies(
    inventory: &mut Inventory,
    ids: &BTreeMap<&str, String>,
    location: &str,
    row: &Value,
    id: &str,
    path: &str,
    dev: bool,
) -> Result<()> {
    for (field, scope) in [
        ("dependencies", Scope::Runtime),
        ("optionalDependencies", Scope::Runtime),
        ("devDependencies", Scope::Dev),
    ] {
        if scope == Scope::Dev && (!dev || !location.is_empty()) {
            continue;
        }
        let Some(deps) = row.get(field) else {
            continue;
        };
        for (name, value) in deps
            .as_object()
            .ok_or_else(|| invalid(path, "invalid npm dependencies"))?
        {
            if !value.is_string() || name.len() > 512 {
                return Err(invalid(path, "invalid npm dependency"));
            }
            let mut parent = location;
            let to = loop {
                if let Some(found) = ids.get(join(parent, &format!("node_modules/{name}")).as_str())
                {
                    break found.clone();
                }
                if parent.is_empty() {
                    break inventory.declared("npm", name, UNKNOWN, path)?;
                }
                parent = parent.rsplit_once("/node_modules/").map_or("", |(p, _)| p);
            };
            inventory.link(id, &to, scope)?;
        }
    }
    Ok(())
}

// Decode only fixed-size SRI digests. Reject malformed padding and nonzero pad bits.
fn integrity_hash(value: &str, path: &str) -> Result<Option<(&'static str, String)>> {
    for (prefix, algorithm, size) in [("sha512-", "SHA-512", 64_usize), ("sha256-", "SHA-256", 32)]
    {
        let Some(encoded) = value
            .split_ascii_whitespace()
            .find_map(|s| s.strip_prefix(prefix))
        else {
            continue;
        };
        let bad = || invalid(path, "invalid npm integrity digest");
        if encoded.len() != size.div_ceil(3) * 4 {
            return Err(bad());
        }
        let mut bits = 0_u16;
        let mut count = 0;
        let mut hex = String::new();
        for b in encoded.trim_end_matches('=').bytes() {
            let digit = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err(bad()),
            };
            bits = bits << 6 | u16::from(digit);
            count += 6;
            if count >= 8 {
                count -= 8;
                let _ = write!(hex, "{:02x}", bits >> count);
                bits &= (1 << count) - 1;
            }
        }
        if bits != 0 || hex.len() != 2 * size || count >= 6 {
            return Err(bad());
        }
        return Ok(Some((algorithm, hex)));
    }
    Ok(None)
}

fn python(sources: &Sources, inventory: &mut Inventory, path: &str, text: &str) -> Result<()> {
    let doc = text
        .parse::<DocumentMut>()
        .map_err(|_toml| invalid(path, "invalid pyproject.toml"))?;
    let Some(project) = doc.get("project") else {
        return Ok(());
    };
    let name = project
        .get("name")
        .and_then(Item::as_str)
        .ok_or_else(|| invalid(path, "missing project name"))?;
    let version = project
        .get("version")
        .and_then(Item::as_str)
        .unwrap_or(UNKNOWN);
    let license = project
        .get("license")
        .and_then(|item| {
            item.as_str()
                .or_else(|| item.get("text")?.as_str())
                .map(str::to_owned)
                .or_else(|| sources.license(dir(path), item.get("file").and_then(Item::as_str)))
        })
        .or_else(|| sources.license(dir(path), None));
    let id = inventory.insert(
        Package::new("pypi", name, version, path, "workspace").local(text, license),
        true,
    )?;
    inventory.incomplete = true;
    if let Some(deps) = project.get("dependencies") {
        let bad = || invalid(path, "invalid Python dependency");
        let mut add = |spec: &str| -> Result<()> {
            let name = spec
                .trim()
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '.'))
                .next()
                .ok_or_else(bad)?;
            let version = spec
                .split_once("==")
                .and_then(|(_, v)| v.trim().split([';', ',', ' ']).next())
                .filter(|v| !v.contains('*'))
                .unwrap_or(UNKNOWN);
            let dep = inventory.declared("pypi", name, version, path)?;
            inventory.link(&id, &dep, Scope::Runtime)
        };
        if let Some(list) = deps.as_array() {
            for item in list {
                add(item.as_str().ok_or_else(bad)?)?;
            }
        } else if let Some(map) = deps.as_table_like() {
            for (name, requirement) in map.iter() {
                let spec = requirement.as_str().ok_or_else(bad)?;
                if spec.starts_with(|c: char| c.is_ascii_digit()) {
                    add(&format!("{name}=={spec}"))?;
                } else {
                    add(&format!("{name} {spec}"))?;
                }
            }
        } else {
            return Err(bad());
        }
    }
    Ok(())
}

fn cmake(sources: &Sources, inventory: &mut Inventory, path: &str, text: &str) -> Result<()> {
    static COMMANDS: LazyLock<std::result::Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(r"(?is)\b(project|find_package|FetchContent_Declare)\s*\(\s*([^()]*)\)")
    });
    let commands = COMMANDS
        .as_ref()
        .map_err(|_pattern| invalid(path, "cannot parse CMake declarations"))?;
    let source = text
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let mut owner = None;
    let mut deps = Vec::new();
    for cap in commands.captures_iter(&source) {
        let (Some(kind), Some(args)) = (cap.get(1), cap.get(2)) else {
            continue;
        };
        let mut fields = args
            .as_str()
            .split_whitespace()
            .map(|s| s.trim_matches('"'));
        let Some(name) = fields.next() else {
            continue;
        };
        let keyword = |word: &str| {
            fields
                .clone()
                .skip_while(|v| !v.eq_ignore_ascii_case(word))
                .nth(1)
        };
        if kind.as_str().eq_ignore_ascii_case("project") {
            owner = Some((name, keyword("VERSION").unwrap_or(UNKNOWN)));
        } else {
            let version = keyword("GIT_TAG").or_else(|| {
                fields
                    .next()
                    .filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            });
            deps.push((name, version.unwrap_or(UNKNOWN)));
        }
    }
    if owner.is_none() && deps.is_empty() {
        return Ok(());
    }
    let (name, version) = owner.unwrap_or(("CMake", UNKNOWN));
    let id = inventory.insert(
        Package::new("generic", name, version, path, "workspace")
            .local(text, sources.license(dir(path), None)),
        true,
    )?;
    inventory.incomplete = true;
    for (name, version) in deps {
        let target = inventory.declared("generic", name, version, path)?;
        inventory.link(&id, &target, Scope::Build)?;
    }
    Ok(())
}
