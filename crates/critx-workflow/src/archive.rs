//! Streaming, digest-addressed derived archives. Integrity is not authenticity.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use critx_wire::{parse_unique_json, sha256_digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{RepositoryRoot, ToolingError, validate_relative_path};

const FORMAT: &str = "critx-artifact-archive/1";
const MAX_JSON: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 65_536;
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_TOTAL: u64 = 4 * 1024 * 1024 * 1024;
const MAX_STREAM: u64 = MAX_TOTAL + MAX_JSON + MAX_FILES as u64 * 1024 + 2048;
static NEXT: AtomicU64 = AtomicU64::new(0);

type Result<T> = std::result::Result<T, ToolingError>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    format: String,
    compression_level: i32,
    mode_policy: ModePolicy,
    exclude: Vec<Rule>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum ModePolicy {
    Private,
    OwnerExecutable,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    reason: String,
    selector: Selector,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Selector {
    Extension(String),
    PathPrefix(String),
    SizeGt(u64),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    input_format: String,
    input_sha256: String,
    policy: Policy,
    population: Population,
    evidence_closure: String,
    files: Vec<Record>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Population {
    Complete,
    Incomplete,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    binding: String,
    path: String,
    bytes: u64,
    sha256: String,
    mode: u32,
    disposition: Disposition,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Disposition {
    Retained {
        checksum: Verified,
    },
    Omitted {
        checksum: Unverified,
        rule_id: String,
        reason: String,
    },
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verified {
    Verified,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Unverified {
    Unverified,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertInput {
    format: String,
    release: crate::Release,
    artifacts: Vec<CertArtifact>,
    bindings: Vec<CertBinding>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertArtifact {
    id: String,
    kind: String,
    path: String,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertBinding {
    path: String,
    sha256: String,
}
struct Source {
    path: PathBuf,
    metadata: Metadata,
}

fn reject(reason: &'static str) -> ToolingError {
    ToolingError::InvalidDocument {
        path: "archive".into(),
        reason,
    }
}
fn io(path: &Path, source: std::io::Error) -> ToolingError {
    ToolingError::Io {
        path: path.to_owned(),
        source,
    }
}
fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let value =
        parse_unique_json(bytes).map_err(|_| reject("malformed or duplicate-key archive JSON"))?;
    serde_json::from_value(value).map_err(|_| reject("invalid closed archive document"))
}
fn read_json(root: &RepositoryRoot, input: &Path) -> Result<Vec<u8>> {
    let path = root.require_file(input)?;
    let mut bytes = Vec::new();
    File::open(&path)
        .map_err(|e| io(&path, e))?
        .take(MAX_JSON + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io(&path, e))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err(reject("archive JSON exceeds 64 MiB"));
    }
    Ok(bytes)
}
fn digest(value: &str) -> Result<()> {
    if value.len() != 71
        || !value.starts_with("sha256:")
        || !value.as_bytes()[7..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return Err(reject("expected canonical sha256 digest"));
    }
    Ok(())
}
fn text(value: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(reject(
            "archive text is empty, oversized or contains controls",
        ));
    }
    Ok(())
}
fn safe_path(value: &str) -> Result<()> {
    text(value, 1024)?;
    validate_relative_path(Path::new(value))?;
    // Enforce one portable spelling, including on Unix; avoid case aliases,
    // Windows devices and trailing-dot/space normalization on every platform.
    for part in value.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit())
        {
            return Err(reject("unsafe or nonportable archive path"));
        }
    }
    Ok(())
}
fn check_policy(policy: &Policy) -> Result<()> {
    if policy.format != "critx-archive-policy/1"
        || !(1..=19).contains(&policy.compression_level)
        || policy.exclude.len() > 64
    {
        return Err(reject("invalid archive policy version or bounds"));
    }
    let mut ids = BTreeSet::new();
    for rule in &policy.exclude {
        text(&rule.id, 64)?;
        text(&rule.reason, 512)?;
        if !ids.insert(&rule.id) {
            return Err(reject("duplicate exclusion rule ID"));
        }
        match &rule.selector {
            Selector::Extension(ext) => {
                text(ext, 32)?;
                if !ext.starts_with('.') || ext.len() == 1 || ext[1..].contains(['.', '/', '\\']) {
                    return Err(reject(
                        "extension selector requires one literal dot-prefixed suffix",
                    ));
                }
            }
            Selector::PathPrefix(path) => safe_path(path)?,
            Selector::SizeGt(_) => {}
        }
    }
    Ok(())
}
fn matching<'a>(policy: &'a Policy, path: &str, size: u64) -> Option<&'a Rule> {
    policy.exclude.iter().find(|rule| match &rule.selector {
        Selector::Extension(ext) => {
            Path::new(path).extension().and_then(|v| v.to_str()) == Some(&ext[1..])
        }
        Selector::PathPrefix(prefix) => {
            path == prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|p| p.starts_with('/'))
        }
        Selector::SizeGt(limit) => size > *limit,
    })
}
fn output_path(root: &RepositoryRoot, output: &Path) -> Result<PathBuf> {
    if !output.is_absolute() {
        return Err(reject("archive output must be an absolute native path"));
    }
    let parent = output
        .parent()
        .ok_or_else(|| reject("output requires an existing parent"))?;
    let parent = RepositoryRoot::open_absolute(parent)?;
    if parent.canonical_path().starts_with(root.canonical_path())
        || root.canonical_path().starts_with(parent.canonical_path())
    {
        return Err(reject("archive output and source roots must be disjoint"));
    }
    let name = output
        .file_name()
        .ok_or_else(|| reject("output requires a filename"))?;
    let path = parent.resolve(Path::new(name))?;
    match fs::symlink_metadata(&path) {
        Ok(_) => Err(reject("archive output already exists")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
        Err(e) => Err(io(&path, e)),
    }
}
fn new_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|e| io(path, e))
}
fn new_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|e| io(path, e))
}
fn mode(metadata: &Metadata, policy: ModePolicy) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if policy == ModePolicy::OwnerExecutable && metadata.permissions().mode() & 0o100 != 0 {
            return 0o700;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, policy);
    }
    0o600
}
fn unchanged(before: &Metadata, after: &Metadata) -> bool {
    if !after.is_file()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
            || before.mode() != after.mode()
        {
            return false;
        }
    }
    true
}
fn header(path: &str, size: u64) -> Result<tar::Header> {
    let mut header = tar::Header::new_ustar();
    header.set_path(path).map_err(|e| io(Path::new(path), e))?;
    header.set_size(size);
    header.set_mode(0o600);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    Ok(header)
}
fn padding(size: u64) -> usize {
    ((512 - size % 512) % 512) as usize
}
fn write_all(output: &mut impl Write, bytes: &[u8]) -> Result<()> {
    output
        .write_all(bytes)
        .map_err(|e| io(Path::new("archive stream"), e))
}
fn read_exact(input: &mut impl Read, bytes: &mut [u8]) -> Result<()> {
    input
        .read_exact(bytes)
        .map_err(|e| io(Path::new("archive stream"), e))
}
fn transfer(
    input: &mut impl Read,
    mut output: Option<&mut dyn Write>,
    size: u64,
    buffer: &mut [u8],
) -> Result<String> {
    let mut remaining = size;
    let mut hash = Sha256::new();
    while remaining != 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        read_exact(input, &mut buffer[..count])?;
        hash.update(&buffer[..count]);
        if let Some(writer) = output.as_deref_mut() {
            writer
                .write_all(&buffer[..count])
                .map_err(|e| io(Path::new("archive payload"), e))?;
        }
        remaining -= count as u64;
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}
type InputRecord = (String, String, String, Option<u64>);

fn input_records(bytes: &[u8]) -> Result<(String, Vec<InputRecord>)> {
    #[derive(Deserialize)]
    struct Header {
        format: String,
    }
    let header: Header =
        serde_json::from_slice(bytes).map_err(|_| reject("invalid archive input format"))?;
    if header.format == critx_wire::INVENTORY_FORMAT {
        let entries = critx_wire::read_inventory(bytes, &critx_wire::Limits::default())
            .map_err(|_| reject("invalid source inventory"))?;
        Ok((
            critx_wire::INVENTORY_FORMAT.into(),
            entries
                .into_iter()
                .enumerate()
                .map(|(i, b)| {
                    (
                        format!("file:{i}"),
                        b.key.to_string(),
                        b.sha256.to_artifact_digest().to_string(),
                        Some(b.byte_len),
                    )
                })
                .collect(),
        ))
    } else {
        let input: CertInput = parse(bytes)?;
        if input.format != "critx-cert-input/1" {
            return Err(reject("unsupported archive input format"));
        }
        let _ = input.release;
        let mut rows = Vec::new();
        for artifact in input.artifacts {
            text(&artifact.id, 96)?;
            text(&artifact.kind, 96)?;
            rows.push((
                format!("artifact:{}", artifact.id),
                artifact.path,
                artifact.sha256,
                None,
            ));
        }
        rows.extend(
            input
                .bindings
                .into_iter()
                .enumerate()
                .map(|(i, b)| (format!("binding:{i}"), b.path, b.sha256, None)),
        );
        Ok(("critx-cert-input/1".into(), rows))
    }
}

/// Create a new self-contained tar.zst outside the source root, checking every retained binding.
/// `input` and optional `policy` are repository-relative. `output` is an absolute native path.
pub fn create(
    root: &RepositoryRoot,
    input: &Path,
    output: &Path,
    policy: Option<&Path>,
) -> Result<Value> {
    let output = output_path(root, output)?;
    let bytes = read_json(root, input)?;
    let policy: Policy = if let Some(path) = policy {
        parse(&read_json(root, path)?)?
    } else {
        Policy {
            format: "critx-archive-policy/1".into(),
            compression_level: 3,
            mode_policy: ModePolicy::Private,
            exclude: Vec::new(),
        }
    };
    check_policy(&policy)?;
    let (input_format, rows) = input_records(&bytes)?;
    if rows.is_empty() || rows.len() > MAX_FILES {
        return Err(reject("archive input population outside 1..65536"));
    }
    let mut files = Vec::with_capacity(rows.len());
    let mut sources = Vec::with_capacity(rows.len());
    for (binding, path, sha256, declared_size) in rows {
        safe_path(&path)?;
        digest(&sha256)?;
        let resolved = root.require_file(Path::new(&path))?;
        let metadata = fs::symlink_metadata(&resolved).map_err(|e| io(&resolved, e))?;
        let size = metadata.len();
        if declared_size.is_some_and(|v| v != size) {
            return Err(reject("source size differs from supplied inventory"));
        }
        let disposition = match matching(&policy, &path, size) {
            Some(rule) => Disposition::Omitted {
                checksum: Unverified::Unverified,
                rule_id: rule.id.clone(),
                reason: rule.reason.clone(),
            },
            None => Disposition::Retained {
                checksum: Verified::Verified,
            },
        };
        files.push(Record {
            binding,
            path,
            bytes: size,
            sha256,
            mode: mode(&metadata, policy.mode_policy),
            disposition,
        });
        sources.push(Source {
            path: resolved,
            metadata,
        });
    }
    let population = if files
        .iter()
        .any(|r| matches!(r.disposition, Disposition::Omitted { .. }))
    {
        Population::Incomplete
    } else {
        Population::Complete
    };
    let manifest = Manifest {
        format: FORMAT.into(),
        input_format,
        input_sha256: sha256_digest(&bytes).to_string(),
        policy,
        population,
        evidence_closure: "not_established".into(),
        files,
    };
    let blobs = check_manifest(&manifest)?;
    let manifest_bytes =
        serde_json::to_vec(&manifest).map_err(|_| reject("cannot serialize archive manifest"))?;
    if manifest_bytes.len() as u64 > MAX_JSON {
        return Err(reject("archive manifest exceeds 64 MiB"));
    }
    // Exclusively owned, same-filesystem staging. Hard-link publication is atomic
    // and no-replace; a failure never removes the caller's destination.
    let parent = output
        .parent()
        .ok_or_else(|| reject("output requires a parent"))?;
    let (temporary, file) = loop {
        let name = parent.join(format!(
            ".critx-archive-{}-{}.partial",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match new_file(&name) {
            Ok(file) => break (name, file),
            Err(ToolingError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        let mut encoder =
            zstd::stream::write::Encoder::new(file, manifest.policy.compression_level)
                .map_err(|e| io(&temporary, e))?;
        encoder
            .include_checksum(true)
            .map_err(|e| io(&temporary, e))?;
        write_all(
            &mut encoder,
            header("manifest.json", manifest_bytes.len() as u64)?.as_bytes(),
        )?;
        write_all(&mut encoder, &manifest_bytes)?;
        write_all(
            &mut encoder,
            &[0; 512][..padding(manifest_bytes.len() as u64)],
        )?;
        let mut buffer = [0_u8; 64 * 1024];
        // Hash each distinct retained path, even for an already stored digest.
        // Repeated bindings share that read; all metadata is rechecked below.
        let mut written = BTreeSet::new();
        let mut read_paths = BTreeSet::new();
        for (record, source) in manifest.files.iter().zip(&sources) {
            if matches!(record.disposition, Disposition::Omitted { .. }) {
                continue;
            }
            if !read_paths.insert(&record.path) {
                continue;
            }
            root.require_file(Path::new(&record.path))?;
            let mut file = File::open(&source.path).map_err(|e| io(&source.path, e))?;
            if !unchanged(
                &source.metadata,
                &file.metadata().map_err(|e| io(&source.path, e))?,
            ) {
                return Err(reject("source changed before archival"));
            }
            let first = written.insert(&record.sha256);
            if first {
                write_all(
                    &mut encoder,
                    header(&blob_name(&record.sha256), record.bytes)?.as_bytes(),
                )?;
            }
            let observed = transfer(
                &mut file,
                if first {
                    Some(&mut encoder as &mut dyn Write)
                } else {
                    None
                },
                record.bytes,
                &mut buffer,
            )?;
            let mut extra = [0];
            if observed != record.sha256
                || file.read(&mut extra).map_err(|e| io(&source.path, e))? != 0
                || !unchanged(
                    &source.metadata,
                    &file.metadata().map_err(|e| io(&source.path, e))?,
                )
            {
                return Err(reject("source changed or supplied SHA256 does not match"));
            }
            if first {
                write_all(&mut encoder, &[0; 512][..padding(record.bytes)])?;
            }
        }
        for (record, source) in manifest.files.iter().zip(&sources) {
            let path = root.require_file(Path::new(&record.path))?;
            if !unchanged(
                &source.metadata,
                &fs::symlink_metadata(&path).map_err(|e| io(&path, e))?,
            ) {
                return Err(reject("source changed during archival"));
            }
        }
        write_all(&mut encoder, &[0; 1024])?;
        let file = encoder.finish().map_err(|e| io(&temporary, e))?;
        file.sync_all().map_err(|e| io(&temporary, e))?;
        fs::hard_link(&temporary, &output).map_err(|e| io(&output, e))?;
        Ok(receipt("archive", &manifest, blobs.len()))
    })();
    fs::remove_file(&temporary).map_err(|e| io(&temporary, e))?;
    result
}
fn blob_name(digest: &str) -> String {
    format!("blobs/sha256/{}", &digest[7..])
}

// Returns unique blobs in first-binding order, never caller-supplied blob paths.
fn check_manifest(manifest: &Manifest) -> Result<Vec<(&str, u64)>> {
    if manifest.format != FORMAT
        || manifest.evidence_closure != "not_established"
        || !matches!(
            manifest.input_format.as_str(),
            critx_wire::INVENTORY_FORMAT | "source-inventory/Hephaestus" | "critx-cert-input/1"
        )
        || manifest.files.is_empty()
        || manifest.files.len() > MAX_FILES
    {
        return Err(reject("unsupported or oversized archive manifest"));
    }
    digest(&manifest.input_sha256)?;
    check_policy(&manifest.policy)?;
    let mut bindings = BTreeSet::new();
    let mut paths: BTreeMap<String, (&str, &str, u64, u32)> = BTreeMap::new();
    let mut blobs = Vec::new();
    let mut sizes = BTreeMap::new();
    let mut retained_total = 0_u64;
    let mut omitted = false;
    for record in &manifest.files {
        text(&record.binding, 128)?;
        safe_path(&record.path)?;
        digest(&record.sha256)?;
        if !bindings.insert(&record.binding)
            || !matches!(record.mode, 0o600 | 0o700)
            || (manifest.policy.mode_policy == ModePolicy::Private && record.mode != 0o600)
        {
            return Err(reject("duplicate binding or forbidden file mode"));
        }
        let folded = record.path.to_lowercase();
        if let Some((path, hash, size, mode)) = paths.get(&folded) {
            if *path != record.path
                || *hash != record.sha256
                || *size != record.bytes
                || *mode != record.mode
            {
                return Err(reject("conflicting or case-aliased source paths"));
            }
        } else {
            paths.insert(
                folded,
                (&record.path, &record.sha256, record.bytes, record.mode),
            );
        }
        match (
            &record.disposition,
            matching(&manifest.policy, &record.path, record.bytes),
        ) {
            (Disposition::Retained { .. }, None) => {
                retained_total = retained_total
                    .checked_add(record.bytes)
                    .ok_or_else(|| reject("archive size overflow"))?;
                if record.bytes > MAX_FILE || retained_total > MAX_TOTAL {
                    return Err(reject(
                        "retained population exceeds 1 GiB/file or 4 GiB total",
                    ));
                }
                if let Some(size) = sizes.insert(&record.sha256, record.bytes) {
                    if size != record.bytes {
                        return Err(reject("one digest has conflicting sizes"));
                    }
                } else {
                    blobs.push((record.sha256.as_str(), record.bytes));
                }
            }
            (
                Disposition::Omitted {
                    rule_id, reason, ..
                },
                Some(rule),
            ) if *rule_id == rule.id && *reason == rule.reason => {
                omitted = true;
            }
            _ => {
                return Err(reject(
                    "disposition does not match deterministic exclusion policy",
                ));
            }
        }
    }
    for path in paths.keys() {
        for (index, _) in path.match_indices('/') {
            if paths.contains_key(&path[..index]) {
                return Err(reject("file and directory paths overlap"));
            }
        }
    }
    if (manifest.population == Population::Incomplete) != omitted {
        return Err(reject("incorrect archive population completeness"));
    }
    Ok(blobs)
}
fn read_header(input: &mut impl Read, path: &str, size: Option<u64>) -> Result<u64> {
    let mut bytes = [0; 512];
    read_exact(input, &mut bytes)?;
    let parsed = tar::Header::from_byte_slice(&bytes)
        .size()
        .map_err(|e| io(Path::new("archive header"), e))?;
    if size.is_some_and(|expected| expected != parsed) || bytes != *header(path, parsed)?.as_bytes()
    {
        return Err(reject(
            "unexpected, unsafe, duplicate or noncanonical tar entry",
        ));
    }
    Ok(parsed)
}
fn read_padding(input: &mut impl Read, size: u64) -> Result<()> {
    let mut bytes = [0; 512];
    read_exact(input, &mut bytes[..padding(size)])?;
    if bytes.iter().any(|b| *b != 0) {
        return Err(reject("nonzero tar padding"));
    }
    Ok(())
}
fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| io(path, e))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}
fn prepare_target(root: &RepositoryRoot, path: &str) -> Result<PathBuf> {
    let target = root.resolve(Path::new(path))?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    }
    // Parents inherit the owned 0700 root boundary on Unix.
    root.resolve(Path::new(path))
}
struct CheckedArchive {
    manifest: Manifest,
    unique_blobs: usize,
    manifest_sha256: String,
}

fn inspect(root: &RepositoryRoot, input: &Path, restore: Option<&Path>) -> Result<CheckedArchive> {
    let path = root.require_file(input)?;
    let mut file = File::open(&path).map_err(|e| io(&path, e))?;
    let before = file.metadata().map_err(|e| io(&path, e))?;
    if before.len() > MAX_STREAM {
        return Err(reject("compressed archive exceeds stream bound"));
    }
    let mut frame = [0; 5];
    file.read_exact(&mut frame).map_err(|e| io(&path, e))?;
    if frame[..4] != [0x28, 0xb5, 0x2f, 0xfd] || frame[4] & 4 == 0 {
        return Err(reject(
            "archive requires a standard zstd frame with content checksum",
        ));
    }
    file.rewind().map_err(|e| io(&path, e))?;
    let mut decoder = zstd::stream::read::Decoder::new(file)
        .map_err(|e| io(&path, e))?
        .single_frame();
    decoder.window_log_max(27).map_err(|e| io(&path, e))?;
    let mut stream = decoder.take(MAX_STREAM + 1);
    let size = read_header(&mut stream, "manifest.json", None)?;
    if size > MAX_JSON {
        return Err(reject("archive manifest exceeds 64 MiB"));
    }
    let mut bytes = vec![0; size as usize];
    read_exact(&mut stream, &mut bytes)?;
    read_padding(&mut stream, size)?;
    let manifest: Manifest = parse(&bytes)?;
    let blobs = check_manifest(&manifest)?;
    let unique_blobs = blobs.len();
    let destination = restore.map(RepositoryRoot::open_absolute).transpose()?;
    let mut destinations: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
    if destination.is_some() {
        let mut paths = BTreeSet::new();
        for record in &manifest.files {
            if matches!(record.disposition, Disposition::Retained { .. })
                && paths.insert(&record.path)
            {
                destinations.entry(&record.sha256).or_default().push(record);
            }
        }
    }
    let mut buffer = [0; 64 * 1024];
    for (hash, size) in blobs {
        read_header(&mut stream, &blob_name(hash), Some(size))?;
        let mut targets = Vec::new();
        if let (Some(directory), Some(records)) = (&destination, destinations.get(hash)) {
            for record in records {
                targets.push((prepare_target(directory, &record.path)?, record.mode));
            }
        }
        let mut first = if let Some((target, _)) = targets.first() {
            Some(new_file(target)?)
        } else {
            None
        };
        let observed = transfer(
            &mut stream,
            first.as_mut().map(|f| f as &mut dyn Write),
            size,
            &mut buffer,
        )?;
        if observed != hash {
            return Err(reject("archive payload SHA256 mismatch"));
        }
        read_padding(&mut stream, size)?;
        if let Some(file) = first {
            file.sync_all().map_err(|e| io(&path, e))?;
        }
        if let Some((source, _)) = targets.first() {
            for (target, _) in targets.iter().skip(1) {
                let mut from = File::open(source).map_err(|e| io(source, e))?;
                let mut to = new_file(target)?;
                if transfer(&mut from, Some(&mut to), size, &mut buffer)? != hash {
                    return Err(reject("restored copy SHA256 mismatch"));
                }
                to.sync_all().map_err(|e| io(target, e))?;
            }
        }
        for (target, mode) in targets {
            set_mode(&target, mode)?;
        }
    }
    let mut end = [0; 1024];
    read_exact(&mut stream, &mut end)?;
    let mut extra = [0];
    if end.iter().any(|v| *v != 0) || stream.read(&mut extra).map_err(|e| io(&path, e))? != 0 {
        return Err(reject(
            "extra archive entries, missing terminator or decompression limit violation",
        ));
    }
    let decoder = stream.into_inner();
    let mut compressed = decoder.finish();
    if compressed.read(&mut extra).map_err(|e| io(&path, e))? != 0 {
        return Err(reject(
            "trailing compressed bytes or concatenated zstd frames",
        ));
    }
    if !unchanged(
        &before,
        &compressed.get_ref().metadata().map_err(|e| io(&path, e))?,
    ) || !unchanged(
        &before,
        &fs::symlink_metadata(root.require_file(input)?).map_err(|e| io(&path, e))?,
    ) {
        return Err(reject("archive changed during verification"));
    }
    Ok(CheckedArchive {
        manifest,
        unique_blobs,
        manifest_sha256: sha256_digest(&bytes).to_string(),
    })
}
fn receipt(command: &str, manifest: &Manifest, unique_blobs: usize) -> Value {
    json!({ "ok": true, "command": command, "format": FORMAT, "unique_blobs": unique_blobs,
        "manifest": manifest, "semantics": "retained byte integrity only; no provenance, authentication, CERT evidence closure, acceptance or release authority" })
}
/// Verify the complete compressed stream without writing or reading source files.
pub fn verify(root: &RepositoryRoot, input: &Path) -> Result<Value> {
    let checked = inspect(root, input, None)?;
    Ok(receipt(
        "archive-verify",
        &checked.manifest,
        checked.unique_blobs,
    ))
}
/// Validate first, then exclusively create a new destination. Clean up only this
/// call's partial directory on ordinary failure. A process crash may leave it.
pub fn restore(root: &RepositoryRoot, input: &Path, output: &Path) -> Result<Value> {
    let output = output_path(root, output)?;
    let validated = inspect(root, input, None)?;
    new_directory(&output)?;
    let result = (|| {
        let checked = inspect(root, input, Some(&output))?;
        // The second full pass binds the exact prevalidated manifest bytes too.
        if checked.manifest_sha256 != validated.manifest_sha256 {
            return Err(reject("archive manifest changed before restoration"));
        }
        Ok(receipt(
            "archive-restore",
            &checked.manifest,
            checked.unique_blobs,
        ))
    })();
    if result.is_err() {
        fs::remove_dir_all(&output).map_err(|e| io(&output, e))?;
    }
    result
}

#[cfg(test)]
mod tests;
