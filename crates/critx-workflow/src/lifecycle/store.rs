//! Private work directories. Each immutable name is published without replacement.
use super::*;
use critx_wire::{ArtifactSet, SealedArtifact};
#[cfg(unix)]
mod anchored;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

pub type Bodies = BTreeMap<Key, Vec<u8>>;
pub(crate) fn artifacts(b: &Bodies) -> Result<ArtifactSet<'_>> {
    Ok(ArtifactSet::new(
        &b.iter()
            .map(|(k, v)| SealedArtifact {
                key: k.as_str(),
                bytes: v,
            })
            .collect::<Vec<_>>(),
        Limits::default().artifacts,
    )?)
}
pub(crate) fn bind(key: Key, body: &[u8], format: &str) -> RecordRef {
    RecordRef {
        key,
        format: format.into(),
        byte_len: body.len() as u64,
        sha256: critx_wire::sha256_hex(body),
    }
}
pub(crate) fn open_regular(root: &RepositoryRoot, k: &Key) -> Result<File> {
    input_key(k.as_str())?;
    let path = root
        .require_file(Path::new(k.as_str()))
        .map_err(|e| located(k.as_str(), "", e))?;
    #[cfg(unix)]
    let _ = path;
    #[cfg(unix)]
    let file = anchored::file(root, k, false, false).map_err(|e| located(k.as_str(), "", e))?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(0x0020_0000)
            .open(&path)?;
        if f.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(located(k.as_str(), "", "reparse point refused"));
        }
        f
    };
    #[cfg(not(any(unix, windows)))]
    let file = OpenOptions::new().read(true).open(&path)?;
    if !file.metadata()?.is_file() {
        return Err("expected regular file".into());
    }
    Ok(file)
}
pub(crate) fn regular(root: &RepositoryRoot, k: &Key) -> Result<Vec<u8>> {
    let file = open_regular(root, k)?;
    let max = Limits::default().artifacts.max_file_bytes;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err("max_file_bytes exceeded".into());
    }
    Ok(bytes)
}

#[cfg(all(feature = "durable-release", unix))]
#[derive(Debug, thiserror::Error)]
pub(super) enum RetainedFailure {
    #[error("{message}")]
    Restore { reference: Bytes, message: String },
    #[error("{0}")]
    Read(String),
}

/// A retained record of the work, by its reference, is absent: name it to restore.
#[cfg(all(feature = "durable-release", unix))]
pub(super) fn missing_record(
    root: &RepositoryRoot,
    r: &RecordRef,
    message: String,
) -> Box<dyn std::error::Error + Send + Sync> {
    if absent(root, &r.key) {
        RetainedFailure::Restore {
            reference: Bytes {
                key: r.key.clone(),
                byte_len: r.byte_len,
                sha256: r.sha256.clone(),
            },
            message,
        }
        .into()
    } else {
        RetainedFailure::Read(message).into()
    }
}

#[cfg(all(feature = "durable-release", unix))]
fn absent(root: &RepositoryRoot, key: &Key) -> bool {
    anchored::file(root, key, false, false).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Read an immutable member by digest within its work, never by its logical delivery key.
#[cfg(all(feature = "durable-release", unix))]
pub(super) fn retained_member(root: &RepositoryRoot, work: &str, b: &Bytes) -> Result<Vec<u8>> {
    let key = Key::parse(&format!(".critx/work/{}/blobs/{}", id(work)?, b.sha256))?;
    let restore = || {
        format!(
            "restore {} ({} bytes, sha256:{})",
            b.key, b.byte_len, b.sha256
        )
    };
    let data = regular(root, &key).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
        let message = format!("{}: {e}", restore());
        if absent(root, &key) {
            RetainedFailure::Restore {
                reference: b.clone(),
                message,
            }
            .into()
        } else {
            RetainedFailure::Read(message).into()
        }
    })?;
    if Bytes::of(b.key.clone(), &data) != *b {
        return Err(RetainedFailure::Restore {
            reference: b.clone(),
            message: restore(),
        }
        .into());
    }
    Ok(data)
}
pub(super) fn id(s: &str) -> Result<&str> {
    if s.len() > 96
        || s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("expected portable lowercase ID".into());
    }
    Key::parse(s)?.check_destination()?;
    Ok(s)
}
pub(crate) fn atomic(path: &Path, b: &[u8], replace: bool) -> Result<()> {
    let dir = path.parent().ok_or("missing parent")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(b)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    Ok(())
}
pub(super) struct Store<'a> {
    pub root: &'a RepositoryRoot,
    pub work: String,
    writer: Option<Writer>,
    #[cfg(unix)]
    _directory: Option<Writer>,
}
struct Writer(File);
impl Drop for Writer {
    fn drop(&mut self) {
        // A fork on another thread can retain the open file description until exec.
        // Closing our descriptor alone would leave the next command locked out.
        let _ = self.0.unlock();
    }
}
pub(crate) const BUSY: &str =
    "Workflow is running a command on this work. Try again when it finishes.";
#[derive(Debug, thiserror::Error)]
#[error("{BUSY}")]
pub(crate) struct WorkBusy;

/// Deadline for acquiring the work directory behind a dashboard read.
#[cfg(unix)]
pub(super) const DASHBOARD_READ_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(all(test, feature = "durable-release", unix))]
pub(super) const SCHEDULING_TOLERANCE: std::time::Duration = std::time::Duration::from_secs(1);
impl<'a> Store<'a> {
    /// Share the command lock without creating a work directory, lock file or journal.
    /// A first file inspection has no work yet; refuse if that changes while reading.
    pub(super) fn inspect<T>(
        root: &'a RepositoryRoot,
        work: &str,
        standalone: bool,
        read: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let dir = root.resolve(Path::new(&format!(".critx/work/{}", id(work)?)))?;
        let guard = if standalone && !dir.try_exists()? {
            None
        } else {
            let key = Key::parse(&format!(".critx/work/{work}/.lock"))?;
            let file = open_regular(root, &key)?;
            match file.try_lock_shared() {
                Err(std::fs::TryLockError::WouldBlock) => return Err(WorkBusy.into()),
                result => result?,
            }
            Some(Writer(file))
        };
        let result = read(&Self {
            root,
            work: work.into(),
            writer: None,
            #[cfg(unix)]
            _directory: None,
        })?;
        if guard.is_none() && dir.try_exists()? {
            return Err(WorkBusy.into());
        }
        Ok(result)
    }
    pub(super) fn read_only(&self) -> bool {
        self.writer.is_none()
    }
    pub fn open(root: &'a RepositoryRoot, work: &str, new: bool) -> Result<Self> {
        Self::open_locked(root, work, new, true)
    }
    /// Refuse at once when another command holds the work. On Unix it can still wait up
    /// to `DASHBOARD_READ_WAIT` (two seconds) for a dashboard read of the work to finish, then
    /// refuses.
    pub fn try_open(root: &'a RepositoryRoot, work: &str, new: bool) -> Result<Self> {
        Self::open_locked(root, work, new, false)
    }
    /// Either hold a shared work snapshot or report that a command is using it. Never wait.
    #[cfg(all(feature = "durable-release", unix))]
    pub fn observe(root: &'a RepositoryRoot, work: &str) -> Result<Option<Self>> {
        let lock = Key::parse(&format!(".critx/work/{}/.lock", id(work)?))?;
        let directory = anchored::work_directory(root, &lock)?;
        match directory.try_lock_shared() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            result => result?,
        }
        Ok(Some(Self {
            root,
            work: work.into(),
            writer: None,
            _directory: Some(Writer(directory)),
        }))
    }

    fn open_locked(root: &'a RepositoryRoot, work: &str, new: bool, wait: bool) -> Result<Self> {
        let dir = root.resolve(Path::new(&format!(".critx/work/{}", id(work)?)))?;
        #[cfg(unix)]
        if new {
            let ignore = Key::parse(".critx/work/.gitignore")?;
            match anchored::publish(root, &ignore, b"*\n") {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                result => result?,
            }
        }
        #[cfg(not(unix))]
        if new {
            let base = dir.parent().ok_or("work parent")?;
            std::fs::create_dir_all(base)?;
            let ignore = base.join(".gitignore");
            if !ignore.exists() {
                match atomic(&ignore, b"*\n", false) {
                    Err(_) if ignore.is_file() => (),
                    result => result?,
                }
            }
            if !dir.exists() {
                std::fs::create_dir(&dir)?;
            }
        }
        #[cfg(unix)]
        let lock = Key::parse(&format!(".critx/work/{work}/.lock"))?;
        #[cfg(unix)]
        let writer = anchored::file(root, &lock, new, true)?;
        #[cfg(not(unix))]
        let lock = root.resolve(Path::new(&format!(".critx/work/{work}/.lock")))?;
        #[cfg(not(unix))]
        let writer = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)?;
        if wait {
            writer.lock()?;
        } else {
            match writer.try_lock() {
                Err(std::fs::TryLockError::WouldBlock) => return Err(WorkBusy.into()),
                result => result?,
            }
        }
        let writer = Writer(writer);
        // Only another command can contend for .lock. A command that wins it waits a bounded
        // time for existing dashboard snapshots, then refuses as if a command held the work.
        #[cfg(unix)]
        let directory = {
            let file = anchored::work_directory(root, &lock)?;
            let deadline = std::time::Instant::now() + DASHBOARD_READ_WAIT;
            loop {
                if std::time::Instant::now() >= deadline {
                    return Err(WorkBusy.into());
                }
                match file.try_lock() {
                    Ok(()) => {
                        let directory = Writer(file);
                        if std::time::Instant::now() >= deadline {
                            return Err(WorkBusy.into());
                        }
                        break directory;
                    }
                    Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(
                        deadline
                            .saturating_duration_since(std::time::Instant::now())
                            .min(std::time::Duration::from_millis(10)),
                    ),
                    Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
                }
            }
        };
        Ok(Self {
            root,
            work: work.into(),
            writer: Some(writer),
            #[cfg(unix)]
            _directory: Some(directory),
        })
    }
    pub fn key(&self, tail: &str) -> Result<Key> {
        Ok(Key::parse(&format!(".critx/work/{}/{tail}", self.work))?)
    }
    pub fn stage(&self, kind: &str, name: &str, rev: u64) -> Result<Key> {
        self.key(&format!("{kind}/{}-r{rev}.json", id(name)?))
    }
    pub fn read(&self, k: &Key) -> Result<Vec<u8>> {
        regular(self.root, k)
    }
    pub fn write(&self, k: &Key, b: &[u8], shared: bool) -> Result<()> {
        k.check_destination()?;
        if self.root.is_overlay() && !Path::new(k.as_str()).starts_with(".critx") {
            return Err("write work records under .critx in the overlay".into());
        }
        let path = self.root.state().resolve(Path::new(k.as_str()))?;
        if !shared
            && let Some((parent, name)) = k.as_str().rsplit_once('/')
            && let Some(kind) = parent.rsplit('/').next()
        {
            let kinds = [
                "plan",
                "verdict",
                "run",
                "decision",
                "authorization",
                "review",
            ];
            if kinds.contains(&kind) {
                for other in kinds {
                    if other != kind
                        && self
                            .root
                            .resolve(Path::new(self.key(&format!("{other}/{name}"))?.as_str()))?
                            .exists()
                    {
                        return Err("work record identity already used by another stage".into());
                    }
                }
            }
        }
        if shared && path.exists() {
            if self.read(k)? == b {
                return Ok(());
            }
            return Err("retained bytes differ".into());
        }
        #[cfg(unix)]
        {
            anchored::publish(self.root, k, b)?;
            Ok(())
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
            atomic(&path, b, false)
        }
    }
    pub fn blob(&self, b: &[u8]) -> Result<Key> {
        let key = self.key(&format!("blobs/{}", critx_wire::sha256_hex(b)))?;
        self.write(&key, b, true)?;
        Ok(key)
    }
    pub fn view(&self, b: &Bodies) -> Result<RecordRef> {
        let entries = b
            .iter()
            .map(|(k, v)| Bytes::of(k.clone(), v))
            .collect::<Vec<_>>();
        let data = critx_wire::inventory_bytes(&entries, &Limits::default())?;
        for v in b.values() {
            self.blob(v)?;
        }
        let key = self.key(&format!("manifests/{}.json", critx_wire::sha256_hex(&data)))?;
        self.write(&key, &data, true)?;
        Ok(bind(key, &data, critx_wire::INVENTORY_FORMAT))
    }
    pub(super) fn manifest_bytes(&self, manifest: &RecordRef) -> Result<Vec<u8>> {
        let data = self.read(&manifest.key)?;
        if &bind(manifest.key.clone(), &data, critx_wire::INVENTORY_FORMAT) != manifest {
            return Err("manifest binding mismatch".into());
        }
        Ok(data)
    }
    pub fn load_view(&self, manifest: &RecordRef) -> Result<Bodies> {
        let data = self.manifest_bytes(manifest)?;
        let mut out = Bodies::new();
        for b in critx_wire::read_inventory(&data, &Limits::default())? {
            let bytes = self.read(&self.key(&format!("blobs/{}", b.sha256))?)?;
            if Bytes::of(b.key.clone(), &bytes) != b {
                return Err("retained original mismatch".into());
            }
            out.insert(b.key, bytes);
        }
        Ok(out)
    }
    pub fn list(&self, kind: &str) -> Result<Vec<Key>> {
        let dir = self.root.resolve(Path::new(self.key(kind)?.as_str()))?;
        let mut keys = Vec::new();
        if !dir.exists() {
            return Ok(keys);
        }
        for entry in std::fs::read_dir(&dir)? {
            let e = entry?;
            if e.file_name().as_encoded_bytes().starts_with(b".tmp-") {
                continue;
            }
            let name = e.file_name().into_string().map_err(|n| {
                format!(
                    "unexpected entry in {}: {}",
                    git::display_path(&dir),
                    n.as_encoded_bytes().escape_ascii()
                )
            })?;
            if !e.file_type()?.is_file() || !name.ends_with(".json") {
                return Err(
                    format!("unexpected entry in {}: {name}", git::display_path(&dir)).into(),
                );
            }
            if keys.len() >= Limits::default().artifacts.max_files {
                return Err("max_files exceeded".into());
            }
            keys.push(self.key(&format!("{kind}/{name}"))?);
        }
        keys.sort();
        Ok(keys)
    }
    pub fn saved(&self, k: &Key, fmt: &str) -> Result<RecordRef> {
        Ok(bind(k.clone(), &self.read(k)?, fmt))
    }
    pub fn latest_plan(&self) -> Result<(Key, protocol::Plan)> {
        let mut latest = None;
        for k in self.list("plan")? {
            let protocol::Record::Plan(p) =
                protocol::decode(protocol::Plan::FORMAT, &self.read(&k)?, &Limits::default())?
            else {
                return Err("expected plan".into());
            };
            if latest
                .as_ref()
                .is_none_or(|(_, prev): &(_, protocol::Plan)| prev.revision < p.revision)
            {
                latest = Some((k, *p))
            }
        }
        let (key, plan) = latest.ok_or("no frozen plan")?;
        let baseline = super::plan::baseline(self, &key)?;
        if baseline.get(&key).map(Vec::as_slice) != Some(self.read(&key)?.as_slice())
            || plan.work_id != self.work
            || self.stage("plan", &plan.id, plan.revision.get())? != key
        {
            return Err("stored plan differs from its frozen baseline or identity".into());
        }
        let view = protocol::ViewId::Baseline(key.clone());
        let mut views = protocol::BindingViews::default();
        views.sets.insert(view.clone(), artifacts(&baseline)?);
        protocol::validate(
            protocol::Plan::FORMAT,
            (view, &key),
            &views,
            &Limits::default(),
        )?;
        Ok((key, plan))
    }
}

#[cfg(all(test, unix))]
#[test]
fn next_command_can_open_while_a_duplicate_descriptor_survives() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(tmp.path())?;
    let store = Store::open(&root, "chapter", true)?;
    let Store {
        writer: Some(Writer(file)),
        ..
    } = &store
    else {
        return Err("a command did not take the writer lock".into());
    };
    let inherited = file.try_clone()?;
    assert!(Store::try_open(&root, "chapter", false).is_err());
    drop(store);
    let next = Store::try_open(&root, "chapter", false)?;
    drop(inherited);
    assert!(Store::try_open(&root, "chapter", false).is_err());
    drop(next);
    Ok(())
}

#[cfg(all(test, feature = "durable-release", unix))]
#[test]
fn dashboard_observations_do_not_contend_for_the_command_lock() -> Result<()> {
    use std::{sync::mpsc, time::Duration};

    let tmp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(tmp.path())?;
    let command = Store::open(&root, "chapter", true)?;
    assert!(Store::observe(&root, "chapter")?.is_none());
    drop(command);

    let observation = Store::observe(&root, "chapter")?.ok_or("work is not busy")?;
    let concurrent = Store::observe(&root, "chapter")?.ok_or("another reader is allowed")?;
    let lock = Key::parse(".critx/work/chapter/.lock")?;
    let command_lock = anchored::file(&root, &lock, false, true)?;
    command_lock.try_lock()?;
    command_lock.unlock()?;
    let root = &root;
    std::thread::scope(|scope| {
        let (start_tx, start_rx) = mpsc::sync_channel(0);
        let (done_tx, done_rx) = mpsc::channel();
        scope.spawn(move || {
            let _ = start_tx.send(());
            let _ = done_tx.send(Store::try_open(root, "chapter", false).map(drop));
        });
        start_rx.recv()?;
        let early = done_rx.recv_timeout(Duration::from_millis(100));
        drop(concurrent);
        drop(observation);
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        done_rx.recv_timeout(DASHBOARD_READ_WAIT)??;
        Ok(())
    })
}

#[cfg(all(test, feature = "durable-release", unix))]
#[test]
fn a_dashboard_read_that_never_ends_makes_a_command_refuse_after_the_bound() -> Result<()> {
    use std::{sync::mpsc, time::Instant};

    let tmp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(tmp.path())?;
    drop(Store::open(&root, "chapter", true)?);
    let mut reader = Some(Store::observe(&root, "chapter")?.ok_or("work is not busy")?);
    let root = &root;
    // Store::open and Store::try_open, one after the other.
    for wait in [true, false] {
        let (refused, elapsed) = std::thread::scope(|scope| {
            let (done_tx, done_rx) = mpsc::channel();
            scope.spawn(move || {
                let started = Instant::now();
                let refused = Store::open_locked(root, "chapter", false, wait)
                    .err()
                    .map(|e| e.to_string());
                let _ = done_tx.send((refused, started.elapsed()));
            });
            let done = done_rx.recv_timeout(DASHBOARD_READ_WAIT * 3);
            if done.is_err() {
                // Let the hung command finish so that the test fails instead of hanging.
                reader = None;
            }
            done
        })?;
        assert_eq!(refused.as_deref(), Some(BUSY), "open waits: {wait}");
        assert!(
            elapsed >= DASHBOARD_READ_WAIT && elapsed < DASHBOARD_READ_WAIT + SCHEDULING_TOLERANCE,
            "{elapsed:?}"
        );
        // The refused command holds nothing: another reader still gets in.
        assert!(Store::observe(root, "chapter")?.is_some());
    }
    // Once the reader ends, the next command takes the work at once.
    drop(reader);
    drop(Store::try_open(root, "chapter", false)?);
    Ok(())
}
