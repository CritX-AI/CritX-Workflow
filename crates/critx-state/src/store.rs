//! One authoritative backend per logical store; retries retain their request identity.
use crate::records::{
    self as state, Head, KnowledgeSnapshot, Mission, RECEIPT_SCHEMA_ID, Receipt, Record,
};
use crate::{
    Error, Result,
    governance::{Capability, Governance},
};
use critx_wire::{Digest, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

cfg_select! {
    windows => { pub(crate) mod windows; use windows as platform; }
    _ => { mod posix; use posix as platform; }
}

/// Publish complete bytes under the selected platform's namespace and sync rules.
trait FilePublication {
    fn write_once(store: &FileStore, path: &Path, bytes: &[u8]) -> Result<()>;
    fn replace(stage: &Path, destination: &Path) -> std::io::Result<()>;

    // A failed no-clobber persist returns the still-owned stage for the next attempt.
    #[cfg(any(windows, test))]
    fn retry<S, T>(
        mut state: S,
        moving: bool,
        mut operation: impl FnMut(S) -> std::result::Result<T, (std::io::Error, S)>,
        mut wait: impl FnMut(),
    ) -> std::io::Result<T> {
        let mut remaining = 8;
        loop {
            match operation(state) {
                Ok(result) => return Ok(result),
                Err((e, next))
                    if remaining > 0
                        && (matches!(e.raw_os_error(), Some(32 | 33))
                            || (moving && e.raw_os_error() == Some(5))) =>
                {
                    remaining -= 1;
                    wait();
                    state = next;
                }
                Err((e, _)) => return Err(e),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StoreKind {
    Mission,
    Knowledge,
    Review,
    ReviewModel,
    Execution,
    #[cfg(feature = "files-receiver-state")]
    Progress,
}
#[cfg(any(feature = "redb-store", feature = "sqlite-store", feature = "pg-store"))]
pub(crate) fn require_database_kind(kind: StoreKind) -> Result<()> {
    #[cfg(feature = "files-receiver-state")]
    if kind == StoreKind::Progress {
        return Err(Error::Invalid(
            "progress receiver state requires protected file custody",
        ));
    }
    let _ = kind;
    Ok(())
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
    pub format: String,
    pub store: String,
    pub kind: StoreKind,
    pub head: Option<Head>,
    pub receipt: Option<Receipt>,
    pub receipt_root: Option<Digest>,
    pub owners: BTreeSet<String>,
    pub policy_generation: u64,
    pub policy_mission: Option<String>,
    pub policy_binding: Option<Digest>,
}
impl Record for Catalog {
    fn validate(&self) -> state::Result<()> {
        state::id(&self.store)?;
        let expected = if self.kind == StoreKind::Execution {
            "critx-execution-head/2"
        } else {
            "critx-state-head/2"
        };
        if self.format != expected {
            return Err(state::StateError::Invalid("catalog format"));
        }
        if let Some(mission) = &self.policy_mission {
            state::id(mission)?;
        }
        if self.head.is_some() != self.policy_mission.is_some()
            || self.head.is_some() != self.policy_binding.is_some()
        {
            return Err(state::StateError::Invalid("catalog mission binding"));
        }
        for o in &self.owners {
            state::id(o)?;
        }
        if self.head.is_some() && self.owners.is_empty() {
            return Err(state::StateError::Invalid("manifest requires owners"));
        }
        if self.head.is_some() != self.receipt.is_some() {
            return Err(state::StateError::Invalid("head missing receipt"));
        }
        if let Some(r) = &self.receipt {
            r.validate()?;
            if r.store != self.store || Some(&r.head) != self.head.as_ref() {
                return Err(state::StateError::Invalid("catalog receipt identity"));
            }
        }
        Ok(())
    }
}
#[derive(Debug)]
pub struct CommitRequest<'a> {
    pub(crate) request: &'a str,
    pub(crate) expected: Option<&'a Head>,
    pub(crate) bytes: &'a [u8],
    /// Native capability is checked again at transaction admission.
    pub(crate) authorization: &'a Capability,
    pub(crate) governance: &'a Governance,
    pub(crate) now: u64,
    admission: StoreKind,
    validity: Option<(u64, u64)>,
}
impl<'a> CommitRequest<'a> {
    /// Mission bytes must equal the already admitted native reducer state.
    pub fn mission(
        request: &'a str,
        expected: Option<&'a Head>,
        bytes: &'a [u8],
        authorization: &'a Capability,
        governance: &'a Governance,
        now: u64,
    ) -> Self {
        Self {
            request,
            expected,
            bytes,
            authorization,
            governance,
            now,
            admission: StoreKind::Mission,
            validity: None,
        }
    }
}
/// Sealed native mutation; callers may inspect bytes but cannot change its subject.
/// Use the same object/request on file/redb/SQLite/PG retries, never a new identity.
#[derive(Debug)]
pub struct PreparedCommit {
    kind: StoreKind,
    request: String,
    expected: Option<Head>,
    bytes: Vec<u8>,
    authorization: Capability,
    validity: Option<(u64, u64)>,
}
impl PreparedCommit {
    pub(crate) fn new(
        kind: StoreKind,
        request: &str,
        expected: Option<&Head>,
        bytes: Vec<u8>,
        authorization: Capability,
    ) -> Self {
        Self {
            kind,
            request: request.into(),
            expected: expected.cloned(),
            bytes,
            authorization,
            validity: None,
        }
    }
    pub(crate) fn with_validity(mut self, not_before: u64, expires: u64) -> Self {
        self.validity = Some((not_before, expires));
        self
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn request<'a>(&'a self, governance: &'a Governance, now: u64) -> CommitRequest<'a> {
        CommitRequest {
            request: &self.request,
            expected: self.expected.as_ref(),
            bytes: &self.bytes,
            authorization: &self.authorization,
            governance,
            now,
            admission: self.kind,
            validity: self.validity,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Publication {
    Published(Receipt),
    Replayed(Receipt),
    /// Publication may have happened. Reconcile this request; never mint a new ID.
    Uncertain {
        request: String,
        binding: Digest,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readback {
    Published(Receipt),
    NotPublished,
    Unavailable,
}
pub trait StateStore {
    fn head(&self) -> Result<Option<Head>>;
    fn read(&self, head: &Head) -> Result<Vec<u8>>;
    fn commit(&mut self, request: CommitRequest<'_>) -> Result<Publication>;
    fn reconcile(&self, request: &str, binding: &Digest) -> Result<Readback>;
}

pub(crate) fn new_catalog(store: &str, kind: StoreKind) -> Result<Catalog> {
    state::id(store)?;
    Ok(Catalog {
        format: if kind == StoreKind::Execution {
            "critx-execution-head/2"
        } else {
            "critx-state-head/2"
        }
        .into(),
        store: store.into(),
        kind,
        head: None,
        receipt: None,
        receipt_root: None,
        owners: BTreeSet::new(),
        policy_generation: 0,
        policy_mission: None,
        policy_binding: None,
    })
}
pub(crate) fn validate_payload(
    kind: StoreKind,
    store: &str,
    revision: u64,
    bytes: &[u8],
) -> Result<()> {
    match kind {
        StoreKind::Mission => {
            let m: Mission = state::decode(bytes)?;
            if m.id != store || m.revision != revision {
                return Err(Error::Invalid("mission identity/revision"));
            }
            if m.team && !cfg!(feature = "multi-user") {
                return Err(state::StateError::RequiresMultiUser.into());
            }
            if !m.principals.values().any(|p| {
                p.active
                    && p.kind == state::PrincipalKind::Human
                    && m.memberships.get(&p.id).is_some_and(|v| {
                        !v.validity.revoked
                            && v.validity.expires == u64::MAX
                            && v.roles.contains("owner")
                    })
            }) {
                return Err(Error::Invalid("last human owner"));
            }
        }
        StoreKind::Knowledge => {
            let k: KnowledgeSnapshot = state::decode(bytes)?;
            if k.store != store || k.revision != revision {
                return Err(Error::Invalid("knowledge identity/revision"));
            }
        }
        StoreKind::Review => {
            let s: state::ReviewState = state::decode(bytes)?;
            if s.id != store || s.revision != revision {
                return Err(Error::Invalid("review state identity/revision"));
            }
        }
        StoreKind::ReviewModel => {
            let snapshot = crate::review::coupling::decode(bytes)?;
            if snapshot.id != store || snapshot.revision != revision {
                return Err(Error::Invalid("review model identity/revision"));
            }
        }
        StoreKind::Execution => {
            let snapshot: crate::ledger::LedgerSnapshot = state::decode(bytes)?;
            if snapshot.store != store || snapshot.revision != revision {
                return Err(Error::Invalid("execution ledger identity/revision"));
            }
        }
        #[cfg(feature = "files-receiver-state")]
        StoreKind::Progress => {
            let snapshot = crate::progress::decode_receiver_state(bytes)
                .map_err(|_| Error::Invalid("progress receiver state"))?;
            if snapshot.store != store || snapshot.revision != revision {
                return Err(Error::Invalid("progress receiver identity/revision"));
            }
        }
    }
    Ok(())
}
pub(crate) fn request_binding(
    store: &str,
    kind: StoreKind,
    r: &CommitRequest<'_>,
) -> Result<Digest> {
    if r.admission != kind {
        return Err(Error::Denied);
    }
    if r.validity
        .is_some_and(|(start, end)| r.now < start || r.now >= end)
    {
        return Err(Error::Denied);
    }
    state::id(r.request)?;
    r.governance
        .recheck(r.authorization, r.authorization.scope(), r.now)?;
    let scope = r.authorization.scope();
    let allowed = match kind {
        StoreKind::Mission => scope.action == state::Action::Govern,
        StoreKind::Knowledge => matches!(
            scope.action,
            state::Action::Curate
                | state::Action::Purge
                | state::Action::Restore
                | state::Action::Govern
        ),
        StoreKind::Review | StoreKind::ReviewModel => scope.action == state::Action::Review,
        StoreKind::Execution => matches!(
            scope.action,
            state::Action::Govern
                | state::Action::RequestExecution
                | state::Action::ExternalOperation
                | state::Action::Review
        ),
        #[cfg(feature = "files-receiver-state")]
        StoreKind::Progress => scope.action == state::Action::Review,
    };
    if !allowed || scope.resource != store {
        return Err(Error::Denied);
    }
    Ok(Digest::from_bytes(&canonical_json_bytes(&(
        store,
        kind,
        r.request,
        r.expected,
        Digest::from_bytes(r.bytes),
        r.authorization.binding(),
    ))?))
}
pub(crate) fn prepare(
    c: &Catalog,
    r: &CommitRequest<'_>,
    prior: Option<Receipt>,
) -> Result<std::result::Result<(Catalog, Receipt), Receipt>> {
    let binding = request_binding(&c.store, c.kind, r)?;
    if c.policy_mission
        .as_deref()
        .is_some_and(|mission| mission != r.governance.mission().id)
    {
        return Err(Error::Denied);
    }
    if let Some(old) = prior {
        if old.request != r.request || old.store != c.store || old.binding != binding {
            return Err(Error::RequestConflict);
        }
        return Ok(Err(old));
    }
    if c.head.as_ref() != r.expected {
        return Err(Error::StaleHead);
    }
    let revision = c.head.as_ref().map_or(Ok(1), |h| {
        h.revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision overflow"))
    })?;
    validate_payload(c.kind, &c.store, revision, r.bytes)?;
    if c.kind == StoreKind::Mission {
        let m: Mission = state::decode(r.bytes)?;
        m.validate_at(r.now, cfg!(feature = "multi-user"))?;
        if &m != r.governance.mission() {
            return Err(Error::Invalid(
                "mission commit must be exact native reducer state",
            ));
        }
    }
    if c.kind == StoreKind::Knowledge {
        let snapshot: KnowledgeSnapshot = state::decode(r.bytes)?;
        if snapshot.mission != r.governance.mission().id {
            return Err(Error::Denied);
        }
    }
    if c.kind == StoreKind::ReviewModel {
        let snapshot = crate::review::coupling::decode(r.bytes)?;
        if snapshot.parent.as_ref() != r.expected.map(|head| &head.digest) {
            return Err(Error::Invalid("review model parent"));
        }
    }
    if c.kind == StoreKind::Execution {
        let snapshot: crate::ledger::LedgerSnapshot = state::decode(r.bytes)?;
        if snapshot.mission != r.governance.mission().id
            || snapshot.parent.as_ref() != r.expected.map(|head| &head.digest)
        {
            return Err(Error::Denied);
        }
    }
    #[cfg(feature = "files-receiver-state")]
    if c.kind == StoreKind::Progress {
        let snapshot = crate::progress::decode_receiver_state(r.bytes)
            .map_err(|_| Error::Invalid("progress receiver state"))?;
        if snapshot.mission != r.governance.mission().id
            || snapshot.parent.as_ref() != r.expected.map(|h| &h.digest)
            || snapshot.policy_generation != r.governance.mission().policy_generation
            || snapshot.policy_binding != state::binding(r.governance.mission())?
            || snapshot.owners
                != r.governance
                    .mission()
                    .owners(r.now)
                    .map(|p| p.id.clone())
                    .collect()
        {
            return Err(Error::Denied);
        }
    }
    let head = Head {
        revision,
        digest: Digest::from_bytes(r.bytes),
    };
    let receipt = Receipt {
        format: RECEIPT_SCHEMA_ID.into(),
        store: c.store.clone(),
        request: r.request.into(),
        binding,
        previous: c.head.clone(),
        head: head.clone(),
    };
    let mut next = c.clone();
    next.head = Some(head);
    next.receipt = Some(receipt.clone());
    next.owners = r
        .governance
        .mission()
        .owners(r.now)
        .map(|p| p.id.clone())
        .collect();
    next.policy_generation = r.governance.mission().policy_generation;
    next.policy_mission = Some(r.governance.mission().id.clone());
    next.policy_binding = Some(state::binding(r.governance.mission())?);
    Ok(Ok((next, receipt)))
}

/// Immutable compressed radix tree. Branch positions strictly increase, so even
/// a long-lived store needs at most 256 branch reads for one request identity.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case", deny_unknown_fields)]
enum ReceiptNode {
    Leaf {
        receipt: Receipt,
    },
    Branch {
        bit: u16,
        left: Digest,
        right: Digest,
    },
}
impl Record for ReceiptNode {
    fn validate(&self) -> state::Result<()> {
        match self {
            Self::Leaf { receipt } => receipt.validate(),
            Self::Branch { bit, left, right } if *bit < 256 && left != right => Ok(()),
            Self::Branch { .. } => Err(state::StateError::Invalid("receipt index branch")),
        }
    }
}
fn key_bit(key: &Digest, bit: u16) -> bool {
    let byte = hex(key).as_bytes()[usize::from(bit / 4)];
    let nibble = match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => unreachable!("validated digest"),
    };
    nibble & (1 << (3 - bit % 4)) != 0
}

pub(crate) fn read_object(root: &Path, name: &str, max: usize) -> Result<Vec<u8>> {
    let path = platform::object_path(root, name)?;
    let f = platform::read_file(&path)?;
    let length = f.metadata()?.len();
    if length > max as u64 {
        return Err(Error::Invalid("stored object bound"));
    }
    let mut bytes = Vec::with_capacity(
        usize::try_from(length).map_err(|_| Error::Invalid("stored object address bound"))?,
    );
    f.take((max as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(Error::Invalid("stored object bound"));
    }
    Ok(bytes)
}

/// Local cooperating writers only. Root is selected by the host, never artifact JSON.
#[derive(Debug)]
pub struct FileStore {
    root: PathBuf,
    store: String,
    kind: StoreKind,
}
impl FileStore {
    pub fn open(root: impl AsRef<Path>, store: &str, kind: StoreKind) -> Result<Self> {
        let result = Self::open_objects(root, store, kind)?;
        let _lock = result.lock()?;
        if result.path(".native/catalog.json")?.try_exists()? {
            result.catalog()?;
        } else {
            if result.path("store.json")?.try_exists()? {
                return Err(Error::Invalid(
                    "Git manifest has no native admission anchor; explicit reviewed import required",
                ));
            }
            result.atomic_catalog(&new_catalog(store, kind)?, "initialize")?;
        }
        Ok(result)
    }
    /// Immutable asset custody only. This never creates or selects a file catalog.
    /// A separately selected state backend owns the head and receipt history.
    pub fn open_objects(root: impl AsRef<Path>, store: &str, kind: StoreKind) -> Result<Self> {
        state::id(store)?;
        let root = platform::open_root(root.as_ref())?;
        let result = Self {
            root,
            store: store.into(),
            kind,
        };
        fs::create_dir_all(result.path(".native")?)?;
        result.put_immutable(".native/.gitignore", b"*\n")?;
        Ok(result)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub(crate) fn store_id(&self) -> &str {
        &self.store
    }
    fn index_node(&self, digest: &Digest) -> Result<ReceiptNode> {
        Ok(state::decode(&self.get_immutable(
            &format!("receipt-index/{}/{}.json", &hex(digest)[..2], hex(digest)),
            digest,
        )?)?)
    }
    fn put_index_node(&self, node: &ReceiptNode) -> Result<Digest> {
        let bytes = state::encode(node)?;
        let digest = Digest::from_bytes(&bytes);
        self.put_immutable(
            &format!("receipt-index/{}/{}.json", &hex(&digest)[..2], hex(&digest)),
            &bytes,
        )
    }
    fn index_lookup(&self, root: Option<&Digest>, request: &str) -> Result<Option<Receipt>> {
        let Some(root) = root else { return Ok(None) };
        let key = Digest::from_bytes(request.as_bytes());
        let mut cursor = root.clone();
        let mut minimum = 0;
        loop {
            match self.index_node(&cursor)? {
                ReceiptNode::Leaf { receipt } => {
                    if receipt.store != self.store {
                        return Err(Error::Invalid("receipt index store"));
                    }
                    return Ok((receipt.request == request).then_some(receipt));
                }
                ReceiptNode::Branch { bit, left, right } => {
                    if bit < minimum {
                        return Err(Error::Invalid("receipt index order"));
                    }
                    minimum = bit + 1;
                    cursor = if key_bit(&key, bit) { right } else { left };
                }
            }
        }
    }
    fn index_insert(&self, root: Option<&Digest>, receipt: &Receipt) -> Result<Digest> {
        let leaf = self.put_index_node(&ReceiptNode::Leaf {
            receipt: receipt.clone(),
        })?;
        let Some(root) = root else { return Ok(leaf) };
        let key = Digest::from_bytes(receipt.request.as_bytes());
        let mut cursor = root.clone();
        let mut path = Vec::new();
        let other = loop {
            match self.index_node(&cursor)? {
                ReceiptNode::Leaf { receipt } => {
                    break Digest::from_bytes(receipt.request.as_bytes());
                }
                ReceiptNode::Branch { bit, left, right } => {
                    if path.last().is_some_and(|(prior, _, _)| *prior >= bit) {
                        return Err(Error::Invalid("receipt index order"));
                    }
                    cursor = if key_bit(&key, bit) {
                        right.clone()
                    } else {
                        left.clone()
                    };
                    path.push((bit, left, right));
                }
            }
        };
        let split = (0..256)
            .find(|bit| key_bit(&key, *bit) != key_bit(&other, *bit))
            .ok_or(Error::Invalid("receipt request hash collision"))?;
        while path.last().is_some_and(|(bit, _, _)| *bit >= split) {
            path.pop();
        }
        let subtree = if let Some((bit, left, right)) = path.last() {
            if key_bit(&key, *bit) {
                right.clone()
            } else {
                left.clone()
            }
        } else {
            root.clone()
        };
        let (left, right) = if key_bit(&key, split) {
            (subtree, leaf)
        } else {
            (leaf, subtree)
        };
        let mut result = self.put_index_node(&ReceiptNode::Branch {
            bit: split,
            left,
            right,
        })?;
        for (bit, mut left, mut right) in path.into_iter().rev() {
            if key_bit(&key, bit) {
                right = result
            } else {
                left = result
            }
            result = self.put_index_node(&ReceiptNode::Branch { bit, left, right })?;
        }
        Ok(result)
    }
    /// Native host metadata access; this does not construct a request capability.
    pub(crate) fn request_receipt(&self, request: &str) -> Result<Option<Receipt>> {
        state::id(request)?;
        self.index_lookup(self.catalog()?.receipt_root.as_ref(), request)
    }
    /// Total retained immutable receipts; execution uses this for its explicit
    /// bounded lifecycle. General state publication imposes no lifetime cap.
    #[cfg(feature = "files-execution-ledger")]
    pub(crate) fn request_count(&self) -> Result<usize> {
        usize::try_from(self.catalog()?.head.map_or(0, |h| h.revision))
            .map_err(|_| Error::Capacity("receipt count address bound"))
    }
    fn lock(&self) -> Result<WriterLock> {
        let path = self.path(".native/writer-lock")?;
        let file = platform::create_lock(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::WriterBusy(path.clone())
            } else {
                Error::Io(e)
            }
        })?;
        Ok(WriterLock { path, _file: file })
    }
    /// Reject links in every existing component. Cooperating writers must not mutate links.
    pub(crate) fn path(&self, relative: &str) -> Result<PathBuf> {
        platform::object_path(&self.root, relative)
    }
    fn catalog(&self) -> Result<Catalog> {
        let c: Catalog =
            state::decode(&self.read_relative(".native/catalog.json", state::MAX_RECORD_BYTES)?)?;
        if c.store != self.store || c.kind != self.kind {
            return Err(Error::Invalid("store binding"));
        }
        if let Some(h) = &c.head {
            self.read(h)?;
        }
        if c.head.is_some() != c.receipt_root.is_some() {
            return Err(Error::Invalid("file receipt index root"));
        }
        if let Some(receipt) = &c.receipt
            && self
                .index_lookup(c.receipt_root.as_ref(), &receipt.request)?
                .as_ref()
                != Some(receipt)
        {
            return Err(Error::Invalid("file head receipt index binding"));
        }
        Ok(c)
    }
    fn atomic_catalog(&self, c: &Catalog, request: &str) -> Result<()> {
        let bytes = state::encode(c)?;
        let pending = self.path(&format!(".native/head-{request}.pending"))?;
        self.replace(&pending, ".native/catalog.json", &bytes, "catalog")?;
        self.publish_manifest(c)
    }
    fn manifest_bytes(&self, c: &Catalog) -> Result<Vec<u8>> {
        let (format, schema) = match c.kind {
            StoreKind::Mission => ("critx-state-store/2", state::StateRecordKind::Mission),
            StoreKind::Knowledge => ("critx-state-store/2", state::StateRecordKind::Knowledge),
            StoreKind::Review => ("critx-state-store/2", state::StateRecordKind::Review),
            StoreKind::ReviewModel => {
                return self.bound_manifest_bytes(
                    c,
                    "critx-state-store/2",
                    critx_wire::SchemaBinding {
                        id: crate::review::coupling::FORMAT.into(),
                        sha256: critx_wire::sha256_hex(crate::review::coupling::SCHEMA),
                    },
                );
            }
            StoreKind::Execution => ("critx-execution-store/2", state::StateRecordKind::Execution),
            #[cfg(feature = "files-receiver-state")]
            StoreKind::Progress => {
                return self.bound_manifest_bytes(
                    c,
                    crate::progress::STORE_FORMAT,
                    crate::progress::ProgressRecordKind::ReceiverState.schema_binding(),
                );
            }
        };
        self.bound_manifest_bytes(
            c,
            format,
            critx_wire::SchemaBinding {
                id: schema.id().into(),
                sha256: schema.sha256(),
            },
        )
    }
    fn bound_manifest_bytes(
        &self,
        c: &Catalog,
        format: &str,
        schema: critx_wire::SchemaBinding,
    ) -> Result<Vec<u8>> {
        Ok(state::encode(&state::StoreManifest {
            format: format.into(),
            store: c.store.clone(),
            owners: c.owners.clone(),
            policy: state::StorePolicyBinding {
                generation: c.policy_generation,
                mission: c.policy_mission.clone(),
                mission_state: c.policy_binding.clone(),
            },
            schema,
            active_snapshot: c.head.clone(),
            manifest: c.head.as_ref().map(|h| h.digest.clone()),
        })?)
    }
    fn publish_manifest(&self, c: &Catalog) -> Result<()> {
        let bytes = self.manifest_bytes(c)?;
        self.replace(
            &self.path(".native/manifest.pending")?,
            "store.json",
            &bytes,
            "manifest",
        )
    }
    fn replace(&self, stage: &Path, name: &str, bytes: &[u8], part: &str) -> Result<()> {
        let mut f = platform::open_stage(stage)?;
        checkpoint(part, "created");
        f.write_all(bytes)?;
        checkpoint(part, "written");
        f.sync_all()?;
        checkpoint(part, "flushed");
        drop(f);
        platform::Native::replace(stage, &self.path(name)?)?;
        checkpoint(part, "published");
        Ok(())
    }
    /// A Git merge is a proposal, never the native authority for active retrieval.
    pub fn manifest_is_current(&self) -> Result<bool> {
        let c = self.catalog()?;
        Ok(
            self.read_relative("store.json", state::MAX_RECORD_BYTES)?
                == self.manifest_bytes(&c)?,
        )
    }
    /// Reconcile a stale derived manifest from the same committed native head.
    pub fn repair_manifest(&mut self) -> Result<()> {
        let _lock = self.lock()?;
        let c = self.catalog()?;
        self.publish_manifest(&c)
    }
    pub(crate) fn read_relative(&self, name: &str, max: usize) -> Result<Vec<u8>> {
        read_object(&self.root, name, max)
    }
    fn object_limit(&self, name: &str) -> usize {
        if self.kind == StoreKind::ReviewModel && name.starts_with("snapshots/") {
            crate::review::coupling::MAX_SNAPSHOT_BYTES
        } else {
            state::MAX_RECORD_BYTES
        }
    }
    /// Immutable content is staged and read back before any reference is published.
    pub fn put_immutable(&self, name: &str, bytes: &[u8]) -> Result<Digest> {
        self.put_immutable_bounded(name, bytes, self.object_limit(name))?;
        Ok(Digest::from_bytes(bytes))
    }
    pub(crate) fn put_immutable_bounded(
        &self,
        name: &str,
        bytes: &[u8],
        maximum: usize,
    ) -> Result<()> {
        if bytes.len() > maximum {
            return Err(Error::Invalid("object bound"));
        }
        let path = self.path(name)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        platform::Native::write_once(self, &path, bytes)?;
        let held = self.read_relative(name, maximum)?;
        if held != bytes {
            return Err(Error::Invalid(
                "immutable object collision or incomplete prior write",
            ));
        }
        #[cfg(not(windows))]
        let mut ancestor = path.parent();
        #[cfg(not(windows))]
        while let Some(parent) = ancestor {
            File::open(parent)?.sync_all()?;
            if parent == self.root {
                break;
            }
            ancestor = parent.parent();
        }
        Ok(())
    }
    pub fn get_immutable(&self, name: &str, digest: &Digest) -> Result<Vec<u8>> {
        let bytes = self.read_relative(name, self.object_limit(name))?;
        if Digest::from_bytes(&bytes) != *digest {
            return Err(Error::Invalid("object digest mismatch"));
        }
        Ok(bytes)
    }
    /// Execution evidence has an independent byte budget from state records.
    /// Keep its namespace fixed and compare readback incrementally.
    #[cfg(feature = "files-execution-ledger")]
    pub(crate) fn put_execution_object(&self, digest: &Digest, bytes: &[u8]) -> Result<()> {
        if self.kind != StoreKind::Execution
            || bytes.len() > 512 * 1024 * 1024
            || Digest::from_bytes(bytes) != *digest
        {
            return Err(Error::Invalid("execution object identity/bound"));
        }
        let name = format!("execution-objects/{}", hex(digest));
        let path = self.path(&name)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        platform::Native::write_once(self, &path, bytes)?;
        let mut held = platform::read_file(&path)?;
        if held.metadata()?.len() != bytes.len() as u64 {
            return Err(Error::Invalid("execution object length/collision"));
        }
        let mut buffer = [0u8; 64 * 1024];
        let mut offset = 0usize;
        loop {
            let read = held.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            let end = offset
                .checked_add(read)
                .ok_or(Error::Invalid("execution object read overflow"))?;
            if bytes.get(offset..end) != Some(&buffer[..read]) {
                return Err(Error::Invalid("execution object readback differs"));
            }
            offset = end;
        }
        if offset != bytes.len() {
            return Err(Error::Invalid("execution object incomplete readback"));
        }
        #[cfg(not(windows))]
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }
    #[cfg(feature = "files-execution-ledger")]
    pub(crate) fn get_execution_object(&self, digest: &Digest) -> Result<Vec<u8>> {
        if self.kind != StoreKind::Execution {
            return Err(Error::Invalid("wrong object store kind"));
        }
        let bytes = self.read_relative(
            &format!("execution-objects/{}", hex(digest)),
            512 * 1024 * 1024,
        )?;
        if Digest::from_bytes(&bytes) != *digest {
            return Err(Error::Invalid("execution object digest"));
        }
        Ok(bytes)
    }
    /// One cooperating-writer transaction over a complete review-model envelope.
    /// The callback runs under the existing native lock. Native authority and the
    /// host's live session policy are checked again immediately before publication.
    /// A None update is a read/reconciliation and cannot acquire mutation authority.
    pub fn review_model_transaction<T>(
        &self,
        authorize: impl FnOnce(
            &mut dyn FnMut(&Capability, &Governance, u64) -> Result<Publication>,
        ) -> Result<Publication>,
        update: impl FnOnce(Option<&serde_json::Value>) -> Result<(Option<serde_json::Value>, T)>,
    ) -> Result<(T, Option<Publication>)> {
        if self.kind != StoreKind::ReviewModel {
            return Err(Error::Denied);
        }
        let _lock = self.lock()?;
        let catalog = self.catalog()?;
        let held = catalog
            .head
            .as_ref()
            .map(|head| crate::review::coupling::decode(&self.read(head)?))
            .transpose()?;
        let (next_payload, value) = update(held.as_ref().map(|s| &s.payload))?;
        let Some(payload) = next_payload else {
            return Ok((value, None));
        };
        let snapshot = crate::review::coupling::Snapshot {
            format: crate::review::coupling::FORMAT.into(),
            id: self.store.clone(),
            revision: catalog.head.as_ref().map_or(Ok(1), |h| {
                h.revision
                    .checked_add(1)
                    .ok_or(Error::Invalid("revision overflow"))
            })?,
            parent: catalog.head.as_ref().map(|h| h.digest.clone()),
            payload,
        };
        let bytes = crate::review::coupling::encode(&snapshot)?;
        let digest = Digest::from_bytes(&bytes);
        let request = format!("model-{}", hex(&digest));
        let mut bytes = Some(bytes);
        let mut publish = |capability: &Capability, governance: &Governance, now: u64| {
            let prepared = PreparedCommit::new(
                StoreKind::ReviewModel,
                &request,
                catalog.head.as_ref(),
                bytes
                    .take()
                    .ok_or(Error::Invalid("publication invoked twice"))?,
                capability.clone(),
            );
            let commit = prepared.request(governance, now);
            let (mut next, receipt) = match prepare(
                &catalog,
                &commit,
                self.index_lookup(catalog.receipt_root.as_ref(), &request)?,
            )? {
                Ok(pair) => pair,
                Err(old) => return Ok(Publication::Replayed(old)),
            };
            self.put_immutable(
                &format!("snapshots/{}.json", hex(&digest)),
                prepared.bytes(),
            )?;
            self.put_immutable(
                &format!("events/{}.json", hex(&state::binding(&receipt)?)),
                &state::encode(&receipt)?,
            )?;
            next.receipt_root = Some(self.index_insert(catalog.receipt_root.as_ref(), &receipt)?);
            governance.recheck(capability, capability.scope(), now)?;
            if self.atomic_catalog(&next, &request).is_err() {
                return Ok(Publication::Uncertain {
                    request: request.clone(),
                    binding: receipt.binding,
                });
            }
            Ok(match self.catalog() {
                Ok(read) if read.receipt.as_ref() == Some(&receipt) => {
                    Publication::Published(receipt)
                }
                _ => Publication::Uncertain {
                    request: request.clone(),
                    binding: receipt.binding,
                },
            })
        };
        Ok((value, Some(authorize(&mut publish)?)))
    }
}
impl StateStore for FileStore {
    fn head(&self) -> Result<Option<Head>> {
        Ok(self.catalog()?.head)
    }
    fn read(&self, head: &Head) -> Result<Vec<u8>> {
        let bytes = self.get_immutable(
            &format!("snapshots/{}.json", hex(&head.digest)),
            &head.digest,
        )?;
        validate_payload(self.kind, &self.store, head.revision, &bytes)?;
        Ok(bytes)
    }
    fn commit(&mut self, r: CommitRequest<'_>) -> Result<Publication> {
        let _lock = self.lock()?;
        checkpoint("writer", "locked");
        let c = self.catalog()?;
        let prior = self.index_lookup(c.receipt_root.as_ref(), r.request)?;
        let (mut next, receipt) = match prepare(&c, &r, prior)? {
            Ok(pair) => pair,
            Err(old) => return Ok(Publication::Replayed(old)),
        };
        self.put_immutable(
            &format!("snapshots/{}.json", hex(&receipt.head.digest)),
            r.bytes,
        )?;
        checkpoint("snapshot", "published");
        self.put_immutable(
            &format!("events/{}.json", hex(&state::binding(&receipt)?)),
            &state::encode(&receipt)?,
        )?;
        checkpoint("event", "published");
        next.receipt_root = Some(self.index_insert(c.receipt_root.as_ref(), &receipt)?);
        checkpoint("index", "published");
        if self.atomic_catalog(&next, r.request).is_err() {
            return Ok(Publication::Uncertain {
                request: r.request.into(),
                binding: receipt.binding,
            });
        }
        // Readback failure cannot be reported as a rejected commit.
        match self.catalog() {
            Ok(read) if read.receipt.as_ref() == Some(&receipt) => {
                checkpoint("catalog", "confirmed");
                Ok(Publication::Published(receipt))
            }
            _ => Ok(Publication::Uncertain {
                request: r.request.into(),
                binding: receipt.binding,
            }),
        }
    }
    fn reconcile(&self, request: &str, binding: &Digest) -> Result<Readback> {
        state::id(request)?;
        match self.request_receipt(request) {
            Ok(Some(r)) if &r.binding == binding => Ok(Readback::Published(r)),
            Ok(Some(_)) => Err(Error::RequestConflict),
            Ok(None) => Ok(Readback::NotPublished),
            Err(_) => Ok(Readback::Unavailable),
        }
    }
}
#[cfg(any(feature = "redb-store", feature = "sqlite-store", feature = "pg-store"))]
pub(crate) fn decode_receipt(bytes: &[u8], store: &str, request: &str) -> Result<Receipt> {
    let receipt: Receipt = state::decode(bytes)?;
    if receipt.store != store || receipt.request != request {
        return Err(Error::Invalid("indexed receipt identity"));
    }
    Ok(receipt)
}
pub(crate) fn hex(d: &Digest) -> &str {
    &d.as_str()[7..]
}
#[derive(Debug)]
struct WriterLock {
    path: PathBuf,
    _file: File,
}
impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = platform::remove_lock(&self.path);
    }
}

// Fault injection exists only in the unit-test executable, never in a shipped library.
#[inline]
fn checkpoint(_part: &str, _phase: &str) {
    #[cfg(test)]
    if let Some(step) = std::env::var_os("CRITX_TEST_STORE_STOP")
        && step == format!("{_part}:{_phase}").as_str()
    {
        std::process::exit(86);
    }
}

#[cfg(test)]
mod publication_tests;
