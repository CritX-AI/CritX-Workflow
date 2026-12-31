//! Explicit operator-owned runtime composition over the native engine.
#[cfg(all(
    feature = "cli",
    feature = "native",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub mod cli;
mod custody;
#[cfg(all(
    feature = "native-database",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub mod database;
#[cfg(feature = "durable-release")]
pub mod mission;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
mod provider;
#[cfg(feature = "durable-release")]
pub mod release;
use critx_state::runtime::ArtifactBinding;
use critx_wire::Digest;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
pub use provider::*;
use serde::de::DeserializeOwned;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
pub const MAX_INSTALLATION: usize = 128 * 1024 * 1024;
pub const MAX_CLOSURE: usize = 64 * 1024 * 1024;
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum Error {
    #[error("invalid native input or binding")]
    Invalid,
    #[error("native state or identity conflict")]
    Conflict,
    #[error("native permission denied")]
    Denied,
    #[error("private native custody mismatch")]
    Custody,
    #[error("original native state unavailable")]
    Storage,
    #[cfg(feature = "durable-release")]
    #[error("{0}")]
    Restore(&'static str),
    #[cfg(feature = "durable-release")]
    #[error("another writer holds the SQLite history lock")]
    WorkerBusy,
    #[error("original operation unresolved; retain its identity")]
    Unresolved,
    #[error("native operation exceeds its bound")]
    Bound,
}
pub type Result<T, E = Error> = std::result::Result<T, E>;
impl From<critx_state::Error> for Error {
    fn from(e: critx_state::Error) -> Self {
        match e {
            critx_state::Error::Denied | critx_state::Error::StaleAuthorization => Self::Denied,
            critx_state::Error::StaleHead | critx_state::Error::RequestConflict => Self::Conflict,
            _ => Self::Storage,
        }
    }
}
impl From<critx_runners::engine::EngineError> for Error {
    fn from(_: critx_runners::engine::EngineError) -> Self {
        Self::Invalid
    }
}
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
impl From<critx_runners::engine::local::LocalError> for Error {
    fn from(_: critx_runners::engine::local::LocalError) -> Self {
        Self::Invalid
    }
}
impl From<Error> for critx_runners::engine::provider::ProviderError {
    fn from(e: Error) -> Self {
        match e {
            Error::Invalid | Error::Custody => Self::Invalid,
            Error::Conflict => Self::Conflict,
            Error::Denied => Self::Denied,
            Error::Storage => Self::Storage,
            #[cfg(feature = "durable-release")]
            Error::Restore(_) | Error::WorkerBusy => Self::Storage,
            Error::Unresolved => Self::Unresolved,
            Error::Bound => Self::Bound,
        }
    }
}
pub(super) fn decode<T: DeserializeOwned>(bytes: &[u8], maximum: usize) -> Result<T> {
    let value = critx_wire::parse_bounded_json(
        bytes,
        critx_wire::JsonLimits {
            max_bytes: maximum,
            max_depth: 32,
            max_nodes: 100_000,
            max_string_bytes: maximum,
            max_container_entries: 4096,
        },
    )
    .map_err(|_| Error::Invalid)?;
    serde_json::from_value(value).map_err(|_| Error::Invalid)
}
pub fn custody_file(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    custody::private_file(path, rustix::process::geteuid().as_raw(), maximum)
}
pub(super) fn now() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis(),
    )
    .map_err(|_| Error::Bound)
}
pub(super) fn binding(
    id: impl Into<String>,
    format: impl Into<String>,
    bytes: &[u8],
) -> ArtifactBinding {
    ArtifactBinding {
        id: id.into(),
        format: format.into(),
        digest: Digest::from_bytes(bytes),
        bytes: bytes.len() as u64,
    }
}
