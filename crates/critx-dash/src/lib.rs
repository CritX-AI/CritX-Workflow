//! Browse current records and attempts without acquiring a run permit.
//! Implements: DD-06.
mod http;
pub use http::{Dashboard, ROUTES, Route};
#[cfg(feature = "durable")]
pub mod durable;
pub mod release;
use critx_protocol::Record;
use critx_state::lifecycle::RecordSnapshot;
use critx_wire::{Limits, RecordRef, Sha256Hex};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Unavailable,
    Expired,
    NotListed,
    Limit,
}
impl ReadError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Observer unavailable",
            Self::Expired => "Snapshot expired; refresh the listing",
            Self::NotListed => "Not listed in this snapshot",
            Self::Limit => "Publication exceeds the read limit",
        }
    }
}
pub type ReadResult<T, E = ReadError> = Result<T, E>;
#[derive(Debug, Clone, Serialize)]
pub struct RecordView {
    pub id: String,
    pub format: String,
    pub revision: String,
    pub bytes: u64,
    pub sha256: Sha256Hex,
    /// For a frozen plan: its cells as frozen. Nothing here says what ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frozen: Option<Frozen>,
}
/// One cell of a frozen plan: a check of a suite on a target, as it was frozen.
#[derive(Debug, Clone, Serialize)]
pub struct FrozenCell {
    pub id: String,
    pub suite: String,
    pub target: String,
    pub features: Vec<String>,
    pub units: Vec<String>,
}
/// The frozen cells of a plan, shown without any live state.
#[derive(Debug, Clone, Serialize)]
pub struct Frozen {
    pub cells: Vec<FrozenCell>,
    pub targets: BTreeMap<String, usize>,
    pub words: String,
}
impl Frozen {
    /// The frozen population of a plan; `None` when the plan froze no cells.
    #[must_use]
    pub fn of(cells: Option<&[critx_protocol::Cell]>) -> Option<Self> {
        let cells = cells?;
        let mut targets = BTreeMap::<String, usize>::new();
        for c in cells {
            *targets.entry(c.target.clone()).or_default() += 1;
        }
        let per = targets
            .iter()
            .map(|(t, n)| format!("{n} on {t}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(Self {
            words: format!(
                "{} checks were frozen ({per}). This shows what was frozen, not what ran: no release round is attached to this view, so it has no live state.",
                cells.len()
            ),
            targets,
            cells: cells
                .iter()
                .map(|c| FrozenCell {
                    id: c.id.clone(),
                    suite: c.suite.clone(),
                    target: c.target.clone(),
                    features: c.features.clone(),
                    units: c.units.clone(),
                })
                .collect(),
        })
    }
}
/// Project verified references, never raw report, artifact or record bodies.
pub fn records(root: &Path, listed: &[RecordRef], limits: &Limits) -> ReadResult<Vec<RecordView>> {
    let snap = RecordSnapshot::capture(root, listed, limits).map_err(|_| ReadError::Unavailable)?;
    snap.references()
        .map(|r| {
            let rec = snap
                .record(&r.format, &r.key, limits)
                .map_err(|_| ReadError::Unavailable)?;
            Ok(project(r, rec))
        })
        .collect()
}
/// Project a lifecycle record captured directly under its immutable work key.
pub fn workspace_record(r: &RecordRef, bytes: &[u8], limits: &Limits) -> ReadResult<RecordView> {
    if bytes.len() as u64 != r.byte_len || critx_wire::sha256_hex(bytes) != r.sha256 {
        return Err(ReadError::Unavailable);
    }
    let rec =
        critx_protocol::decode(&r.format, bytes, limits).map_err(|_| ReadError::Unavailable)?;
    Ok(project(r, rec))
}
fn project(r: &RecordRef, rec: Record) -> RecordView {
    let mut frozen = None;
    let (id, revision) = match rec {
        Record::Plan(x) => {
            frozen = Frozen::of(x.cells.as_deref());
            (x.id, x.revision.to_string())
        }
        Record::Run(x) => (x.id, x.revision.to_string()),
        Record::Decision(x) => (x.id, x.revision.to_string()),
        Record::CriticVerdict(x) => (x.id, x.revision.to_string()),
        Record::ReleaseAuthorization(x) => (x.id, x.revision.to_string()),
        Record::ReleaseAuthorizationV2(x) => (x.id, x.revision.to_string()),
        Record::Profile(x) => (x.name, x.version),
    };
    RecordView {
        id,
        revision,
        format: r.format.clone(),
        bytes: r.byte_len,
        sha256: r.sha256.clone(),
        frozen,
    }
}
pub use critx_state::runtime::{ExecutionState, ReconciliationState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AttemptState {
    Deferred,
    Running,
    Uncertain,
    Failed,
    Cancelled,
    Skipped,
    Succeeded,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationState {
    NotObserved,
    Pending,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StageView {
    pub activity: String,
    pub check: String,
    pub state: ExecutionState,
    pub fence: u64,
    pub lease_until: Option<u64>,
    pub stop_observed: bool,
    pub reconciliation: ReconciliationState,
    pub result: Option<String>,
    pub evidence: Option<String>,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Attempt {
    pub id: String,
    pub state: AttemptState,
    pub stages: Vec<StageView>,
    pub cancellation_requested: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub id: String,
    pub suite: String,
    pub target: String,
    pub features: Vec<String>,
    pub attempts: Vec<Attempt>,
    pub collection: ObservationState,
    pub cleanup: ObservationState,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Round {
    pub id: String,
    pub plan: String,
    pub sequence: u64,
    pub cells: Vec<Cell>,
    /// For a release round: what its one journal capture shows. `cells` are then its frozen
    /// checks with what ran, and empty when check results are not attached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Box<release::ReleaseView>>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Current {
    pub head: Option<Sha256Hex>,
    pub records: Vec<RecordView>,
    /// None denotes an unavailable listing, not an observed empty population.
    pub rounds: Option<Vec<Round>>,
}
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub cursor: Option<String>,
}
macro_rules! id {
    ($name:ident) => {
        #[derive(Debug, Clone, Eq, PartialEq, serde::Deserialize, Serialize)]
        #[serde(transparent)]
        pub struct $name(pub String);
        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.into())
            }
        }
    };
}
id!(RunId);
id!(SnapshotId);
id!(CellId);
id!(RecordKey);
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Row {
    Cell {
        id: CellId,
        suite: String,
        target: String,
        features: Vec<String>,
        state: AttemptState,
        latest: Option<Attempt>,
        collection: ObservationState,
        cleanup: ObservationState,
        reason: Option<String>,
        history_snapshot: SnapshotId,
    },
    Round {
        id: RunId,
        sequence: u64,
        required: usize,
        plan: String,
        /// For a release round: its state in one sentence.
        #[serde(skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    Record {
        id: String,
        format: String,
        key: RecordKey,
    },
}
#[derive(Debug, Clone, Copy, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Current,
    Stale,
    #[default]
    Unknown,
}
#[derive(Debug, Clone, Copy, Serialize, Default)]
pub enum RoundListing {
    #[serde(rename = "unknown")]
    #[default]
    Unknown,
    #[serde(rename = "No active rounds")]
    Empty,
    #[serde(rename = "observed")]
    Observed,
}
#[derive(Debug, Default, Serialize)]
pub struct SnapshotPage {
    pub snapshot: Option<SnapshotId>,
    pub status: Status,
    pub reason: Option<String>,
    pub head: Option<Sha256Hex>,
    pub round_listing: RoundListing,
    pub plan: Option<String>,
    pub sequence: Option<u64>,
    pub counts: BTreeMap<AttemptState, usize>,
    pub total: usize,
    pub rows: Vec<Row>,
    pub next: Option<String>,
    /// When this capture was taken, by the dashboard's clock.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    /// Set when a page was asked for with a cursor whose capture is no longer held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// For a selected release round: the whole view of its capture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Box<release::ReleaseView>>,
}
#[derive(Debug, Serialize)]
pub struct AttemptPage {
    pub snapshot: SnapshotId,
    pub total: usize,
    pub rows: Vec<Attempt>,
    pub next: Option<String>,
}
pub trait Observe: Send + Sync {
    fn snapshot(&self, run: Option<&RunId>, page: Page) -> ReadResult<SnapshotPage>;
    fn history(&self, at: &SnapshotId, cell: &CellId, page: Page) -> ReadResult<AttemptPage>;
    fn record(&self, at: &SnapshotId, key: &RecordKey) -> ReadResult<RecordView>;
}
#[derive(Debug, Clone)]
struct Published {
    scope: Option<RunId>,
    id: SnapshotId,
    value: Arc<Current>,
    reason: Option<String>,
    captured_at_ms: u64,
}
/// The dashboard's own clock, used only to say when a capture was taken.
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
const NOT_HELD: &str = "The capture this page belonged to is no longer held, so this is a fresh capture from its first page; pages of two captures are never joined.";
/// The host supplies a read-only capture function scoped to its selected workspace.
#[derive(Debug)]
pub struct Viewer<F> {
    capture: F,
    cache: Mutex<VecDeque<Published>>,
    page_size: usize,
}
impl<F> Viewer<F> {
    pub fn new(capture: F, page_size: usize) -> Self {
        Self {
            capture,
            cache: Mutex::default(),
            page_size: page_size.clamp(1, 256),
        }
    }
}
fn digest<T: Serialize>(v: &T) -> ReadResult<String> {
    Ok(
        critx_wire::sha256_hex(&critx_wire::canonical_json_bytes(v).map_err(|_| ReadError::Limit)?)
            .to_string(),
    )
}
fn round_id(r: &Round) -> ReadResult<String> {
    Ok(format!("r-{}", digest(r)?))
}
fn split(c: &str) -> ReadResult<(&str, usize)> {
    let (id, n) = c.split_once(':').ok_or(ReadError::Expired)?;
    Ok((id, n.parse().map_err(|_| ReadError::Expired)?))
}
fn window(
    total: usize,
    offset: usize,
    size: usize,
    id: &SnapshotId,
) -> (std::ops::Range<usize>, Option<String>) {
    let start = if offset < total { offset } else { 0 };
    let end = (start + size).min(total);
    (start..end, (end < total).then(|| format!("{}:{end}", id.0)))
}
impl Published {
    fn page(&self, offset: usize, size: usize) -> ReadResult<SnapshotPage> {
        let v = &self.value;
        let mut p = SnapshotPage {
            snapshot: Some(self.id.clone()),
            status: if self.reason.is_some() {
                Status::Stale
            } else {
                Status::Current
            },
            reason: self.reason.clone(),
            captured_at: Some(release::utc(self.captured_at_ms)),
            head: v.head.clone(),
            round_listing: match &v.rounds {
                None => RoundListing::Unknown,
                Some(r) if r.is_empty() => RoundListing::Empty,
                _ => RoundListing::Observed,
            },
            ..Default::default()
        };
        if self.scope.is_some() {
            let r = v
                .rounds
                .as_ref()
                .and_then(|v| v.first())
                .ok_or(ReadError::NotListed)?;
            let at = SnapshotId(round_id(r)?);
            p.plan = Some(r.plan.clone());
            p.sequence = Some(r.sequence);
            p.total = r.cells.len();
            let (range, next) = window(p.total, offset, size, &self.id);
            p.next = next;
            // The round's view is sent once, with the first page; later pages carry checks only.
            if range.start == 0 {
                p.release.clone_from(&r.release);
            }
            for (i, c) in r.cells.iter().enumerate() {
                let last = c.attempts.last();
                let state = last.map_or(AttemptState::Deferred, |a| a.state);
                *p.counts.entry(state).or_default() += 1;
                if range.contains(&i) {
                    p.rows.push(Row::Cell {
                        id: CellId(c.id.clone()),
                        suite: c.suite.clone(),
                        target: c.target.clone(),
                        features: c.features.clone(),
                        state,
                        latest: last.cloned(),
                        collection: c.collection,
                        cleanup: c.cleanup,
                        reason: c.reason.clone(),
                        history_snapshot: at.clone(),
                    });
                }
            }
        } else {
            let rounds = v.rounds.as_deref().unwrap_or_default();
            p.total = rounds.len() + v.records.len();
            let (range, next) = window(p.total, offset, size, &self.id);
            p.next = next;
            for i in range {
                p.rows.push(if let Some(r) = rounds.get(i) {
                    Row::Round {
                        id: RunId(r.id.clone()),
                        sequence: r.sequence,
                        required: r.cells.len(),
                        plan: r.plan.clone(),
                        release: r.release.as_ref().map(|v| v.status.clone()),
                    }
                } else {
                    let r = &v.records[i - rounds.len()];
                    Row::Record {
                        id: r.id.clone(),
                        format: r.format.clone(),
                        key: RecordKey(r.sha256.to_string()),
                    }
                });
            }
        }
        Ok(p)
    }
}
impl<F> Observe for Viewer<F>
where
    F: Fn(Option<&RunId>) -> ReadResult<Current> + Send + Sync,
{
    fn snapshot(&self, run: Option<&RunId>, p: Page) -> ReadResult<SnapshotPage> {
        if let Some((id, n)) = p.cursor.as_deref().and_then(|c| split(c).ok()) {
            let old = self
                .cache
                .lock()
                .map_err(|_| ReadError::Unavailable)?
                .iter()
                .find(|v| v.id.0 == id && v.scope.as_ref() == run)
                .cloned();
            if let Some(v) = old {
                return v.page(n, self.page_size);
            }
        }
        let captured = (self.capture)(run).and_then(|mut value| {
            if let Some(id) = run {
                let rounds = value.rounds.as_mut().ok_or(ReadError::Unavailable)?;
                rounds.retain(|r| r.id == id.0);
                if rounds.len() != 1 {
                    return Err(ReadError::NotListed);
                }
            }
            let bytes =
                critx_wire::canonical_json_bytes(&(run, &value)).map_err(|_| ReadError::Limit)?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(ReadError::Limit);
            }
            Ok(Published {
                scope: run.cloned(),
                id: SnapshotId(format!("p-{}", critx_wire::sha256_hex(&bytes))),
                value: Arc::new(value),
                reason: None,
                captured_at_ms: wall_ms(),
            })
        });
        let v = {
            let mut cache = self.cache.lock().map_err(|_| ReadError::Unavailable)?;
            match captured {
                Ok(v) => {
                    cache.retain(|old| old.id != v.id);
                    if cache.len() == 16 {
                        cache.pop_front();
                    }
                    cache.push_back(v.clone());
                    v
                }
                Err(e) => {
                    // Every held publication of this scope is stale now, so that a cursor of an
                    // older one is never answered as current after a failed refresh.
                    for old in cache.iter_mut().filter(|v| v.scope.as_ref() == run) {
                        old.reason = Some(e.message().into());
                    }
                    let Some(old) = cache.iter().rev().find(|v| v.scope.as_ref() == run) else {
                        return Ok(SnapshotPage {
                            reason: Some(e.message().into()),
                            ..Default::default()
                        });
                    };
                    old.clone()
                }
            }
        };
        let mut first = v.page(0, self.page_size)?;
        if p.cursor.is_some() {
            first.notice = Some(NOT_HELD.into());
        }
        Ok(first)
    }
    fn history(&self, at: &SnapshotId, cell: &CellId, p: Page) -> ReadResult<AttemptPage> {
        if !at.0.starts_with("r-") {
            return Err(ReadError::NotListed);
        }
        let snapshots = self
            .cache
            .lock()
            .map_err(|_| ReadError::Unavailable)?
            .clone();
        for v in snapshots.iter().rev() {
            for r in v.value.rounds.iter().flatten() {
                if round_id(r)? == at.0 {
                    let c = r
                        .cells
                        .iter()
                        .find(|c| c.id == cell.0)
                        .ok_or(ReadError::NotListed)?;
                    let n = p
                        .cursor
                        .as_deref()
                        .and_then(|c| split(c).ok())
                        .filter(|(id, _)| *id == at.0)
                        .map_or(0, |(_, n)| n);
                    let (range, next) = window(c.attempts.len(), n, self.page_size, at);
                    return Ok(AttemptPage {
                        snapshot: at.clone(),
                        total: c.attempts.len(),
                        rows: c.attempts[range].to_vec(),
                        next,
                    });
                }
            }
        }
        Err(ReadError::Expired)
    }
    fn record(&self, at: &SnapshotId, key: &RecordKey) -> ReadResult<RecordView> {
        self.cache
            .lock()
            .map_err(|_| ReadError::Unavailable)?
            .iter()
            .find(|v| &v.id == at)
            .ok_or(ReadError::Expired)?
            .value
            .records
            .iter()
            .find(|r| r.sha256.as_str() == key.0)
            .cloned()
            .ok_or(ReadError::NotListed)
    }
}
