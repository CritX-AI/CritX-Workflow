//! Single-host storage. All database work is synchronous inside the connection
//! mutex. No transaction or mutex guard escapes into an activity or an await.
use crate::{Error, Result};
use critx_state::durable_sqlite::rusqlite::{
    self, Connection, OpenFlags, TransactionBehavior, params,
};
use critx_state::runtime::ProviderIdentity;
use critx_wire::{Digest, canonical_json_bytes};
use duroxide::providers::ProviderError;
use std::{
    fs::File,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Mutex, atomic::AtomicBool},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod admin;
mod ledger;
pub use ledger::SqlitePublisher;
pub(crate) use queue::enqueue;
mod queue;
#[cfg(all(test, unix))]
pub(crate) mod tests;

const SCHEMA: &str = include_str!("sqlite_provider/schema.sql");
const RESTORE: &str =
    "Restore the original SQLite history and its enrolled selection before reopening";
const IMPLEMENTATION: &str = "critx-duroxide-sqlite";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_ROWS: usize = 65_536;
pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct SqliteSelection {
    path: PathBuf,
    pub(crate) identity: ProviderIdentity,
    pub(crate) history: Digest,
    pub(crate) store: String,
    pub(crate) mission: String,
}
impl std::fmt::Debug for SqliteSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteSelection")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}
impl SqliteSelection {
    /// # Errors
    /// Rejects relative paths, invalid namespaces and invalid ledger coordinates.
    pub fn new(
        path: impl AsRef<Path>,
        namespace: String,
        binding: Digest,
        history: Digest,
        store: String,
        mission: String,
    ) -> Result<Self> {
        let path = path.as_ref();
        let path = path
            .to_str()
            .and_then(|s| s.strip_prefix("sqlite://"))
            .map_or(path, Path::new);
        if !path.is_absolute()
            || path.file_name().is_none()
            || path.as_os_str().len() > 4096
            || !namespace.starts_with("critx_")
            || namespace.len() > 48
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(Error::Invalid(
                "absolute SQLite path and critx_ namespace required",
            ));
        }
        for id in [&store, &mission] {
            critx_state::runtime::id(id)
                .map_err(|_error| Error::Invalid("native ledger identity"))?;
        }
        // History is part of native permission scope even when two files
        // use the same deployment policy, namespace and ledger coordinates.
        let binding = Digest::from_bytes(
            &canonical_json_bytes(&("critx-duroxide-sqlite-history/1", binding, &history))
                .map_err(|_error| Error::Invalid("SQLite history binding"))?,
        );
        let identity = ProviderIdentity {
            implementation: IMPLEMENTATION.into(),
            version: VERSION.into(),
            namespace,
            binding,
        };
        Ok(Self {
            path: path.to_owned(),
            identity,
            history,
            store,
            mission,
        })
    }
    #[must_use]
    pub fn identity(&self) -> &ProviderIdentity {
        &self.identity
    }
    #[must_use]
    pub fn history(&self) -> &Digest {
        &self.history
    }
    fn genesis(&self) -> Result<Digest> {
        let bytes = canonical_json_bytes(&(
            &self.identity,
            &self.history,
            &self.store,
            &self.mission,
            Digest::from_bytes(SCHEMA.as_bytes()),
        ))
        .map_err(|_error| Error::Invalid("SQLite enrollment"))?;
        Ok(Digest::from_bytes(&bytes))
    }
    #[cfg(unix)]
    fn claim(&self, create: bool) -> Result<File> {
        use critx_state::durable_sqlite::rustix::{
            fs::{FlockOperation, OFlags, flock},
            io::Errno,
            process::geteuid,
        };
        use std::{
            fs::{self, OpenOptions, Permissions},
            os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        };
        let parent = self.path.parent().ok_or(Error::Invalid("SQLite parent"))?;
        let meta = fs::symlink_metadata(parent).map_err(|_error| {
            if create {
                Error::Invalid("create a private SQLite parent directory")
            } else {
                Error::Restore(RESTORE)
            }
        })?;
        let uid = geteuid().as_raw();
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err(Error::Invalid("use a private owner-only SQLite directory"));
        }
        if !create && !self.path.is_file() {
            return Err(Error::Restore(RESTORE));
        }
        let mut name = self.path.as_os_str().to_owned();
        name.push(".lock");
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(i32::try_from(OFlags::NOFOLLOW.bits()).map_err(|_error| Error::Storage)?);
        let lock = options
            .create(true)
            .open(name)
            .map_err(|_error| Error::Storage)?;
        let secure = |file: &File| -> Result<()> {
            let meta = file.metadata().map_err(|_error| Error::Storage)?;
            if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 {
                return Err(Error::Invalid("private SQLite file required"));
            }
            file.set_permissions(Permissions::from_mode(0o600))
                .map_err(|_error| Error::Storage)
        };
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|e| {
            if e == Errno::AGAIN {
                Error::Busy
            } else {
                Error::Storage
            }
        })?;
        secure(&lock)?;
        let database = options
            .create(false)
            .create_new(create)
            .open(&self.path)
            .map_err(|e| {
                if !create {
                    Error::Restore(RESTORE)
                } else if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::Conflict
                } else {
                    Error::Storage
                }
            })?;
        secure(&database)?;
        Ok(lock)
    }
    #[cfg(not(unix))]
    fn claim(&self, _create: bool) -> Result<File> {
        Err(Error::Invalid("SQLite writer custody requires Unix flock"))
    }
}

pub struct SqliteProvider {
    pub(crate) selection: SqliteSelection,
    db: Mutex<Connection>,
    ledger: tokio::sync::Mutex<()>,
    pub(crate) stopping: AtomicBool,
    pub(crate) running: AtomicBool,
    pub(crate) changes: tokio::sync::watch::Sender<u64>,
    // Drop the database before relinquishing custody.
    _lock: File,
}
impl std::fmt::Debug for SqliteProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteProvider")
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        match e {
            rusqlite::Error::QueryReturnedNoRows => Self::Conflict,
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Self::Conflict
            }
            _ => Self::Storage,
        }
    }
}
impl SqliteProvider {
    /// # Errors
    /// Refuses existing files, unavailable custody or weakened durability.
    pub fn bootstrap(selection: SqliteSelection) -> Result<Self> {
        Self::connect(selection, true)
    }
    /// # Errors
    /// Refuses missing or different history, unavailable custody or weakened durability.
    pub fn open(selection: SqliteSelection) -> Result<Self> {
        Self::connect(selection, false)
    }
    #[must_use]
    pub fn identity(&self) -> &ProviderIdentity {
        self.selection.identity()
    }
    fn connect(selection: SqliteSelection, create: bool) -> Result<Self> {
        let lock = selection.claim(create)?;
        let mut db = Connection::open_with_flags(
            &selection.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let genesis = selection.genesis()?;
        if !create {
            let verify = || -> Result<()> {
                let valid: bool = db.query_row(
                    "SELECT namespace=?1 AND binding=?2 FROM critx_history WHERE singleton=1",
                    params![selection.identity.namespace, genesis.as_str()],
                    |r| r.get(0),
                )?;
                if !valid {
                    return Err(Error::Conflict);
                }
                for table in SCHEMA.lines().filter_map(|s| {
                    s.strip_prefix("CREATE TABLE ")
                        .and_then(|s| s.split_once('('))
                }) {
                    db.prepare(&format!("SELECT * FROM {} LIMIT 0", table.0))?;
                }
                Ok(())
            };
            verify().map_err(|_error| Error::Restore(RESTORE))?;
        }
        db.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;",
        )?;
        let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let pragma = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
        if mode != "wal"
            || pragma("PRAGMA synchronous")? != 2
            || pragma("PRAGMA foreign_keys")? != 1
            || pragma("PRAGMA busy_timeout")? < 5000
        {
            return Err(Error::Invalid(
                "SQLite requires WAL, FULL, foreign keys and a 5000 ms busy timeout",
            ));
        }
        if create {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA)?;
            tx.execute(
                "INSERT INTO critx_history VALUES(1,?1,?2)",
                params![selection.identity.namespace, genesis.as_str()],
            )?;
            tx.commit().map_err(|_error| Error::Unknown)?;
        }
        Ok(Self {
            selection,
            db: Mutex::new(db),
            ledger: tokio::sync::Mutex::new(()),
            stopping: AtomicBool::new(false),
            running: AtomicBool::new(false),
            changes: tokio::sync::watch::channel(0).0,
            _lock: lock,
        })
    }
    pub(crate) fn read_db<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self.db.lock().map_err(|_error| Error::Storage)?;
        f(&db)
    }
    pub(crate) fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock().map_err(|_error| Error::Storage)?;
        let before = db.total_changes();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        tx.commit().map_err(|_error| Error::Unknown)?;
        if db.total_changes() != before {
            self.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
        Ok(result)
    }
    /// # Errors
    /// Returns Busy if the WAL cannot be fully checkpointed.
    pub fn checkpoint(&self) -> Result<()> {
        self.read_db(|db| {
            let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
            if busy == 0 { Ok(()) } else { Err(Error::Busy) }
        })
    }
}

// Duroxide 0.1.30's object-safe async_trait ABI. Spell out the borrowed
// futures so this optional backend can use the existing locked dependencies.
type Reply<'a, T> = Pin<Box<dyn Future<Output = Result<T, ProviderError>> + Send + 'a>>;
fn reply<'a, T: 'a>(f: impl FnOnce() -> Result<T> + Send + 'a) -> Reply<'a, T> {
    Box::pin(async move { f().map_err(|error| provider_error(&error)) })
}
fn provider_error(e: &Error) -> ProviderError {
    match e {
        Error::Busy | Error::Storage => ProviderError::retryable("sqlite", e.to_string()),
        _ => ProviderError::permanent("sqlite", e.to_string()),
    }
}
pub(crate) fn now_ms() -> Result<u64> {
    millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_error| Error::Storage)?,
    )
}
fn millis(d: Duration) -> Result<u64> {
    u64::try_from(d.as_millis()).map_err(|_error| Error::Invalid("duration overflow"))
}
fn after(now: u64, d: Duration) -> Result<u64> {
    now.checked_add(millis(d)?)
        .ok_or(Error::Invalid("clock overflow"))
}
