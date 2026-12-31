//! SQLite uses a native transaction, never a copy of an active WAL file.
use crate::records::{self as state, Head};
use crate::{Error, Result, store::*};
use critx_wire::Digest;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
#[derive(Debug)]
pub struct SqliteStore {
    db: Connection,
    store: String,
    kind: StoreKind,
}
impl SqliteStore {
    pub fn open(path: impl AsRef<std::path::Path>, store: &str, kind: StoreKind) -> Result<Self> {
        require_database_kind(kind)?;
        let mut db = Connection::open(path).map_err(backend)?;
        db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE IF NOT EXISTS critx_state_catalog_v1 (store TEXT PRIMARY KEY, bytes BLOB NOT NULL); CREATE TABLE IF NOT EXISTS critx_state_blob_v1 (store TEXT NOT NULL, digest TEXT NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(store,digest));").map_err(backend)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS critx_state_receipt_v1 (store TEXT NOT NULL, request TEXT NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(store,request));").map_err(backend)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend)?;
        let old: Option<Vec<u8>> = tx
            .query_row(
                "SELECT bytes FROM critx_state_catalog_v1 WHERE store=?1",
                [store],
                |r| r.get(0),
            )
            .optional()
            .map_err(backend)?;
        if let Some(bytes) = old {
            check_catalog(&bytes, store, kind)?;
        } else {
            let bytes = state::encode(&new_catalog(store, kind)?)?;
            tx.execute(
                "INSERT INTO critx_state_catalog_v1(store,bytes) VALUES(?1,?2)",
                params![store, bytes],
            )
            .map_err(backend)?;
        }
        tx.commit().map_err(backend)?;
        Ok(Self {
            db,
            store: store.into(),
            kind,
        })
    }
    /// Reopen retained authority: no CREATE statements or missing-catalog repair.
    pub fn open_existing(
        path: impl AsRef<std::path::Path>,
        store: &str,
        kind: StoreKind,
    ) -> Result<Self> {
        require_database_kind(kind)?;
        let db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(backend)?;
        db.execute_batch("PRAGMA foreign_keys=ON;")
            .map_err(backend)?;
        let result = Self {
            db,
            store: store.into(),
            kind,
        };
        if result.head()?.is_none() {
            return Err(Error::Unavailable);
        }
        Ok(result)
    }
    fn catalog(&self) -> Result<Catalog> {
        let bytes: Vec<u8> = self
            .db
            .query_row(
                "SELECT bytes FROM critx_state_catalog_v1 WHERE store=?1",
                [&self.store],
                |r| r.get(0),
            )
            .optional()
            .map_err(backend)?
            .ok_or(Error::Unavailable)?;
        check_catalog(&bytes, &self.store, self.kind)
    }
    fn blob(&self, digest: &Digest) -> Result<Vec<u8>> {
        let limit = (self.kind == StoreKind::Knowledge)
            .then_some(i64::try_from(state::MAX_RECORD_BYTES).map_err(backend)?);
        self.db
            .query_row(
                "SELECT CASE WHEN ?3 IS NULL OR length(bytes)<=?3 THEN bytes END
                 FROM critx_state_blob_v1 WHERE store=?1 AND digest=?2",
                params![self.store, digest.as_str(), limit],
                |row| row.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map_err(backend)?
            .ok_or(Error::Unavailable)?
            .ok_or(Error::Invalid("SQLite knowledge snapshot bound"))
    }
    fn receipt(&self, request: &str) -> Result<Option<state::Receipt>> {
        state::id(request)?;
        let bytes: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT bytes FROM critx_state_receipt_v1 WHERE store=?1 AND request=?2",
                params![self.store, request],
                |row| row.get(0),
            )
            .optional()
            .map_err(backend)?;
        bytes
            .map(|b| decode_receipt(&b, &self.store, request))
            .transpose()
    }
}
impl StateStore for SqliteStore {
    fn head(&self) -> Result<Option<Head>> {
        let c = self.catalog()?;
        if let Some(h) = &c.head {
            self.read(h)?;
        }
        Ok(c.head)
    }
    fn read(&self, h: &Head) -> Result<Vec<u8>> {
        let bytes = self.blob(&h.digest)?;
        if Digest::from_bytes(&bytes) != h.digest {
            return Err(Error::Invalid("SQLite blob digest"));
        }
        validate_payload(self.kind, &self.store, h.revision, &bytes)?;
        Ok(bytes)
    }
    fn commit(&mut self, r: CommitRequest<'_>) -> Result<Publication> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend)?;
        let bytes: Vec<u8> = tx
            .query_row(
                "SELECT bytes FROM critx_state_catalog_v1 WHERE store=?1",
                [&self.store],
                |row| row.get(0),
            )
            .map_err(backend)?;
        let c = check_catalog(&bytes, &self.store, self.kind)?;
        let prior: Option<Vec<u8>> = tx
            .query_row(
                "SELECT bytes FROM critx_state_receipt_v1 WHERE store=?1 AND request=?2",
                params![self.store, r.request],
                |row| row.get(0),
            )
            .optional()
            .map_err(backend)?;
        let prior = prior
            .map(|b| decode_receipt(&b, &self.store, r.request))
            .transpose()?;
        let (next, receipt) = match prepare(&c, &r, prior)? {
            Ok(v) => v,
            Err(old) => return Ok(Publication::Replayed(old)),
        };
        tx.execute(
            "INSERT OR IGNORE INTO critx_state_blob_v1(store,digest,bytes) VALUES(?1,?2,?3)",
            params![self.store, receipt.head.digest.as_str(), r.bytes],
        )
        .map_err(backend)?;
        let held: Vec<u8> = tx
            .query_row(
                "SELECT bytes FROM critx_state_blob_v1 WHERE store=?1 AND digest=?2",
                params![self.store, receipt.head.digest.as_str()],
                |row| row.get(0),
            )
            .map_err(backend)?;
        if held != r.bytes {
            return Err(Error::Invalid("SQLite immutable collision"));
        }
        tx.execute(
            "INSERT INTO critx_state_receipt_v1(store,request,bytes) VALUES(?1,?2,?3)",
            params![self.store, r.request, state::encode(&receipt)?],
        )
        .map_err(backend)?;
        let bytes = state::encode(&next)?;
        tx.execute(
            "UPDATE critx_state_catalog_v1 SET bytes=?1 WHERE store=?2",
            params![bytes, self.store],
        )
        .map_err(backend)?;
        if tx.commit().is_err() {
            return Ok(Publication::Uncertain {
                request: r.request.into(),
                binding: receipt.binding,
            });
        }
        Ok(Publication::Published(receipt))
    }
    fn reconcile(&self, request: &str, binding: &Digest) -> Result<Readback> {
        state::id(request)?;
        match self.receipt(request) {
            Ok(Some(r)) if &r.binding == binding => Ok(Readback::Published(r)),
            Ok(Some(_)) => Err(Error::RequestConflict),
            Ok(None) => Ok(Readback::NotPublished),
            Err(_) => Ok(Readback::Unavailable),
        }
    }
}
impl crate::knowledge::KnowledgeBackend for SqliteStore {
    fn knowledge_head(&self) -> Result<Option<Head>> {
        self.head()
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<state::KnowledgeSnapshot> {
        let bytes = self.blob(digest)?;
        crate::knowledge::verified_snapshot(&self.store, digest, &bytes)
    }
}
fn check_catalog(bytes: &[u8], store: &str, kind: StoreKind) -> Result<Catalog> {
    let c: Catalog = state::decode(bytes)?;
    if c.store != store || c.kind != kind {
        return Err(Error::Invalid("SQLite catalog binding"));
    }
    Ok(c)
}
fn backend(e: impl std::fmt::Display) -> Error {
    Error::Backend(e.to_string())
}

#[cfg(test)]
#[test]
fn lookup_distinguishes_absent_and_corrupt_sqlite_pins_after_reopen() -> Result<()> {
    use crate::{
        governance::{Governance, HostTrust},
        knowledge::{KnowledgeBackend, KnowledgeStore},
    };
    let root = crate::store_parent::fixture()?;
    let path = root.path().join("knowledge.sqlite");
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 1000, 1)?;
    let actor = trust.authenticate("owner", 1, 10, 1, 1)?;
    let governance = Governance::initialize("flight", &actor, trust, 10)?;
    let sqlite = SqliteStore::open(&path, "domain", StoreKind::Knowledge)?;
    let mut store = KnowledgeStore::with_backend(&root, "domain", sqlite)?;
    store.initialize("init", &governance, &actor, 10)?;
    let pin = store.head()?.ok_or(Error::Unavailable)?;
    store.rebind_policy("advance", &pin, &governance, &actor, 10)?;
    drop(store);

    let sqlite = SqliteStore::open_existing(&path, "domain", StoreKind::Knowledge)?;
    assert_eq!(
        sqlite.knowledge_snapshot(&pin.digest)?.revision,
        pin.revision
    );
    assert!(matches!(
        sqlite.knowledge_snapshot(&Digest::from_bytes(b"absent")),
        Err(Error::Unavailable)
    ));
    let limit = i64::try_from(state::MAX_RECORD_BYTES).map_err(backend)?;
    for (size, reason) in [
        (limit, "knowledge snapshot digest"),
        (limit + 1, "SQLite knowledge snapshot bound"),
    ] {
        sqlite
            .db
            .execute(
                "UPDATE critx_state_blob_v1 SET bytes=zeroblob(?1) WHERE store=?2 AND digest=?3",
                params![size, "domain", pin.digest.as_str()],
            )
            .map_err(backend)?;
        assert!(matches!(
            sqlite.knowledge_snapshot(&pin.digest),
            Err(Error::Invalid(message)) if message == reason
        ));
    }
    Ok(())
}
