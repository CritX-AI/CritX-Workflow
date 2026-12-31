//! Write assignments are capabilities over repository keys, never shell command text.
use super::{GraphError, digest, impact::Set, invalid, scan, validate_safe_rel};
use critx_wire::{Key, Sha256Hex};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(super) fn finalizers() -> Set {
    [
        "assurance-case.json",
        "ci/lint-sites.toml",
        "ci/lint-sites.tsv",
        "Cargo.lock",
        "fuzz/Cargo.lock",
        "CHANGELOG.md",
        super::DEFAULT_OVERLAY_REL,
        super::DEFAULT_GRAPH_REL,
        "ci/proof-digests.json",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}
pub(super) fn reserved(key: &str) -> bool {
    let key = crate::lifecycle::folded(key.trim_end_matches('/'));
    matches!(
        key.rsplit('/').next(),
        Some("cargo.lock" | "assurance-case.json" | "changelog.md" | "digests.json")
    ) || key.starts_with("ci/lint-sites.")
        || key.ends_with("/proofs/results.json")
        || key.ends_with("/proofs/production.json")
        || key == ".critx"
        || key.starts_with(".critx/")
}
pub(super) fn validate(pattern: &str) -> Result<(), GraphError> {
    let key = pattern.strip_suffix('/').unwrap_or(pattern);
    Key::parse(key).map_err(invalid)?;
    validate_safe_rel(key)
}
// Matching patterns form a chain of prefixes of the same folded key.
fn specificity(pattern: &str, key: &str) -> Option<usize> {
    let pattern = crate::lifecycle::folded(pattern);
    (pattern == key || pattern.ends_with('/') && key.starts_with(pattern.as_ref()))
        .then_some(pattern.len())
}
// A file and a directory cannot occupy the same portable destination.
// Index once per assignment when comparing against the full source manifest.
pub(super) struct Paths(Set);
impl Paths {
    pub(super) fn new(keys: &Set) -> Self {
        Self(
            keys.iter()
                .map(|k| crate::lifecycle::folded(k.trim_end_matches('/')).into_owned())
                .collect(),
        )
    }

    pub(super) fn insert(&mut self, key: &str) -> bool {
        self.0
            .insert(crate::lifecycle::folded(key.trim_end_matches('/')).into_owned())
    }

    pub(super) fn covers(&self, key: &str) -> bool {
        self.covers_folded(&crate::lifecycle::folded(key.trim_end_matches('/')))
    }

    fn covers_folded(&self, folded: &str) -> bool {
        self.0.contains(folded)
            || folded
                .match_indices('/')
                .any(|(i, _)| folded.get(..i).is_some_and(|p| self.0.contains(p)))
    }

    pub(super) fn conflicts(&self, key: &str) -> bool {
        let folded = crate::lifecycle::folded(key.trim_end_matches('/'));
        let prefix = format!("{folded}/");
        self.covers_folded(&folded)
            || self
                .0
                .range::<String, _>(&prefix..)
                .next()
                .is_some_and(|p| p.starts_with(&prefix))
    }
}

pub(super) fn overlaps(a: &Set, b: &Set) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let paths = Paths::new(a);
    b.iter().any(|key| paths.conflicts(key))
}

#[cfg(test)]
#[test]
fn portable_overlap_uses_component_boundaries_in_both_directions() {
    for (left, right, expected) in [
        ("src/foo", &["src/foo-bar.rs", "src/foo/a.rs"][..], true),
        ("src/foo", &["src/foo/"], true),
        ("src/Foo/", &["src/foo/bar.rs"], true),
        ("src/Foo", &["src/foo/"], true),
        ("src/foo", &["src/foo-bar.rs", "src/foo.rs"], false),
    ] {
        let a = Set::from([left.into()]);
        let b = right.iter().map(|s| (*s).into()).collect();
        assert_eq!(overlaps(&a, &b), expected);
        assert_eq!(overlaps(&b, &a), expected);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub wave: usize,
    pub task_ids: Set,
    pub worktree_id: String,
    pub base: String,
    pub write_allowed: Set,
    pub read_only: Set,
    pub finalizer_only: Set,
    pub inputs_sha256: Sha256Hex,
    pub required_checks: Set,
}

impl Assignment {
    pub(super) fn sealed(&self) -> Result<serde_json::Value, GraphError> {
        let mut row = serde_json::to_value(self).map_err(invalid)?;
        crate::repo_graph::put(&mut row, "fence_sha256", serde_json::json!(digest(self)?))?;
        Ok(row)
    }

    /// Check the independently retained digest before using a supplied worker row.
    ///
    /// # Errors
    /// Malformed, stale or substituted assignments are refused.
    pub fn load(path: &Path, expected: &str) -> Result<Self, GraphError> {
        let bytes = scan::read_bounded_regular(path, super::MAX_GRAPH_BYTES, "write fence")?;
        let mut row = critx_wire::parse_unique_json(&bytes).map_err(invalid)?;
        let hash = row
            .as_object_mut()
            .and_then(|v| v.remove("fence_sha256"))
            .ok_or_else(|| invalid("missing fence digest"))?;
        if hash.as_str() != Some(expected) || digest(&row)?.to_string() != expected {
            return Err(invalid("write fence binding changed"));
        }
        let result: Self = serde_json::from_value(row).map_err(invalid)?;
        if digest(&result)?.to_string() != expected {
            return Err(invalid("noncanonical fence"));
        }
        for key in result
            .write_allowed
            .iter()
            .chain(&result.read_only)
            .chain(&result.finalizer_only)
        {
            validate(key)?;
        }
        Ok(result)
    }

    /// Check every present endpoint. The absence of both endpoints is ambiguous.
    ///
    /// # Errors
    /// Denies writes outside allowed keys and all finalizer edits.
    pub fn check(&self, from: Option<&str>, to: Option<&str>) -> Result<(), GraphError> {
        let rights = |key: &str| {
            let folded = crate::lifecycle::folded(key);
            let write = self
                .write_allowed
                .iter()
                .filter_map(|p| specificity(p, &folded))
                .max();
            let allowed = !key.ends_with('/') && validate(key).is_ok() && write.is_some();
            // An ancestor read protects siblings outside the assigned writes.
            // A more specific or equal read still protects its own subtree.
            let forbidden = reserved(key)
                || self
                    .finalizer_only
                    .iter()
                    .any(|p| specificity(p, &folded).is_some())
                || self
                    .read_only
                    .iter()
                    .filter_map(|p| specificity(p, &folded))
                    .any(|read| Some(read) >= write);
            (allowed, forbidden)
        };
        if !crate::decisions::permitted(from.map(rights), to.map(rights)) {
            return Err(GraphError::refuse(
                "write_fence_denied",
                &self.worktree_id,
                "mutation outside assigned writes",
                "return the conflicting keys to the planner",
            ));
        }
        Ok(())
    }
}

/// A disposable, detached subject for shell workers. Only a validated patch returns.
#[derive(Debug)]
pub struct Projection {
    pub path: std::path::PathBuf,
    owner: std::path::PathBuf,
    row: Assignment,
    pin: Sha256Hex,
}
impl Assignment {
    /// Check the base and complete source manifest before making a projection.
    ///
    /// # Errors
    /// The selected worker must have an unmodified, current assignment.
    pub fn checkout(&self, dir: &Path) -> Result<(), GraphError> {
        use super::snapshot;
        if snapshot::revision(dir, "HEAD", "commit")? != self.base
            || !crate::lifecycle::git::git(dir, &["status", "--porcelain", "--untracked-files=all"])
                .map_err(invalid)?
                .is_empty()
        {
            return Err(invalid("fence requires the planned clean worktree"));
        }
        let basis = super::worktree::basis(dir, &self.base)?;
        if digest(&basis)? != self.inputs_sha256 {
            return Err(invalid("planned source or configuration changed"));
        }
        Ok(())
    }
    /// Populate a private working directory from Git objects without linking any refs.
    ///
    /// # Errors
    /// Source drift, missing objects and nonportable paths refuse dispatch.
    pub fn project(self, dir: &Path, path: &Path) -> Result<Projection, GraphError> {
        use crate::lifecycle::git::git;
        self.checkout(dir)?;
        let objects = git(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
        )
        .map_err(invalid)?;
        let source = std::str::from_utf8(&objects).map_err(invalid)?.trim_end();
        if source.contains(['\n', '\r']) {
            return Err(invalid("unrepresentable Git object store"));
        }
        std::fs::create_dir(path).map_err(invalid)?;
        git(path, &["init", "--template="]).map_err(invalid)?;
        std::fs::write(
            path.join(".git/objects/info/alternates"),
            format!("{source}\n"),
        )
        .map_err(invalid)?;
        git(path, &["update-ref", "--no-deref", "HEAD", &self.base]).map_err(invalid)?;
        git(path, &["read-tree", "--reset", "-u", &self.base]).map_err(invalid)?;
        let pin = digest(&self)?;
        Ok(Projection {
            path: path.to_owned(),
            owner: dir.to_owned(),
            row: self,
            pin,
        })
    }
}
impl Projection {
    /// Reconcile commits, index, working bytes and untracked files even on failure.
    ///
    /// # Errors
    /// A denied endpoint or source change leaves the projection private.
    pub fn finish(&self, publish: bool) -> Result<Set, GraphError> {
        use crate::lifecycle::git::git;
        if digest(&self.row)? != self.pin {
            return Err(invalid("private assignment changed"));
        }
        let base = self.row.base.as_str();
        let mut keys = Set::new();
        for args in [
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                base,
                "HEAD",
                "--",
            ][..],
            &[
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                base,
                "--",
            ],
            &["diff", "--name-only", "--no-renames", "-z", "--"],
            &["ls-files", "--others", "--exclude-standard", "-z"],
        ] {
            let bytes = git(&self.path, args).map_err(invalid)?;
            for k in std::str::from_utf8(&bytes)
                .map_err(invalid)?
                .split_terminator('\0')
            {
                self.row.check(Some(k), Some(k))?;
                if keys.len() >= 16_384 {
                    return Err(invalid("mutation scope exceeded"));
                }
                keys.insert(k.into());
            }
        }
        self.row.checkout(&self.owner)?;
        if keys.is_empty() {
            return Ok(keys);
        }
        let root = super::RepositoryRoot::open_absolute(&self.path).map_err(invalid)?;
        super::snapshot::working(&root, &[])?;
        git(&self.path, &["add", "-A", "--", "."]).map_err(invalid)?;
        let bytes = git(
            &self.path,
            &[
                "diff",
                "--cached",
                "--binary",
                "--no-ext-diff",
                "--no-renames",
                base,
                "--",
            ],
        )
        .map_err(invalid)?;
        if !bytes.is_empty() {
            let patch = self
                .path
                .parent()
                .ok_or_else(|| invalid("missing private run"))?
                .join("changes.patch");
            std::fs::write(&patch, bytes).map_err(invalid)?;
            let name = patch
                .to_str()
                .ok_or_else(|| invalid("invalid patch name"))?;
            git(&self.owner, &["apply", "--check", "--", name]).map_err(invalid)?;
            if publish {
                git(&self.owner, &["apply", "--", name]).map_err(invalid)?;
            }
        }
        Ok(keys)
    }
}

/// Coalesce editor notifications without running the build in the hook process.
///
/// # Errors
/// Invalid keys, stale private data and publication failures are reported.
pub fn enqueue(root: &super::RepositoryRoot, keys: &Set) -> Result<(), GraphError> {
    let file = super::resolve_workspace_write_path(root, ".critx/cache/affected.json")?;
    let mut pending = Set::new();
    if file.is_file() {
        let bytes = scan::read_bounded_regular(&file, 1 << 20, "affected queue")?;
        let prior = critx_wire::parse_unique_json(&bytes).map_err(invalid)?;
        if prior.get("status").and_then(serde_json::Value::as_str) == Some("pending") {
            pending = serde_json::from_value(
                prior
                    .get("keys")
                    .cloned()
                    .ok_or_else(|| invalid("missing queue keys"))?,
            )
            .map_err(invalid)?;
        }
    }
    for key in keys {
        validate(key)?;
        if !key.starts_with(".critx/")
            && !key.starts_with("target/")
            && !key.starts_with(".test-chain-nextest/")
        {
            pending.insert(key.clone());
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    // Retain the stamped brief as a baseline. Its manifest prevents stale reads.
    let snapshot = super::snapshot::working(root, &[])?.digest()?;
    let row = serde_json::json!({"status":"pending","snapshot":snapshot,"keys":pending,"request":{"action":"run","incremental":true}});
    let bytes = super::encode_json("affected", &row, 1 << 20)?;
    super::commit_json(&file, &bytes)
}

#[cfg(test)]
#[test]
fn projection_checks_every_destination_before_publishing()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use crate::lifecycle::git::git;
    use std::fs;
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("owner");
    fs::create_dir_all(dir.join("src"))?;
    git(&dir, &["init", "--template="])?;
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\n",
    )?;
    fs::write(dir.join("src/lib.rs"), "pub fn run(){}\n")?;
    git(&dir, &["add", "."])?;
    git(
        &dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "fixture",
        ],
    )?;
    let base = super::snapshot::revision(&dir, "HEAD", "commit")?;
    let row = Assignment {
        wave: 1,
        base: base.clone(),
        inputs_sha256: digest(&super::worktree::basis(&dir, &base)?)?,
        task_ids: Set::from(["example".into()]),
        worktree_id: "one".into(),
        write_allowed: Set::from(["src/".into(), ".critx".into()]),
        read_only: Set::new(),
        finalizer_only: finalizers(),
        required_checks: Set::new(),
    };
    for key in [
        "src/Cargo.lock",
        "src/cargo.lock",
        ".critx",
        ".CRITX",
        ".critx/",
        ".CRITX/",
    ] {
        assert!(row.check(None, Some(key)).is_err(), "{key}");
        assert!(reserved(key), "{key}");
        assert!(row.check(Some(key), Some("src/new.rs")).is_err());
    }
    assert!(!reserved(".critx-tools/"));
    row.check(None, Some("src/other.lock"))?;
    let worker = temp.path().join("private");
    let projection = row.project(&dir, &worker)?;
    fs::write(worker.join("src/new.rs"), "pub fn new() {}\n")?;
    fs::write(worker.join("Cargo.lock"), "outside")?;
    assert!(projection.finish(true).is_err());
    assert!(!dir.join("src/new.rs").exists());
    fs::remove_file(worker.join("Cargo.lock"))?;
    let keys = projection.finish(true)?;
    assert!(keys.contains("src/new.rs"));
    assert_eq!(
        fs::read(dir.join("src/new.rs"))?,
        fs::read(worker.join("src/new.rs"))?
    );
    Ok(())
}
