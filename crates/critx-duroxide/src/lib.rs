//! Optional, explicitly opened Duroxide execution provider.
//! Native authority and shared engine transitions remain the admission boundary.
#![forbid(unsafe_code)]
#[cfg(feature = "durable-sqlite")]
pub mod engineering;
#[cfg(feature = "durable-sqlite")]
pub mod mission;
#[cfg(feature = "durable-sqlite")]
pub use mission::{EngineeringMissionHost, MissionCursor, MissionStatus, SubmissionHandle};
#[cfg(feature = "durable-sqlite")]
mod sqlite_provider;
#[cfg(feature = "durable-sqlite")]
mod worker;
#[cfg(feature = "durable-sqlite")]
pub use sqlite_provider::{SqliteProvider, SqlitePublisher, SqliteSelection};
#[cfg(all(unix, feature = "durable-sqlite"))]
pub use worker::ChildGroupGuard;
#[cfg(feature = "durable-sqlite")]
pub use worker::{SqliteWorker, WorkerShutdown};
mod budget;
mod execution {
    // Keep the module path and exact source pinned by proofs/production.json.
    use critx_runners::engine as critx_engine;
    include!("execution.rs");
}
mod observer;
pub use observer::{OperationCapture, PlanCapture};
mod outbox;
mod provider;
mod publisher;
mod result;
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: rustc honors this libtest-only expectation for the downstream release API but diagnoses its scope"
    )
)]
pub mod round;
mod runtime;
mod storage;
pub use critx_state::execution::transaction::TransactionOutcome;
pub use provider::{BootstrapAuthority, NativeSelection, OpenProvider};
pub use result::ExecutionResult;
pub use runtime::{
    ActivityOutcome, DurableExecutor, FrontierDecision, NativeActivities, NativeActivity,
    NativeFuture, NativeGate, RunContext, WaitKey,
};
pub use storage::StoredHistory;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(feature = "durable-sqlite")]
    #[error("durable store busy: another writer holds the workstation lock")]
    Busy,
    #[error("invalid durable provider binding: {0}")]
    Invalid(&'static str),
    #[error("durable evidence capacity exceeded: {0}")]
    Capacity(&'static str),
    #[error("durable provider storage unavailable; retain original request for reconciliation")]
    Storage,
    #[error("durable provider history/identity conflict")]
    Conflict,
    #[error("release coordinate is reserved by round {0}")]
    Occupied(String),
    #[error("version reserved by round {owner}: {reason}")]
    VersionReserved { owner: String, reason: String },
    #[error("round not found in enrolled history")]
    RoundMissing,
    #[error("release journal does not replay under this build")]
    Replay,
    #[error("{0}")]
    Restore(&'static str),
    #[error("durable provider commit acknowledgment unknown")]
    Unknown,
    #[error("native execution admission denied")]
    Denied,
    #[error(transparent)]
    Engine(critx_runners::engine::EngineError),
    #[error(transparent)]
    State(critx_state::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
impl From<critx_runners::engine::EngineError> for Error {
    fn from(error: critx_runners::engine::EngineError) -> Self {
        match error {
            critx_runners::engine::EngineError::Capacity(message) => Self::Capacity(message),
            other => Self::Engine(other),
        }
    }
}
impl From<critx_state::Error> for Error {
    fn from(error: critx_state::Error) -> Self {
        match error {
            critx_state::Error::Capacity(message) => Self::Capacity(message),
            other => Self::State(other),
        }
    }
}
pub type Result<T, E = Error> = std::result::Result<T, E>;
