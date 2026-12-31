//! Capture regular files, never follow payload links.
use crate::{Result, invalid, needed};
use critx_wire::{ArtifactSet, Bytes, Key, Limits, RecordRef, SealedArtifact};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
pub(crate) type Files = BTreeMap<String, Vec<u8>>;
#[cfg(windows)]
pub(crate) const REPARSE: &str =
    "reparse point (link or cloud placeholder): select a local checkout outside OneDrive";
pub(crate) fn key(s: &str) -> Result<Key> {
    let k = Key::parse(s)?;
    k.check_destination()?;
    Ok(k)
}
pub(crate) fn binding(k: &str, b: &[u8]) -> Result<Bytes> {
    Ok(Bytes::of(key(k)?, b))
}
pub(crate) fn reference(k: &str, b: &[u8], format: &str) -> Result<RecordRef> {
    Ok(critx_cert::reference(&binding(k, b)?, format))
}
pub(crate) fn body<'a>(f: &'a Files, k: &str) -> Result<&'a [u8]> {
    f.get(k).map(Vec::as_slice).ok_or_else(|| needed(k))
}
pub(crate) fn inventory(f: &Files, l: &Limits) -> Result<Vec<u8>> {
    let entries = f
        .iter()
        .map(|(k, b)| binding(k, b))
        .collect::<Result<Vec<_>>>()?;
    Ok(critx_wire::inventory_bytes(&entries, l)?)
}
pub(crate) fn set<'a>(f: &'a Files, l: &Limits) -> Result<ArtifactSet<'a>> {
    Ok(ArtifactSet::new(
        &f.iter()
            .map(|(k, b)| SealedArtifact { key: k, bytes: b })
            .collect::<Vec<_>>(),
        l.artifacts,
    )?)
}
#[cfg(unix)]
fn open(root: &Path, k: &Key) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::NONBLOCK;
    let mut fd = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
    let mut parts = k.as_str().split('/').peekable();
    while let Some(p) = parts.next() {
        fd = openat(
            fd,
            p,
            if parts.peek().is_some() {
                flags | OFlags::DIRECTORY
            } else {
                flags
            },
            Mode::empty(),
        )?;
    }
    Ok(File::from(fd))
}
#[cfg(windows)]
use crate::stage::open_payload as open;
#[cfg(not(any(unix, windows)))]
fn open(root: &Path, k: &Key) -> io::Result<File> {
    // Native package intake requires a reparse-safe relative open, not canonicalize-then-open.
    let _ = (root, k);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native file custody not installed",
    ))
}
/// Open just this regular payload through no-follow directory descriptors.
pub(crate) fn stream(root: &Path, k: &Key) -> Result<File> {
    k.check_destination()?;
    let f = open(root, k).map_err(|e| invalid(format!("{k}: {e}")))?;
    if !f.metadata()?.is_file() {
        return Err(invalid(format!("{k}: regular file required")));
    }
    Ok(f)
}
pub(crate) fn read(root: &Path, k: &str, max: u64) -> Result<Vec<u8>> {
    let f = open(root, &key(k)?).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            needed(k)
        } else {
            invalid(format!("{k}: {e}"))
        }
    })?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(invalid(format!(
            "{k}: regular file within max_file_bytes required"
        )));
    }
    if meta.len() > max {
        return Err(crate::refusal(
            "limit_exceeded",
            k,
            "",
            "raise the byte limit or select less",
        ));
    }
    let mut bytes = Vec::new();
    f.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid(format!("{k}: max_file_bytes")));
    }
    Ok(bytes)
}
// A checkout supplies its index, not everything beside its sources. Extracted
// packages and explicitly supplied standalone directories have no Git index.
fn checkout(root: &Path) -> Result<bool> {
    if root.components().any(|p| p.as_os_str() == ".dd-12") {
        return Err(invalid("overlay directory is not source"));
    }
    for parent in root.ancestors() {
        match parent.join(".git").symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}
pub(crate) fn source_selection(root: &Path) -> Result<&'static str> {
    Ok(if checkout(&root.canonicalize()?)? {
        "git-index"
    } else {
        "directory"
    })
}
pub(crate) fn indexed(root: &Path, path: &str, l: &Limits) -> Result<Option<Vec<String>>> {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    if !checkout(root)? {
        return Ok(None);
    }
    let mut git = Command::new("git");
    for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
        git.env_remove(k);
    }
    let mut child = git.current_dir(root).args(["-c", "core.fsmonitor=false", "--literal-pathspecs", "ls-files", "-z", "--", path])
        .stdin(Stdio::null()).stdout(Stdio::piped()).spawn().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                invalid("Git not found on PATH: install Git, or select a prepared directory without .git")
            } else { e.into() }
        })?;
    let stdout = child.stdout.take().ok_or_else(|| invalid("git stdout"))?;
    let paths = (|| -> Result<Vec<String>> {
        let mut input = BufReader::new(stdout);
        let mut paths = Vec::new();
        loop {
            let mut bytes = Vec::new();
            if (&mut input)
                .take(l.artifacts.max_key_bytes.saturating_add(1) as u64)
                .read_until(0, &mut bytes)?
                == 0
            {
                break;
            }
            if bytes.pop() != Some(0) {
                return Err(invalid("max_key_bytes"));
            }
            let k = String::from_utf8(bytes).map_err(|_| invalid("non-UTF8 tracked path"))?;
            if !k.split('/').any(|p| p == ".dd-12") {
                if paths.len() >= l.artifacts.max_files {
                    return Err(invalid("max_files"));
                }
                paths.push(k);
            }
        }
        Ok(paths)
    })();
    let status = child.wait()?;
    let keys = paths?;
    if !status.success() {
        return Err(invalid("could not enumerate tracked inputs"));
    }
    Ok(Some(keys))
}
pub(crate) fn require_source(root: &Path, k: &str, l: &Limits) -> Result<()> {
    if k.split('/').any(|p| p == ".dd-12")
        || indexed(&root.canonicalize()?, k, l)?.is_some_and(|v| v != [k])
    {
        return Err(invalid(format!("{k}: not a tracked input")));
    }
    Ok(())
}
pub(crate) fn names(root: &Path, l: &Limits, source: bool) -> Result<Vec<String>> {
    names_excluding(root, l, source, &[])
}
pub(crate) fn names_excluding(
    root: &Path,
    l: &Limits,
    source: bool,
    exclude: &[&Path],
) -> Result<Vec<String>> {
    #[cfg(windows)]
    if reparse(&root.symlink_metadata()?) {
        return Err(invalid(REPARSE));
    }
    if !root.symlink_metadata()?.is_dir() {
        return Err(invalid("select a directory, not a link"));
    }
    let root = root.canonicalize()?;
    let skip = exclude
        .iter()
        .filter_map(|p| p.strip_prefix(&root).ok())
        .collect::<Vec<_>>();
    if skip.iter().any(|p| p.as_os_str().is_empty()) {
        return Err(invalid("source overlaps owned evidence"));
    }
    if source && let Some(mut paths) = indexed(&root, ".", l)? {
        paths.retain(|k| !skip.iter().any(|p| Path::new(k).starts_with(p)));
        if paths.is_empty() {
            return Err(invalid("no tracked sources under selected root"));
        }
        let entries = paths
            .iter()
            .map(|k| SealedArtifact { key: k, bytes: &[] })
            .collect::<Vec<_>>();
        ArtifactSet::new(&entries, l.artifacts)?;
        return Ok(paths);
    }
    let mut dirs = vec![String::new()];
    let mut files = Vec::new();
    let mut nodes = 0usize;
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(root.join(&dir))? {
            let e = e?;
            let n = e
                .file_name()
                .into_string()
                .map_err(|_| invalid("non-UTF8 entry"))?;
            if source && n == ".git" {
                return Err(invalid(
                    "select a checkout directly, not its enclosing directory",
                ));
            }
            if source
                && matches!(
                    n.as_str(),
                    "target" | ".dd-12" | ".test-chain-nextest" | "__pycache__"
                )
            {
                continue;
            }
            let k = if dir.is_empty() {
                n
            } else {
                format!("{dir}/{n}")
            };
            if skip.contains(&Path::new(&k)) {
                continue;
            }
            key(&k)?;
            nodes += 1;
            if nodes > l.artifacts.max_files.saturating_mul(2)
                || k.len() > l.artifacts.max_key_bytes
            {
                return Err(invalid("max_files or max_key_bytes"));
            }
            #[cfg(windows)]
            if reparse(&e.metadata()?) {
                return Err(invalid(format!("{k}: {REPARSE}")));
            }
            let kind = e.file_type()?;
            if kind.is_dir() {
                dirs.push(k)
            } else if kind.is_file() {
                files.push(k)
            } else {
                return Err(invalid(format!("{k}: link or special file")));
            }
        }
    }
    let artifacts = files
        .iter()
        .map(|k| SealedArtifact { key: k, bytes: &[] })
        .collect::<Vec<_>>();
    ArtifactSet::new(&artifacts, l.artifacts)?;
    Ok(files)
}
#[cfg(windows)]
fn reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
}
/// Only called on a fresh, private tree with validated, noncolliding keys.
pub(crate) fn put(root: &Path, k: &str, b: &[u8]) -> Result<()> {
    let p = root.join(key(k)?.as_str());
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    File::create_new(p)?.write_all(b)?;
    Ok(())
}
pub(crate) fn materialize(root: &Path, f: &Files) -> Result<()> {
    for (k, b) in f {
        put(root, k, b)?
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn payload_key_matches_the_spelling_of_every_opened_component() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "Data/Subject.JSON", b"{}").unwrap();
    assert_eq!(read(dir.path(), "Data/Subject.JSON", 2).unwrap(), b"{}");
    for wrong in ["Data/subject.json", "data/Subject.JSON"] {
        assert!(read(dir.path(), wrong, 2).is_err(), "accepted {wrong}");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn source_capture_excludes_targets_refuses_links_and_limits() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "target/stale", b"ignored").unwrap();
        put(d.path(), "src/code", b"1234").unwrap();
        assert_eq!(
            names(d.path(), &Limits::default(), true).unwrap(),
            ["src/code"]
        );
        assert!(read(d.path(), "src/code", 3).is_err());
        std::os::unix::fs::symlink(d.path().join("src/code"), d.path().join("link")).unwrap();
        assert!(names(d.path(), &Limits::default(), true).is_err());
    }
}
