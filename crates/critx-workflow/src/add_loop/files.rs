//! Package only the protocol's unique binding set. Verify inventory bodies as streams.
use super::{
    AddBundle, AddGateStatus, BUNDLE, Bytes, INVENTORY, Key, Limits, Path, RecordRef,
    RepositoryRoot, Result, ToolingError, Value, binding, graph, input_key, json, present, store,
};
use crate::workspace::ByteSource;
use critx_wire::{
    ArtifactSet, BodyStatus, INVENTORY_FORMAT, SealedArtifact, read_inventory, sha256_hex,
    verify_inventory,
};
use std::{borrow::Cow, cell::Cell, collections::BTreeSet, fs, io::Read, path::PathBuf};

/// Every input pass, including evidence walks, stream verification and staging,
/// draws from the same allowance. `ByteSource` also serves the GSN readers.
pub(super) struct Reader<'a> {
    pub root: &'a RepositoryRoot,
    remaining_total_bytes: &'a Cell<u64>,
    scanned: Cell<usize>,
    nodes: Cell<usize>,
}

impl<'a> Reader<'a> {
    pub fn new(root: &'a RepositoryRoot, remaining_total_bytes: &'a mut u64) -> Self {
        Self {
            root,
            remaining_total_bytes: Cell::from_mut(remaining_total_bytes),
            scanned: Cell::new(0),
            nodes: Cell::new(Limits::default().json.max_nodes),
        }
    }

    pub fn remaining(&self) -> u64 {
        self.remaining_total_bytes.get()
    }

    pub fn json(&self, bytes: &[u8]) -> Result<Value, critx_wire::Refusal> {
        let mut left = self.nodes.get();
        let parsed =
            critx_wire::parse_bounded_json_with_budget(bytes, Limits::default().json, &mut left);
        self.nodes.set(left);
        parsed.map_err(Into::into)
    }

    pub fn entry(&self, dir: &str) -> Result<()> {
        let count = self.scanned.get() + 1;
        bound(
            dir,
            "artifacts/max_files",
            count as u64,
            Limits::default().artifacts.max_files as u64,
        )?;
        self.scanned.set(count);
        Ok(())
    }

    fn charge(&self, name: &str, len: u64, max: u64) -> Result<(), ToolingError> {
        bound(name, "artifacts/max_file_bytes", len, max)?;
        let ceiling = Limits::default().artifacts.max_total_bytes;
        bound(
            name,
            "artifacts/max_total_bytes",
            ceiling - self.remaining() + len,
            ceiling,
        )?;
        self.remaining_total_bytes.set(self.remaining() - len);
        Ok(())
    }

    pub fn regular(&self, key: &Key) -> Result<Vec<u8>> {
        self.bounded(key, Limits::default().artifacts.max_file_bytes)
    }

    pub fn bounded(&self, key: &Key, max: u64) -> Result<Vec<u8>> {
        let file = store::open_regular(self.root, key)?;
        let len = file.metadata()?.len();
        bound(
            key.as_str(),
            "artifacts/max_file_bytes",
            len,
            Limits::default().artifacts.max_file_bytes,
        )?;
        self.charge(key.as_str(), len, max)?;
        let mut bytes = Vec::new();
        file.take(len + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(format!("file changed while reading {key}").into());
        }
        Ok(bytes)
    }
}

pub(super) fn bound(
    name: &str,
    budget: &'static str,
    observed: u64,
    ceiling: u64,
) -> Result<(), ToolingError> {
    if observed > ceiling {
        return Err(ToolingError::LimitExceeded {
            path: name.to_owned(),
            budget,
            observed,
            ceiling,
        });
    }
    Ok(())
}

impl ByteSource for Reader<'_> {
    fn read(
        &self,
        relative: &Path,
        maximum: usize,
    ) -> Result<(PathBuf, Cow<'_, [u8]>), ToolingError> {
        let name = relative.to_string_lossy().replace('\\', "/");
        let path = self.root.require_file(relative)?;
        let len = path
            .metadata()
            .map_err(|source| ToolingError::Io { path, source })?
            .len();
        self.charge(&name, len, maximum as u64)?;
        self.root
            .read(relative, usize::try_from(len).unwrap_or(maximum))
    }
}

pub(super) fn directory(root: &RepositoryRoot, name: &str, mcp: bool) -> Result<PathBuf> {
    let path = Path::new(name);
    if root.is_overlay() && !mcp && path.is_absolute() {
        let target = root.output(path)?;
        let rel = target.strip_prefix(root.state().canonical_path())?;
        input_key(
            crate::workspace::portable_relative(rel)?
                .to_str()
                .ok_or("invalid directory")?,
        )?;
        return Ok(target);
    }
    let root = root.state();
    if !mcp && path.is_absolute() {
        if let Ok(rel) = path.strip_prefix(root.canonical_path()) {
            input_key(rel.to_str().ok_or("invalid directory")?)?;
            return Ok(root.resolve(rel)?);
        }
        let parent = path.parent().ok_or("select a child directory")?;
        let base = RepositoryRoot::open_absolute(parent)?;
        let leaf = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid directory")?;
        input_key(leaf)?;
        if path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err("refusing a Git internal directory".into());
        }
        return Ok(base.resolve(Path::new(leaf))?);
    }
    input_key(name)?;
    Ok(root.resolve(path)?)
}

pub(super) fn require_empty(dir: &Path) -> Result<()> {
    if dir.try_exists()? && fs::read_dir(dir)?.next().is_some() {
        return Err("choose a new or empty output directory".into());
    }
    Ok(())
}

pub(super) fn json_files(reader: &Reader<'_>, dir: &str) -> Result<Vec<String>> {
    let root = reader.root;
    let mut keys = Vec::new();
    if present(root, dir)? {
        for entry in root.resolve(Path::new(dir))?.read_dir()? {
            reader.entry(dir)?;
            let item = entry?;
            let kind = item.file_type()?;
            if kind.is_symlink() {
                return Err(ToolingError::SymlinkRejected { path: item.path() }.into());
            }
            if kind.is_dir() {
                continue;
            }
            if let Some(name) = item.file_name().to_str().filter(|s| {
                Path::new(s)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            }) {
                keys.push(format!("{dir}/{name}"));
            }
        }
    }
    keys.sort();
    Ok(keys)
}

pub(super) fn entries(bundle: &AddBundle, bytes: &[u8]) -> Result<Vec<Bytes>> {
    let mut all = bundle.all_bindings()?;
    for entry in &all {
        input_key(entry.key.as_str())?;
        let first = entry.key.as_str().split('/').next().unwrap_or_default();
        if first.eq_ignore_ascii_case(INVENTORY) || first.eq_ignore_ascii_case(BUNDLE) {
            return Err("an original conflicts with a reserved handoff name".into());
        }
    }
    all.push(Bytes::of(Key::parse(BUNDLE)?, bytes));
    all.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(all)
}

pub(super) fn describe(
    result: &mut Value,
    dir: &Path,
    count: usize,
    encoded: &[u8],
    inventory: &[u8],
) {
    result["bundle_path"] = json!(dir.join(BUNDLE));
    result["inventory_path"] = json!(dir.join(INVENTORY));
    result["bundle_sha256"] = json!(sha256_hex(encoded));
    result["inventory_sha256"] = json!(sha256_hex(inventory));
    result["entries_count"] = json!(count);
}

pub(super) fn publish(
    reader: &Reader<'_>,
    pending: Option<graph::Pending>,
    dir: &Path,
    entries: &[Bytes],
    encoded: &[u8],
    inventory: &[u8],
) -> Result<()> {
    let parent = dir.parent().ok_or("expected output parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let staging = RepositoryRoot::open_absolute(stage.path())?;
    for entry in entries {
        let name = entry.key.as_str();
        let original;
        let bytes = if name == BUNDLE {
            encoded
        } else {
            let data = if let Some(graph) = pending.as_ref().filter(|g| g.key == entry.key) {
                // The workspace still contains the previous graph, if any.
                graph.bytes.as_slice()
            } else {
                original = reader.regular(&entry.key)?;
                &original
            };
            if Bytes::of(entry.key.clone(), data) != *entry {
                return Err(format!("original changed before sealing: {name}").into());
            }
            data
        };
        let path = staging.resolve(Path::new(name))?;
        fs::create_dir_all(path.parent().ok_or("missing output parent")?)?;
        store::atomic(&path, bytes, false)?;
    }
    store::atomic(&stage.path().join(INVENTORY), inventory, false)?;
    require_empty(dir)?;
    let existed = dir.exists();
    #[cfg(windows)]
    if existed {
        fs::remove_dir(dir)?;
    }
    fs::rename(stage.path(), dir)?;
    // Only publish the graph after a successful directory rename. Roll the
    // directory back into its temporary owner if publishing the graph fails.
    if let Some(graph) = pending
        && let Err(error) = graph.write(reader.root)
    {
        fs::rename(dir, stage.path())?;
        if existed {
            fs::create_dir(dir)?;
        }
        return Err(error);
    }
    Ok(())
}

// Inventory keys are relative to the manifest's directory. Resolve and check every component
// before opening a stream. A missing or unreadable body can never produce a matching row.
fn verify(reader: &Reader<'_>, key: &Key, manifest: &[u8]) -> Result<(Vec<Bytes>, bool)> {
    let limits = Limits::default();
    let root = reader.root;
    reader.json(manifest)?;
    let entries = read_inventory(manifest, &limits)?;
    let (parent, name) = key.as_str().rsplit_once('/').unwrap_or(("", key.as_str()));
    let reference = store::bind(input_key(name)?, manifest, INVENTORY_FORMAT);
    let set = ArtifactSet::new(
        &[SealedArtifact {
            key: name,
            bytes: manifest,
        }],
        limits.artifacts,
    )?;
    let mut originals = Vec::new();
    for entry in &entries {
        let mut original = entry.clone();
        let rel = if parent.is_empty() {
            entry.key.to_string()
        } else {
            format!("{parent}/{}", entry.key)
        };
        original.key = input_key(&rel)?;
        let path = root.resolve(Path::new(&rel))?;
        if path.try_exists()? {
            reader.charge(
                &rel,
                path.metadata()?.len(),
                limits.artifacts.max_file_bytes,
            )?;
        }
        originals.push(original);
    }
    let streams = entries.iter().zip(&originals).filter_map(|(entry, orig)| {
        store::open_regular(root, &orig.key)
            .ok()
            .map(|file| (entry.key.clone(), file))
    });
    let rows = verify_inventory(&reference, &set, streams, &limits)?;
    let valid = !rows.is_empty() && rows.iter().all(|(_, status)| *status == BodyStatus::Match);
    Ok((originals, valid))
}

pub(super) struct Infra {
    pub record: Option<RecordRef>,
    pub evidence: Vec<Bytes>,
    pub valid: bool,
}

pub(super) fn infra(reader: &Reader<'_>, path: Option<&str>) -> Result<Infra> {
    let root = reader.root;
    let mut result = Infra {
        record: None,
        evidence: Vec::new(),
        valid: path.is_none(),
    };
    let Some(name) = path else { return Ok(result) };
    input_key(name)?;
    let path = if root.resolve(Path::new(name))?.is_dir() {
        format!("{name}/{INVENTORY}")
    } else {
        name.to_owned()
    };
    if present(root, &path)? {
        let key = input_key(&path)?;
        let manifest = reader.regular(&key)?;
        let (mut evidence, valid) = verify(reader, &key, &manifest)?;
        let record = store::bind(key, &manifest, INVENTORY_FORMAT);
        evidence.push(binding(&record));
        result = Infra {
            record: Some(record),
            evidence,
            valid,
        };
    }
    Ok(result)
}

fn exact_tree(root: &RepositoryRoot, entries: &[Bytes]) -> Result<bool> {
    let mut files: BTreeSet<_> = entries
        .iter()
        .map(|b| PathBuf::from(b.key.as_str()))
        .collect();
    files.insert(INVENTORY.into());
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for entry in root.canonical_path().join(&dir).read_dir()? {
            let entry = entry?;
            let key = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() && files.iter().any(|f| f.starts_with(&key)) {
                pending.push(key);
            } else if !kind.is_file() || !files.remove(&key) {
                return Ok(false);
            }
        }
    }
    Ok(files.is_empty())
}

fn contains(entries: &[Bytes], pin: &Bytes) -> bool {
    entries
        .binary_search_by(|b| b.key.cmp(&pin.key))
        .ok()
        .and_then(|i| entries.get(i))
        == Some(pin)
}

fn semantics(
    reader: &Reader<'_>,
    bundle: &AddBundle,
    expected: &[Bytes],
    reviews: &mut super::Reviews,
) -> Result<bool> {
    let (lock, version) = super::policy(reader, bundle.guidelines_lock.key.as_str())?;
    if lock.as_ref() != Some(&bundle.guidelines_lock)
        || version.as_deref() != Some(&bundle.policy_version)
    {
        return Ok(false);
    }
    let case = &bundle.assurance_case;
    let (record, facts) = super::argument(reader, case.key.as_str())?;
    if record.as_ref() != Some(case)
        || !facts.bounded
        || facts.revision != bundle.revision.get()
        || !facts.evidence.iter().all(|e| contains(expected, e))
    {
        return Ok(false);
    }
    reviews.select(&facts, lock.as_ref());
    for reference in &bundle.reviews {
        reviews.inspect(reader, reference, &reader.regular(&reference.key)?)?;
    }
    if !reviews.passes(&facts)
        || !bundle.gates.iter().any(|g| {
            g.rule_id == "CX-ADD-CHALLENGE"
                && reviews.evidence.iter().all(|e| contains(&g.evidence, e))
        })
    {
        return Ok(false);
    }
    let nested = infra(
        reader,
        bundle.infra_inventory.as_ref().map(|r| r.key.as_str()),
    )?;
    if !nested.valid || !nested.evidence.iter().all(|e| contains(expected, e)) {
        return Ok(false);
    }
    let Some(transform) = bundle
        .gates
        .iter()
        .find(|row| row.rule_id == "CX-ADD-TRANSFORM")
    else {
        return Ok(false);
    };
    let (records, row) = super::transform::selected(
        reader,
        Some(case),
        &nested,
        transform
            .note
            .as_deref()
            .filter(|_| transform.status == AddGateStatus::Deferred),
        bundle
            .transformations
            .iter()
            .map(|r| r.key.to_string())
            .collect(),
        None,
    )?;
    if records != bundle.transformations || row != *transform || row.status == AddGateStatus::Unmet
    {
        return Ok(false);
    }
    graph::verify(
        reader,
        bundle,
        expected,
        &mut reviews.required,
        facts.unresolved + reviews.objections,
    )
}

pub(super) fn status(
    dir: &Path,
    discovery: Option<&str>,
    examination: Option<&str>,
    caller_reader: &Reader<'_>,
) -> Result<Value> {
    let root = RepositoryRoot::open_absolute(dir)?;
    let mut remaining = Limits::default().artifacts.max_total_bytes;
    let reader = Reader::new(&root, &mut remaining);
    let bytes = reader.bounded(
        &input_key(BUNDLE)?,
        critx_protocol::add::MAX_ADD_BUNDLE_BYTES as u64,
    )?;
    reader.json(&bytes)?;
    let bundle = AddBundle::decode(&bytes, &Limits::default())?;
    let key = input_key(INVENTORY)?;
    let manifest = reader.regular(&key)?;
    let (actual, matched) = verify(&reader, &key, &manifest)?;
    let expected = entries(&bundle, &bytes)?;
    let mut verified =
        bundle.encode()? == bytes && matched && actual == expected && exact_tree(&root, &expected)?;
    let mut reviews = super::Reviews {
        records: bundle.reviews.clone(),
        ..Default::default()
    };
    if verified {
        // Invalid originals in a well-formed handoff fail verification. A limit
        // still refuses the operation because the check could not finish.
        verified =
            match semantics(&reader, &bundle, &expected, &mut reviews).map_err(super::normalize) {
                Ok(valid) => valid,
                Err(error) if super::is_limit(&error) => return Err(error),
                Err(_) => false,
            };
    }
    let pass = verified
        && bundle.gates.iter().map(|g| g.rule_id.as_str()).eq([
            "CX-ADD-BUNDLE-GATE",
            "CX-ADD-CHALLENGE",
            "CX-ADD-CLAIM-FIRST",
            "CX-ADD-GRAPH-IMPACT",
            "CX-ADD-SEPARATION",
            "CX-ADD-TRANSFORM",
        ])
        && bundle.gates.iter().all(|g| {
            g.status == AddGateStatus::Pass
                || (g.rule_id == "CX-ADD-TRANSFORM" && g.status == AddGateStatus::Deferred)
        });
    let all_pass = pass && bundle.gates.iter().all(|g| g.status == AddGateStatus::Pass);
    let mut result = json!({"ok":pass, "verified":verified, "all_gates_pass":all_pass,
        "policy_version":bundle.policy_version, "trace_summary":bundle.trace_summary,
        "gates":bundle.gates, "id":bundle.id, "revision":bundle.revision});
    reviews.describe(&mut result, verified);
    describe(&mut result, dir, actual.len(), &bytes, &manifest);
    if matched || discovery.is_some() || examination.is_some() {
        super::evidence::attach_from_bundle_entries(
            &reader,
            &actual,
            discovery,
            examination,
            caller_reader,
            &mut result,
        )?;
        if (result.get("test_discovery").is_some() || result.get("examination").is_some())
            && let Ok(graph_bytes) = reader.bounded(&bundle.repo_graph.key, 16 * 1024 * 1024)
            && let Ok(parsed_graph) =
                crate::repo_graph::RepoGraph::decode(&graph_bytes, &Limits::default())
        {
            super::evidence::attach_trace(
                &mut result,
                super::evidence::summarize_requirement_trace(&parsed_graph),
            )?;
        }
    }
    Ok(result)
}

#[test]
fn read_and_discovery_limits_include_the_boundary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(&dir.path().canonicalize()?)?;
    let key = input_key("sample.json")?;
    fs::write(dir.path().join(key.as_str()), b"{}")?;
    let mut remaining = 4;
    let reader = Reader::new(&root, &mut remaining);
    reader.regular(&key)?;
    assert_eq!(reader.remaining(), 2);
    reader.read(Path::new(key.as_str()), 2)?;
    assert_eq!(reader.remaining(), 0);
    let error = reader.regular(&key).err().ok_or("missing limit")?;
    assert!(matches!(
        error.downcast_ref::<ToolingError>(),
        Some(ToolingError::LimitExceeded {
            budget: "artifacts/max_total_bytes",
            ..
        })
    ));
    reader
        .scanned
        .set(Limits::default().artifacts.max_files - 1);
    reader.entry("inputs")?;
    assert!(reader.entry("inputs").is_err());
    Ok(())
}
