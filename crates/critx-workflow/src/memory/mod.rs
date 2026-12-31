//! Explicit local-account custody over curated knowledge and raw context.
//! Transport callers receive an admitted service, never an authority constructor.
mod backend;
mod cli;
#[cfg(feature = "lcm")]
#[cfg_attr(
    all(test, any(feature = "cli", not(feature = "mcp"))),
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the separate context CLI binary and its external consumer tests"
    )
)]
pub mod context;
mod private_archive;
use backend::Backend;
pub use cli::{open_service, run};
use critx_context::native::NativeStorage;
#[cfg(feature = "lcm")]
use critx_context::{
    Archive, ArchiveVerification, CanonicalCapture, CaptureRef, SourceVerification, StatusCursor,
};
use critx_context::{Binding, Scope, ScopeKind, Storage, check_limit};
use critx_state::knowledge::{
    KnowledgeBackend,
    lookup::{Layer, Query, lookup},
};
use critx_state::records::{Attachment, Entry, Head, Mission, Record};
use critx_state::{
    governance::{AuthenticatedPrincipal, Governance, HostTrust},
    knowledge::{Access, Change, HeldExternal, KnowledgeStore},
    store::{Publication, Readback},
};
use critx_wire::Digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;
pub const MAX_REQUEST_BYTES: usize = 9 * 1024 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 9 * 1024 * 1024;
fn fail(message: &'static str) -> Box<dyn std::error::Error + Send + Sync> {
    std::io::Error::other(message).into()
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn fresh() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| fail("OS entropy unavailable"))?;
    Ok(critx_wire::sha256_hex(&bytes).to_string())
}
fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    check_limit("request", "bytes", bytes.len(), 0..=MAX_REQUEST_BYTES)?;
    let value = critx_wire::parse_bounded_json(
        bytes,
        critx_wire::JsonLimits {
            max_bytes: MAX_REQUEST_BYTES,
            max_depth: 48,
            max_nodes: 200_000,
            max_string_bytes: MAX_REQUEST_BYTES,
            max_container_entries: 10_000,
        },
    )?;
    Ok(serde_json::from_value(value)?)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    File,
    Redb,
    Sqlite,
    #[cfg(all(feature = "pg-store", target_os = "linux"))]
    Postgres {
        port: std::num::NonZeroU16,
    },
}
/// Operator configuration, deliberately not deserializable from transport requests.
#[derive(Debug)]
pub struct MemoryOptions {
    pub root: PathBuf,
    pub mission: String,
    pub session: String,
    pub create: bool,
    pub backend: BackendKind,
    /// Positive admission is independent of the host's backend-off setting.
    pub native_admission: bool,
    /// Terminal prohibition, checked before any state is opened.
    pub protected: bool,
    /// Only initialization can register stores. Reopen must supply the exact registry.
    pub stores: Vec<Attachment>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Custody {
    format: String,
    identity: (u32, u64, u64),
    path: PathBuf,
    mission: Mission,
    session: String,
    backend: BackendKind,
    stores: Vec<Attachment>,
    archive: Binding,
}

/// A store ID in the launch registry, optionally narrowed to a published snapshot.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recall {
    pub store: String,
    pub pin: Option<Digest>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryRequest {
    Bindings,
    Attach {
        attachment: Attachment,
    },
    Head,
    Lookup {
        layers: Vec<Recall>,
        query: Query,
    },
    List {
        offset: usize,
        limit: usize,
    },
    Inspect {
        entry: String,
    },
    Search {
        literal: String,
        offset: usize,
        limit: usize,
    },
    Add {
        request: String,
        expected: Head,
        entry: Entry,
        content: Option<String>,
    },
    Revise {
        request: String,
        expected: Head,
        entry: Entry,
        content: Option<String>,
    },
    Purge {
        request: String,
        expected: Head,
        entry: String,
        reason: String,
        time: u64,
    },
    Restore {
        request: String,
        expected: Head,
        entry: Entry,
        purge: Digest,
        content: Option<String>,
    },
    History {
        entry: String,
    },
    Supply {
        content: String,
        digest: Digest,
    },
    Reconcile {
        request: String,
        binding: Digest,
    },
    #[cfg(feature = "lcm")]
    Capture {
        messages: Vec<Value>,
    },
    #[cfg(feature = "lcm")]
    ContextSearch {
        query: String,
        session: Option<String>,
        limit: Option<usize>,
    },
    #[cfg(feature = "lcm")]
    Expand {
        chunk: String,
        offset: Option<usize>,
        before: Option<usize>,
        after: Option<usize>,
        max_bytes: Option<usize>,
    },
    #[cfg(feature = "lcm")]
    PeekText {
        fold_id: String,
        offset: usize,
        limit: usize,
        to_file: Option<PathBuf>,
    },
    #[cfg(feature = "lcm")]
    CapturePi {
        path: Option<PathBuf>,
        jsonl: Option<String>,
        mode: Option<String>,
        leaf_id: Option<String>,
    },
    #[cfg(feature = "lcm")]
    SummaryDag {
        operation: String,
        dag_id: Option<String>,
        node_id: Option<String>,
        node: Option<Box<critx_context::SummaryNode>>,
    },
    #[cfg(feature = "lcm")]
    Project {
        messages: Vec<Value>,
        capacity: u64,
        #[serde(default)]
        observed_tokens: Option<u64>,
        force: bool,
    },
    #[cfg(feature = "lcm")]
    Status {
        cursor: Option<String>,
        limit: usize,
    },
    #[cfg(feature = "lcm")]
    Checkpoint {
        resume: Option<String>,
        limit: usize,
    },
    #[cfg(feature = "lcm")]
    Range {
        capture: CaptureRef,
        offset: usize,
        limit: usize,
    },
    #[cfg(feature = "lcm")]
    VerifySource {
        capture: CaptureRef,
    },
    #[cfg(feature = "lcm")]
    VerifyArchive,
    #[cfg(feature = "lcm")]
    VerifyStep {
        handle: String,
        units: usize,
    },
    #[cfg(feature = "lcm")]
    Cancel {
        handle: String,
    },
    #[cfg(all(feature = "lcm", feature = "redb-store"))]
    CatalogBegin,
    #[cfg(all(feature = "lcm", feature = "redb-store"))]
    CatalogStep {
        handle: String,
        limit: usize,
    },
}
#[cfg(feature = "lcm")]
#[derive(Debug)]
enum Verification {
    Source(SourceVerification),
    Archive(ArchiveVerification),
}
#[cfg(feature = "lcm")]
#[derive(Serialize)]
struct LocatedHit<'a> {
    #[serde(flatten)]
    hit: &'a critx_context::SearchHit,
    expand: Value,
}
#[derive(Debug)]
pub struct MemoryService {
    custody: NativeStorage,
    binding: Custody,
    governance: Governance,
    actor: AuthenticatedPrincipal,
    stores: BTreeMap<String, KnowledgeStore<Backend>>,
    selected: Attachment,
    narrowed: BTreeMap<String, Attachment>,
    held: HeldExternal,
    purge_archive: private_archive::PrivateArchive,
    #[cfg(feature = "lcm")]
    pub(crate) archive: Archive<NativeStorage>,
    #[cfg(feature = "lcm")]
    pub(crate) context_root: Option<PathBuf>,
    #[cfg(feature = "lcm")]
    cursors: BTreeMap<String, StatusCursor>,
    #[cfg(feature = "lcm")]
    verification: BTreeMap<String, Verification>,
    #[cfg(all(feature = "lcm", feature = "redb-store"))]
    catalogs: BTreeMap<String, critx_context::catalog::CatalogRebuild>,
}
impl MemoryService {
    pub fn open(options: MemoryOptions) -> Result<Self> {
        if !options.native_admission || options.protected {
            return Err(fail("native memory admission denied"));
        }
        #[cfg(all(feature = "pg-store", target_os = "linux"))]
        if matches!(options.backend, BackendKind::Postgres { .. })
            && tokio::runtime::Handle::try_current().is_ok()
        {
            return Err(fail(
                "open synchronous PostgreSQL custody outside an async runtime",
            ));
        }
        if options.backend == BackendKind::Redb && !cfg!(feature = "redb-store") {
            return Err(fail("redb-store feature required; no state was opened"));
        }
        if options.backend == BackendKind::Sqlite && !cfg!(feature = "sqlite-store") {
            return Err(fail("sqlite-store feature required; no state was opened"));
        }
        critx_state::records::id(&options.mission)?;
        critx_state::records::id(&options.session)?;
        if options.stores.is_empty() || options.stores.len() > 32 {
            return Err(fail("explicit registered stores required (1..=32)"));
        }
        let parent = options
            .root
            .parent()
            .ok_or_else(|| fail("absolute private root required"))?;
        let name = options
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| fail("root component"))?;
        let mut custody = if options.create {
            NativeStorage::stage(parent, name, &fresh()?)?
        } else {
            NativeStorage::open(parent, name)?
        };
        let identity = custody.custody_identity()?;
        let principal = format!("local-uid-{}", identity.0);
        let time = now()?;
        let trust = HostTrust::default();
        // This local owner label is NOT real-person identity or acceptance authority.
        trust.enroll(&principal, Some(&principal), u64::MAX, 1)?;
        let mut ids = std::collections::BTreeSet::new();
        for attachment in &options.stores {
            attachment.validate()?;
            if attachment.owner != principal || !ids.insert(attachment.store.clone()) {
                return Err(fail("store owner or duplicate registration"));
            }
        }
        let (binding, governance, actor) = if options.create {
            custody.admit_creation()?;
            let actor = trust.authenticate(&principal, 1, time, 1, 1)?;
            let governance = Governance::initialize(&options.mission, &actor, trust, time)?;
            let binding = Custody {
                format: "critx.workflow.memory/1".into(),
                identity,
                path: options.root.clone(),
                mission: governance.mission().clone(),
                session: options.session.clone(),
                backend: options.backend,
                stores: options.stores.clone(),
                archive: Binding::writable(
                    Scope {
                        installation: format!("native-{}", fresh()?),
                        subject: ScopeKind::Session(options.session.clone()),
                    },
                    fresh()?,
                )?,
            };
            (binding, governance, actor)
        } else {
            let bytes = custody
                .read("custody.json", 128 * 1024)?
                .ok_or_else(|| fail("missing committed custody; refusing initialization"))?;
            let binding: Custody = decode(&bytes)?;
            if binding.format != "critx.workflow.memory/1"
                || binding.identity != identity
                || binding.path != options.root
                || binding.session != options.session
                || binding.mission.id != options.mission
                || binding.backend != options.backend
                || binding.stores != options.stores
                || critx_wire::canonical_json_bytes(&binding)? != bytes
            {
                return Err(fail(
                    "exact native root/mission/session/backend/registry mismatch",
                ));
            }
            let actor = trust.authenticate(
                &principal,
                1,
                time,
                binding.mission.policy_generation,
                binding.mission.entity_generation,
            )?;
            let governance = Governance::from_committed(binding.mission.clone(), trust, time)?;
            (binding, governance, actor)
        };
        let mut stores = BTreeMap::new();
        #[cfg(all(feature = "pg-store", target_os = "linux"))]
        let postgres = match options.backend {
            BackendKind::Postgres { port } => Some(backend::Postgres::connect(
                port,
                options.create.then_some(binding.stores.as_slice()),
            )?),
            _ => None,
        };
        if options.create {
            custody.put_immutable("custody.json", &critx_wire::canonical_json_bytes(&binding)?)?;
            custody.publish()?;
        }
        for attachment in &binding.stores {
            let location = options.root.join(format!(
                "knowledge-{}",
                critx_wire::sha256_hex(attachment.store.as_bytes())
            ));
            let backend = Backend::open(
                &location,
                &attachment.store,
                options.backend,
                options.create,
                #[cfg(all(feature = "pg-store", target_os = "linux"))]
                postgres.as_ref(),
            )?;
            let mut store = KnowledgeStore::with_backend(&location, &attachment.store, backend)?;
            if options.create {
                match store.initialize(&format!("initialize-{}", fresh()?),&governance,&actor,time)? {
                    Publication::Published(_) | Publication::Replayed(_) => {},
                    Publication::Uncertain{request,binding} => return Err(std::io::Error::other(format!("initialization uncertain: request={request} binding={binding}; preserve custody and reconcile, never initialize again")).into()),
                }
            } else if store.head()?.is_none() {
                return Err(fail("missing retained knowledge head; refusing reset"));
            }
            let head = store
                .head()?
                .ok_or_else(|| fail("missing retained knowledge head"))?;
            let snapshot = store.backend().knowledge_snapshot(&head.digest)?;
            if snapshot.mission != binding.mission.id
                || snapshot.policy_generation != binding.mission.policy_generation
                || snapshot.owners
                    != binding
                        .mission
                        .owners(time)
                        .map(|p| p.id.clone())
                        .collect::<std::collections::BTreeSet<_>>()
            {
                return Err(fail("knowledge/governance binding mismatch"));
            }
            stores.insert(attachment.store.clone(), store);
        }
        #[cfg(feature = "lcm")]
        let archive_store = if options.create {
            NativeStorage::stage(&options.root, "raw", &fresh()?)?
        } else {
            NativeStorage::open(&options.root, "raw")?
        };
        #[cfg(feature = "lcm")]
        let archive = if options.create {
            Archive::create(archive_store, binding.archive.clone())?
        } else {
            Archive::open_bound(archive_store, &binding.archive)?
        };
        let purge_archive = private_archive::PrivateArchive::open(
            &options.root,
            &options.mission,
            &options.session,
            options.create,
        )?;
        Ok(Self {
            selected: binding.stores[0].clone(),
            narrowed: BTreeMap::new(),
            custody,
            binding,
            governance,
            actor,
            stores,
            held: HeldExternal::default(),
            purge_archive,
            #[cfg(feature = "lcm")]
            archive,
            #[cfg(feature = "lcm")]
            context_root: Some(std::env::current_dir()?),
            #[cfg(feature = "lcm")]
            cursors: BTreeMap::new(),
            #[cfg(feature = "lcm")]
            verification: BTreeMap::new(),
            #[cfg(all(feature = "lcm", feature = "redb-store"))]
            catalogs: BTreeMap::new(),
        })
    }
    fn store(&self) -> &KnowledgeStore<Backend> {
        &self.stores[&self.selected.store]
    }
    #[cfg(feature = "lcm")]
    fn invalidate(&mut self) {
        self.cursors.clear();
        self.verification.clear();
        #[cfg(feature = "redb-store")]
        self.catalogs.clear();
    }
    fn mutate(
        &mut self,
        request: &str,
        expected: &Head,
        change: Change,
        time: u64,
    ) -> Result<Value> {
        let ceiling = self
            .binding
            .stores
            .iter()
            .find(|a| a.store == self.selected.store)
            .ok_or_else(|| fail("unregistered store"))?;
        let store = self
            .stores
            .get_mut(&self.selected.store)
            .ok_or_else(|| fail("unregistered store"))?;
        Ok(publication(store.apply_attached_using(
            request,
            expected,
            change,
            &self.selected,
            ceiling,
            &self.governance,
            &self.actor,
            time,
            Some(&self.purge_archive),
            &self.held,
        )?))
    }
    fn lookup(&self, layers: &[Recall], query: &Query, time: u64) -> Result<Value> {
        if !(1..=32).contains(&layers.len()) {
            return Err(fail("select 1..=32 registered stores"));
        }
        let mut selections = Vec::with_capacity(layers.len());
        for request in layers {
            let ceiling = self
                .narrowed
                .get(&request.store)
                .or_else(|| {
                    self.binding
                        .stores
                        .iter()
                        .find(|a| a.store == request.store)
                })
                .ok_or_else(|| fail("unregistered knowledge store"))?;
            let mut attachment = std::borrow::Cow::Borrowed(ceiling);
            if let Some(snapshot) = &request.pin {
                attachment.to_mut().mode = critx_state::records::AttachmentMode::Pinned {
                    snapshot: snapshot.clone(),
                };
            }
            let store = self
                .stores
                .get(&request.store)
                .ok_or_else(|| fail("missing store"))?;
            selections.push((store, ceiling, attachment));
        }
        let layers: Vec<_> = selections
            .iter()
            .map(|(store, ceiling, attachment)| Layer {
                store,
                ceiling,
                attachment,
                governance: &self.governance,
                actor: &self.actor,
                held: &self.held,
            })
            .collect();
        Ok(serde_json::to_value(lookup(&layers, query, time)?)?)
    }
    fn lookup_record(&self, layers: &[Recall], query: &Query, time: u64) -> Result<Value> {
        self.lookup(layers, query, time).map_err(|error| {
            let (code, message, next) = match error.downcast_ref::<critx_state::Error>() {
                Some(critx_state::Error::StaleHead) => (
                    "lookup_stale",
                    "Lookup view changed",
                    "Restart without a cursor and compare the selected heads.",
                ),
                Some(critx_state::Error::Capacity(_)) => (
                    "lookup_limit",
                    "Too many candidates",
                    "Narrow the lookup to 4096 candidate entries.",
                ),
                Some(critx_state::Error::Io(_) | critx_state::Error::Backend(_)) => (
                    "lookup_unavailable",
                    "Could not read the selected knowledge",
                    "Check the registered backend and retained assets.",
                ),
                _ => (
                    "lookup_failed",
                    "Invalid lookup or inconsistent knowledge",
                    "Check distinct registered stores, pins, limits and retained digests.",
                ),
            };
            Box::new(LookupRefusal(crate::lifecycle::refused(
                "memory",
                json!(code),
                message.into(),
                json!("lookup"),
                json!(next),
            ))) as _
        })
    }
    /// Preserve original transport JSON, including duplicate-member rejection.
    pub fn dispatch_bytes(&mut self, bytes: impl AsRef<[u8]>) -> Result<Value> {
        self.dispatch(decode(bytes.as_ref())?)
    }
    /// Exactly one bounded transport operation; no request can open roots or elevate admission.
    pub fn dispatch(&mut self, request: MemoryRequest) -> Result<Value> {
        bounded_json(&request, "request", MAX_REQUEST_BYTES)?;
        if self.custody.custody_identity()? != self.binding.identity {
            return Err(fail("custody changed"));
        }
        let time = now()?;
        self.selected.constrain_to(
            self.binding
                .stores
                .iter()
                .find(|a| a.store == self.selected.store)
                .ok_or_else(|| fail("unregistered attachment"))?,
        )?;
        let value = match request {
            MemoryRequest::Bindings => {
                json!({"format":self.binding.format,"mission":self.binding.mission.id,"session":self.binding.session,"owner":format!("local-uid-{}",self.binding.identity.0),"backend":self.binding.backend,"stores":self.binding.stores,"selected":self.selected,"archive":self.binding.archive,"lcm":cfg!(feature="lcm")})
            }
            MemoryRequest::Attach { attachment } => {
                let ceiling = self
                    .binding
                    .stores
                    .iter()
                    .find(|a| a.store == attachment.store)
                    .ok_or_else(|| fail("unregistered store"))?;
                attachment.constrain_to(ceiling)?;
                self.narrowed
                    .insert(attachment.store.clone(), attachment.clone());
                self.selected = attachment;
                json!({"selected":self.selected})
            }
            MemoryRequest::Head => json!({"head":self.store().head()?}),
            MemoryRequest::Lookup { layers, query } => self.lookup_record(&layers, &query, time)?,
            MemoryRequest::List { offset, limit } => page(
                self.store()
                    .list(&self.selected, &self.governance, &self.actor, time)?,
                offset,
                limit,
            )?,
            MemoryRequest::Search {
                literal,
                offset,
                limit,
            } => page(
                self.store().search(
                    &literal,
                    &self.selected,
                    &self.governance,
                    &self.actor,
                    &self.held,
                    time,
                )?,
                offset,
                limit,
            )?,
            MemoryRequest::Inspect { entry } => access(self.store().inspect(
                &entry,
                &self.selected,
                &self.governance,
                &self.actor,
                &self.held,
                time,
            )?)?,
            MemoryRequest::History { entry } => {
                if !self.selected.read || !self.selected.allowed_entries.contains(&entry) {
                    return Err(fail("history outside attachment"));
                }
                let history = access(self.store().history(
                    &entry,
                    &self.governance,
                    &self.actor,
                    time,
                    Some(&self.purge_archive),
                    &self.held,
                )?)?;
                if history["disposition"] != "ready" {
                    return Ok(json!({"history":history}));
                }
                let head = self
                    .store()
                    .head()?
                    .ok_or_else(|| fail("missing history head"))?;
                let snapshot = self.store().backend().knowledge_snapshot(&head.digest)?;
                let tombstone = snapshot.tombstones.get(&entry);
                let purge = tombstone
                    .map(|t| {
                        critx_wire::canonical_json_bytes(t).map(|bytes| Digest::from_bytes(&bytes))
                    })
                    .transpose()?;
                json!({"history":history,"tombstone":tombstone,"purge":purge})
            }
            MemoryRequest::Supply { content, digest } => {
                if !self.selected.read {
                    return Err(fail("held bytes require an admitted readable attachment"));
                }
                self.held.supply(
                    &self.governance,
                    &self.actor,
                    &self.selected.store,
                    content.as_bytes(),
                    &digest,
                    time,
                )?;
                json!({"supplied":digest})
            }
            MemoryRequest::Add {
                request,
                expected,
                entry,
                content,
            } => self.mutate(
                &request,
                &expected,
                Change::Add {
                    entry,
                    content: content.map(String::into_bytes),
                },
                time,
            )?,
            MemoryRequest::Revise {
                request,
                expected,
                entry,
                content,
            } => self.mutate(
                &request,
                &expected,
                Change::Revise {
                    entry,
                    content: content.map(String::into_bytes),
                },
                time,
            )?,
            MemoryRequest::Purge {
                request,
                expected,
                entry,
                reason,
                time: purge_time,
            } => self.mutate(
                &request,
                &expected,
                Change::Purge {
                    entry,
                    reason,
                    time: purge_time,
                },
                time,
            )?,
            MemoryRequest::Restore {
                request,
                expected,
                entry,
                purge,
                content,
            } => self.mutate(
                &request,
                &expected,
                Change::Restore {
                    entry,
                    purge,
                    content: content.map(String::into_bytes),
                },
                time,
            )?,
            MemoryRequest::Reconcile { request, binding } => {
                match self.store().reconcile(&request, &binding)? {
                    Readback::Published(receipt) => {
                        json!({"disposition":"published","receipt":receipt})
                    }
                    Readback::NotPublished => json!({"disposition":"not_published"}),
                    Readback::Unavailable => json!({"disposition":"unavailable"}),
                }
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Capture { messages } => {
                let capture = self
                    .archive
                    .capture(&CanonicalCapture::from_messages(&messages)?)?;
                self.invalidate();
                json!({"kind":"raw_normalized_capture","capture":capture})
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::ContextSearch {
                query,
                session,
                limit,
            } => {
                let hits = critx_context::context_search(
                    &self.archive,
                    &critx_context::SearchQuery {
                        query,
                        session,
                        limit: limit.unwrap_or(20),
                    },
                )?;
                let hits = hits
                    .iter()
                    .map(|hit| {
                        let query = critx_context::ExpandQuery::from(hit);
                        LocatedHit {
                            hit,
                            expand: json!({
                                "chunk": query.chunk_or_manifest,
                                "offset": query.offset,
                                "after": query.after,
                                "max_bytes": query.max_bytes
                            }),
                        }
                    })
                    .collect::<Vec<_>>();
                json!({"hits":hits})
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Expand {
                chunk,
                offset,
                before,
                after,
                max_bytes,
            } => {
                let max_bytes = max_bytes.unwrap_or(2048);
                let page = critx_context::context_expand(
                    &self.archive,
                    &critx_context::ExpandQuery {
                        chunk_or_manifest: chunk,
                        offset: offset.unwrap_or(0),
                        before: before.unwrap_or(0),
                        after: after.unwrap_or(max_bytes),
                        max_bytes,
                    },
                )?;
                let capture = self.archive.resolve(&page.manifest)?;
                let mut value = serde_json::to_value(&page)?;
                value.as_object_mut().ok_or_else(|| fail("range response"))?.insert("evidence".into(),json!({"kind":"authenticated_range","manifest":page.manifest,
                    "offset":page.start_byte_offset,"bytes":page.text.len(),
                    "declared_raw_sha256":capture.raw_sha256,"authenticated_chunks":page.authenticated_chunks}));
                value
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::PeekText {
                fold_id,
                offset,
                limit,
                to_file,
            } => {
                let capture = self.archive.resolve(&fold_id)?;
                if let Some(path) = to_file {
                    if !path.is_absolute() {
                        return Err(critx_context::Error::UnsafePath.into());
                    }
                    let file = self.context_path(path)?;
                    let evidence = critx_context::extract_to_file(
                        &self.archive,
                        &capture,
                        offset,
                        limit,
                        &file,
                    )?;
                    json!({"evidence":evidence})
                } else {
                    serde_json::to_value(critx_context::peek_text(
                        &self.archive,
                        &capture,
                        offset,
                        limit,
                    )?)?
                }
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::CapturePi {
                path,
                jsonl,
                mode,
                leaf_id,
            } => self.capture_pi(path, jsonl, mode.as_deref(), leaf_id)?,
            #[cfg(feature = "lcm")]
            MemoryRequest::SummaryDag {
                operation,
                dag_id,
                node_id,
                node,
            } => self.summary(
                &operation,
                dag_id.as_deref(),
                node_id.as_deref(),
                node.map(|n| *n),
            )?,
            #[cfg(feature = "lcm")]
            MemoryRequest::Project {
                messages,
                capacity,
                observed_tokens,
                force,
            } => {
                let before = self.archive.capture_count();
                let projection = critx_context::fold::project_with_usage(
                    &mut self.archive,
                    messages,
                    capacity,
                    force,
                    observed_tokens,
                );
                // Even a refused projection may have published an earlier range.
                if self.archive.capture_count() != before {
                    self.invalidate();
                }
                serde_json::to_value(projection?)?
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Status { cursor, limit } => {
                let prior = cursor
                    .as_ref()
                    .map(|id| {
                        self.cursors
                            .remove(id)
                            .ok_or_else(|| fail("stale status cursor"))
                    })
                    .transpose()?;
                let page = self.archive.status(prior.as_ref(), limit)?;
                let next = if let Some(cursor) = page.next {
                    check_limit(
                        "status",
                        "cursors",
                        self.cursors.len().saturating_add(1),
                        0..=64,
                    )?;
                    let id = fresh()?;
                    self.cursors.insert(id.clone(), cursor);
                    Some(id)
                } else {
                    None
                };
                json!({"binding":page.binding,"captures":page.captures,"cursor":next,"cursor_process_local":true,"total_captures":page.total_captures,"whole_archive_verified":false})
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Checkpoint { resume, limit } => {
                let (captures, next) = self.archive.checkpoint(resume.as_deref(), limit)?;
                json!({
                    "binding": self.archive.binding(),
                    "captures": captures,
                    "next_checkpoint": next,
                    "whole_archive_verified": false
                })
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Range {
                capture,
                offset,
                limit,
            } => {
                let page = self.archive.read_range(&capture, offset, limit)?;
                json!({"bytes":page.bytes,"next_offset":page.next_offset,"evidence":{"kind":"authenticated_range","manifest":page.evidence.manifest,"offset":page.evidence.offset,"bytes":page.evidence.bytes,"declared_raw_sha256":page.evidence.declared_raw_sha256,"authenticated_chunks":page.evidence.authenticated_chunks}})
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::VerifySource { capture } => {
                let state = self.archive.begin_source_verification(&capture)?;
                self.start_verification(Verification::Source(state))?
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::VerifyArchive => {
                let state = self.archive.begin_archive_verification()?;
                self.start_verification(Verification::Archive(state))?
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::VerifyStep { handle, units } => {
                let state = self
                    .verification
                    .get_mut(&handle)
                    .ok_or_else(|| fail("stale process-local verification handle"))?;
                let (value, complete) = match state {
                    Verification::Source(state) => {
                        let progress = self.archive.verify_source_step(state, units)?;
                        let evidence=progress.complete.map(|e|json!({"kind":"whole_source","capture":e.capture(),"binding":e.binding_id(),"checked_bytes":e.checked_bytes()}));
                        (
                            json!({"handle":handle,"checked_bytes":progress.checked_bytes,"evidence":evidence}),
                            evidence.is_some(),
                        )
                    }
                    Verification::Archive(state) => {
                        let progress = self.archive.verify_archive_step(state, units)?;
                        let evidence=progress.complete.map(|e|json!({"kind":"whole_archive","binding":e.binding_id(),"captures":e.captures(),"checked_bytes":e.checked_bytes()}));
                        (
                            json!({"handle":handle,"checked_bytes":progress.checked_bytes,"evidence":evidence}),
                            evidence.is_some(),
                        )
                    }
                };
                if complete {
                    self.verification.remove(&handle);
                }
                value
            }
            #[cfg(feature = "lcm")]
            MemoryRequest::Cancel { handle } => {
                let removed = self.verification.remove(&handle).is_some()
                    || self.cursors.remove(&handle).is_some();
                #[cfg(feature = "redb-store")]
                let removed = self.catalogs.remove(&handle).is_some() || removed;
                if !removed {
                    return Err(fail("unknown handle"));
                }
                json!({"cancelled":true})
            }
            #[cfg(all(feature = "lcm", feature = "redb-store"))]
            MemoryRequest::CatalogBegin => {
                check_limit(
                    "catalog",
                    "handles",
                    self.catalogs.len().saturating_add(1),
                    0..=4,
                )?;
                let state = self.archive.begin_catalog_rebuild()?;
                let handle = fresh()?;
                self.catalogs.insert(handle.clone(), state);
                json!({"handle":handle,"kind":"catalog_metadata_only"})
            }
            #[cfg(all(feature = "lcm", feature = "redb-store"))]
            MemoryRequest::CatalogStep { handle, limit } => {
                let state = self
                    .catalogs
                    .get_mut(&handle)
                    .ok_or_else(|| fail("stale catalog handle"))?;
                let complete = self.archive.rebuild_catalog_step(state, limit)?;
                if complete {
                    self.catalogs.remove(&handle);
                }
                json!({"handle":handle,"complete":complete,"whole_archive_verified":false})
            }
        };
        bounded_json(&value, "response", MAX_RESPONSE_BYTES)?;
        Ok(value)
    }
    #[cfg(feature = "lcm")]
    fn start_verification(&mut self, state: Verification) -> Result<Value> {
        check_limit(
            "verification",
            "handles",
            self.verification.len().saturating_add(1),
            0..=16,
        )?;
        let handle = fresh()?;
        self.verification.insert(handle.clone(), state);
        Ok(json!({"handle":handle,"process_local":true,"evidence":null}))
    }
}
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct LookupRefusal(pub(crate) Value);

#[cfg(test)]
#[test]
fn lookup_cannot_replace_a_resident_pin_or_select_unregistered_assets() -> Result<()> {
    use critx_state::records::AttachmentMode;
    use std::os::unix::fs::PermissionsExt;
    let private = tempfile::tempdir()?;
    std::fs::set_permissions(private.path(), std::fs::Permissions::from_mode(0o700))?;
    let mut attachment = Attachment {
        store: "domain".into(),
        owner: format!("local-uid-{}", rustix::process::geteuid().as_raw()),
        mode: AttachmentMode::Live,
        required: true,
        allowed_entries: ["sample".into()].into(),
        read: true,
        write: false,
        disclose: false,
    };
    let mut service = MemoryService::open(MemoryOptions {
        root: private.path().join("flight"),
        mission: "flight".into(),
        session: "session".into(),
        create: true,
        backend: BackendKind::File,
        native_admission: true,
        protected: false,
        stores: vec![attachment.clone()],
    })?;
    let head = service.store().head()?.ok_or("missing initial head")?;
    attachment.mode = AttachmentMode::Pinned {
        snapshot: head.digest.clone(),
    };
    service.dispatch(MemoryRequest::Attach { attachment })?;
    let request = |layer: Value| {
        json!({
            "action":"lookup","layers":[layer],"query":{"kind":"inspect","entry":"sample"}
        })
        .to_string()
    };
    for invalid in [
        json!({"store":"domain","pin":Digest::from_bytes(b"other")}),
        json!({"store":"team"}),
    ] {
        let Err(error) = service.dispatch_bytes(request(invalid)) else {
            return Err("unadmitted layer returned a result".into());
        };
        let refusal = error.downcast::<LookupRefusal>()?;
        assert_eq!(
            refusal.0.pointer("/error/code"),
            Some(&json!("lookup_failed"))
        );
    }
    let empty = service.dispatch_bytes(request(json!({"store":"domain"})))?;
    assert_eq!(
        empty.pointer("/layers/0/mode/snapshot"),
        Some(&json!(head.digest))
    );
    assert_eq!(
        empty.pointer("/layers/0/disposition"),
        Some(&json!("empty"))
    );
    assert_eq!(empty.get("held"), Some(&json!(false)));
    Ok(())
}

fn publication(value: Publication) -> Value {
    match value {
        Publication::Published(receipt) => json!({"disposition":"published","receipt":receipt}),
        Publication::Replayed(receipt) => json!({"disposition":"replayed","receipt":receipt}),
        Publication::Uncertain { request, binding } => {
            json!({"disposition":"uncertain","request":request,"binding":binding})
        }
    }
}
fn access<T: Serialize>(value: Access<T>) -> Result<Value> {
    Ok(match value {
        Access::Ready(value) => json!({"disposition":"ready","value":value}),
        Access::Denied => json!({"disposition":"denied"}),
        Access::Unavailable => json!({"disposition":"unavailable"}),
        Access::Stale => json!({"disposition":"stale"}),
        Access::Unindexed => json!({"disposition":"unindexed"}),
        Access::Empty => json!({"disposition":"empty"}),
    })
}
fn page(value: Access<Vec<Entry>>, offset: usize, limit: usize) -> Result<Value> {
    if limit == 0 || limit > 200 {
        return Err(fail("page limit 1..=200"));
    }
    match value {
        Access::Ready(entries) => {
            if offset > entries.len() {
                return Err(fail("page offset"));
            }
            let end = offset.saturating_add(limit).min(entries.len());
            Ok(
                json!({"disposition":"ready","entries":&entries[offset..end],"next_offset":(end<entries.len()).then_some(end)}),
            )
        }
        other => access(other),
    }
}
fn bounded_json(value: &impl Serialize, resource: &'static str, maximum: usize) -> Result<()> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or(std::io::ErrorKind::FileTooLarge)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    match serde_json::to_writer(Counter(maximum), value) {
        Ok(()) => Ok(()),
        Err(error) if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) => {
            // Serialization stops at the first byte outside the budget.
            Err(critx_context::Error::Budget(critx_context::LimitDetails {
                resource,
                budget: "bytes",
                observed: maximum.saturating_add(1),
                ceiling: maximum,
            })
            .into())
        }
        Err(error) => Err(error.into()),
    }
}
