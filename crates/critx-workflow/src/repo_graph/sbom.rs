//! Offline inventory of reachable packages. Manifests select roots and scopes,
//! lockfiles select versions. No package manager, registry or build script runs.
mod cargo;
mod projects;

use super::{
    GraphError, MAX_GRAPH_BYTES, commit_json, encode_json, resolve_workspace_write_path, scan,
};
use crate::RepositoryRoot;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

type Result<T> = std::result::Result<T, GraphError>;
const UNKNOWN: &str = "unknown";
const MAX_PACKAGES: usize = 16_384;
const MAX_EDGES: usize = 65_536;

fn invalid(path: &str, message: &str) -> GraphError {
    GraphError::refuse(
        "invalid_sbom_input",
        path,
        message,
        "check the selected manifests and lockfiles or narrow --include-root",
    )
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.into()
    } else {
        format!("{parent}/{name}")
    }
}

// Resolve only in the already inspected set. Manifest entries are never filesystem paths.
fn relative(parent: &str, path: &str) -> Option<String> {
    if path.starts_with('/') || path.contains(['\\', ':']) {
        return None;
    }
    let mut parts: Vec<_> = parent.split('/').filter(|s| !s.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[derive(Default)]
struct Sources(BTreeMap<String, String>);

impl Sources {
    fn read(root: &RepositoryRoot, roots: &[String]) -> Result<Self> {
        let paths = scan::collect_workspace_files(
            root.canonical_path(),
            roots,
            &scan::ScanMode::Inventory,
        )?;
        let mut sources = Self::default();
        let mut remaining = 32_u64 << 20;
        let mut referenced = BTreeSet::new();
        for path in &paths {
            let name = path.rsplit('/').next().unwrap_or_default();
            if roots.is_empty() && scan::is_fixture_or_example_noise(path)
                || !(matches!(
                    name,
                    "Cargo.toml"
                        | "Cargo.lock"
                        | "package.json"
                        | "package-lock.json"
                        | "pyproject.toml"
                        | "CMakeLists.txt"
                ) || name.starts_with("LICENSE")
                    || name.starts_with("NOTICE"))
            {
                continue;
            }
            let full = super::resolve_workspace_read_path(root, path)?;
            let bytes =
                scan::read_bounded_regular(&full, remaining.min(scan::MAX_SOURCE_BYTES), path)?;
            remaining -= bytes.len() as u64;
            let source =
                String::from_utf8(bytes).map_err(|_utf8| invalid(path, "expected UTF-8"))?;
            if name == "Cargo.toml" && source.contains("license-file") {
                let doc = source
                    .parse::<toml_edit::DocumentMut>()
                    .map_err(|_toml| invalid(path, "invalid Cargo manifest"))?;
                for section in [
                    doc.get("package"),
                    doc.get("workspace").and_then(|ws| ws.get("package")),
                ]
                .into_iter()
                .flatten()
                {
                    if let Some(file) = section
                        .get("license-file")
                        .and_then(toml_edit::Item::as_str)
                        && let Some(candidate) = relative(dir(path), file)
                    {
                        referenced.insert(candidate);
                    }
                }
            }
            sources.0.insert(path.clone(), source);
        }
        // Only open explicitly named files that the same symlink-free walk admitted.
        for file in referenced {
            if !sources.0.contains_key(&file) && paths.binary_search(&file).is_ok() {
                let path = super::resolve_workspace_read_path(root, &file)?;
                let bytes = scan::read_bounded_regular(
                    &path,
                    remaining.min(scan::MAX_SOURCE_BYTES),
                    &file,
                )?;
                remaining -= bytes.len() as u64;
                let text = String::from_utf8(bytes)
                    .map_err(|_utf8| invalid(&file, "expected UTF-8 license file"))?;
                sources.0.insert(file, text);
            }
        }
        Ok(sources)
    }

    fn files(&self, name: &'static str) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .filter(move |(path, _)| path.rsplit('/').next() == Some(name))
            .map(|(path, text)| (path.as_str(), text.as_str()))
    }

    fn license(&self, directory: &str, file: Option<&str>) -> Option<String> {
        let header = |source: &str| {
            source.lines().take(32).find_map(|line| {
                let (_, value) = line.split_once("SPDX-License-Identifier:")?;
                let value = value.trim().trim_end_matches("*/").trim();
                (!value.is_empty() && value.len() <= 512).then(|| value.to_owned())
            })
        };
        if let Some(name) = file {
            return header(self.0.get(&relative(directory, name)?)?);
        }
        ["LICENSE", "NOTICE"].iter().find_map(|name| {
            let prefix = join(directory, name);
            self.0
                .range(prefix.clone()..)
                .take_while(|(path, _)| path.starts_with(&prefix))
                .filter(|(path, _)| dir(path) == directory)
                .find_map(|(_, text)| header(text))
        })
    }
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Scope {
    Runtime,
    Build,
    Dev,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Build => "build",
            Self::Dev => "dev",
        }
    }
}

struct Package {
    ecosystem: &'static str,
    name: String,
    version: String,
    manifest: String,
    origin: &'static str,
    license: Option<String>,
    hash: Option<(&'static str, String)>,
    dependencies: BTreeMap<String, Scope>,
}

impl Package {
    fn new(eco: &'static str, name: &str, version: &str, path: &str, origin: &'static str) -> Self {
        Self {
            ecosystem: eco,
            name: name.into(),
            version: version.into(),
            manifest: path.into(),
            origin,
            license: None,
            hash: None,
            dependencies: BTreeMap::new(),
        }
    }

    fn local(mut self, text: &str, license: Option<String>) -> Self {
        self.hash = Some(("SHA-256", digest(text.as_bytes())));
        self.license = license;
        self
    }

    fn purl(&self) -> String {
        let mut encoded = String::new();
        for b in self.name.bytes().chain([0]).chain(self.version.bytes()) {
            match b {
                0 => encoded.push('@'),
                b'/' if self.ecosystem == "npm"
                    && self.name.starts_with('@')
                    && !encoded.contains('@') =>
                {
                    encoded.push('/');
                }
                _ if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') => {
                    encoded.push(char::from(b));
                }
                _ => {
                    let _ = write!(encoded, "%{b:02X}");
                }
            }
        }
        format!("pkg:{}/{encoded}", self.ecosystem)
    }

    fn component(&self, id: &str, scope: Scope) -> Value {
        let mut component = serde_json::Map::from_iter([
            ("bom-ref".into(), id.into()),
            ("type".into(), "library".into()),
            ("name".into(), json!(self.name)),
            ("version".into(), json!(self.version)),
            ("purl".into(), self.purl().into()),
            (
                "properties".into(),
                json!([
                    {"name":"critx:ecosystem","value":self.ecosystem},
                    {"name":"critx:origin","value":self.origin},
                    {"name":"critx:scope","value":scope.name()},
                    {"name":"critx:manifest","value":self.manifest},
                    {"name":"critx:license","value":self.license.as_deref().unwrap_or(UNKNOWN)}
                ]),
            ),
        ]);
        if let Some(license) = &self.license {
            let licenses = if spdx(license) {
                json!([{"expression":license}])
            } else {
                json!([{"license":{"name":license}}])
            };
            component.insert("licenses".into(), licenses);
        }
        if let Some((alg, content)) = &self.hash {
            component.insert("hashes".into(), json!([{"alg":alg,"content":content}]));
        }
        Value::Object(component)
    }
}

fn unknown(license: &str) -> bool {
    ["", "unknown", "NOASSERTION", "NONE"]
        .iter()
        .any(|name| license.trim().eq_ignore_ascii_case(name))
}

// Prefer a named license over asserting an unrecognized identifier is SPDX.
fn spdx(text: &str) -> bool {
    let mut depth = 0;
    let mut operand = true;
    for word in text
        .replace('(', " ( ")
        .replace(')', " ) ")
        .split_whitespace()
    {
        match word {
            "(" if operand => depth += 1,
            ")" if !operand && depth > 0 => depth -= 1,
            "AND" | "OR" if !operand => operand = true,
            "Apache-2.0" | "MIT" | "ISC" | "BSD-2-Clause" | "BSD-3-Clause" | "0BSD" | "Zlib"
            | "MPL-2.0" | "BSL-1.0" | "CC0-1.0" | "Unlicense" | "Unicode-3.0" | "GPL-2.0-only"
            | "GPL-2.0-or-later" | "GPL-3.0-only" | "GPL-3.0-or-later" | "LGPL-2.1-only"
            | "LGPL-2.1-or-later" | "LGPL-3.0-only" | "LGPL-3.0-or-later" | "AGPL-3.0-only"
            | "AGPL-3.0-or-later"
                if operand =>
            {
                operand = false;
            }
            _ => return false,
        }
    }
    !operand && depth == 0
}

#[derive(Default)]
struct Inventory {
    packages: BTreeMap<String, Package>,
    roots: BTreeSet<String>,
    edges: usize,
    incomplete: bool,
}

impl Inventory {
    fn insert(&mut self, mut package: Package, member: bool) -> Result<String> {
        if self.packages.len() >= MAX_PACKAGES {
            return Err(invalid(&package.manifest, "too many packages"));
        }
        package.license = package.license.filter(|s| !unknown(s));
        for value in [
            package.name.as_str(),
            &package.version,
            package.license.as_deref().unwrap_or(UNKNOWN),
        ] {
            if value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
                return Err(invalid(
                    &package.manifest,
                    "invalid package name, version or license",
                ));
            }
        }
        let mut id = package.purl();
        if self.packages.contains_key(&id) {
            let _ = write!(id, "#{}", self.packages.len());
        }
        if member {
            self.roots.insert(id.clone());
        }
        self.packages.insert(id.clone(), package);
        Ok(id)
    }

    fn link(&mut self, from: &str, to: &str, scope: Scope) -> Result<()> {
        self.edges += 1;
        if self.edges > MAX_EDGES {
            return Err(invalid(from, "too many dependencies"));
        }
        let source = self
            .packages
            .get_mut(from)
            .ok_or_else(|| invalid(from, "unknown package"))?;
        let current = source.dependencies.entry(to.to_owned()).or_insert(scope);
        *current = (*current).min(scope);
        Ok(())
    }

    fn declared(
        &mut self,
        eco: &'static str,
        name: &str,
        version: &str,
        path: &str,
    ) -> Result<String> {
        let package = Package::new(eco, name, version, path, "declared");
        let id = package.purl();
        if self
            .packages
            .get(&id)
            .is_some_and(|p| p.origin == "declared")
        {
            return Ok(id);
        }
        self.insert(package, false)
    }

    fn finish(&self) -> Result<Bom> {
        let mut queue: VecDeque<_> = self.roots.iter().map(|id| (id, Scope::Runtime)).collect();
        let mut reached = BTreeMap::new();
        let mut direct = BTreeSet::new();
        while let Some((id, scope)) = queue.pop_front() {
            if reached.get(id).is_some_and(|prior| *prior <= scope) {
                continue;
            }
            reached.insert(id, scope);
            let package = self
                .packages
                .get(id)
                .ok_or_else(|| invalid(id, "missing dependency"))?;
            for (to, kind) in &package.dependencies {
                if self.roots.contains(id) && !self.roots.contains(to) {
                    direct.insert(to);
                }
                queue.push_back((to, scope.max(*kind)));
            }
        }
        let mut summary = LicenseSummary {
            workspace_packages: self.roots.len(),
            used_dependencies: reached.len() - self.roots.len(),
            direct_dependencies: direct.len(),
            ..Default::default()
        };
        summary.transitive_dependencies = summary.used_dependencies - summary.direct_dependencies;
        let primary = self
            .roots
            .first()
            .filter(|_| self.roots.len() == 1)
            .and_then(|id| self.packages.get(id));
        let name = primary.map_or("workspace", |p| p.name.as_str());
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let root = format!("root:{slug}");
        let mut components = Vec::new();
        let mut dependencies = vec![json!({"ref":root,"dependsOn":self.roots})];
        let mut incomplete = self.incomplete || reached.is_empty();
        for (id, scope) in reached {
            let package = self
                .packages
                .get(id)
                .ok_or_else(|| invalid(id, "missing component"))?;
            let license = package.license.as_deref().unwrap_or(UNKNOWN);
            *summary.by_license.entry(license.to_owned()).or_default() += 1;
            if license == UNKNOWN {
                summary.unknown_license_components.push(id.clone());
            }
            incomplete |= package.origin == "declared" || package.version == UNKNOWN;
            components.push(package.component(id, scope));
            dependencies.push(
                json!({"ref":id,"dependsOn":package.dependencies.keys().collect::<Vec<_>>()}),
            );
        }
        incomplete |= !summary.unknown_license_components.is_empty();
        let document = json!({
            "bomFormat":"CycloneDX","specVersion":"1.6","version":1,
            "metadata":{
                "component":{"bom-ref":root,"type":"application","name":name,
                    "version":primary.map_or(UNKNOWN, |p| p.version.as_str())},
                "tools":{"components":[{"type":"application","name":"critx-workflow","version":env!("CARGO_PKG_VERSION")}]}
            },
            "components":components,"dependencies":dependencies,
            "compositions":[{"bom-ref":"composition:root","aggregate":if incomplete {"incomplete"} else {"complete"},"assemblies":[root]}]
        });
        // Bound serialization before the wire canonicalizer allocates its output.
        drop(encode_json("sbom.cdx.json", &document, MAX_GRAPH_BYTES)?);
        let bytes = critx_wire::canonical_json_bytes(&document)
            .map_err(|_encoding| invalid("sbom.cdx.json", "cannot encode the inventory"))?;
        Ok(Bom {
            document,
            bytes,
            summary,
        })
    }
}

#[derive(Default, Serialize)]
pub(super) struct LicenseSummary {
    pub by_license: BTreeMap<String, usize>,
    pub workspace_packages: usize,
    pub used_dependencies: usize,
    pub direct_dependencies: usize,
    pub transitive_dependencies: usize,
    pub unknown_license_components: Vec<String>,
}

pub(super) struct Bom {
    pub document: Value,
    pub bytes: Vec<u8>,
    pub summary: LicenseSummary,
}

pub(super) fn build(root: &RepositoryRoot, roots: &[String], dev: bool) -> Result<Bom> {
    let sources = Sources::read(root, roots)?;
    let mut inventory = Inventory::default();
    cargo::collect(&sources, &mut inventory, roots, dev)?;
    projects::collect(&sources, &mut inventory, dev)?;
    inventory.finish()
}

pub(super) fn execute(
    root: &RepositoryRoot,
    roots: &[String],
    output: Option<&str>,
    dev: bool,
) -> Result<(Value, u8)> {
    let bom = build(root, roots, dev)?;
    let mut result = json!({
        "output":output, "sbom_sha256":critx_wire::sha256_hex(&bom.bytes).to_string(),
        "component_count":bom.summary.workspace_packages + bom.summary.used_dependencies,
        "license_summary":bom.summary
    });
    if let Some(path) = output {
        commit_json(&resolve_workspace_write_path(root, path)?, &bom.bytes)?;
    } else {
        let fields = result
            .as_object_mut()
            .ok_or_else(|| invalid("sbom.cdx.json", "expected an inventory report object"))?;
        if bom.bytes.len() <= 512 * 1024 {
            fields.insert("sbom".into(), bom.document);
        } else {
            fields.insert(
                "next".into(),
                json!("Specify output to save the complete inventory."),
            );
        }
    }
    Ok((result, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn cargo_fixture(path: &std::path::Path, hash: &str) -> std::io::Result<()> {
        fs::create_dir_all(path.join("crates/app"))?;
        fs::create_dir_all(path.join("vendor/run"))?;
        fs::write(
            path.join("Cargo.toml"),
            r#"[workspace]
members=["crates/*"]
[workspace.package]
version="1.0.0"
license="SUL-1.0"
[workspace.dependencies]
alias={package="run",version="2"}
"#,
        )?;
        fs::write(
            path.join("crates/app/Cargo.toml"),
            r#"[package]
name="app"
version.workspace=true
license.workspace=true
[dependencies]
alias.workspace=true
[dev-dependencies]
harness="1"
"#,
        )?;
        fs::write(
            path.join("vendor/run/Cargo.toml"),
            r#"[package]
name="run"
version="2.0.0"
license="MIT OR Apache-2.0"
"#,
        )?;
        fs::write(
            path.join("Cargo.lock"),
            format!(
                r#"version=4
[[package]]
name="app"
version="1.0.0"
dependencies=["run 2.0.0","harness"]
[[package]]
name="run"
version="2.0.0"
source="registry+https://example.invalid"
checksum="{hash}"
dependencies=["leaf"]
[[package]]
name="leaf"
version="1.0.1"
[[package]]
name="harness"
version="1.1.0"
[[package]]
name="run"
version="1.0.0"
"#
            ),
        )?;
        Ok(())
    }

    #[test]
    fn reachability_scopes_and_evidence() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let hash = "ab".repeat(32);
        cargo_fixture(&path, &hash)?;
        let root = RepositoryRoot::open_absolute(&path)?;
        let bom = build(&root, &[], false)?;
        assert_eq!(build(&root, &[], false)?.bytes, bom.bytes);
        assert_eq!(
            build(&root, &["crates/app".into()], false)?.bytes,
            bom.bytes
        );
        let doc = &bom.document;
        assert_eq!(doc["bomFormat"], "CycloneDX");
        assert_eq!(doc["specVersion"], "1.6");
        assert_eq!(doc["version"], 1);
        assert_eq!(
            doc.pointer("/compositions/0/aggregate"),
            Some(&json!("incomplete"))
        );
        assert_eq!(
            doc.pointer("/components/0/licenses/0/license/name"),
            Some(&json!("SUL-1.0"))
        );
        assert_eq!(
            doc.pointer("/components/2/licenses/0/expression"),
            Some(&json!("MIT OR Apache-2.0"))
        );
        assert_eq!(
            doc.pointer("/components/2/hashes/0/content"),
            Some(&json!(hash))
        );
        assert_eq!(
            doc.pointer("/dependencies/1/dependsOn"),
            Some(&json!(["pkg:cargo/run@2.0.0"]))
        );
        assert_eq!(
            doc.pointer("/dependencies/3/dependsOn"),
            Some(&json!(["pkg:cargo/leaf@1.0.1"]))
        );
        assert_eq!(bom.summary.used_dependencies, 2);
        assert_eq!(bom.summary.direct_dependencies, 1);
        assert_eq!(bom.summary.transitive_dependencies, 1);
        assert_eq!(
            bom.summary.unknown_license_components,
            ["pkg:cargo/leaf@1.0.1"]
        );
        assert_eq!(build(&root, &[], true)?.summary.used_dependencies, 3);
        Ok(())
    }

    #[test]
    fn npm_follows_nested_installations_and_checks_integrity() -> Result<()> {
        let sources = Sources(BTreeMap::from([
            ("package.json".into(),r#"{"name":"web","version":"2","license":"ISC","dependencies":{"one":"*"},"devDependencies":{"test":"1"}}"#.into()),
            ("package-lock.json".into(),r#"{"lockfileVersion":3,"packages":{
                "node_modules/one":{"version":"1","license":"MIT","dependencies":{"two":"2"}},
                "node_modules/two":{"version":"1"},
                "node_modules/one/node_modules/two":{"version":"2","license":"MIT","integrity":"sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="},
                "node_modules/test":{"version":"1"}}}"#.into())
        ]));
        let mut inventory = Inventory::default();
        projects::collect(&sources, &mut inventory, false)?;
        let bom = inventory.finish()?;
        assert_eq!(bom.summary.used_dependencies, 2);
        assert_eq!(
            bom.document.pointer("/components/1/hashes/0/content"),
            Some(&json!("00".repeat(32)))
        );
        assert_eq!(
            bom.document.pointer("/compositions/0/aggregate"),
            Some(&json!("complete"))
        );
        Ok(())
    }
    #[test]
    fn declarations_are_not_reported_as_a_complete_lock() -> Result<()> {
        let sources = Sources(BTreeMap::from([
            ("pyproject.toml".into(), "[project]\nname='app'\nversion='1'\nlicense='MIT'\ndependencies=['tool==1.2.3']".into()),
            ("native/CMakeLists.txt".into(), "project(driver VERSION 2.0)\nfind_package(Lib 1.4)\nFetchContent_Declare(helper GIT_TAG v3)".into()),
        ]));
        let mut inventory = Inventory::default();
        projects::collect(&sources, &mut inventory, false)?;
        let bom = inventory.finish()?;
        assert_eq!(bom.summary.workspace_packages, 2);
        assert_eq!(bom.summary.direct_dependencies, 3);
        assert_eq!(
            bom.document.pointer("/compositions/0/aggregate"),
            Some(&json!("incomplete"))
        );
        assert!(inventory.packages.contains_key("pkg:pypi/tool@1.2.3"));
        assert!(inventory.packages.contains_key("pkg:generic/helper@v3"));
        assert!(inventory.packages.contains_key("pkg:generic/Lib@1.4"));
        Ok(())
    }
}
