//! Explicit host-only authentication of already-produced artifact bytes.
//!
//! Workflow's `release_signing` module owns the protocol and custody checks.
//! Rendering and ordinary supplied-byte MCP tools cannot select signing.
use std::path::Path;

#[doc(no_inline)]
pub use crate::release_signing::{
    ArtifactInput, Cancellation, Limits, ReleaseIdentity, SignerOptions, SigningError,
    TrustOptions, capture_file,
};
#[doc(no_inline)]
pub use regen_core::{ArtifactStorage, BindingStorage, NeverCancel};
use serde::Serialize;

#[cfg(feature = "cli")]
pub mod cli;

/// Executing tool declaration, distinct from the authenticated product identity.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ToolIdentity {
    pub name: &'static str,
    pub version: &'static str,
}

/// Public byte-authentication observation. No credential or native path is retained.
#[derive(Debug, Serialize)]
pub struct SigningReceipt {
    pub ok: bool,
    pub command: &'static str,
    pub tool: ToolIdentity,
    pub result: crate::release_signing::SigningReceipt,
    pub domain_acceptance: &'static str,
    pub publication_authority: bool,
    pub semantics: &'static str,
}

fn receipt(
    command: &'static str,
    result: crate::release_signing::SigningReceipt,
) -> SigningReceipt {
    SigningReceipt {
        ok: true,
        command,
        tool: ToolIdentity {
            name: "critx-workflow",
            version: env!("CARGO_PKG_VERSION"),
        },
        result,
        domain_acceptance: "not_recorded",
        publication_authority: false,
        semantics: "Certificate and exact-byte authentication only; source/product/tool declarations do not establish evidence truth, review approval, domain acceptance or external-action authority.",
    }
}

/// Sign borrowed original artifact bindings after production, without executing them.
///
/// Explicit operator-supplied signer configuration is not deserializable artifact
/// data. Workflow validates the bindings and publishes a fresh signed bundle;
/// failures never downgrade to unsigned output.
pub fn sign_artifacts(
    artifacts: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    output: &Path,
    signer: &SignerOptions,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt, SigningError> {
    crate::release_signing::sign_artifacts(artifacts, identity, output, signer, limits, cancel)
        .map(|result| receipt("artifact-sign", result))
}

/// Authenticate the entire explicitly requested artifact mapping and identity.
///
/// The caller chooses trust independently. `identity.test_only` is an exact
/// subject declaration; `trust.allow_test_only` is separate recipient consent.
/// No payload is extracted/executed and no approval decision is recorded.
pub fn verify_artifacts(
    bundle: &Path,
    artifacts: &[ArtifactInput<'_>],
    identity: &ReleaseIdentity<'_>,
    trust: &TrustOptions,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<SigningReceipt, SigningError> {
    crate::release_signing::verify_artifacts(bundle, artifacts, identity, trust, limits, cancel)
        .map(|result| receipt("artifact-verify", result))
}
