use super::{BackendKind, Result, fail};
use critx_state::records::{Head, KnowledgeSnapshot};
use critx_state::{
    knowledge::KnowledgeBackend,
    store::{CommitRequest, FileStore, Publication, Readback, StateStore, StoreKind},
};
use critx_wire::Digest;
use std::path::Path;

#[cfg(all(feature = "pg-store", target_os = "linux"))]
mod postgres;
#[cfg(all(feature = "pg-store", target_os = "linux"))]
use postgres::PgBackend;
#[cfg(all(feature = "pg-store", target_os = "linux"))]
pub(super) use postgres::Postgres;

#[derive(Debug)]
pub(super) enum Backend {
    File(FileStore),
    #[cfg(feature = "redb-store")]
    Redb(critx_state::redb_store::RedbStore),
    #[cfg(feature = "sqlite-store")]
    Sqlite(critx_state::sqlite_store::SqliteStore),
    #[cfg(all(feature = "pg-store", target_os = "linux"))]
    Postgres(PgBackend),
}
impl Backend {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn open(
        root: &Path,
        store: &str,
        kind: BackendKind,
        create: bool,
        #[cfg(all(feature = "pg-store", target_os = "linux"))] postgres: Option<
            &std::sync::Arc<Postgres>,
        >,
    ) -> Result<Self> {
        if create {
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(root)?;
            }
        } else {
            guard(root, 0, &mut 100_000)?;
        }
        let db = root.join(match kind {
            BackendKind::File => ".native/catalog.json",
            BackendKind::Redb => "state.redb",
            BackendKind::Sqlite => "state.sqlite",
            #[cfg(all(feature = "pg-store", target_os = "linux"))]
            BackendKind::Postgres { .. } => {
                let connection = postgres.ok_or_else(|| fail("missing PostgreSQL connection"))?;
                return Ok(Self::Postgres(connection.store(store, create)?));
            }
        });
        if !create && !db.is_file() {
            return Err(fail("missing retained backend; refusing reset"));
        }
        if create && kind != BackendKind::File {
            {
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&db)?
                    .sync_all()?;
            }
        }
        Ok(match kind {
            BackendKind::File => Self::File(FileStore::open(root, store, StoreKind::Knowledge)?),
            #[cfg(feature = "redb-store")]
            BackendKind::Redb => Self::Redb(if create {
                critx_state::redb_store::RedbStore::open(&db, store, StoreKind::Knowledge)?
            } else {
                critx_state::redb_store::RedbStore::open_existing(&db, store, StoreKind::Knowledge)?
            }),
            #[cfg(not(feature = "redb-store"))]
            BackendKind::Redb => return Err(fail("redb-store feature required")),
            #[cfg(feature = "sqlite-store")]
            BackendKind::Sqlite => Self::Sqlite(if create {
                critx_state::sqlite_store::SqliteStore::open(&db, store, StoreKind::Knowledge)?
            } else {
                critx_state::sqlite_store::SqliteStore::open_existing(
                    &db,
                    store,
                    StoreKind::Knowledge,
                )?
            }),
            #[cfg(not(feature = "sqlite-store"))]
            BackendKind::Sqlite => return Err(fail("sqlite-store feature required")),
            #[cfg(all(feature = "pg-store", target_os = "linux"))]
            BackendKind::Postgres { .. } => return Err(fail("missing PostgreSQL binding")),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn open(_: &Path, _: &str, _: BackendKind, _: bool) -> Result<Self> {
        Err(fail(
            "native memory custody is supported only on Linux and macOS",
        ))
    }
}
/// All path-based curated assets remain under the descriptor-admitted private root.
/// Refuse links and foreign or writable-by-other objects before opening a backend.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn guard(root: &Path, depth: usize, remaining: &mut usize) -> Result<()> {
    if depth > 12 || *remaining == 0 {
        return Err(fail("curated directory traversal bound"));
    }
    *remaining -= 1;
    let metadata = std::fs::symlink_metadata(root)?;
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o022 != 0
            || metadata.file_type().is_symlink()
            || (!metadata.is_dir() && (!metadata.is_file() || metadata.nlink() != 1))
        {
            return Err(fail("unsafe curated filesystem object"));
        }
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(root)? {
            guard(&entry?.path(), depth + 1, remaining)?;
        }
    }
    Ok(())
}
macro_rules! delegate {
     ($self:ident,$method:ident($($arg:expr),*)) => {
         match $self {
             Self::File(store) => store.$method($($arg),*),
             #[cfg(feature="redb-store")]
             Self::Redb(store) => store.$method($($arg),*),
             #[cfg(feature="sqlite-store")]
             Self::Sqlite(store) => store.$method($($arg),*),
             #[cfg(all(feature="pg-store", target_os="linux"))]
             Self::Postgres(store) => store.$method($($arg),*),
         }
     };
}
impl KnowledgeBackend for Backend {
    fn knowledge_head(&self) -> critx_state::Result<Option<Head>> {
        delegate!(self, knowledge_head())
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> critx_state::Result<KnowledgeSnapshot> {
        delegate!(self, knowledge_snapshot(digest))
    }
    fn knowledge_pin(
        &self,
        current: &KnowledgeSnapshot,
        pin: &Digest,
    ) -> critx_state::Result<KnowledgeSnapshot> {
        delegate!(self, knowledge_pin(current, pin))
    }
}
impl StateStore for Backend {
    fn head(&self) -> critx_state::Result<Option<Head>> {
        delegate!(self, head())
    }
    fn read(&self, head: &Head) -> critx_state::Result<Vec<u8>> {
        delegate!(self, read(head))
    }
    fn commit(&mut self, request: CommitRequest<'_>) -> critx_state::Result<Publication> {
        delegate!(self, commit(request))
    }
    fn reconcile(&self, request: &str, binding: &Digest) -> critx_state::Result<Readback> {
        delegate!(self, reconcile(request, binding))
    }
}
