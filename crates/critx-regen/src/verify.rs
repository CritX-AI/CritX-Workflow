//! Read installed bytes, never paths selected by the inventory or by a URL.
use super::{MAX_OUTPUT_BYTES, MAX_PRODUCTS, read_bounded, require_directory, shell_files};
use anyhow::{Context, Result, ensure};
use critx_regen::{DocumentationIdentity, site};
use regen_core::ArtifactStorage;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

mod links;

#[cfg(test)]
mod tests;

const MANIFEST: &str = "regen-manifest.json";
const EDITION: &str = "inventory.json";
const GUIDES: [&str; 5] = [
    "ARTIFACT-SIGNING.md",
    "DURABLE-HANDOFF.md",
    "DURABLE-RELEASE.md",
    "HOSTS.md",
    "NATIVE.md",
];

#[derive(Clone, Debug, clap::Args)]
pub(super) struct Options {
    /// Installed manual containing regen-manifest.json.
    #[arg(long)]
    root: PathBuf,
    /// Original documentation directory, including identity.toml and content.
    #[arg(long)]
    source: PathBuf,
    /// Also resolve suite URLs against the other installed manual.
    #[arg(long, requires = "peer_source")]
    peer_root: Option<PathBuf>,
    /// Original documentation directory of the other manual.
    #[arg(long, requires = "peer_root")]
    peer_source: Option<PathBuf>,
}

pub(super) fn run(options: &Options) -> Result<()> {
    let mut manuals = vec![inspect(&options.root, &options.source)?];
    if let Some((root, source)) = options
        .peer_root
        .as_deref()
        .zip(options.peer_source.as_deref())
    {
        let peer = inspect(root, source)?;
        ensure!(
            manuals.first().is_some_and(|m| m.mount != peer.mount),
            "supply one Workflow and one CERT manual"
        );
        manuals.push(peer);
    }
    let reports = manuals
        .iter()
        .map(|manual| {
            let counts = links::check(manual, &manuals)?;
            Ok(json!({"mount": manual.mount, "files": manual.files.len(),
            "manifest": manual.manifest, "edition_inventory": manual.edition,
            "original_sources_checked": manual.originals, "links": counts}))
        })
        .collect::<Result<Vec<_>>>()?;
    super::output(
        json!({"format":"critx.manual-reading-check/2", "manuals":reports,
        "scope":"Installed bytes, originals and static references only. No network requests, browser execution or publication decision."}),
    )
}

struct Manual {
    mount: String,
    prefix: String,
    files: BTreeSet<String>,
    manifest: Value,
    edition: Option<Value>,
    originals: usize,
    links: links::Index,
}

fn directory(path: &Path) -> Result<PathBuf> {
    // The operator may enter through an OS alias such as /tmp on macOS.
    // The selected root and all members below it must still be real entries.
    require_directory(path)?;
    Ok(path.canonicalize()?)
}

fn population(root: &Path) -> Result<BTreeSet<String>> {
    require_directory(root)?;
    let mut pending = vec![root.to_owned()];
    let mut names = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut total = 0;
    let mut directories = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF-8 filename")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            ensure!(
                regen_core::portable_path(&name)
                    && name.split('/').count() <= 64
                    && names.insert(name.to_ascii_lowercase()),
                "unsafe, deep or case-colliding path: {name:?}"
            );
            critx_wire::Key::parse(&name)?.check_destination()?;
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                directories += 1;
                ensure!(
                    directories <= MAX_PRODUCTS,
                    "tree exceeds {MAX_PRODUCTS} directories at {name}"
                );
                pending.push(path);
            } else {
                ensure!(metadata.is_file(), "not a regular file: {name}");
                ensure!(
                    files.len() < MAX_PRODUCTS && metadata.len() <= MAX_OUTPUT_BYTES - total,
                    "tree exceeds {MAX_PRODUCTS} files or {MAX_OUTPUT_BYTES} bytes at {name}"
                );
                total += metadata.len();
                files.insert(name);
            }
        }
    }
    Ok(files)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    destination: String,
    artifact: ArtifactStorage,
}

fn binding(bytes: &[u8]) -> Value {
    json!({"bytes": bytes.len(), "sha256": regen_core::sha256(bytes)})
}

fn inspect(root: &Path, source: &Path) -> Result<Manual> {
    let root = directory(root)?;
    let source = directory(source)?;
    ensure!(
        !root.starts_with(&source) && !source.starts_with(&root),
        "use separate manual and source directories"
    );
    let identity =
        DocumentationIdentity::from_toml_bytes(&read_bounded(&source.join("identity.toml"))?)?;
    let mount = identity.route_prefix;
    ensure!(
        matches!(mount.as_str(), "/workflow" | "/cert"),
        "unsupported manual mount: {mount}"
    );
    let files = population(&root)?;
    let prefix = if files.contains("index.html") {
        String::new()
    } else {
        format!("{}/", mount.trim_start_matches('/'))
    };
    ensure!(
        files.contains(&format!("{prefix}index.html")),
        "missing {mount} home page"
    );
    let bytes = read_bounded(&root.join(MANIFEST))?;
    let manifest = binding(&bytes);
    let inventory = native_inventory(&bytes, &files)?;
    let edition = if files.contains(EDITION) {
        let bytes = read_bounded(&root.join(EDITION))?;
        let outer = critx_wire::parse_unique_json(&bytes).context(EDITION)?;
        let bindings = outer
            .get("files")
            .and_then(Value::as_object)
            .context("missing edition files")?;
        ensure!(
            outer.get("format").and_then(Value::as_str) == Some("critx-atlas-edition-inventory/1")
                && prefix.is_empty()
                && outer.get("entrypoints") == Some(&json!({"home":"index.html"}))
                && bindings.len() + 1 == files.len()
                && bindings.get(MANIFEST) == Some(&manifest),
            "edition inventory, entrypoint or manifest differs"
        );
        for (name, artifact) in &inventory {
            ensure!(
                bindings.get(name)
                    == Some(&json!({"bytes":artifact.len(), "sha256":artifact.digest()})),
                "edition binding differs: {name}"
            );
        }
        Some(binding(&bytes))
    } else {
        None
    };
    ensure!(
        inventory.len() + 1 + usize::from(edition.is_some()) == files.len(),
        "unlisted files in {mount} manual"
    );

    let originals = originals(&source, &prefix, &mount, &inventory)?;
    let mut links = links::Index::default();
    for (name, artifact) in &inventory {
        let bytes = read_bounded(&root.join(name))?;
        artifact
            .verify(&bytes)
            .with_context(|| format!("installed bytes differ: {name}"))?;
        links
            .index(name, &bytes)
            .with_context(|| format!("invalid references in {mount}/{name}"))?;
    }
    Ok(Manual {
        mount,
        prefix,
        files,
        manifest,
        edition,
        originals,
        links,
    })
}

fn native_inventory(
    bytes: &[u8],
    files: &BTreeSet<String>,
) -> Result<BTreeMap<String, ArtifactStorage>> {
    let mut native = critx_wire::parse_unique_json(bytes).context(MANIFEST)?;
    ensure!(
        native.get("format").and_then(Value::as_str) == Some(site::INVENTORY_FORMAT)
            && native.get("inventory_self").and_then(Value::as_str)
                == Some("excluded_to_avoid_recursive_digest")
            && native.get("domain_acceptance").and_then(Value::as_bool) == Some(false)
            && native.get("external_authority").and_then(Value::as_bool) == Some(false),
        "unsupported native inventory: {MANIFEST}"
    );
    let mut inventory = BTreeMap::new();
    for row in native
        .get_mut("files")
        .and_then(Value::as_array_mut)
        .context("missing inventory files")?
    {
        let Entry {
            destination,
            artifact,
        } = serde_json::from_value(row.take()).context("invalid native inventory entry")?;
        ensure!(
            destination != MANIFEST && destination != EDITION && files.contains(&destination),
            "missing or recursive inventory destination: {destination:?}"
        );
        ensure!(
            inventory.insert(destination, artifact).is_none(),
            "duplicate inventory destination"
        );
    }
    Ok(inventory)
}

fn originals(
    source: &Path,
    prefix: &str,
    mount: &str,
    inventory: &BTreeMap<String, ArtifactStorage>,
) -> Result<usize> {
    let compare = |name: &str, original: &Path| -> Result<()> {
        let artifact = inventory
            .get(name)
            .with_context(|| format!("missing download: {name}"))?;
        artifact
            .verify(&read_bounded(original)?)
            .with_context(|| format!("download differs from {}", original.display()))?;
        Ok(())
    };
    let mut count = 0;
    for relative in population(&source.join("content"))? {
        let path = format!("content/{relative}");
        if site::page_source(&path).is_some() {
            ensure!(
                Path::new(&path).extension().is_some_and(|ext| ext == "md"),
                "unexpected page source: {path}"
            );
            compare(&format!("{prefix}sources/{path}"), &source.join(path))?;
            count += 1;
        }
    }
    let downloads = inventory
        .keys()
        .filter(|name| name.starts_with("sources/") || name.contains("/sources/"))
        .count();
    ensure!(
        count > 0 && count == downloads,
        "unexpected or missing authored downloads for {mount}"
    );
    if mount == "/workflow" {
        let public = directory(&source.join("public"))?;
        let guides = directory(&public.join("guides"))?;
        let crates = directory(
            &source
                .parent()
                .context("missing Workflow checkout")?
                .join("crates"),
        )?;
        let crate_root = directory(&crates.join("critx-workflow"))?;
        for guide in GUIDES {
            let name = format!("{prefix}guides/{guide}");
            compare(&name, &guides.join(guide))?;
            compare(&name, &crate_root.join(guide))?;
        }
    }
    let assets = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}assets/")
    };
    for (name, bytes) in shell_files() {
        if let Some(component) = inventory.get(&format!("{assets}{name}")) {
            component
                .verify(bytes)
                .with_context(|| format!("shell component differs: {name}"))?;
        }
    }
    Ok(count)
}
