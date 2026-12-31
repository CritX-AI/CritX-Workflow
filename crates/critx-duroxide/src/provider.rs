use crate::{Error, Result};
use critx_state::governance::{Capability, Governance};
use critx_state::{
    ledger::{Permission, permission_scope},
    runtime::ProviderIdentity,
};
use critx_wire::{Digest, canonical_json_bytes};
use duroxide_pg::{MigrationPolicy, PostgresProvider, ProviderConfig};
use sqlx::Row;
use std::sync::Arc;

/// Host-selected coordinates. No Deserialize implementation, environment lookup,
/// URL in an artifact, or implicit credential discovery.
pub struct NativeSelection {
    url: String,
    pub(crate) identity: ProviderIdentity,
    pub(crate) store: String,
    pub(crate) mission: String,
    pub(crate) history: Digest,
    pool_max: u32,
}
impl std::fmt::Debug for NativeSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeSelection")
            .field("identity", &self.identity)
            .field("store", &self.store)
            .field("mission", &self.mission)
            .field("history", &self.history)
            .field("pool_max", &self.pool_max)
            .finish_non_exhaustive()
    }
}
impl NativeSelection {
    /// `binding` pins native deployment/connection/TLS policy without exposing
    /// credentials. `history` is a retained, separately protected enrollment ID;
    /// never generate a replacement when reopening a missing history.
    pub fn new(
        url: String,
        namespace: String,
        binding: Digest,
        history: Digest,
        store: String,
        mission: String,
        pool_max: u32,
    ) -> Result<Self> {
        if !namespace.starts_with("critx_")
            || namespace.len() > 48
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || !(url.starts_with("postgres://") || url.starts_with("postgresql://"))
            || !(1..=256).contains(&pool_max)
        {
            return Err(Error::Invalid("native PostgreSQL selection"));
        }
        for id in [&store, &mission] {
            critx_state::runtime::id(id).map_err(|_| Error::Invalid("native ledger identity"))?;
        }
        let binding = Digest::from_bytes(
            &canonical_json_bytes(&(
                "critx-duroxide-native-history/2",
                crate::runtime::ORCHESTRATION,
                binding,
                &history,
                pool_max,
                "sqlx-native-tls",
            ))
            .map_err(|_| Error::Invalid("native history binding"))?,
        );
        Ok(Self {
            url,
            identity: ProviderIdentity {
                implementation: "duroxide-pg".into(),
                version: "0.1.35".into(),
                namespace,
                binding,
            },
            store,
            mission,
            history,
            pool_max,
        })
    }
    pub fn identity(&self) -> &ProviderIdentity {
        &self.identity
    }
    pub fn history(&self) -> &Digest {
        &self.history
    }
    pub fn pool_max(&self) -> u32 {
        self.pool_max
    }
    fn check_pool_environment(&self) -> Result<()> {
        // Upstream 0.1.35 exposes no URL-pool constructor/size argument. Require
        // the enrolled immutable host environment; never mutate process globals.
        let actual = match std::env::var("DUROXIDE_PG_POOL_MAX") {
            Ok(value) => value
                .parse::<u32>()
                .map_err(|_| Error::Invalid("native pool environment"))?,
            Err(std::env::VarError::NotPresent) => 10,
            Err(_) => return Err(Error::Invalid("native pool environment")),
        };
        if actual != self.pool_max {
            return Err(Error::Invalid(
                "native pool environment differs from enrollment",
            ));
        }
        Ok(())
    }
    pub fn bootstrap_authority(
        &self,
        g: &Governance,
        cap: &Capability,
        now: u64,
    ) -> Result<BootstrapAuthority> {
        if g.mission().id != self.mission {
            return Err(Error::Denied);
        }
        let scope = permission_scope(
            &self.mission,
            &self.store,
            &self.identity,
            None,
            Permission::Manage,
        );
        g.recheck(cap, &scope, now)?;
        Ok(BootstrapAuthority {
            binding: self.binding()?,
            capability: cap.clone(),
        })
    }
    pub(crate) fn binding(&self) -> Result<Digest> {
        Ok(Digest::from_bytes(
            &canonical_json_bytes(&(&self.identity, &self.store, &self.mission, &self.history))
                .map_err(|_| Error::Invalid("selection binding"))?,
        ))
    }
}
/// Scoped native capability for explicit DDL, never loaded from provider data.
#[derive(Debug)]
pub struct BootstrapAuthority {
    binding: Digest,
    capability: Capability,
}

pub struct OpenProvider {
    pub(crate) provider: Arc<PostgresProvider>,
    pub(crate) selection: NativeSelection,
}
impl std::fmt::Debug for OpenProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenProvider")
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}
impl OpenProvider {
    /// Applies upstream embedded migrations and creates the adapter tables.
    /// This is a separately authorized bootstrap operation, never normal open.
    pub async fn bootstrap(
        selection: NativeSelection,
        authority: BootstrapAuthority,
        g: &Governance,
        now: u64,
    ) -> Result<Self> {
        if authority.binding != selection.binding()? {
            return Err(Error::Conflict);
        }
        selection.bootstrap_authority(g, &authority.capability, now)?;
        selection.check_pool_environment()?;
        let probe = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&selection.url)
            .await
            .map_err(|_| Error::Storage)?;
        let mut bootstrap_tx = probe.begin().await.map_err(|_| Error::Storage)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("critx-bootstrap:{}", selection.identity.namespace))
            .execute(&mut *bootstrap_tx)
            .await
            .map_err(|_| Error::Storage)?;
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname=$1)")
                .bind(&selection.identity.namespace)
                .fetch_one(&mut *bootstrap_tx)
                .await
                .map_err(|_| Error::Storage)?;
        if exists {
            return Err(Error::Conflict);
        }
        let opened = Self::connect(selection, MigrationPolicy::ApplyAll).await?;
        let ns = &opened.selection.identity.namespace;
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {ns}.critx_history (singleton BOOLEAN PRIMARY KEY CHECK(singleton), binding BYTEA NOT NULL); CREATE TABLE IF NOT EXISTS {ns}.critx_ledger (id TEXT PRIMARY KEY, revision BIGINT NOT NULL, digest TEXT NOT NULL, body BYTEA NOT NULL); CREATE TABLE IF NOT EXISTS {ns}.critx_objects (digest TEXT PRIMARY KEY, body BYTEA NOT NULL); CREATE TABLE IF NOT EXISTS {ns}.critx_requests (request TEXT PRIMARY KEY, intent TEXT NOT NULL, receipt BYTEA NOT NULL); CREATE TABLE IF NOT EXISTS {ns}.critx_outbox (instance TEXT PRIMARY KEY, binding BYTEA NOT NULL, phase TEXT NOT NULL CHECK(phase IN ('reserved','sending','acknowledged','unknown')), fence BIGINT NOT NULL DEFAULT 0, owner TEXT, lease_until BIGINT, payload TEXT NOT NULL, budget BYTEA NOT NULL)"
        );
        let mut tx = opened
            .provider
            .pool()
            .begin()
            .await
            .map_err(|_| Error::Storage)?;
        sqlx::raw_sql(&ddl)
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
        let binding = opened.selection.binding()?;
        sqlx::query(&format!("INSERT INTO {ns}.critx_history(singleton,binding) VALUES(TRUE,$1) ON CONFLICT DO NOTHING"))
            .bind(binding.as_str().as_bytes()).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        tx.commit().await.map_err(|_| Error::Unknown)?;
        opened.verify_identity().await?;
        bootstrap_tx.commit().await.map_err(|_| Error::Unknown)?;
        probe.close().await;
        Ok(opened)
    }
    /// Verify-only upstream migration check plus exact retained history identity.
    /// No adapter DDL, alternate namespace, migration, fallback, or history reset.
    pub async fn open(selection: NativeSelection) -> Result<Self> {
        let opened = Self::connect(selection, MigrationPolicy::VerifyOnly).await?;
        opened.verify_identity().await?;
        Ok(opened)
    }
    async fn connect(mut selection: NativeSelection, policy: MigrationPolicy) -> Result<Self> {
        selection.check_pool_environment()?;
        let mut config = ProviderConfig::url(std::mem::take(&mut selection.url));
        config.schema_name = Some(selection.identity.namespace.clone());
        config.migration_policy = policy;
        let provider = PostgresProvider::new_with_config(config)
            .await
            .map_err(|_| Error::Storage)?;
        if provider.pool().options().get_max_connections() != selection.pool_max {
            provider.pool().close().await;
            return Err(Error::Invalid("observed pool differs from enrollment"));
        }
        Ok(Self {
            provider: Arc::new(provider),
            selection,
        })
    }
    async fn verify_identity(&self) -> Result<()> {
        let row = sqlx::query(&format!(
            "SELECT binding FROM {}.critx_history WHERE singleton=TRUE",
            self.selection.identity.namespace
        ))
        .fetch_optional(self.provider.pool())
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Conflict)?;
        let stored: Vec<u8> = row.try_get("binding").map_err(|_| Error::Storage)?;
        if stored != self.selection.binding()?.as_str().as_bytes() {
            return Err(Error::Conflict);
        }
        // Verify the adapter table closure without changing it.
        for table in [
            "critx_ledger",
            "critx_objects",
            "critx_requests",
            "critx_outbox",
        ] {
            let exists: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
                .bind(format!("{}.{}", self.selection.identity.namespace, table))
                .fetch_one(self.provider.pool())
                .await
                .map_err(|_| Error::Storage)?;
            if exists.is_none() {
                return Err(Error::Conflict);
            }
        }
        sqlx::query(&format!(
            "SELECT budget FROM {}.critx_outbox LIMIT 0",
            self.selection.identity.namespace
        ))
        .execute(self.provider.pool())
        .await
        .map_err(|_| Error::Conflict)?;
        Ok(())
    }
    pub fn identity(&self) -> &ProviderIdentity {
        &self.selection.identity
    }
}
