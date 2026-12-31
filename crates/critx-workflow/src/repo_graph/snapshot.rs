//! Identity and membership of local source bytes. File modes are part of the comparison.
use super::{GraphError, RepositoryRoot, digest, invalid, scan};
use crate::lifecycle::git::git;
use critx_wire::{Bytes, Key, Limits, Sha256Hex};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

#[derive(Debug)]
pub(crate) struct Snapshot {
    pub workspace: String,
    pub files: BTreeMap<String, Bytes>,
    pub modes: BTreeMap<String, String>,
    pub untracked: BTreeSet<String>,
    pub tree: Option<String>,
}

impl Snapshot {
    pub fn manifest(&self) -> Vec<(&str, &str, &str, u64, &Sha256Hex)> {
        self.files
            .iter()
            .map(|(key, b)| {
                (
                    self.workspace.as_str(),
                    key.as_str(),
                    self.modes.get(key).map_or("100644", String::as_str),
                    b.byte_len,
                    &b.sha256,
                )
            })
            .collect()
    }
    pub fn digest(&self) -> Result<Sha256Hex, GraphError> {
        digest(&self.manifest())
    }
    pub fn scannable(&self) -> Vec<String> {
        self.files
            .keys()
            .filter(|key| {
                !key.split('/')
                    .any(|p| p.starts_with('.') || scan::SKIP_DIRS.contains(&p))
            })
            .cloned()
            .collect()
    }
}

fn generated(key: &str) -> bool {
    key == super::DEFAULT_GRAPH_REL
        || key == super::DEFAULT_OVERLAY_REL
        || key == super::overlay::LEGACY
        || key.starts_with(".critx/work/")
        || key.starts_with(".critx/verify/")
        || key.starts_with(".critx/cache/")
        || key.starts_with(".test-chain-nextest/")
}

pub(crate) fn working(root: &RepositoryRoot, roots: &[String]) -> Result<Snapshot, GraphError> {
    scan::selected_roots(roots)?;
    let dir = root.canonical_path();
    let (keys, untracked, tree) = membership(dir, roots)?;
    let mut files = BTreeMap::new();
    let mut modes = BTreeMap::new();
    let mut aliases = BTreeSet::new();
    let limits = Limits::default().artifacts;
    let mut total = 0;
    for name in keys {
        let key = Key::parse(&name).map_err(invalid)?;
        super::validate_safe_rel(&name)?;
        if !aliases.insert(crate::lifecycle::folded(&name).into_owned()) {
            return Err(invalid(format!("conflicting source spelling {name}")));
        }
        let path = root.resolve(Path::new(&name)).map_err(invalid)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(invalid(e)),
        };
        if !meta.is_file() {
            return Err(invalid(format!("unsupported source mode for {name}")));
        }
        if files.len() >= scan::MAX_SCAN_FILES
            || meta.len() > limits.max_file_bytes
            || meta.len() > limits.max_total_bytes - total
        {
            return Err(invalid(format!(
                "source manifest exceeds file or byte limit at {name}"
            )));
        }
        total += meta.len();
        let mut file = fs::File::open(&path).map_err(invalid)?.take(meta.len() + 1);
        let mut h = Sha256::new();
        if std::io::copy(&mut file, &mut h).map_err(invalid)? != meta.len() {
            return Err(invalid(&name));
        }
        let sha256 = Sha256Hex::parse(&format!("{:x}", h.finalize())).map_err(invalid)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if meta.permissions().mode() & 0o111 != 0 {
                modes.insert(name.clone(), "100755".into());
            }
        }
        files.insert(
            name,
            Bytes {
                key,
                sha256,
                byte_len: meta.len(),
            },
        );
    }
    let workspace = workspace_id(&files);
    Ok(Snapshot {
        workspace,
        files,
        modes,
        untracked,
        tree,
    })
}
fn workspace_id(files: &BTreeMap<String, Bytes>) -> String {
    let workspace = if files.contains_key("crates/critx-workflow/Cargo.toml") {
        "critx-workflow"
    } else if files.contains_key("src/add_bundle.rs") {
        "critx-cert"
    } else if files.contains_key("crates/critx-wire/Cargo.toml") {
        "critx-foundation"
    } else {
        "workspace"
    };
    workspace.into()
}

pub(crate) fn revision(dir: &Path, rev: &str, kind: &str) -> Result<String, GraphError> {
    if rev.is_empty()
        || rev.len() > 256
        || rev.starts_with('-')
        || rev.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid("expected a Git revision, without options"));
    }
    let bytes = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{{kind}}}"),
        ],
    )
    .map_err(|e| {
        GraphError::refuse(
            "git_diff_failed",
            rev,
            e.to_string(),
            "use an available Git revision",
        )
    })?;
    let id = std::str::from_utf8(&bytes).map_err(invalid)?.trim();
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid(rev));
    }
    Ok(id.into())
}

/// Read a tree in one cat-file stream. No checkout, filters or hooks.
pub(crate) fn at(dir: &Path, rev: &str) -> Result<(Snapshot, super::GraphView), GraphError> {
    use std::io::{BufRead, BufReader, Write};
    let tree = revision(dir, rev, "tree")?;
    let list = git(dir, &["ls-tree", "-rz", &tree]).map_err(invalid)?;
    let mut keys = vec![];
    let mut aliases = BTreeSet::new();
    for line in std::str::from_utf8(&list)
        .map_err(invalid)?
        .split_terminator('\0')
    {
        let (header, key) = line
            .split_once('\t')
            .ok_or_else(|| invalid("invalid Git entry"))?;
        let (mode, oid) = header.split_once(" blob ").ok_or_else(|| invalid(key))?;
        let key = Key::parse(key).map_err(invalid)?;
        super::validate_safe_rel(key.as_str())?;
        if !matches!(mode, "100644" | "100755")
            || keys.len() >= 16_384
            || !aliases.insert(crate::lifecycle::folded(key.as_str()).into_owned())
        {
            return Err(invalid(format!(
                "unsupported, duplicate or excessive tree entry {key}"
            )));
        }
        keys.push((mode.to_owned(), oid.to_owned(), key));
    }
    // Unbuffered --batch answers each line. Alternate requests and replies so
    // neither pipe fills and a historical read needs no temporary file.
    let (input, mut requests) = std::io::pipe().map_err(invalid)?;
    let (files, modes, bodies) = crate::lifecycle::git::git_input(
        dir,
        &["cat-file", "--batch"],
        input.into(),
        move |pipe| {
            let mut files = BTreeMap::new();
            let mut modes = BTreeMap::new();
            let mut bodies = BTreeMap::new();
            let mut reader = BufReader::new(pipe);
            let mut total = 0_u64;
            let limits = Limits::default().artifacts;
            for (mode, oid, key) in keys {
                writeln!(requests, "{oid}")?;
                let mut line = String::new();
                reader.read_line(&mut line)?;
                let len = line
                    .split_whitespace()
                    .nth(2)
                    .ok_or("short Git header")?
                    .parse::<u64>()?;
                if len > limits.max_file_bytes || len > limits.max_total_bytes - total {
                    return Err("Git snapshot byte limit".into());
                }
                total += len;
                let mut body = vec![0; usize::try_from(len)?];
                reader.read_exact(&mut body)?;
                let mut lf = [0];
                reader.read_exact(&mut lf)?;
                if lf != *b"\n" {
                    return Err("invalid Git framing".into());
                }
                let name = key.to_string();
                if !generated(&name) {
                    if mode == "100755" {
                        modes.insert(name.clone(), mode);
                    }
                    files.insert(name.clone(), Bytes::of(key, &body));
                }
                if len <= scan::MAX_SOURCE_BYTES || name == super::DEFAULT_OVERLAY_REL {
                    bodies.insert(name, body);
                }
            }
            Ok((files, modes, bodies))
        },
    )
    .map_err(invalid)?;
    let snap = Snapshot {
        workspace: workspace_id(&files),
        files,
        modes,
        tree: Some(tree),
        untracked: BTreeSet::new(),
    };
    let graph = scan::from_snapshot(None, &[], &snap, |k, _| {
        bodies
            .get(k)
            .cloned()
            .ok_or_else(|| invalid(format!("missing or oversized {k}")))
    })?;
    let overlay = bodies
        .get(super::DEFAULT_OVERLAY_REL)
        .map(|b| super::GraphOverlay::decode(b, &Limits::default()).map_err(invalid))
        .transpose()?;
    if bodies.contains_key(super::overlay::LEGACY) && overlay.is_none() {
        return Err(invalid(super::overlay::LEGACY));
    }
    Ok((snap, super::GraphView::new(graph, overlay)?))
}

pub(crate) fn changed(a: &Snapshot, b: &Snapshot) -> BTreeSet<String> {
    a.files
        .keys()
        .chain(b.files.keys())
        .filter(|k| a.files.get(*k) != b.files.get(*k) || a.modes.get(*k) != b.modes.get(*k))
        .cloned()
        .collect()
}

fn has_git(dir: &Path) -> Result<bool, GraphError> {
    match dir.join(".git").symlink_metadata() {
        Ok(meta) if meta.is_dir() || meta.is_file() => Ok(true),
        Ok(_) => Err(invalid("expected a Git directory or worktree file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(invalid(e)),
    }
}

// Probe only the subject, never an overlay or a checkout above the umbrella.
fn git_scope<'a>(
    subject: &RepositoryRoot,
    root: &'a Path,
) -> Result<Option<(&'a Path, &'a Path)>, GraphError> {
    let path = subject.resolve(root).map_err(invalid)?;
    if path.is_dir() {
        for repo in root.ancestors() {
            if has_git(&subject.canonical_path().join(repo))? {
                return Ok(Some((repo, root.strip_prefix(repo).map_err(invalid)?)));
            }
        }
    }
    // The workspace scan diagnoses missing roots and non-directories.
    Ok(None)
}

fn git_files(
    dir: &Path,
    repo: &Path,
    filters: &BTreeSet<&Path>,
    keys: &mut BTreeSet<String>,
    untracked: &mut BTreeSet<String>,
) -> Result<(), GraphError> {
    let checkout = dir.join(repo);
    let prefix = scan::scan_key(repo)?;
    let whole_repo = filters.is_empty() || filters.contains(Path::new(""));
    for (tracked, args) in [
        (true, &["ls-files", "-z", "--cached"][..]),
        (
            false,
            &["ls-files", "-z", "--others", "--exclude-standard"][..],
        ),
    ] {
        let names = git(&checkout, args).map_err(invalid)?;
        for key in std::str::from_utf8(&names)
            .map_err(invalid)?
            .split_terminator('\0')
        {
            if generated(key)
                || !tracked && key.starts_with(".critx/")
                || !whole_repo
                    && !Path::new(key)
                        .ancestors()
                        .skip(1)
                        .any(|p| filters.contains(p))
            {
                continue;
            }
            let name = if prefix.is_empty() {
                key.to_owned()
            } else {
                format!("{prefix}/{key}")
            };
            if keys.len() >= scan::MAX_SCAN_FILES && !keys.contains(&name) {
                return Err(scan::file_limit(&name));
            }
            if !tracked {
                untracked.insert(name.clone());
            }
            keys.insert(name);
        }
    }
    Ok(())
}

type Membership = (BTreeSet<String>, BTreeSet<String>, Option<String>);
fn membership(dir: &Path, roots: &[String]) -> Result<Membership, GraphError> {
    let mut keys = BTreeSet::new();
    let mut untracked = BTreeSet::new();
    let mut tree = None;
    if has_git(dir)? {
        let filters = roots.iter().map(Path::new).collect();
        git_files(dir, Path::new(""), &filters, &mut keys, &mut untracked)?;
        if untracked.is_empty()
            && git(dir, &["status", "--porcelain", "-uno"])
                .map_err(invalid)?
                .is_empty()
        {
            tree = git(dir, &["rev-parse", "HEAD^{tree}"])
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .map(|s| s.trim().into());
        }
    } else {
        let mut repos = BTreeMap::<_, BTreeSet<_>>::new();
        let mut plain = Vec::new();
        let mut git_roots = BTreeSet::new();
        if !roots.is_empty() {
            let subject = RepositoryRoot::open_absolute(dir).map_err(invalid)?;
            for root in roots {
                if let Some((repo, filter)) = git_scope(&subject, Path::new(root))? {
                    git_roots.insert(root.as_str());
                    repos.entry(repo).or_default().insert(filter);
                } else {
                    plain.push(root.clone());
                }
            }
        }
        if roots.is_empty() || !plain.is_empty() {
            keys.extend(scan::collect_workspace_files(
                dir,
                &plain,
                &scan::ScanMode::Sources { git_roots },
            )?);
        }
        for (repo, filters) in repos {
            git_files(dir, repo, &filters, &mut keys, &mut untracked)?;
        }
    }
    Ok((keys, untracked, tree))
}
