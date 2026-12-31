// SPDX-License-Identifier: SUL-1.0
//! Authorized native relational capture, fresh-target import and exact-index review.
//!
//! Enable `native-database` on Linux x86_64. The embedding operator supplies
//! already-open read-only SQLite/PostgreSQL handles, a frozen relation selection,
//! pinned codec policy and the host's governance. No adapter receives a handle, path,
//! connection string, SQL or credential. Serialized requests identify evidence;
//! only a live, rechecked governance capability authorizes an operation.
//!
//! Capture uses one bounded native transaction and ReGen's existing typed row
//! codec, external sorter and file-backed staging custody. Returned packages are
//! candidates, not qualification, domain acceptance or permission to publish.
//!
//! Debug views deliberately omit native handles, identities, configuration,
//! authority and payloads; only fixed labels and bounded counts/flags are shown.
//!
//! # Native prerequisites and authority
//! PostgreSQL 17 uses [`pg_driver::Client`] with an explicitly supplied local
//! Unix socket/user/database and owned cancellation/close custody. SQLite uses
//! an explicit read-only main handle, pinned version/source ID and no preloaded
//! extension, function override or custom VFS. Enrollment disables extension
//! loading and rejects immutable/nolock URI handles. Credentials stay native.
//! The host owns durable unique request IDs and binding-to-handle enrollment.
//! [`scope`] constructs the exact native scope but grants no authority.
//!
//! # Fresh targets and independent readback
//! [`SqliteTarget`] and [`PostgresTarget`] are separately enrolled mutable
//! handles. Planning rejects existing application state and protected runtime
//! signatures. Applying requires exact live `ExternalOperation` authority;
//! target-local markers reconcile lost acknowledgements without replay.
//! Re-enroll the committed target read-only and call [`compare_recapture`] for
//! independent typed and canonical-byte observations, not an acceptance claim.
//!
//! # Runnable consumer
//! The `native_database` example exercises actual disposable SQLite/PostgreSQL
//! and staged-Git cases. Its operator supplies new directories, credentials and
//! trusted executables. Source tests and examples are not observed qualification.
mod cells;
pub mod command;
pub mod git;
mod import;
mod package;
#[path = "postgres.rs"]
mod pg;
pub mod pg_driver;
mod sqlite;
#[path = "sqlite_ddl.rs"]
mod sqlite_ddl;
#[cfg(test)]
mod tests;
mod verification;
pub use import::compare_recapture;
pub use import::{ImportObservation, ImportPlan};
pub use package::{CapturePackage, CaptureStorage};
pub use pg::{PostgresSource, PostgresTarget};
pub use sqlite::{SqliteBuild, SqliteSource, SqliteTarget};
/// New Workflow-owned closure interchange. Historical consumer formats are not rewritten.
pub const VERIFICATION_INPUT_FORMAT: &str = "critx-workflow-transformation-input/1";
pub const VERIFICATION_INPUT_SCHEMA: &[u8] = include_bytes!("verification-input.schema.json");
use critx_state::governance::{Capability, Governance};
use critx_state::records::{Action, Scope};
use critx_wire::Digest;
use regen_core::Cancellation;
use regen_db::{Budget, Limits, Result, invalid, json::Json, limit};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Authority issued by the embedding host, borrowed rather than serialized or reconstructed.
pub struct Authority<'a> {
    pub governance: &'a Governance,
    pub capability: &'a Capability,
}
impl std::fmt::Debug for Authority<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authority").finish_non_exhaustive()
    }
}
impl Authority<'_> {
    pub fn check(
        &self,
        binding: &str,
        action: Action,
        bytes: &[u8],
        target: Option<&str>,
    ) -> Result<()> {
        let scope = self.capability.scope();
        if scope.resource != format!("native:database:{binding}")
            || scope.action != action
            || scope.artifact.as_ref() != Some(&Digest::from_bytes(bytes))
            || scope.destination.as_deref() != target
        {
            return Err(invalid(
                "trust_required",
                "exact native database scope required",
            ));
        }
        self.governance
            .recheck(self.capability, scope, now_ms()?)
            .map_err(|_| {
                invalid(
                    "trust_required",
                    "database capability expired, revoked or stale",
                )
            })
    }
}
/// Construct this exact scope before obtaining a governance capability. This function
/// constructs no grant and does not attest human authority.
pub fn scope(
    mission: &str,
    binding: &str,
    action: Action,
    bytes: &[u8],
    target: Option<&str>,
) -> Scope {
    Scope {
        mission: mission.into(),
        resource: format!("native:database:{binding}"),
        action,
        artifact: Some(Digest::from_bytes(bytes)),
        destination: target.map(str::to_owned),
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub schema: String,
    pub table: String,
}
impl std::fmt::Debug for Relation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Relation").finish_non_exhaustive()
    }
}
/// An explicit frozen allowlist. Names are data and are always quoted by native
/// fixed templates; neither selection nor a request accepts SQL.
#[derive(Clone)]
pub struct Selection {
    relations: Vec<Relation>,
    bytes: Vec<u8>,
    digest: String,
}
impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selection")
            .field("relations", &self.relations.len())
            .finish_non_exhaustive()
    }
}
impl Selection {
    pub fn new(mut relations: Vec<Relation>, limits: Limits) -> Result<Self> {
        limits.validate()?;
        if relations.is_empty() || relations.len() as u64 > limits.tables {
            return Err(limit());
        }
        relations.sort();
        for (i, r) in relations.iter().enumerate() {
            for n in [&r.schema, &r.table] {
                identifier(n, limits)?;
            }
            if i > 0 && relations[i - 1] == *r {
                return Err(invalid("duplicate_identity", "duplicate selection"));
            }
        }
        let bytes = critx_wire::canonical_json_bytes(&relations).map_err(|_| limit())?;
        if bytes.len() as u64 > limits.control_bytes {
            return Err(limit());
        }
        let digest = regen_core::sha256(&bytes);
        Ok(Self {
            relations,
            bytes,
            digest,
        })
    }
    pub fn relations(&self) -> &[Relation] {
        &self.relations
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
}
/// Exact native request bytes are retained in the sealed capture evidence.
pub struct CaptureRequest {
    value: Json,
    bytes: Vec<u8>,
    limits: Limits,
}
impl std::fmt::Debug for CaptureRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureRequest").finish_non_exhaustive()
    }
}
impl CaptureRequest {
    pub fn new(
        id: &str,
        source: &str,
        selection: &Selection,
        profile: &str,
        limits: Limits,
    ) -> Result<Self> {
        limits.validate()?;
        if !regen_core::valid_id(id) || !regen_core::valid_id(source) {
            return Err(invalid(
                "duplicate_identity",
                "invalid request/source identity",
            ));
        }
        let consistency = match profile {
            regen_db::SQLITE => "sqlite_read_transaction",
            regen_db::PG => "pg_readonly_repeatable_read",
            _ => {
                return Err(regen_db::unsupported(
                    "unsupported_type",
                    "native engine profile required",
                ));
            }
        };
        let limits_value = metadata(&limits, limits.control_bytes)?;
        let value = Json::object([
            ("format", Json::string("regen.db.capture-request/1")),
            ("request_id", Json::string(id)),
            ("source_binding_id", Json::string(source)),
            ("selection_policy_sha256", Json::string(selection.digest())),
            ("consistency", Json::string(consistency)),
            ("profile", Json::string(profile)),
            ("limits", limits_value),
        ]);
        regen_db::records::capture_request(
            &value,
            &Budget::new(limits, &regen_core::NeverCancel)?,
        )?;
        let bytes = value.canonical(limits.control_bytes)?;
        Ok(Self {
            value,
            bytes,
            limits,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn limits(&self) -> Limits {
        self.limits
    }
    pub fn id(&self) -> Result<&str> {
        self.value.get("request_id")?.as_str()
    }
    fn admit(
        &self,
        source: &str,
        selection: &Selection,
        profile: &str,
        auth: &Authority<'_>,
    ) -> Result<()> {
        if self.value.get("source_binding_id")?.as_str()? != source
            || self.value.get("profile")?.as_str()? != profile
            || self.value.get("selection_policy_sha256")?.as_str()? != selection.digest()
        {
            return Err(invalid(
                "inconsistent_snapshot",
                "request does not bind enrolled source and selection",
            ));
        }
        auth.check(source, Action::Read, &self.bytes, None)
    }
}
pub(crate) struct CaptureBudget<'a> {
    pub codec: Budget<'a>,
    started: Instant,
}
impl<'a> CaptureBudget<'a> {
    fn new(limits: Limits, cancel: &'a dyn Cancellation) -> Result<Self> {
        Ok(Self {
            codec: Budget::new(limits, cancel)?,
            started: Instant::now(),
        })
    }
    fn check(&self) -> Result<()> {
        self.codec.check()?;
        native_memory(self.codec.limits)?;
        if self.started.elapsed().as_millis() >= u128::from(self.codec.limits.capture_ms) {
            return Err(regen_core::Error::new(
                regen_core::contracts::Disposition::Timeout,
                "timeout",
                "native capture deadline",
            ));
        }
        Ok(())
    }
}
/// Observe the Linux process high-water RSS without allocating a report tree.
/// This supplements pre-allocation engine/frame/codec ledgers; it is not an OS
/// memory-isolation claim, and an already-oversized embedding process rejects.
pub(crate) fn native_memory(limits: Limits) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open("/proc/self/status").map_err(db_error)?;
    let mut bytes = [0u8; 8192];
    let n = file.read(&mut bytes).map_err(db_error)?;
    let text = std::str::from_utf8(&bytes[..n]).map_err(db_error)?;
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .ok_or_else(|| {
            invalid(
                "inconsistent_snapshot",
                "Linux RSS high-water observation unavailable",
            )
        })?;
    let mut fields = line.split_ascii_whitespace();
    let peak = fields
        .next()
        .ok_or_else(limit)?
        .parse::<u64>()
        .map_err(db_error)?
        .checked_mul(1024)
        .ok_or_else(limit)?;
    if fields.next() != Some("kB") {
        return Err(limit());
    }
    #[cfg(test)]
    tests::observe_peak(peak, limits.rss_bytes);
    admit_peak(peak, limits.rss_bytes)
}

fn admit_peak(peak: u64, ceiling: u64) -> Result<()> {
    if peak > ceiling {
        return Err(limit());
    }
    Ok(())
}
pub(crate) fn identifier(s: &str, limits: Limits) -> Result<()> {
    if s.is_empty() || s.contains('\0') || s.len() as u64 > limits.identifier_bytes {
        return Err(limit());
    }
    Ok(())
}
pub(crate) fn quote(s: &str) -> Result<String> {
    identifier(s, Limits::default())?;
    Ok(format!("\"{}\"", s.replace('"', "\"\"")))
}
pub(crate) fn qualified(r: &Relation) -> Result<String> {
    Ok(format!("{}.{}", quote(&r.schema)?, quote(&r.table)?))
}
pub(crate) fn metadata(value: &impl serde::Serialize, maximum: u64) -> Result<Json> {
    let mut out = regen_core::BoundedBytes::new(maximum);
    serde_json::to_writer(&mut out, value).map_err(|_| limit())?;
    let cancel = regen_core::NeverCancel;
    let budget = Budget::new(Limits::default(), &cancel)?;
    regen_db::json::parse(&out.into_bytes(), &budget, false)
}
pub(crate) fn now_ms() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("inconsistent_snapshot", "clock before epoch"))?
            .as_millis(),
    )
    .map_err(|_| limit())
}
pub(crate) fn timestamp() -> Result<String> {
    let millis = i128::from(now_ms()? / 1000 * 1000);
    let formatted = critx_wire::format_utc_millis(millis)
        .ok_or_else(|| invalid("inconsistent_snapshot", "timestamp out of range"))?;
    Ok(format!("{}Z", &formatted[..19]))
}
pub(crate) fn db_error<E: std::fmt::Debug + 'static>(error: E) -> regen_core::Error {
    // Preserve owning dispositions; driver messages can expose native secrets.
    if let Some(error) = (&error as &dyn std::any::Any).downcast_ref::<regen_core::Error>() {
        return regen_core::Error::new(error.disposition, error.code, error.message.clone());
    }
    if let Some(rusqlite::Error::SqliteFailure(code, _)) =
        (&error as &dyn std::any::Any).downcast_ref::<rusqlite::Error>()
    {
        match code.code {
            rusqlite::ErrorCode::TooBig | rusqlite::ErrorCode::OutOfMemory => return limit(),
            rusqlite::ErrorCode::SchemaChanged => {
                return invalid("schema_changed", "native SQLite schema changed");
            }
            rusqlite::ErrorCode::ConstraintViolation => {
                return invalid(
                    "target_conflict",
                    "native SQLite target constraint conflict",
                );
            }
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                return regen_core::Error::new(
                    regen_core::contracts::Disposition::Timeout,
                    "timeout",
                    "native SQLite bounded lock wait exhausted",
                );
            }
            _ => {}
        }
    }
    if let Some(error) = (&error as &dyn std::any::Any).downcast_ref::<tokio_postgres::Error>()
        && let Some(code) = error.code()
    {
        match code.code() {
            "57014" | "55P03" => {
                return regen_core::Error::new(
                    regen_core::contracts::Disposition::Timeout,
                    "timeout",
                    "native PostgreSQL bounded statement/lock wait exhausted",
                );
            }
            "23502" | "23503" | "23505" | "23514" | "40001" | "40P01" => {
                return invalid(
                    "target_conflict",
                    "native PostgreSQL target/transaction constraint conflict",
                );
            }
            "42501" => {
                return invalid(
                    "trust_required",
                    "native PostgreSQL role lacks the explicitly selected operation privilege",
                );
            }
            _ => {}
        }
    }
    invalid(
        "inconsistent_snapshot",
        "native database operation failed; no partial capture accepted",
    )
}
/// Import cannot reconstruct runtime coordination state, even under renamed tables.
pub(crate) fn safe_application_table(table: &Json) -> Result<()> {
    let mut names = vec![
        table.get("schema_name")?.as_str()?,
        table.get("table_name")?.as_str()?,
    ];
    for c in table.get("columns")?.as_array()? {
        names.push(c.get("name")?.as_str()?);
    }
    for name in names {
        let mut words = String::with_capacity(name.len());
        let mut lower = false;
        for ch in name.chars() {
            if !ch.is_ascii_alphanumeric() {
                words.push('_');
                lower = false;
                continue;
            }
            if lower && ch.is_ascii_uppercase() {
                words.push('_');
            }
            words.push(ch.to_ascii_lowercase());
            lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
        let mut previous = "";
        let protected = words
            .split('_')
            .filter(|word| !word.is_empty())
            .any(|word| {
                let matched = word.starts_with("duroxide")
                    || [
                        "history",
                        "lease",
                        "leases",
                        "fence",
                        "fences",
                        "operationid",
                        "effectreceipt",
                        "executionstore",
                        "orchestration",
                        "requestmarker",
                        "critximport",
                    ]
                    .contains(&word)
                    || matches!(
                        (previous, word),
                        ("operation", "id")
                            | ("effect", "receipt")
                            | ("execution", "store")
                            | ("request", "marker")
                            | ("critx", "import")
                    );
                previous = word;
                matched
            });
        if protected {
            return Err(invalid(
                "unsafe_target",
                "runtime/history/lease/fence/effect state cannot be reconstructed",
            ));
        }
    }
    Ok(())
}
