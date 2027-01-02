//! Standalone native state, governance and Git-friendly curated knowledge.
//! Empty defaults: files and owner-only governance require no DB or policy engine.
#[cfg(feature = "execution-ledger")]
pub mod execution;
pub mod governance;
pub mod knowledge;
pub mod ledger;
pub mod lifecycle;
mod native;
mod native_shape;
#[cfg(feature = "pg-store")]
pub mod pg_store;
pub mod progress;
pub mod records;
#[cfg(feature = "redb-store")]
pub mod redb_store;
#[cfg(feature = "execution-ledger")]
pub mod release;
pub mod review;
pub mod runtime;
#[cfg(feature = "sqlite-store")]
pub mod sqlite_store;
// Keep the embedded provider on the same bundled SQLite library as the state store.
#[cfg(feature = "durable-sqlite")]
#[doc(hidden)]
pub mod durable_sqlite {
    pub use rusqlite;
    #[cfg(unix)]
    pub use rustix;
}
// The file backends use rustix only on Linux, but durable SQLite needs it on all Unix targets.
#[cfg(all(
    unix,
    not(target_os = "linux"),
    any(feature = "files-execution-ledger", feature = "files-receiver-state"),
    not(feature = "durable-sqlite")
))]
use rustix as _;
pub mod store;
#[cfg(test)]
#[path = "../tests/support/store_parent.rs"]
mod store_parent;
#[cfg(feature = "multi-user")]
pub mod team;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Refusal(#[from] critx_protocol::Refusal),
    #[error(transparent)]
    Protocol(#[from] records::StateError),
    #[error(transparent)]
    Wire(#[from] critx_wire::WireError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid state operation: {0}")]
    Invalid(&'static str),
    #[error("permission denied")]
    Denied,
    #[error("required bytes or store unavailable")]
    Unavailable,
    #[error("authorization evaluation indeterminate")]
    Indeterminate,
    #[error("stale authorization generation")]
    StaleAuthorization,
    #[error("stale expected head")]
    StaleHead,
    #[error("request identity reused with changed binding")]
    RequestConflict,
    #[error(
        "writer lock {0} exists: wait for the writer to finish; remove this lock and retry only if no process is writing or can resume writing to this store"
    )]
    WriterBusy(std::path::PathBuf),
    #[error("native storage capacity exhausted: {0}")]
    Capacity(&'static str),
    #[error("backend failure: {0}")]
    Backend(String),
}
pub type Result<T> = std::result::Result<T, Error>;
