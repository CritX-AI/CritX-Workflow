//! Bind the train to one enrolled journal for its entire lifetime.
use super::{Enrollment, LEDGER, MISSION, now};
use critx_duroxide::{
    BootstrapAuthority, Error, NativeSelection, OpenProvider, SqliteProvider, SqliteSelection,
    round::{self, Access, JournalRecord, RoundObservation, Wake},
};
use critx_state::{
    governance::{Capability, Governance},
    release::{Entry, Membership, Revision, RoundCapture, Sheet},
    runtime::ProviderIdentity,
};
use critx_wire::{Bytes, Digest};
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard};

// Keep the infrequent provider diagnostic out of the hot path of the train's
// nested async state machines. Preserve the typed refusal at the boundary.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub(super) struct Failure(Box<Error>);
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(Box::new(error))
    }
}
impl From<Failure> for Error {
    fn from(error: Failure) -> Self {
        *error.0
    }
}
type Result<T> = std::result::Result<T, Failure>;

pub(super) enum Selection {
    Postgres(NativeSelection),
    Sqlite(SqliteSelection),
}

impl Selection {
    pub fn new(url: String, e: &Enrollment) -> Result<Self> {
        let namespace = "critx_release_hephaestus1".into();
        if url.starts_with("sqlite://") {
            Ok(Self::Sqlite(SqliteSelection::new(
                url,
                namespace,
                e.credential.clone(),
                e.history.clone(),
                LEDGER.into(),
                MISSION.into(),
            )?))
        } else {
            Ok(Self::Postgres(NativeSelection::new(
                url,
                namespace,
                e.credential.clone(),
                e.history.clone(),
                LEDGER.into(),
                MISSION.into(),
                10,
            )?))
        }
    }
    pub fn identity(&self) -> &ProviderIdentity {
        match self {
            Self::Postgres(p) => p.identity(),
            Self::Sqlite(s) => s.identity(),
        }
    }
    pub fn authority(
        &self,
        g: &Governance,
        manage: &Capability,
        time: u64,
    ) -> Result<Option<BootstrapAuthority>> {
        match self {
            Self::Postgres(p) => p.bootstrap_authority(g, manage, time).map(Some),
            Self::Sqlite(_) => Ok(None),
        }
        .map_err(Failure::from)
    }
    pub async fn bootstrap(
        self,
        authority: Option<BootstrapAuthority>,
        g: &Governance,
        time: u64,
    ) -> Result<Store> {
        match (self, authority) {
            (Self::Postgres(p), Some(a)) => Ok(Store::Postgres(Arc::new(
                OpenProvider::bootstrap(p, a, g, time).await?,
            ))),
            (Self::Sqlite(s), None) => Ok(Store::sqlite(SqliteProvider::bootstrap(s)?)),
            _ => Err(Error::Denied.into()),
        }
    }
    pub async fn open(self) -> Result<Store> {
        match self {
            Self::Postgres(p) => Ok(Store::Postgres(Arc::new(OpenProvider::open(p).await?))),
            Self::Sqlite(s) => Ok(Store::sqlite(SqliteProvider::open(s)?)),
        }
    }
}

pub(super) enum Store {
    Postgres(Arc<OpenProvider>),
    Sqlite {
        db: Arc<SqliteProvider>,
        writer: Mutex<()>,
    },
}
impl Store {
    fn sqlite(db: SqliteProvider) -> Self {
        Self::Sqlite {
            db: Arc::new(db),
            writer: Mutex::new(()),
        }
    }
    pub fn postgres(&self) -> Result<&Arc<OpenProvider>> {
        match self {
            Self::Postgres(p) => Ok(p),
            Self::Sqlite { .. } => Err(Error::Invalid(
                "single-file promotion requires the native PostgreSQL executor",
            )
            .into()),
        }
    }
    pub fn identity(&self) -> &ProviderIdentity {
        match self {
            Self::Postgres(p) => p.identity(),
            Self::Sqlite { db, .. } => db.identity(),
        }
    }
    pub async fn admit_round(
        &self,
        a: Access<'_>,
        m: Membership,
        r: Revision,
    ) -> Result<RoundCapture> {
        match self {
            Self::Postgres(p) => p.admit_round(a, m, r).await,
            Self::Sqlite { db, writer } => {
                let _guard = writer.lock().await;
                db.admit_round(a, m, r)
            }
        }
        .map_err(Failure::from)
    }
    pub async fn capture_round(
        &self,
        id: &str,
        head: Option<&Digest>,
        a: Access<'_>,
    ) -> Result<RoundCapture> {
        match self {
            Self::Postgres(p) => p.capture_round(id, head, a).await,
            Self::Sqlite { db, .. } => db.capture_round(id, head, a),
        }
        .map_err(Failure::from)
    }
    pub async fn capture_at(&self, id: &str, sequence: u64, a: Access<'_>) -> Result<RoundCapture> {
        match self {
            Self::Postgres(p) => p.capture_at(id, sequence, a).await,
            Self::Sqlite { db, .. } => db.capture_at(id, sequence, a),
        }
        .map_err(Failure::from)
    }
    pub async fn round_history(&self, id: &str, a: Access<'_>) -> Result<Vec<JournalRecord>> {
        match self {
            Self::Postgres(p) => p.round_history(id, a).await,
            Self::Sqlite { db, .. } => db.round_history(id, a),
        }
        .map_err(Failure::from)
    }
    pub async fn observe_round(
        &self,
        id: &str,
        a: Access<'_>,
        journal: bool,
    ) -> Result<RoundObservation> {
        match self {
            Self::Postgres(p) => p.observe_round(id, a, journal).await,
            Self::Sqlite { db, .. } => db.observe_round(id, a, journal),
        }
        .map_err(Failure::from)
    }
    pub async fn wake_round(&self, id: &str, genesis: &Digest, a: Access<'_>) -> Result<Wake> {
        match self {
            Self::Postgres(p) => p.wake_round(id, genesis, a).await,
            Self::Sqlite { db, .. } => db.wake_round(id, genesis, a),
        }
        .map_err(Failure::from)
    }
    pub async fn ledger_now(&self) -> Result<u64> {
        match self {
            Self::Postgres(p) => p.ledger_now().await,
            Self::Sqlite { .. } => now().map_err(|_clock| Error::Storage),
        }
        .map_err(Failure::from)
    }
    pub async fn lock_round<'a>(
        &'a self,
        id: &str,
        head: &Digest,
        access: Access<'a>,
    ) -> Result<LockedRound<'a>> {
        match self {
            Self::Postgres(p) => Ok(LockedRound::Postgres(Box::new(
                p.lock_round(id, head, access).await?,
            ))),
            Self::Sqlite { db, writer } => {
                // The provider owns the exclusive file lock. Serialize workers
                // here without keeping a database transaction across a send.
                let guard = writer.lock().await;
                let capture = db.capture_for_update(id, head, access)?;
                Ok(LockedRound::Sqlite {
                    db,
                    access,
                    capture: Box::new(capture),
                    _guard: guard,
                })
            }
        }
    }
}
pub(super) enum LockedRound<'a> {
    Postgres(Box<round::LockedRound<'a>>),
    Sqlite {
        db: &'a SqliteProvider,
        access: Access<'a>,
        capture: Box<RoundCapture>,
        _guard: MutexGuard<'a, ()>,
    },
}
impl LockedRound<'_> {
    pub fn capture(&self) -> &RoundCapture {
        match self {
            Self::Postgres(p) => p.capture(),
            Self::Sqlite { capture, .. } => capture,
        }
    }
    pub async fn now(&mut self) -> Result<u64> {
        match self {
            Self::Postgres(p) => p.now().await,
            Self::Sqlite { capture, .. } => Ok(now()
                .map_err(|_clock| Error::Storage)?
                .max(capture.latest_ms)),
        }
        .map_err(Failure::from)
    }
    pub async fn append(self, entry: Entry) -> Result<RoundCapture> {
        self.append_all([entry]).await
    }
    pub async fn append_all(
        self,
        entries: impl IntoIterator<Item = Entry> + Send,
    ) -> Result<RoundCapture> {
        match self {
            Self::Postgres(p) => p.append_all(entries).await,
            Self::Sqlite {
                db,
                access,
                capture,
                ..
            } => db.append_round(
                &capture.membership.round,
                &capture.head,
                access,
                entries.into_iter().collect(),
            ),
        }
        .map_err(Failure::from)
    }
    pub async fn record_answer(self, sheet: Sheet, authorization: String) -> Result<RoundCapture> {
        self.append(Entry::Answer {
            sheet: Box::new(sheet),
            authorization,
        })
        .await
    }
    pub async fn return_claim(
        self,
        step: &str,
        fence: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> Result<RoundCapture> {
        match self {
            Self::Postgres(p) => p.return_claim(step, fence, state, evidence).await,
            Self::Sqlite {
                db,
                access,
                capture,
                ..
            } => db.return_claim(
                &capture.membership.round,
                &capture.head,
                access,
                step.into(),
                fence,
                (state, evidence),
            ),
        }
        .map_err(Failure::from)
    }
}
