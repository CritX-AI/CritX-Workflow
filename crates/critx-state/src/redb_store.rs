//! Local redb adapter. A database is never a network-filesystem coordination service.
use crate::records::{self as state, Head};
use crate::{Error, Result, store::*};
use critx_wire::Digest;
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
const DATA: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("critx_state_v1");
#[derive(Debug)]
pub struct RedbStore {
    db: Database,
    store: String,
    kind: StoreKind,
}
impl RedbStore {
    /// The host selects a dedicated local DB path. No path is taken from a record.
    pub fn open(path: impl AsRef<std::path::Path>, store: &str, kind: StoreKind) -> Result<Self> {
        require_database_kind(kind)?;
        let db = Database::create(path).map_err(backend)?;
        let result = Self {
            db,
            store: store.into(),
            kind,
        };
        let tx = result.db.begin_write().map_err(backend)?;
        {
            let mut table = tx.open_table(DATA).map_err(backend)?;
            let existing = table
                .get("catalog")
                .map_err(backend)?
                .map(|v| v.value().to_vec());
            if let Some(bytes) = existing {
                result.decode_catalog(&bytes)?;
            } else {
                let bytes = state::encode(&new_catalog(store, kind)?)?;
                table.insert("catalog", bytes.as_slice()).map_err(backend)?;
            }
        }
        tx.commit().map_err(backend)?;
        Ok(result)
    }
    /// Reopen retained authority without initializing a missing catalog or head.
    pub fn open_existing(
        path: impl AsRef<std::path::Path>,
        store: &str,
        kind: StoreKind,
    ) -> Result<Self> {
        require_database_kind(kind)?;
        let result = Self {
            db: Database::open(path).map_err(backend)?,
            store: store.into(),
            kind,
        };
        if result.head()?.is_none() {
            return Err(Error::Unavailable);
        }
        Ok(result)
    }
    fn decode_catalog(&self, bytes: &[u8]) -> Result<Catalog> {
        let c: Catalog = state::decode(bytes)?;
        if c.store != self.store || c.kind != self.kind {
            return Err(Error::Invalid("redb store binding"));
        }
        Ok(c)
    }
    fn catalog(&self) -> Result<Catalog> {
        let tx = self.db.begin_read().map_err(backend)?;
        let table = tx.open_table(DATA).map_err(backend)?;
        let value = table
            .get("catalog")
            .map_err(backend)?
            .ok_or(Error::Unavailable)?;
        self.decode_catalog(value.value())
    }
    fn receipt(&self, request: &str) -> Result<Option<state::Receipt>> {
        state::id(request)?;
        let tx = self.db.begin_read().map_err(backend)?;
        let table = tx.open_table(DATA).map_err(backend)?;
        let key = format!("request/{request}");
        table
            .get(key.as_str())
            .map_err(backend)?
            .map(|v| decode_receipt(v.value(), &self.store, request))
            .transpose()
    }
}
impl StateStore for RedbStore {
    fn head(&self) -> Result<Option<Head>> {
        let c = self.catalog()?;
        if let Some(h) = &c.head {
            self.read(h)?;
        }
        Ok(c.head)
    }
    fn read(&self, h: &Head) -> Result<Vec<u8>> {
        let tx = self.db.begin_read().map_err(backend)?;
        let table = tx.open_table(DATA).map_err(backend)?;
        let key = format!("blob/{}", hex(&h.digest));
        let bytes = table
            .get(key.as_str())
            .map_err(backend)?
            .ok_or(Error::Unavailable)?
            .value()
            .to_vec();
        if Digest::from_bytes(&bytes) != h.digest {
            return Err(Error::Invalid("redb blob digest"));
        }
        validate_payload(self.kind, &self.store, h.revision, &bytes)?;
        Ok(bytes)
    }
    fn commit(&mut self, r: CommitRequest<'_>) -> Result<Publication> {
        let tx = self.db.begin_write().map_err(backend)?;
        let receipt;
        {
            let mut table = tx.open_table(DATA).map_err(backend)?;
            let c = {
                let v = table
                    .get("catalog")
                    .map_err(backend)?
                    .ok_or(Error::Unavailable)?;
                self.decode_catalog(v.value())?
            };
            let request_key = format!("request/{}", r.request);
            let prior = table
                .get(request_key.as_str())
                .map_err(backend)?
                .map(|v| decode_receipt(v.value(), &self.store, r.request))
                .transpose()?;
            let (next, new) = match prepare(&c, &r, prior)? {
                Ok(v) => v,
                Err(old) => return Ok(Publication::Replayed(old)),
            };
            receipt = new;
            let key = format!("blob/{}", hex(&receipt.head.digest));
            let old = table
                .get(key.as_str())
                .map_err(backend)?
                .map(|v| v.value().to_vec());
            if let Some(bytes) = old {
                if bytes != r.bytes {
                    return Err(Error::Invalid("redb immutable collision"));
                }
            } else {
                table.insert(key.as_str(), r.bytes).map_err(backend)?;
            }
            let receipt_bytes = state::encode(&receipt)?;
            table
                .insert(request_key.as_str(), receipt_bytes.as_slice())
                .map_err(backend)?;
            let bytes = state::encode(&next)?;
            table.insert("catalog", bytes.as_slice()).map_err(backend)?;
        }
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
impl crate::knowledge::KnowledgeBackend for RedbStore {
    fn knowledge_head(&self) -> Result<Option<Head>> {
        self.head()
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<state::KnowledgeSnapshot> {
        let tx = self.db.begin_read().map_err(backend)?;
        let table = tx.open_table(DATA).map_err(backend)?;
        let key = format!("blob/{}", hex(digest));
        let value = table
            .get(key.as_str())
            .map_err(backend)?
            .ok_or(Error::Unavailable)?;
        crate::knowledge::verified_snapshot(&self.store, digest, value.value())
    }
}
fn backend(e: impl std::fmt::Display) -> Error {
    Error::Backend(e.to_string())
}
