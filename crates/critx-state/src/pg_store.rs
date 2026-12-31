//! Explicit PostgreSQL target. Never touches Duroxide/provider history tables.
//! Integration must qualify the selected PostgreSQL/TLS/deployment transaction profile.
use crate::records::{self as state, Head};
use crate::{Error, Result, store::*};
use critx_wire::Digest;
use sqlx::{PgPool, Row};
#[derive(Debug, Clone)]
pub struct PgStore {
    pool: PgPool,
    store: String,
    kind: StoreKind,
}
impl PgStore {
    /// Explicit creation in a dedicated authorized target, never implicit live failover.
    pub async fn bootstrap(pool: &PgPool) -> Result<()> {
        let mut tx = pool.begin().await.map_err(backend)?;
        for statement in [
            "CREATE SCHEMA IF NOT EXISTS critx_state_v1",
            "CREATE TABLE IF NOT EXISTS critx_state_v1.catalog (store TEXT PRIMARY KEY, bytes BYTEA NOT NULL)",
            "CREATE TABLE IF NOT EXISTS critx_state_v1.blob (store TEXT NOT NULL, digest TEXT NOT NULL, bytes BYTEA NOT NULL, PRIMARY KEY(store,digest))",
            "CREATE TABLE IF NOT EXISTS critx_state_v1.receipt (store TEXT NOT NULL, request TEXT NOT NULL, bytes BYTEA NOT NULL, PRIMARY KEY(store,request))",
        ] {
            sqlx::query(statement)
                .execute(&mut *tx)
                .await
                .map_err(backend)?;
        }
        tx.commit().await.map_err(backend)
    }
    /// Verify-only: schema/table creation is a separate explicit host operation.
    pub async fn open(pool: PgPool, store: &str, kind: StoreKind) -> Result<Self> {
        require_database_kind(kind)?;
        state::id(store)?;
        let result = Self {
            pool,
            store: store.into(),
            kind,
        };
        result.catalog().await?;
        Ok(result)
    }
    pub async fn create(pool: PgPool, store: &str, kind: StoreKind) -> Result<Self> {
        require_database_kind(kind)?;
        let bytes = state::encode(&new_catalog(store, kind)?)?;
        sqlx::query("INSERT INTO critx_state_v1.catalog(store,bytes) VALUES($1,$2) ON CONFLICT(store) DO NOTHING").bind(store).bind(bytes).execute(&pool).await.map_err(backend)?;
        Self::open(pool, store, kind).await
    }
    async fn catalog(&self) -> Result<Catalog> {
        let row = sqlx::query("SELECT bytes FROM critx_state_v1.catalog WHERE store=$1")
            .bind(&self.store)
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?
            .ok_or(Error::Unavailable)?;
        self.decode_catalog(row.try_get::<&[u8], _>("bytes").map_err(backend)?)
    }
    fn decode_catalog(&self, bytes: &[u8]) -> Result<Catalog> {
        let c: Catalog = state::decode(bytes)?;
        if c.store != self.store || c.kind != self.kind {
            return Err(Error::Invalid("PG store binding"));
        }
        Ok(c)
    }
    pub async fn head(&self) -> Result<Option<Head>> {
        let c = self.catalog().await?;
        if let Some(h) = &c.head {
            self.read(h).await?;
        }
        Ok(c.head)
    }
    pub async fn read(&self, h: &Head) -> Result<Vec<u8>> {
        let row = self.blob(&h.digest).await?;
        let bytes = blob_bytes(&row)?;
        if Digest::from_bytes(bytes) != h.digest {
            return Err(Error::Invalid("PG blob digest"));
        }
        validate_payload(self.kind, &self.store, h.revision, bytes)?;
        Ok(bytes.to_vec())
    }
    pub async fn commit(&self, r: CommitRequest<'_>) -> Result<Publication> {
        let mut tx = self.pool.begin().await.map_err(backend)?;
        let row = sqlx::query("SELECT bytes FROM critx_state_v1.catalog WHERE store=$1 FOR UPDATE")
            .bind(&self.store)
            .fetch_one(&mut *tx)
            .await
            .map_err(backend)?;
        let c = self.decode_catalog(row.try_get::<&[u8], _>("bytes").map_err(backend)?)?;
        let prior =
            sqlx::query("SELECT bytes FROM critx_state_v1.receipt WHERE store=$1 AND request=$2")
                .bind(&self.store)
                .bind(r.request)
                .fetch_optional(&mut *tx)
                .await
                .map_err(backend)?;
        let prior = prior
            .map(|row| {
                decode_receipt(
                    row.try_get::<&[u8], _>("bytes").map_err(backend)?,
                    &self.store,
                    r.request,
                )
            })
            .transpose()?;
        let (next, receipt) = match prepare(&c, &r, prior)? {
            Ok(v) => v,
            Err(old) => return Ok(Publication::Replayed(old)),
        };
        sqlx::query("INSERT INTO critx_state_v1.blob(store,digest,bytes) VALUES($1,$2,$3) ON CONFLICT(store,digest) DO NOTHING").bind(&self.store).bind(receipt.head.digest.as_str()).bind(r.bytes).execute(&mut *tx).await.map_err(backend)?;
        let row = sqlx::query("SELECT bytes FROM critx_state_v1.blob WHERE store=$1 AND digest=$2")
            .bind(&self.store)
            .bind(receipt.head.digest.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(backend)?;
        if row.try_get::<&[u8], _>("bytes").map_err(backend)? != r.bytes {
            return Err(Error::Invalid("PG immutable collision"));
        }
        sqlx::query("INSERT INTO critx_state_v1.receipt(store,request,bytes) VALUES($1,$2,$3)")
            .bind(&self.store)
            .bind(r.request)
            .bind(state::encode(&receipt)?)
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        let bytes = state::encode(&next)?;
        sqlx::query("UPDATE critx_state_v1.catalog SET bytes=$1 WHERE store=$2")
            .bind(bytes)
            .bind(&self.store)
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        if tx.commit().await.is_err() {
            return Ok(Publication::Uncertain {
                request: r.request.into(),
                binding: receipt.binding,
            });
        }
        Ok(Publication::Published(receipt))
    }
    async fn blob(&self, digest: &Digest) -> Result<sqlx::postgres::PgRow> {
        let limit = (self.kind == StoreKind::Knowledge)
            .then_some(i64::try_from(state::MAX_RECORD_BYTES).map_err(backend)?);
        sqlx::query(
            "SELECT CASE WHEN $3::bigint IS NULL OR octet_length(bytes)<=$3 THEN bytes END AS bytes
             FROM critx_state_v1.blob WHERE store=$1 AND digest=$2",
        )
        .bind(&self.store)
        .bind(digest.as_str())
        .bind(limit)
        .fetch_optional(&self.pool)
        .await
        .map_err(backend)?
        .ok_or(Error::Unavailable)
    }
    /// Read a committed knowledge blob by exact digest, never from the asset tree.
    ///
    /// # Errors
    /// Refuses other catalog kinds, missing rows and invalid snapshot bindings.
    pub async fn knowledge_snapshot(&self, digest: &Digest) -> Result<state::KnowledgeSnapshot> {
        if self.kind != StoreKind::Knowledge {
            return Err(Error::Invalid("knowledge backend kind"));
        }
        let row = self.blob(digest).await?;
        crate::knowledge::verified_snapshot(&self.store, digest, blob_bytes(&row)?)
    }
    /// Capture one verified native head and an optional historical pin. Refresh
    /// this boundary per logical read so current tombstones come from PostgreSQL.
    /// Immutable files are asset custody only, never catalog authority.
    /// An absent historical pin remains unavailable to the captured reader.
    ///
    /// # Errors
    /// Propagates catalog, current head, storage and integrity failures.
    pub async fn knowledge_view(
        &self,
        assets: impl AsRef<std::path::Path>,
        pin: Option<&Digest>,
    ) -> Result<crate::knowledge::KnowledgeStore<crate::knowledge::KnowledgeRead>> {
        if self.kind != StoreKind::Knowledge {
            return Err(Error::Invalid("knowledge backend kind"));
        }
        let head = self.catalog().await?.head;
        let mut snapshots = std::collections::BTreeMap::new();
        if let Some(head) = &head {
            let snapshot = self.knowledge_snapshot(&head.digest).await?;
            if snapshot.revision != head.revision {
                return Err(Error::Invalid("knowledge head binding"));
            }
            snapshots.insert(head.digest.clone(), snapshot);
        }
        if let Some(pin) = pin
            && !snapshots.contains_key(pin)
        {
            match self.knowledge_snapshot(pin).await {
                Ok(snapshot) => {
                    snapshots.insert(pin.clone(), snapshot);
                }
                Err(Error::Unavailable) => (),
                Err(error) => return Err(error),
            }
        }
        crate::knowledge::KnowledgeStore::with_backend(
            assets,
            &self.store,
            crate::knowledge::KnowledgeRead { head, snapshots },
        )
    }
    pub async fn reconcile(&self, request: &str, binding: &Digest) -> Result<Readback> {
        state::id(request)?;
        let result =
            sqlx::query("SELECT bytes FROM critx_state_v1.receipt WHERE store=$1 AND request=$2")
                .bind(&self.store)
                .bind(request)
                .fetch_optional(&self.pool)
                .await;
        match result {
            Ok(Some(row)) => {
                let receipt = decode_receipt(
                    row.try_get::<&[u8], _>("bytes").map_err(backend)?,
                    &self.store,
                    request,
                )?;
                if &receipt.binding != binding {
                    return Err(Error::RequestConflict);
                }
                Ok(Readback::Published(receipt))
            }
            Ok(None) => Ok(Readback::NotPublished),
            Err(_) => Ok(Readback::Unavailable),
        }
    }
}
fn blob_bytes(row: &sqlx::postgres::PgRow) -> Result<&[u8]> {
    row.try_get::<Option<&[u8]>, _>("bytes")
        .map_err(backend)?
        .ok_or(Error::Invalid("PG knowledge snapshot bound"))
}
fn backend(e: impl std::fmt::Display) -> Error {
    Error::Backend(e.to_string())
}

#[cfg(test)]
#[tokio::test]
async fn unavailable_knowledge_catalog_never_falls_back_to_file_custody() -> Result<()> {
    use crate::{
        governance::{Governance, HostTrust},
        knowledge::KnowledgeStore,
    };
    let root = crate::store_parent::fixture()?;
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 1000, 1)?;
    let actor = trust.authenticate("owner", 1, 10, 1, 1)?;
    let governance = Governance::initialize("space", &actor, trust, 10)?;
    let mut files = KnowledgeStore::open(&root, "domain")?;
    files.initialize("init", &governance, &actor, 10)?;
    let head = files.head()?.ok_or(Error::Unavailable)?;

    // No connection attempt: the closed SQLx pool models loss of the selected
    // service while a valid, unrelated file catalog is still readable.
    let pool = PgPool::connect_lazy_with(sqlx::postgres::PgConnectOptions::new_without_pgpass());
    pool.close().await;
    let pg = PgStore {
        pool,
        store: "domain".into(),
        kind: StoreKind::Knowledge,
    };
    assert!(matches!(
        pg.knowledge_view(&root, Some(&head.digest)).await,
        Err(Error::Backend(_))
    ));
    assert_eq!(files.head()?.as_ref(), Some(&head));
    Ok(())
}
