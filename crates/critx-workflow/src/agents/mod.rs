//! Baseline owner-only agent preferences and native policy-bound dispatch.
//!
//! Scope card: CX-B15 implements the frozen revision-6 AP/IS preference,
//! isolation, provenance, snapshot and explicit-save obligations in the isolated
//! candidate. Host identity/registration/enforcement and optional directory SDKs
//! remain native host responsibilities. No installed/live state is discovered.
//! Validation belongs to integrated qualification; these APIs grant no authority.
mod policy;
mod resolve;
mod session;
mod shapes;

pub mod records;
pub use policy::{
    AdmittedPolicy, IsolationEvidence, ModelRegistration, NativePolicy, ProtectedObligation,
    RegisteredDefinition, RuntimeRegistration,
};
pub use resolve::{Dispatch, Layer, Snapshot, resolve};
pub use session::{
    AssignmentField, ConfigStore, DirectoryObservation, Edit, FilesConfigStore, PreparedSave,
    Preview, SaveTarget, Session,
};
