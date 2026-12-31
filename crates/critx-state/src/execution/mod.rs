//! Native execution authority types and provider-neutral transaction validation.
//! Artifact bytes cannot construct delivery permits or native publication callbacks.
mod admission;
mod round;
pub use round::{RetainedDispatch, RoundInputs};
mod types;
pub use admission::{Admission, Dispatch, Stage, check_run};
pub use types::{PermitIdentity, Reconciliation, Settlement, StepAdmission, StepPermit};
mod derive;
pub(crate) use derive::active;
pub use derive::derive_operation;
mod expiry;
pub use expiry::{EXPIRY_OBSERVATION_FORMAT, retire_reserved};
pub mod transaction;
/// Stable native provider/history binding, not authentication or publication proof.
pub fn provider_ledger_identity(
    store: &str,
    mission: &str,
    provider: &crate::runtime::ProviderIdentity,
) -> crate::Result<critx_wire::Digest> {
    crate::records::id(store)?;
    crate::records::id(mission)?;
    provider
        .validate()
        .map_err(|_| crate::Error::Invalid("provider ledger identity"))?;
    Ok(critx_wire::Digest::from_bytes(
        &critx_wire::canonical_json_bytes(&(
            "critx-provider-ledger-instance/1",
            store,
            mission,
            provider,
        ))?,
    ))
}
#[cfg(feature = "files-execution-ledger")]
mod anchor;
#[cfg(feature = "files-execution-ledger")]
pub use anchor::FileAnchor;
#[cfg(feature = "files-execution-ledger")]
mod files;
#[cfg(feature = "files-execution-ledger")]
pub use files::ExecutionStore;
