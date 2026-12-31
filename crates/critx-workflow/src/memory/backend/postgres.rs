//! One explicitly selected loopback catalog per resident. CLI runs synchronously;
//! MCP dispatches the same operations on its blocking workers.
use super::{
    CommitRequest, Head, KnowledgeBackend, KnowledgeSnapshot, Publication, Readback, StateStore,
    StoreKind, fail,
};
use critx_state::{Result, pg_store::PgStore};
use critx_wire::Digest;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{num::NonZeroU16, sync::Arc};
use tokio::runtime::{Builder, Runtime};

#[derive(Debug)]
pub(in crate::memory) struct Postgres {
    pool: PgPool,
    runtime: Runtime,
}

impl Postgres {
    pub(in crate::memory) fn connect(
        port: NonZeroU16,
        initialize: Option<&[critx_state::records::Attachment]>,
    ) -> super::Result<Arc<Self>> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let options = PgConnectOptions::new_without_pgpass()
            .host("127.0.0.1")
            .port(port.get())
            .database("critx_knowledge");
        let pool = runtime.block_on(PgPoolOptions::new().max_connections(1).connect_with(options))
            .map_err(|_connection| fail("cannot open loopback PostgreSQL; check port, role and critx_knowledge database"))?;
        if let Some(stores) = initialize {
            runtime.block_on(PgStore::bootstrap(&pool))?;
            // Check the whole registry before publishing custody or creating any store.
            for attachment in stores {
                match runtime.block_on(PgStore::open(
                    pool.clone(),
                    &attachment.store,
                    StoreKind::Knowledge,
                )) {
                    Err(critx_state::Error::Unavailable) => (),
                    Err(error) => return Err(error.into()),
                    Ok(_) => {
                        return Err(fail(
                            "PostgreSQL store already exists; reopen its root or use new store IDs",
                        ));
                    }
                }
            }
        }
        Ok(Arc::new(Self { pool, runtime }))
    }

    pub(super) fn store(self: &Arc<Self>, id: &str, create: bool) -> Result<PgBackend> {
        let store = if create {
            self.runtime
                .block_on(PgStore::create(self.pool.clone(), id, StoreKind::Knowledge))?
        } else {
            self.runtime
                .block_on(PgStore::open(self.pool.clone(), id, StoreKind::Knowledge))?
        };
        Ok(PgBackend {
            connection: Arc::clone(self),
            store,
        })
    }
}

#[derive(Debug)]
pub(in crate::memory) struct PgBackend {
    connection: Arc<Postgres>,
    store: PgStore,
}
impl KnowledgeBackend for PgBackend {
    fn knowledge_head(&self) -> Result<Option<Head>> {
        self.head()
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<KnowledgeSnapshot> {
        self.connection
            .runtime
            .block_on(self.store.knowledge_snapshot(digest))
    }
}
impl StateStore for PgBackend {
    fn head(&self) -> Result<Option<Head>> {
        self.connection.runtime.block_on(self.store.head())
    }
    fn read(&self, head: &Head) -> Result<Vec<u8>> {
        self.connection.runtime.block_on(self.store.read(head))
    }
    fn commit(&mut self, request: CommitRequest<'_>) -> Result<Publication> {
        self.connection.runtime.block_on(self.store.commit(request))
    }
    fn reconcile(&self, request: &str, binding: &Digest) -> Result<Readback> {
        self.connection
            .runtime
            .block_on(self.store.reconcile(request, binding))
    }
}
