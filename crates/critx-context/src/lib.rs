//! Host-neutral immutable context archives. Status is metadata, never an integrity audit.
//! Preserve normalized messages and exact producer bytes under distinct manifest formats.
#![forbid(unsafe_code)]
mod anchors;
mod archive;
pub mod artifact;
mod capture;
#[cfg(feature = "redb-catalog")]
pub mod catalog;
pub mod fold;
#[cfg(feature = "unix-store")]
pub mod native;
pub mod pi_session;
pub mod projection;
pub mod search;
mod storage;
pub mod summary_dag;
mod transfer;
mod verification;

pub use archive::{
    Archive, Binding, BindingMode, CaptureRef, RangeEvidence, RangePage, StatusCursor, StatusPage,
};
pub use artifact::{ArtifactReceipt, Completeness, ObservationWriter, begin_observation};
pub use capture::{CanonicalCapture, CurationReceipt, Projection, Scope, ScopeKind};
pub use pi_session::{PiCaptureMode, PiCaptureReceipt, capture_pi_jsonl};
pub use projection::{PrefixTelemetry, ProjectionReceipt, project_latched};
pub use search::{ExpandQuery, context_expand, extract_to_file, peek_text};
#[cfg(feature = "sqlite-index")]
pub use search::{SearchHit, SearchQuery, context_search};
pub use storage::{MemoryStorage, Storage};
pub use summary_dag::{SummaryDag, SummaryNode, verify_and_expand_summary};
pub use transfer::{
    ExportGrant, ImportGrant, MissingDisposition, ObjectIdentity, ObjectKind, TransferBundle,
    TransferManifest, TransferObject, TransferSelection,
};
pub use verification::{
    ArchiveVerification, SourceVerification, VerificationProgress, WholeArchiveEvidence,
    WholeSourceEvidence,
};

pub const CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_RANGE_BYTES: usize = 16 * 1024;
pub const MAX_PAGE_ENTRIES: usize = 200;
pub const MAX_TRANSFER_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TRANSFER_OBJECTS: usize = 1024;
pub(crate) const MAX_METADATA_BYTES: usize = 128 * 1024;
pub type Result<T> = std::result::Result<T, Error>;

/// Machine-readable refusal for a measured resource bound.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, thiserror::Error)]
#[error(
    "input or work limit exceeded: {resource} {budget}, observed {observed}, ceiling {ceiling}"
)]
pub struct LimitDetails {
    pub resource: &'static str,
    pub budget: &'static str,
    pub observed: usize,
    pub ceiling: usize,
}

pub(crate) fn bound(
    resource: &'static str,
    budget: &'static str,
    observed: usize,
    ceiling: usize,
) -> Result<()> {
    check_limit(resource, budget, observed, 0..=ceiling)
}

/// Check an inclusive resource limit at the archive or transport boundary.
///
/// # Errors
/// Returns the measured budget and ceiling if the value is outside the range.
pub fn check_limit(
    resource: &'static str,
    budget: &'static str,
    observed: usize,
    allowed: std::ops::RangeInclusive<usize>,
) -> Result<()> {
    if !allowed.contains(&observed) {
        return Err(Error::Budget(LimitDetails {
            resource,
            budget,
            observed,
            ceiling: *allowed.end(),
        }));
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("input or work limit exceeded")]
    Limit,
    #[error(transparent)]
    Budget(#[from] LimitDetails),
    #[error("chunk has multiple positions, select a manifest and absolute offset")]
    AmbiguousChunk,
    #[error("archive object is missing")]
    Missing,
    #[error("archive integrity check failed")]
    Integrity,
    #[error("logical scope or binding does not match")]
    Binding,
    #[error("cursor or verification state is stale")]
    Stale,
    #[error("recovery binding is read-only")]
    ReadOnly,
    #[error("unsafe filesystem capability or component")]
    UnsafePath,
    #[error("archive is busy")]
    Busy,
    #[error("requested native capability is unsupported on this target")]
    UnsupportedPlatform,
    #[error("logical transfer authority or trust does not match")]
    Unauthorized,
    #[error("input must be a canonical JSON array of message objects")]
    Capture,
    #[error("invalid Pi session at line {line}: {reason}")]
    PiSession { line: usize, reason: &'static str },
    #[error("catalog metadata failure")]
    Catalog,
    #[cfg(feature = "sqlite-index")]
    #[error(
        "search index is unavailable or corrupt. Rebuild the disposable index from the bound journal"
    )]
    SearchIndex,
    #[error(transparent)]
    Wire(#[from] critx_wire::WireError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    critx_wire::sha256_hex(bytes).to_string()
}
pub(crate) fn is_hash(text: &str) -> bool {
    critx_wire::Sha256Hex::parse(text).is_ok()
}
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
    Ok(critx_wire::canonical_json_bytes(value)?)
}
pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], maximum: usize) -> Result<T> {
    let value = critx_wire::parse_bounded_json(
        bytes,
        critx_wire::JsonLimits {
            max_bytes: maximum,
            max_depth: 32,
            max_nodes: 100_000,
            max_string_bytes: maximum,
            max_container_entries: 10_000,
        },
    )?;
    serde_json::from_value(value).map_err(|_| Error::Integrity)
}
