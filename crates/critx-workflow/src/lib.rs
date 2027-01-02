//! Freeze local work and save lifecycle records against the bytes they name.
#[cfg(feature = "graph")]
pub mod add_loop;
pub mod agents;
mod error;
pub mod guidelines;
pub mod lifecycle;
#[cfg(any(
    all(feature = "native", target_os = "linux", target_arch = "x86_64"),
    all(feature = "durable-release", unix)
))]
pub mod native;
// Cargo shares the Unix dependency between durable-release and Linux x86_64 native.
#[cfg(all(
    unix,
    feature = "native",
    not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        feature = "durable-release"
    ))
))]
use base64 as _;
#[cfg(any(feature = "archive", feature = "durable-release"))]
pub mod package_archive;
pub mod packet;
#[cfg(any(
    feature = "cli",
    feature = "mcp",
    feature = "host",
    feature = "graph",
    feature = "memory",
    feature = "native-database",
    feature = "guidelines-evidence"
))]
#[doc(hidden)]
pub mod terminal;
mod workspace;
mod workspace_overlay;
pub use error::{ErrorCode, ToolingError};
pub use workspace::{RepositoryRoot, validate_relative_path};
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(all(feature = "memory", any(target_os = "linux", target_os = "macos")))]
pub mod memory;
// Even without a CLI or a native store, memory clients can inspect supplied batches.
#[cfg(feature = "memory")]
pub mod portable_context;

#[cfg(any(
    all(feature = "memory", any(target_os = "linux", target_os = "macos")),
    all(feature = "lcm", any(feature = "cli", feature = "mcp"))
))]
fn memory_disabled() -> bool {
    use std::env::var_os;
    var_os("CRITX_MEMORY_MODE").is_some_and(|mode| mode != "native")
        || var_os("CRITX_NATIVE_MEMORY").is_some_and(|flag| flag != "on")
        || ["OMP_PROFILE", "PI_PROFILE"].iter().any(|key| {
            var_os(key).is_some_and(|profile| {
                matches!(
                    profile.to_str(),
                    None | Some("critx-critic" | "critx-discovery" | "critx-specialist")
                )
            })
        })
}

#[cfg(feature = "archive")]
pub mod archive;
mod assertion_admission;
pub mod assurance;
pub mod assurance_case;
mod assurance_projection;
mod domain_evaluation;
pub mod evaluation;
pub mod native_records;
pub mod operations;
pub mod release_description;
#[cfg(feature = "artifact-signing")]
pub mod release_signing;
#[cfg(feature = "artifact-signing")]
pub mod signing;
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub(crate) enum Release {
    Hephaestus,
}

#[cfg(feature = "graph")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "J-INTERFACE: independent predicates are the inputs to the exhaustive decision proofs"
)]
mod decisions;
#[cfg(feature = "host")]
pub mod host;
#[cfg(any(feature = "cli", feature = "mcp"))]
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the CLI and stdio integration tests that dispatch the public infra commands"
    )
)]
pub mod infra;
pub mod preview;
pub mod privacy;
#[cfg(any(feature = "cli", feature = "mcp"))]
#[cfg_attr(
    test,
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the CLI and stdio integration tests that dispatch the public project commands"
    )
)]
pub mod project;
#[cfg(feature = "graph")]
pub mod repo_graph;
#[cfg(feature = "graph")]
pub mod verify;

#[cfg(feature = "review")]
#[doc(hidden)]
pub mod studio_mcp;
mod user_state;
