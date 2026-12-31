//! Read Git objects from a fixed revision; diff both sides of renames.
use super::*;
use std::{
    io::Read,
    process::{Command, Stdio},
};

pub(crate) fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    git_input(root, args, Stdio::null(), |pipe| {
        bounded_output(pipe, Limits::default().artifacts.max_file_bytes)
    })
}

pub(crate) fn git_input<T: Send + 'static>(
    root: &Path,
    args: &[&str],
    input: Stdio,
    read: impl FnOnce(std::process::ChildStdout) -> Result<T> + Send + 'static,
) -> Result<T> {
    let program = if cfg!(windows) { "git.exe" } else { "git" };
    let exe = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(program))
        .find(|p| p.is_file())
        .ok_or("Git executable unavailable: include Git's installation directory on PATH")?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(root).env_clear();
    #[cfg(windows)]
    if let Some(v) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", v);
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let child = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_GRAFT_FILE", null)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-replace-objects",
            "--shallow-file",
            "",
            "-c",
            "core.commitGraph=false",
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .stdin(input)
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let (status, output) = read_child(child, std::time::Duration::from_secs(30), read)?;
    if !status.success() {
        return Err(format!("Git {} failed", args.first().unwrap_or(&"read")).into());
    }
    Ok(output)
}

fn bounded_output(pipe: impl Read, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err("child output exceeds bound".into());
    }
    Ok(bytes)
}

pub(crate) fn bounded_child(
    child: std::process::Child,
    max: u64,
    timeout: std::time::Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    read_child(child, timeout, move |pipe| bounded_output(pipe, max))
}

/// Drain without blocking the lock holder beyond its deadline, including a child that never writes.
fn read_child<T: Send + 'static>(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    read: impl FnOnce(std::process::ChildStdout) -> Result<T> + Send + 'static,
) -> Result<(std::process::ExitStatus, T)> {
    let pipe = child.stdout.take().ok_or("missing child stdout")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(read(pipe));
    });
    let deadline = std::time::Instant::now() + timeout;
    let result = (|| -> Result<_> {
        let output = rx.recv_timeout(timeout)??;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok((status, output));
            }
            if std::time::Instant::now() >= deadline {
                return Err("child deadline exceeded".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
pub(crate) fn head(root: &Path) -> Result<String> {
    let h = String::from_utf8(git(root, &["rev-parse", "--verify", "HEAD^{commit}"])?)?;
    let h = h.trim();
    if !matches!(h.len(), 40 | 64) || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("invalid Git commit".into());
    }
    Ok(h.into())
}
pub(crate) fn object(root: &Path, rev: &str, key: &Key) -> Result<Vec<u8>> {
    git(root, &["cat-file", "blob", &format!("{rev}:{key}")])
}
pub(super) const PINS_FILE: &str = "critx-workflow/targets.json";
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Base {
    pub commit: String,
    #[serde(default)]
    pub policy_commit: String,
    #[serde(default)]
    pub fork_point: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub target_source: String,
    #[serde(default)]
    pub target_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_file_sha256: Option<critx_wire::Sha256Hex>,
    pub target_commit: Option<String>,
    pub outside_target: bool,
}
impl Base {
    pub(super) fn tailoring_limit(&self) -> Option<String> {
        if self.target_source == "operator" && self.target_kind == "commit" {
            return (self.fork_point != self.policy_commit).then(||
                format!("work is behind the pinned target; rules read at the pin {}; base the work on it to use tailorings", self.policy_commit));
        }
        Some(if self.target_source == "operator" {
            format!(
                "configured ref {} is movable; policy commit {}; tailorings unavailable",
                self.target, self.policy_commit
            )
        } else {
            format!(
                "no configured target; local policy commit {} from {}; tailorings unavailable",
                self.policy_commit, self.target
            )
        })
    }
}
// Canonical Windows paths can carry a namespace prefix that an operator need not type.
pub(super) fn ordinary_path(path: &str, windows: bool) -> std::borrow::Cow<'_, str> {
    if windows && let Some(rest) = path.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return format!(r"\\{unc}").into();
        }
        if rest.as_bytes().get(1..3) == Some(br":\") {
            return rest.into();
        }
    }
    path.into()
}
pub(super) fn display_path(path: &Path) -> impl std::fmt::Display + '_ {
    std::fmt::from_fn(move |f| f.write_str(&ordinary_path(&path.to_string_lossy(), cfg!(windows))))
}
fn configured_target(root: &Path, targets: BTreeMap<std::path::PathBuf, String>) -> Result<String> {
    let checkout = root.canonicalize()?;
    let mut matches = targets.into_iter().filter(|(key, _)| {
        key.is_absolute() && key.canonicalize().is_ok_and(|dir| dir == checkout)
    });
    let label = ordinary_path(
        checkout.to_str().ok_or("invalid checkout path")?,
        cfg!(windows),
    );
    let (_, target) = matches
        .next()
        .ok_or_else(|| format!("targets.json has no entry for {label}"))?;
    if matches.next().is_some() {
        return Err(format!("keep only one targets.json entry for {label}").into());
    }
    Ok(target)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_labels_use_ordinary_windows_spelling() {
        for (verbatim, ordinary) in [
            (r"\\?\C:\Users\A", r"C:\Users\A"),
            (r"\\?\UNC\host\share\A", r"\\host\share\A"),
        ] {
            assert_eq!(ordinary_path(verbatim, true), ordinary_path(ordinary, true));
            assert_eq!(ordinary_path(verbatim, false), verbatim);
        }
    }

    #[cfg(windows)]
    #[test]
    fn checkout_keys_resolve_from_ordinary_and_verbatim_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let canonical = dir.path().canonicalize()?;
        let ordinary = ordinary_path(canonical.to_str().unwrap(), true);
        for spelling in [canonical.as_path(), Path::new(ordinary.as_ref())] {
            assert_eq!(
                configured_target(
                    &canonical,
                    BTreeMap::from([(spelling.into(), "pin".into())])
                )?,
                "pin"
            );
        }
        assert!(
            configured_target(&canonical, BTreeMap::new())
                .unwrap_err()
                .to_string()
                .ends_with(ordinary.as_ref())
        );
        Ok(())
    }
}
pub(super) fn base_revision(
    root: &Path,
    revision: Option<&str>,
    config_dir: Option<&Path>,
) -> Result<Base> {
    // Linked worktrees share these files. Check their real locations, not Git's overrides.
    let common = String::from_utf8(git(root, &["rev-parse", "--git-common-dir"])?)?;
    let common = root.join(
        common
            .strip_suffix('\n')
            .ok_or("missing Git common directory")?,
    );
    for path in [common.join("info").join("grafts"), common.join("shallow")] {
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                return Err(format!(
                    "{} prevents a trusted base; use a full clone without grafts",
                    display_path(&path)
                )
                .into());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    // Targets are operator preferences, never branch or remote settings of the checkout.
    let file = config_dir.map(|dir| dir.join("targets.json"));
    let (mut target, target_file, target_file_sha256) = if let Some(file) = file
        && file.try_exists()?
    {
        let host = RepositoryRoot::open_absolute(file.parent().ok_or("missing config directory")?)?;
        let bytes = store::regular(&host, &input_key("targets.json")?)?;
        (
            configured_target(root, serde_json::from_value(parse(&bytes)?)?)?,
            Some(PINS_FILE.to_owned()),
            Some(critx_wire::sha256_hex(&bytes)),
        )
    } else {
        ("refs/remotes/origin/main".into(), None, None)
    };
    let configured = target_file.is_some();
    if !(target.starts_with("refs/remotes/") && git(root, &["check-ref-format", &target]).is_ok()
        || matches!(target.len(), 40 | 64) && target.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(format!(
            "invalid target {target} for {}: expected a remote-tracking ref or commit",
            display_path(root)
        )
        .into());
    }
    let resolve = |args: &[&str]| -> Result<String> {
        Ok(String::from_utf8(git(root, args)?)?.trim().into())
    };
    let target_commit = resolve(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{target}^{{commit}}"),
    ])
    .ok();
    if configured && target_commit.is_none() {
        return Err(format!("target {target} unavailable for {}", display_path(root)).into());
    }
    let target_kind = if target_commit.is_none() {
        "none"
    } else if target.starts_with("refs/") {
        "ref"
    } else if target_commit
        .as_ref()
        .is_some_and(|id| id.eq_ignore_ascii_case(&target))
    {
        "commit"
    } else {
        return Err("expected the full object ID of a commit in targets.json".into());
    };
    let merge_base = |target: &str| {
        resolve(&["merge-base", "--", "HEAD", target])
            .map_err(|_| "no target merge-base; configure targets.json with a related target")
    };
    let fork_point = if let Some(target) = &target_commit {
        merge_base(target)?
    } else if revision.is_none() {
        return Err("target unavailable; configure targets.json or supply --base REV".into());
    } else if let Ok(origin) =
        resolve(&["rev-parse", "--verify", "refs/remotes/origin/HEAD^{commit}"])
    {
        // A fresh clone can select local work before the operator configures a target.
        target = "refs/remotes/origin/HEAD".into();
        merge_base(&origin)?
    } else {
        let roots = resolve(&["rev-list", "--max-parents=0", "HEAD"])?;
        if roots.lines().count() != 1 {
            return Err("no unique initial policy commit; configure targets.json".into());
        }
        target = "initial-commit".into();
        roots
    };
    let commit = match revision {
        Some(r) => resolve(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{r}^{{commit}}"),
        ])?,
        None => fork_point.clone(),
    };
    let outside_target = revision.is_some()
        && target_commit.as_ref().is_none_or(|target| {
            git(
                root,
                &["merge-base", "--is-ancestor", "--", &commit, target],
            )
            .is_err()
        });
    Ok(Base {
        commit,
        policy_commit: if target_kind == "commit" {
            target.to_ascii_lowercase()
        } else {
            fork_point.clone()
        },
        fork_point,
        source: if revision.is_some() {
            "explicit"
        } else {
            "merge-base"
        }
        .into(),
        target,
        target_source: if configured { "operator" } else { "default" }.into(),
        target_kind: target_kind.into(),
        target_file,
        target_file_sha256,
        target_commit,
        outside_target,
    })
}
pub(super) fn changes(tree: &Path, rev: &str) -> Result<Vec<Key>> {
    use sha2::Digest as _;
    let root = RepositoryRoot::open_absolute(tree)?;
    let mut changed = BTreeSet::new();
    let mut base = BTreeSet::new();
    for row in git(tree, &["ls-tree", "-rz", rev])?
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
    {
        let (meta, name) = std::str::from_utf8(row)?
            .split_once('\t')
            .ok_or("invalid tree entry")?;
        if name.starts_with(".critx/work/") {
            continue;
        }
        let key = input_key(name)?;
        base.insert(key.clone());
        let (mode, oid) = meta
            .split_once(' ')
            .and_then(|(m, rest)| rest.split_once(' ').map(|(_, o)| (m, o)))
            .ok_or("invalid tree mode")?;
        let parent = Path::new(name).parent().ok_or("expected tree path")?;
        let dir = if parent.as_os_str().is_empty() {
            tree.to_path_buf()
        } else {
            root.resolve(parent)?
        };
        let file = dir.join(Path::new(name).file_name().ok_or("expected filename")?);
        let meta = match std::fs::symlink_metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                changed.insert(key);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if mode == "160000" {
            if !meta.is_dir() || head(&file)? != oid {
                changed.insert(key);
            }
            continue;
        }
        let link = meta.is_symlink();
        if link != (mode == "120000") || (!link && !meta.is_file()) {
            changed.insert(key);
            continue;
        }
        let bytes = if link {
            std::fs::read_link(&file)?
                .as_os_str()
                .as_encoded_bytes()
                .to_vec()
        } else {
            store::regular(&root, &key)?
        };
        let header = format!("blob {}\0", bytes.len());
        let equal = if oid.len() == 40 {
            format!(
                "{:x}",
                sha1::Sha1::new()
                    .chain_update(header)
                    .chain_update(bytes)
                    .finalize()
            ) == oid
        } else {
            format!(
                "{:x}",
                sha2::Sha256::new()
                    .chain_update(header)
                    .chain_update(bytes)
                    .finalize()
            ) == oid
        };
        #[cfg(unix)]
        let equal = {
            use std::os::unix::fs::PermissionsExt;
            equal && (link || (meta.permissions().mode() & 0o111 != 0) == (mode == "100755"))
        };
        if !equal {
            changed.insert(key);
        }
    }
    for name in git(
        tree,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
        ],
    )?
    .split(|&c| c == 0)
    .filter(|s| !s.is_empty())
    {
        let k = input_key(std::str::from_utf8(name)?.trim_end_matches('/'))?;
        if !k.as_str().starts_with(".critx/work/") && !base.contains(&k) {
            changed.insert(k);
        }
    }
    Ok(changed.into_iter().collect())
}
