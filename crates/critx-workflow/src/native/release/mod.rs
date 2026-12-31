//! Native release hosts on an explicitly enrolled PostgreSQL or SQLite history.
//! A release round has its own membership, journal and effect authority. A local
//! file promotion decision cannot authorize a member of its release sheet.
#[cfg(all(feature = "engine-bridge", target_os = "linux", target_arch = "x86_64"))]
pub mod bridge;
mod catalog;
pub mod command;
mod filesystem;
mod host;
mod provider;
pub mod resolver;
mod stored_bytes;
pub mod targets;
#[cfg(test)]
mod tests;
pub mod train_host;
#[cfg(test)]
mod whole_round;
use super::{Error, Result, custody::Custody, decode, now};
use critx_state::runtime::ArtifactBinding;
use critx_wire::{Digest, canonical_json_bytes};
pub(crate) use host::credential;
pub use host::{OperatorOptions, Recorder, ReleaseHost};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// Bind fixture paths as an operator would. On macOS TMPDIR often starts at the /var symlink.
#[cfg(test)]
pub(crate) fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize()?)
}

pub const MAX_CANDIDATE: usize = 1024 * 1024;
pub const MAX_RECORD: usize = 24 * 1024 * 1024;
pub const RECORD_SCHEMA: &[u8] = include_bytes!("../../../schemas/release.schema.json");
pub const LIMITATIONS: &str = "Trusted cooperating single-user Unix local filesystem. No OCI isolation, hard CPU/RSS quotas, hostile same-UID protection, remote authentication, production deployment or independent qualification. Build/check/review are exact operator-supplied already-produced bytes; Duroxide executes only the registered local staging, promotion and target readback. Runtime completion never grants domain acceptance or effect authority.";
pub const MISSION: &str = "workflow-local-release";
pub const LEDGER: &str = "workflow-release-ledger";
pub const PROFILE: &str = "critx-workflow.local-file/1";
pub const EXECUTOR: &str = "workflow-local-release-v1";
pub const REGISTRATION: &str = "native:workflow-local-release";

/// A bounded operator-supplied check record. Admission verifies its declared
/// population and candidate identity, not the truth of its execution claim.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedCheck {
    pub format: String,
    pub candidate_sha256: Digest,
    pub checker: String,
    pub checks_executed: bool,
    pub checks: std::collections::BTreeMap<String, bool>,
    pub qualification: String,
    pub domain_acceptance: String,
}

impl RecordedCheck {
    fn validate(&self, candidate: &ArtifactBinding) -> Result<()> {
        if self.format != "critx-workflow.recorded-release-check/1"
            || self.candidate_sha256 != candidate.digest
            || self.qualification != "not_performed"
            || self.domain_acceptance != "not_recorded"
            || self.checks.is_empty()
            || self.checks.len() > 64
        {
            return Err(Error::Invalid);
        }
        critx_state::runtime::id(&self.checker).map_err(|_| Error::Invalid)?;
        for name in self.checks.keys() {
            critx_state::runtime::id(name).map_err(|_| Error::Invalid)?;
        }
        if !self.checks_executed || self.checks.values().any(|passed| !passed) {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseAction {
    Release,
    Rollback,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub format: String,
    pub request: String,
    pub artifact: ArtifactBinding,
    #[serde(with = "stored_bytes")]
    pub bytes: Vec<u8>,
    pub check: ArtifactBinding,
    #[serde(with = "stored_bytes")]
    pub check_bytes: Vec<u8>,
    pub review: ArtifactBinding,
    #[serde(with = "stored_bytes")]
    pub review_bytes: Vec<u8>,
}
impl Candidate {
    pub fn validate(&self) -> Result<()> {
        critx_state::runtime::id(&self.request).map_err(|_| Error::Invalid)?;
        if self.format != "critx-workflow.release-candidate/1"
            || self.bytes.is_empty()
            || self.bytes.len() > MAX_CANDIDATE
            || self.check_bytes.len() > MAX_CANDIDATE
            || self.review_bytes.len() > MAX_CANDIDATE
        {
            return Err(Error::Bound);
        }
        for (r, b) in [
            (&self.artifact, &self.bytes),
            (&self.check, &self.check_bytes),
            (&self.review, &self.review_bytes),
        ] {
            r.validate().map_err(|_| Error::Invalid)?;
            if !r.matches(b) {
                return Err(Error::Conflict);
            }
        }
        // These are recorded declarations, not new execution observations.
        // Failed/missing/stale checks and disconnected review references cannot
        // be hidden behind the later explicit operator decision.
        let check: RecordedCheck = decode(&self.check_bytes, MAX_CANDIDATE)?;
        check.validate(&self.artifact)?;
        let review =
            critx_protocol::review::decode(&self.review_bytes, &critx_wire::Limits::default())
                .map_err(|_| Error::Invalid)?;
        let subject = review
            .subjects
            .iter()
            .find(|s| {
                s.original.byte_len == self.artifact.bytes
                    && s.original.sha256.to_artifact_digest() == self.artifact.digest
            })
            .ok_or(Error::Invalid)?;
        if review.purpose != critx_protocol::review::Purpose::DeliveredChange
            || !review.scope.subjects.contains(&subject.path)
            || !review
                .units
                .iter()
                .any(|u| u.subject == subject.path && u.anchor.revision == subject.original)
            || !review.evidence.iter().any(|e| match e {
                critx_protocol::review::Evidence::Raw(b) => {
                    b.byte_len == self.check.bytes
                        && b.sha256.to_artifact_digest() == self.check.digest
                }
                critx_protocol::review::Evidence::Record(r) => {
                    r.byte_len == self.check.bytes
                        && r.sha256.to_artifact_digest() == self.check.digest
                }
            })
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub fn digest(&self) -> Result<Digest> {
        Ok(Digest::from_bytes(&encoded(self)?))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub format: String,
    pub candidate: Digest,
    pub artifact: ArtifactBinding,
    pub check: ArtifactBinding,
    pub review: ArtifactBinding,
    pub destination: Digest,
    pub principal: String,
    pub domain_accepted: bool,
    pub approve_effects: bool,
    pub action: ReleaseAction,
    pub decided_at_ms: u64,
    pub expires_at_ms: u64,
}
impl Decision {
    pub fn validate(&self, candidate: &Candidate, destination: &Digest, time: u64) -> Result<()> {
        if self.format != "critx-workflow.release-decision/1"
            || self.candidate != candidate.digest()?
            || self.artifact != candidate.artifact
            || self.check != candidate.check
            || self.review != candidate.review
            || &self.destination != destination
            || !self.domain_accepted
            || !self.approve_effects
            || self.decided_at_ms > time
            || self.expires_at_ms <= time
            || self.expires_at_ms - self.decided_at_ms > 86_400_000
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    format: String,
    uid: u32,
    binary: Digest,
    history: Digest,
    credential: Digest,
    destination: PathBuf,
    destination_binding: Digest,
    #[serde(with = "stored_bytes::optional")]
    baseline: Option<Vec<u8>>,
    created_at_ms: u64,
    expires_at_ms: u64,
    observation: serde_json::Value,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retained {
    candidate: Candidate,
    decision: Decision,
    plan: critx_runners::engine::Dispatch,
    schedule: critx_state::runtime::ArtifactBinding,
    #[serde(with = "stored_bytes::sources")]
    sources: Vec<(ArtifactBinding, Vec<u8>)>,
    governance: critx_state::records::Mission,
    catalog: catalog::Catalog,
}
fn encoded(value: &impl Serialize) -> Result<Vec<u8>> {
    canonical_json_bytes(value).map_err(|_| Error::Invalid)
}
fn binding(id: &str, format: &str, bytes: &[u8]) -> ArtifactBinding {
    super::binding(id, format, bytes)
}
fn put(
    sources: &mut Vec<(ArtifactBinding, Vec<u8>)>,
    id: &str,
    format: &str,
    bytes: Vec<u8>,
) -> ArtifactBinding {
    let r = binding(id, format, &bytes);
    sources.push((r.clone(), bytes));
    r
}
fn principal(uid: u32) -> String {
    format!("local-uid-{uid}")
}
fn attempt(action: ReleaseAction) -> &'static str {
    match action {
        ReleaseAction::Release => "selected-release",
        ReleaseAction::Rollback => "selected-rollback",
    }
}
fn retained_name(action: ReleaseAction) -> String {
    format!("{}.json", attempt(action))
}
fn native<T>(r: Result<T>) -> critx_duroxide::Result<T> {
    r.map_err(|e| match e {
        Error::Denied => critx_duroxide::Error::Denied,
        Error::Conflict => critx_duroxide::Error::Conflict,
        Error::Restore(message) => critx_duroxide::Error::Restore(message),
        Error::WorkerBusy => critx_duroxide::Error::Busy,
        Error::Bound => critx_duroxide::Error::Capacity("local release bound"),
        _ => critx_duroxide::Error::Unknown,
    })
}
fn local<T>(r: Result<T, impl Into<critx_duroxide::Error>>) -> Result<T> {
    r.map_err(|e| match e.into() {
        critx_duroxide::Error::Denied => Error::Denied,
        critx_duroxide::Error::Conflict => Error::Conflict,
        critx_duroxide::Error::Restore(message) => Error::Restore(message),
        critx_duroxide::Error::Busy => Error::WorkerBusy,
        critx_duroxide::Error::Capacity(_) => Error::Bound,
        _ => Error::Unresolved,
    })
}
