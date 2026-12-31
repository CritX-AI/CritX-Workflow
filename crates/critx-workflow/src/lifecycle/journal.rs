//! Workflow publications, separate from caller-supplied checkout and attachment bytes.
use super::*;
use critx_state::store::{FileStore, StoreKind};

pub(super) fn local(w: &Store) -> Result<FileStore> {
    for_work(w.root, &w.work)
}
pub(super) fn for_work(root: &RepositoryRoot, work: &str) -> Result<FileStore> {
    Ok(FileStore::open_objects(
        work_path(root, work)?,
        work,
        StoreKind::Mission,
    )?)
}
fn work_path(root: &RepositoryRoot, work: &str) -> Result<std::path::PathBuf> {
    if root.is_overlay() {
        let key = critx_wire::sha256_hex(&canonical_json_bytes(&(root.canonical_path(), work))?);
        return Ok(root.resolve(Path::new(&format!(".critx/journals/work-{key}")))?);
    }
    let root = root.canonical_path();
    let dir = crate::user_state::directory(root, false)?;
    let key = critx_wire::sha256_hex(&canonical_json_bytes(&(root, work))?);
    Ok(dir.join(format!("work-{key}")))
}
fn entry(w: &Store, r: &RecordRef, bindings: &[RecordRef]) -> Result<(String, Vec<u8>)> {
    Ok((
        format!("publications/{}.json", r.sha256),
        canonical_json_bytes(&json!({"work":w.work,"record":r,"receipts":bindings}))?,
    ))
}

/// Read a decision publication without opening or initializing a writable mission store.
pub(super) fn published(w: &Store<'_>, r: &RecordRef) -> Result<bool> {
    let (name, expected) = entry(w, r, &[])?;
    matches_entry(w, &name, &expected)
}

pub(super) fn existing(w: &Store<'_>) -> Result<Option<RepositoryRoot>> {
    let path = work_path(w.root, &w.work)?;
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_symlink() => return Err("symlink work journal".into()),
        result => result?,
    };
    Ok(Some(RepositoryRoot::open_absolute(&path)?))
}

fn matches_entry(w: &Store<'_>, name: &str, expected: &[u8]) -> Result<bool> {
    let Some(objects) = existing(w)? else {
        return Ok(false);
    };
    if !objects.resolve(Path::new(name))?.try_exists()? {
        return Ok(false);
    }
    Ok(store::regular(&objects, &Key::parse(name)?)? == expected)
}
pub(super) fn record(
    w: &Store,
    r: &RecordRef,
    bindings: &[RecordRef],
    attached: Option<&FileStore>,
) -> Result<()> {
    let (name, b) = entry(w, r, bindings)?;
    if let Some(store) = attached {
        if store.root().starts_with(w.root.canonical_path()) {
            return Err("mission store inside workspace".into());
        }
        store.put_immutable(&name, &b)?;
    }
    local(w)?.put_immutable(&name, &b)?;
    Ok(())
}
pub(super) fn contains(
    w: &Store,
    r: &RecordRef,
    bindings: &[RecordRef],
    attached: Option<&FileStore>,
) -> Result<bool> {
    let (name, b) = entry(w, r, bindings)?;
    if w.read_only() && attached.is_none() {
        return matches_entry(w, &name, &b);
    }
    let digest = critx_wire::Digest::from_bytes(&b);
    let retained = |store: &FileStore| probe(store.get_immutable(&name, &digest));
    let local = retained(&local(w)?)?;
    let Some(store) = attached else {
        return Ok(local);
    };
    if store.root().starts_with(w.root.canonical_path()) {
        return Err("mission store inside workspace".into());
    }
    Ok(retained(store)? && local)
}

fn probe(read: critx_state::Result<Vec<u8>>) -> Result<bool> {
    match read {
        Ok(_) => Ok(true),
        Err(critx_state::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(critx_state::Error::Invalid("object digest mismatch")) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
pub(super) fn fixture_directory() -> Result<tempfile::TempDir> {
    #[cfg(windows)]
    return Ok(tempfile::tempdir_in(
        std::env::home_dir().ok_or("missing profile")?,
    )?);
    #[cfg(not(windows))]
    Ok(tempfile::tempdir()?)
}

#[test]
fn journal_probe_distinguishes_missing_and_altered_from_unreadable() -> Result<()> {
    let parent = fixture_directory()?;
    let store = FileStore::open_objects(parent.path(), "test", StoreKind::Mission)?;
    let digest = critx_wire::Digest::from_bytes(b"original");
    let read = |name| probe(store.get_immutable(name, &digest));
    assert!(!read("missing")?);
    store.put_immutable("unchanged", b"original")?;
    assert!(read("unchanged")?);
    store.put_immutable("altered", b"other")?;
    assert!(!read("altered")?);
    std::fs::create_dir(store.root().join("not-a-file"))?;
    assert!(
        read("not-a-file").is_err(),
        "an unreadable entry is not absent"
    );
    Ok(())
}
