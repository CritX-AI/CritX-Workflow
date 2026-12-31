//! Native ledger publication holds the provider's ledger lock from snapshot
//! selection until the prepared transition is committed or dropped.
use super::{Connection, Digest, Error, Result, SqliteProvider, params};
use crate::{
    budget::{self, Agreement},
    round::Access,
};
use critx_runners::engine::{EvidenceLimits, EvidenceRequirements};
use critx_state::{
    durable_sqlite::rusqlite::OptionalExtension,
    execution::transaction::{PreparedTransaction, TransactionInput, TransactionPublisher},
    ledger::{LedgerSnapshot, Permission, permission_scope},
    records::{self, Head, Receipt},
    store::Publication,
};
use std::{collections::BTreeMap, pin::Pin};

pub struct SqlitePublisher<'a> {
    provider: &'a SqliteProvider,
    access: Access<'a>,
    _guard: tokio::sync::MutexGuard<'a, ()>,
    expected: Option<Head>,
    outbox: Option<Agreement>,
}
impl std::fmt::Debug for SqlitePublisher<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePublisher")
            .field("expected", &self.expected)
            .finish_non_exhaustive()
    }
}
fn capacity(db: &Connection, reserved: &budget::Reservation, evidence: u64) -> Result<()> {
    let (bytes, receipts, objects) = db.query_row(
        "SELECT
        coalesce((SELECT sum(length(body)) FROM critx_ledger),0)+
        coalesce((SELECT sum(length(body)) FROM critx_objects),0)+
        coalesce((SELECT sum(length(receipt)) FROM critx_requests),0)+
        coalesce((SELECT sum(length(budget)) FROM critx_outbox),0),
        (SELECT count(*) FROM critx_requests),(SELECT count(*) FROM critx_objects)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    budget::check_capacity(bytes, receipts, objects, evidence, reserved)
}
fn head(db: &Connection, store: &str) -> Result<Option<Head>> {
    db.query_row(
        "SELECT revision,digest FROM critx_ledger WHERE id=?",
        [store],
        |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
    )
    .optional()?
    .map(|(revision, s)| {
        Ok(Head {
            revision,
            digest: Digest::parse(&s).map_err(|_e| Error::Conflict)?,
        })
    })
    .transpose()
}
impl SqliteProvider {
    pub(crate) fn permit(
        &self,
        access: Access<'_>,
        plan: Option<&Digest>,
        permission: Permission,
    ) -> Result<()> {
        let scope = permission_scope(
            &self.selection.mission,
            &self.selection.store,
            self.identity(),
            plan,
            permission,
        );
        access
            .governance
            .recheck(access.capability, &scope, (access.now)())?;
        Ok(())
    }
    fn input(&self, db: &Connection) -> Result<TransactionInput> {
        capacity(db, &budget::Reservation::default(), 0)?;
        let store = self.selection.store.clone();
        let mut input = TransactionInput {
            head: head(db, &store)?,
            store,
            mission: self.selection.mission.clone(),
            provider: self.identity().clone(),
            snapshot: None,
            receipts: BTreeMap::new(),
            objects: BTreeMap::new(),
            snapshots: BTreeMap::new(),
        };
        if let Some(head) = &input.head {
            let bytes: Vec<u8> = db.query_row(
                "SELECT body FROM critx_ledger WHERE id=?",
                [&input.store],
                |r| r.get(0),
            )?;
            let s: LedgerSnapshot = records::decode(&bytes).map_err(critx_state::Error::from)?;
            if s.provider != input.provider
                || s.mission != input.mission
                || s.store != input.store
                || s.revision != head.revision
                || Digest::from_bytes(&bytes) != head.digest
            {
                return Err(Error::Conflict);
            }
            input.snapshot = Some(bytes);
        }
        let mut q = db.prepare("SELECT request,receipt FROM critx_requests")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let request: String = row.get(0)?;
            let receipt: Receipt =
                records::decode(&row.get::<_, Vec<u8>>(1)?).map_err(critx_state::Error::from)?;
            if receipt.request != request || receipt.store != input.store {
                return Err(Error::Conflict);
            }
            input.receipts.insert(request, receipt);
        }
        let mut q = db.prepare("SELECT digest,body FROM critx_objects")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let body: Vec<u8> = row.get(1)?;
            let digest = Digest::from_bytes(&body);
            if digest.as_str() != row.get::<_, String>(0)? {
                return Err(Error::Conflict);
            }
            if let Ok(s) = records::decode::<LedgerSnapshot>(&body) {
                if s.store != input.store
                    || s.provider != input.provider
                    || s.mission != input.mission
                {
                    return Err(Error::Conflict);
                }
                input.snapshots.insert(digest, body);
            } else {
                input.objects.insert(digest, body);
            }
        }
        if input.head.is_none()
            && (!input.receipts.is_empty()
                || !input.objects.is_empty()
                || !input.snapshots.is_empty()
                || db.query_row("SELECT EXISTS(SELECT 1 FROM critx_outbox)", [], |r| {
                    r.get::<_, bool>(0)
                })?)
        {
            return Err(Error::Conflict);
        }
        Ok(input)
    }
    /// Load the enrolled ledger under a native read or management capability.
    /// The prepared transaction checks the specific mutation capability.
    /// # Errors
    /// Refuses stale authority, oversized evidence or an inconsistent head.
    pub async fn publisher<'a>(
        &'a self,
        access: Access<'a>,
    ) -> Result<(TransactionInput, SqlitePublisher<'a>)> {
        let guard = self.ledger.lock().await;
        self.permit(access, None, Permission::Read)
            .or_else(|_e| self.permit(access, None, Permission::Manage))?;
        let input = self.read_db(|db| self.input(db))?;
        let publisher = SqlitePublisher {
            provider: self,
            access,
            _guard: guard,
            expected: input.head.clone(),
            outbox: None,
        };
        Ok((input, publisher))
    }
}
fn object(db: &Connection, digest: &Digest, body: &[u8]) -> Result<()> {
    if body.len() as u64 > EvidenceLimits::POSTGRES.maximum_object_bytes {
        return Err(Error::Capacity("immutable object bound"));
    }
    if Digest::from_bytes(body) != *digest {
        return Err(Error::Conflict);
    }
    db.execute(
        "INSERT INTO critx_objects VALUES(?,?) ON CONFLICT DO NOTHING",
        params![digest.as_str(), body],
    )?;
    if !db.query_row(
        "SELECT body=? FROM critx_objects WHERE digest=?",
        params![body, digest.as_str()],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::Conflict);
    }
    Ok(())
}
impl SqlitePublisher<'_> {
    /// Bind native activity evidence limits to the admission being prepared.
    /// # Errors
    /// Refuses a second reservation or a malformed evidence agreement.
    pub fn reserve_outbox(
        &mut self,
        attempt: String,
        plan: Digest,
        requirements: BTreeMap<String, EvidenceRequirements>,
    ) -> Result<()> {
        if self.outbox.is_some() {
            return Err(Error::Conflict);
        }
        let mut agreement = Agreement::new(attempt, plan);
        agreement.activities = requirements;
        self.outbox = Some(Agreement::decode(
            &agreement.encode()?,
            agreement.plan.as_str().as_bytes(),
        )?);
        Ok(())
    }
    fn commit(&self, db: &Connection, p: &PreparedTransaction) -> Result<Publication> {
        if self.expected.as_ref() != p.expected()
            || self.expected != head(db, p.store())?
            || p.provider() != self.provider.identity()
            || p.store() != self.provider.selection.store
            || p.mission() != self.provider.selection.mission
        {
            return Err(critx_state::Error::StaleHead.into());
        }
        let snapshot: LedgerSnapshot =
            records::decode(p.snapshot()).map_err(critx_state::Error::from)?;
        if let Some(a) = &self.outbox {
            if snapshot
                .operations
                .get(&a.attempt)
                .is_none_or(|o| o.plan.digest != a.plan)
            {
                return Err(Error::Conflict);
            }
            let payload = serde_json::to_string(&crate::runtime::Identity {
                attempt: a.attempt.clone(),
                plan: a.plan.clone(),
            })?;
            let instance = format!(
                "critx-{}",
                Digest::from_bytes(a.attempt.as_bytes())
                    .as_str()
                    .trim_start_matches("sha256:")
            );
            db.execute(
                "INSERT INTO critx_outbox(instance,binding,phase,payload,budget)
                 VALUES(?,?,'reserved',?,?)",
                params![instance, a.plan.as_str().as_bytes(), payload, a.encode()?],
            )?;
        }
        let mut agreements = BTreeMap::new();
        let mut q = db.prepare("SELECT binding,budget FROM critx_outbox")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let a = Agreement::decode(&row.get::<_, Vec<u8>>(1)?, &row.get::<_, Vec<u8>>(0)?)?;
            if agreements.insert(a.attempt.clone(), a).is_some() {
                return Err(Error::Conflict);
            }
        }
        let reserved = budget::reservation(&snapshot, &agreements)?;
        for (digest, bytes) in p.objects() {
            object(db, digest, bytes)?;
        }
        object(db, &p.head().digest, p.snapshot())?;
        db.execute(
            "INSERT OR REPLACE INTO critx_ledger VALUES(?,?,?,?)",
            params![
                p.store(),
                p.head().revision,
                p.head().digest.as_str(),
                p.snapshot()
            ],
        )?;
        db.execute(
            "INSERT INTO critx_requests VALUES(?,?,?)",
            params![
                p.request(),
                p.intent().as_str(),
                records::encode(p.receipt()).map_err(critx_state::Error::from)?
            ],
        )?;
        capacity(db, &reserved, p.objects().len() as u64)?;
        p.recheck(self.access.governance, (self.access.now)())?;
        Ok(Publication::Published(p.receipt().clone()))
    }
}
impl TransactionPublisher for SqlitePublisher<'_> {
    fn publish<'a>(
        &'a mut self,
        p: &'a PreparedTransaction,
    ) -> Pin<Box<dyn Future<Output = critx_state::Result<Publication>> + Send + 'a>> {
        Box::pin(async move {
            match self.provider.write(|db| self.commit(db, p)) {
                Ok(result) => Ok(result),
                Err(Error::Unknown) => Ok(Publication::Uncertain {
                    request: p.request().into(),
                    binding: p.receipt().binding.clone(),
                }),
                Err(error) => Err(budget::state_error(error)),
            }
        })
    }
}
