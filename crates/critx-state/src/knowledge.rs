//! Curated knowledge, not raw LCM capture. No path/URL in a record is opened.
pub use crate::records::ArchiveBundle;
use crate::records::*;
use crate::{
    Error, Result,
    governance::{AuthenticatedPrincipal, Governance},
    store::{FileStore, PreparedCommit, Publication, StateStore, StoreKind, hex},
};
use critx_wire::{Digest, canonical_json_bytes};
use std::collections::BTreeMap;

pub mod lookup;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "disposition", content = "value", rename_all = "snake_case")]
pub enum Access<T> {
    Ready(T),
    Denied,
    Unavailable,
    Stale,
    Unindexed,
    Empty,
}
impl<T> Access<T> {
    pub fn holds_required(&self, required: bool) -> bool {
        required && !matches!(self, Self::Ready(_))
    }
}
/// An explicitly selected archive host; implementations must retain exact bytes.
/// A private external sink is required for restricted originals; no service is discovered.
pub trait ArchiveSink {
    fn preserve(&self, bytes: &[u8], restricted: bool) -> Result<Digest>;
    fn read(&self, digest: &Digest) -> Result<Vec<u8>>;
}
#[derive(Debug)]
pub struct FileArchive<'a> {
    pub files: &'a FileStore,
}
impl ArchiveSink for FileArchive<'_> {
    fn preserve(&self, bytes: &[u8], restricted: bool) -> Result<Digest> {
        if restricted {
            return Err(Error::Unavailable);
        }
        let d = Digest::from_bytes(bytes);
        self.files
            .put_immutable(&format!("archive/{}.json", hex(&d)), bytes)
    }
    fn read(&self, digest: &Digest) -> Result<Vec<u8>> {
        self.files
            .get_immutable(&format!("archive/{}.json", hex(digest)), digest)
    }
}
/// Bytes deliberately supplied by the host after separate access admission.
/// There is no file/URL importer and no serde constructor.
#[derive(Debug, Default)]
pub struct HeldExternal {
    content: BTreeMap<Digest, String>,
}
impl HeldExternal {
    pub fn supply(
        &mut self,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        store: &str,
        bytes: &[u8],
        digest: &Digest,
        now: u64,
    ) -> Result<()> {
        g.authorize(actor, &scope(g, store, Action::ArchiveRead), now)?;
        if bytes.len() > MAX_CONTENT_BYTES
            || self.content.len() >= MAX_ENTITIES
            || Digest::from_bytes(bytes) != *digest
        {
            return Err(Error::Invalid("held external bytes binding/bound"));
        }
        let s = std::str::from_utf8(bytes).map_err(|_| Error::Invalid("knowledge body UTF-8"))?;
        self.content.insert(digest.clone(), s.into());
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub enum Change {
    Add {
        entry: Entry,
        content: Option<Vec<u8>>,
    },
    Revise {
        entry: Entry,
        content: Option<Vec<u8>>,
    },
    Purge {
        entry: String,
        reason: String,
        time: u64,
    },
    Restore {
        entry: Entry,
        purge: Digest,
        content: Option<Vec<u8>>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryDiff {
    pub before: Entry,
    pub after: Entry,
    pub body_changed: bool,
}
/// The selected backend alone supplies current and historical snapshot authority.
pub trait KnowledgeBackend {
    fn knowledge_head(&self) -> Result<Option<Head>>;
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<KnowledgeSnapshot>;
    /// Resolve an older pin. Transactional catalogs store only committed blobs.
    ///
    /// # Errors
    /// Refuse absent, corrupt or uncommitted snapshots.
    fn knowledge_pin(&self, _: &KnowledgeSnapshot, pin: &Digest) -> Result<KnowledgeSnapshot> {
        self.knowledge_snapshot(pin)
    }
}
pub(crate) fn verified_snapshot(
    store: &str,
    digest: &Digest,
    bytes: &[u8],
) -> Result<KnowledgeSnapshot> {
    if Digest::from_bytes(bytes) != *digest {
        return Err(Error::Invalid("knowledge snapshot digest"));
    }
    let snapshot: KnowledgeSnapshot = decode(bytes)?;
    if snapshot.store != store {
        return Err(Error::Invalid("knowledge snapshot store"));
    }
    Ok(snapshot)
}
impl KnowledgeBackend for FileStore {
    fn knowledge_head(&self) -> Result<Option<Head>> {
        self.head()
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<KnowledgeSnapshot> {
        let bytes = self.get_immutable(&format!("snapshots/{}.json", hex(digest)), digest)?;
        verified_snapshot(self.store_id(), digest, &bytes)
    }
    fn knowledge_pin(
        &self,
        current: &KnowledgeSnapshot,
        pin: &Digest,
    ) -> Result<KnowledgeSnapshot> {
        // The projection can contain a failed CAS or a Git proposal. Only the
        // native head's digest-linked ancestors were published here.
        let target = self.knowledge_snapshot(pin)?;
        let distance = current
            .revision
            .checked_sub(target.revision)
            .ok_or(Error::Unavailable)?;
        if distance > MAX_ENTITIES as u64 {
            return Err(Error::Capacity("file pin ancestry exceeds 4096 revisions"));
        }
        let mut parent = current.parent.clone();
        for step in 1..distance {
            let previous = self.knowledge_snapshot(&parent.ok_or(Error::Unavailable)?)?;
            if previous.revision != current.revision - step || previous.mission != current.mission {
                return Err(Error::Invalid("knowledge ancestry"));
            }
            parent = previous.parent;
        }
        if distance == 0 || parent.as_ref() != Some(pin) {
            return Err(Error::Unavailable);
        }
        Ok(target)
    }
}
/// A captured PG read boundary, obtained only from the selected native PG backend.
/// Refresh it for a new live read; it never consults a shadow file head.
#[derive(Debug)]
pub struct KnowledgeRead {
    pub(crate) head: Option<Head>,
    pub(crate) snapshots: BTreeMap<Digest, KnowledgeSnapshot>,
}
impl KnowledgeBackend for KnowledgeRead {
    fn knowledge_head(&self) -> Result<Option<Head>> {
        Ok(self.head.clone())
    }
    fn knowledge_snapshot(&self, digest: &Digest) -> Result<KnowledgeSnapshot> {
        self.snapshots
            .get(digest)
            .cloned()
            .ok_or(Error::Unavailable)
    }
}
#[derive(Debug)]
pub struct KnowledgeStore<B = FileStore> {
    files: FileStore,
    backend: B,
    store: String,
}
impl KnowledgeStore<FileStore> {
    /// Files convenience: the file catalog explicitly owns this store's head.
    pub fn open(root: impl AsRef<std::path::Path>, store: &str) -> Result<Self> {
        let backend = FileStore::open(root.as_ref(), store, StoreKind::Knowledge)?;
        Self::with_backend(root, store, backend)
    }
}
impl<B: KnowledgeBackend> KnowledgeStore<B> {
    /// Files hold immutable assets only; `backend` is the sole catalog authority.
    pub fn with_backend(
        root: impl AsRef<std::path::Path>,
        store: &str,
        backend: B,
    ) -> Result<Self> {
        Ok(Self {
            files: FileStore::open_objects(root, store, StoreKind::Knowledge)?,
            backend,
            store: store.into(),
        })
    }
    pub fn backend(&self) -> &B {
        &self.backend
    }
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }
    pub fn files(&self) -> &FileStore {
        &self.files
    }
    pub fn head(&self) -> Result<Option<Head>> {
        self.backend.knowledge_head()
    }
    pub fn rebind_policy(
        &mut self,
        request: &str,
        expected: &Head,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        let prepared = self.prepare_policy_rebind(request, expected, g, actor, now)?;
        self.backend.commit(prepared.request(g, now))
    }
    pub fn prepare_policy_rebind(
        &self,
        request: &str,
        expected: &Head,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<PreparedCommit> {
        let cap = g.authorize(actor, &scope(g, &self.store, Action::Govern), now)?;
        let mut s = self.snapshot(expected)?;
        if s.readonly_history || s.mission != g.mission().id {
            return Err(Error::Denied);
        }
        s.revision = s
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision overflow"))?;
        s.parent = Some(expected.digest.clone());
        s.policy_generation = g.mission().policy_generation;
        s.owners = g.mission().owners(now).map(|p| p.id.clone()).collect();
        let bytes = encode(&s)?;
        self.files.put_immutable(
            &format!("snapshots/{}.json", hex(&Digest::from_bytes(&bytes))),
            &bytes,
        )?;
        Ok(PreparedCommit::new(
            StoreKind::Knowledge,
            request,
            Some(expected),
            bytes,
            cap,
        ))
    }
    /// Use a host/mission ceiling for session attachment writeback. A pin is read-only.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_attached(
        &mut self,
        request: &str,
        expected: &Head,
        change: Change,
        attachment: &Attachment,
        ceiling: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        self.apply_attached_using(
            request,
            expected,
            change,
            attachment,
            ceiling,
            g,
            actor,
            now,
            None,
            &HeldExternal::default(),
        )
    }
    /// Same attachment admission with explicitly held bytes and a selected archive sink.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_attached_using(
        &mut self,
        request: &str,
        expected: &Head,
        change: Change,
        attachment: &Attachment,
        ceiling: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
        archive: Option<&dyn ArchiveSink>,
        held: &HeldExternal,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        attachment.constrain_to(ceiling)?;
        let entry = match &change {
            Change::Add { entry, .. }
            | Change::Revise { entry, .. }
            | Change::Restore { entry, .. } => &entry.id,
            Change::Purge { entry, .. } => entry,
        };
        if attachment.store != self.store
            || !attachment.write
            || !matches!(attachment.mode, AttachmentMode::Live)
            || !attachment.allowed_entries.contains(entry)
        {
            return Err(Error::Denied);
        }
        self.apply_using(request, expected, change, g, actor, now, archive, held)
    }
    pub fn authorize_disclosure(
        &self,
        attachment: &Attachment,
        ceiling: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<crate::governance::Capability> {
        attachment.constrain_to(ceiling)?;
        if attachment.store != self.store || !attachment.disclose {
            return Err(Error::Denied);
        }
        let (_, current) = self.current()?;
        if current.mission != g.mission().id {
            return Err(Error::Denied);
        }
        g.authorize(actor, &scope(g, &self.store, Action::Disclose), now)
    }
    pub fn initialize(
        &mut self,
        request: &str,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        let prepared = self.prepare_initialize(request, g, actor, now)?;
        self.backend.commit(prepared.request(g, now))
    }
    pub fn prepare_initialize(
        &self,
        request: &str,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<PreparedCommit> {
        let cap = g.authorize(actor, &scope(g, &self.store, Action::Curate), now)?;
        let s = KnowledgeSnapshot {
            format: KNOWLEDGE_SCHEMA_ID.into(),
            store: self.store.clone(),
            mission: g.mission().id.clone(),
            revision: 1,
            parent: None,
            owners: g.mission().owners(now).map(|p| p.id.clone()).collect(),
            policy_generation: g.mission().policy_generation,
            tombstone_generation: 0,
            active: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            restored: BTreeMap::new(),
            indexed: true,
            readonly_history: false,
        };
        let bytes = encode(&s)?;
        self.files.put_immutable(
            &format!("snapshots/{}.json", hex(&Digest::from_bytes(&bytes))),
            &bytes,
        )?;
        Ok(PreparedCommit::new(
            StoreKind::Knowledge,
            request,
            None,
            bytes,
            cap,
        ))
    }
    fn snapshot(&self, head: &Head) -> Result<KnowledgeSnapshot> {
        let snapshot = self.backend.knowledge_snapshot(&head.digest)?;
        if snapshot.store != self.store || snapshot.revision != head.revision {
            return Err(Error::Invalid("knowledge head binding"));
        }
        Ok(snapshot)
    }
    fn current(&self) -> Result<(Head, KnowledgeSnapshot)> {
        let h = self.backend.knowledge_head()?.ok_or(Error::Unavailable)?;
        let s = self.snapshot(&h)?;
        Ok((h, s))
    }
    pub fn apply(
        &mut self,
        request: &str,
        expected: &Head,
        change: Change,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        // Root-bound archive object shares only the already selected store directory.
        self.apply_using(
            request,
            expected,
            change,
            g,
            actor,
            now,
            None,
            &HeldExternal::default(),
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn apply_using(
        &mut self,
        request: &str,
        expected: &Head,
        change: Change,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
        archive: Option<&dyn ArchiveSink>,
        held: &HeldExternal,
    ) -> Result<Publication>
    where
        B: StateStore,
    {
        let prepared =
            self.prepare_change(request, expected, change, g, actor, now, archive, held)?;
        self.backend.commit(prepared.request(g, now))
    }
    /// Stage a sealed mutation for one selected file/redb/SQLite/PG authoritative
    /// backend. Stage assets before DB publication; never publish a second file head.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_change(
        &self,
        request: &str,
        expected: &Head,
        change: Change,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
        archive: Option<&dyn ArchiveSink>,
        held: &HeldExternal,
    ) -> Result<PreparedCommit> {
        id(request)?;
        let action = match &change {
            Change::Add { .. } | Change::Revise { .. } => Action::Curate,
            Change::Purge { .. } => Action::Purge,
            Change::Restore { .. } => Action::Restore,
        };
        let validity = match &change {
            Change::Add { entry, .. }
            | Change::Revise { entry, .. }
            | Change::Restore { entry, .. } => {
                Some((entry.validity.not_before, entry.validity.expires))
            }
            Change::Purge { time, .. } => {
                if *time > now {
                    return Err(Error::Invalid("future purge time"));
                }
                None
            }
        };
        let cap = g.authorize(actor, &scope(g, &self.store, action), now)?;
        let mut s = self.snapshot(expected)?;
        if s.mission != g.mission().id {
            return Err(Error::Denied);
        }
        if s.readonly_history || s.policy_generation != g.mission().policy_generation {
            return Err(Error::StaleAuthorization);
        }
        s.revision = s
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision overflow"))?;
        s.parent = Some(expected.digest.clone());
        match change {
            Change::Add { entry, content } => {
                if s.active.contains_key(&entry.id)
                    || s.tombstones.contains_key(&entry.id)
                    || entry.revision != 1
                    || !entry.parents.is_empty()
                    || entry.supersedes.is_some()
                    || entry.restored_from.is_some()
                {
                    return Err(Error::Invalid("add identity/lineage or tombstone"));
                }
                self.stage_entry(&entry, content.as_deref(), actor, now)?;
                s.active.insert(entry.id.clone(), binding(&entry)?);
            }
            Change::Revise { entry, content } => {
                let prior = s.active.get(&entry.id).ok_or(Error::Unavailable)?.clone();
                let old = self.entry(&entry.id, &prior)?;
                if entry.revision
                    != old
                        .revision
                        .checked_add(1)
                        .ok_or(Error::Invalid("revision overflow"))?
                    || entry.parents != vec![prior.clone()]
                    || entry.supersedes.as_ref() != Some(&prior)
                    || entry.created != old.created
                    || entry.restored_from != old.restored_from
                {
                    return Err(Error::Invalid("revision lineage"));
                }
                self.stage_entry(&entry, content.as_deref(), actor, now)?;
                s.active.insert(entry.id.clone(), binding(&entry)?);
            }
            Change::Purge {
                entry,
                reason,
                time,
            } => {
                let prior = s.active.get(&entry).ok_or(Error::Unavailable)?.clone();
                let old = self.entry(&entry, &prior)?;
                let bundle = self.bundle(&entry, &prior, held)?;
                let bytes = encode(&bundle)?;
                let local = FileArchive { files: &self.files };
                let sink = archive.unwrap_or(&local);
                let receipt = sink.preserve(&bytes, bundle.restricted)?;
                if receipt != Digest::from_bytes(&bytes) || sink.read(&receipt)? != bytes {
                    return Err(Error::Invalid("archive readback binding"));
                }
                let tombstone = Tombstone {
                    entry: entry.clone(),
                    revision: old.revision,
                    prior,
                    archive: receipt,
                    actor: actor.principal().into(),
                    reason,
                    time,
                    policy_generation: g.mission().policy_generation,
                    request: request.into(),
                };
                tombstone.validate()?;
                self.files.put_immutable(
                    &format!("events/purge-{}.json", hex(&binding(&tombstone)?)),
                    &encode(&tombstone)?,
                )?;
                s.active.remove(&entry);
                s.restored.remove(&entry);
                s.tombstones.insert(entry, tombstone);
                s.tombstone_generation = s
                    .tombstone_generation
                    .checked_add(1)
                    .ok_or(Error::Invalid("tombstone overflow"))?;
            }
            Change::Restore {
                entry,
                purge,
                content,
            } => {
                let tomb = s
                    .tombstones
                    .get(&entry.id)
                    .ok_or(Error::Invalid("restore without purge"))?;
                if s.active.contains_key(&entry.id)
                    || binding(tomb)? != purge
                    || entry.restored_from.as_ref() != Some(&purge)
                    || entry.revision
                        != tomb
                            .revision
                            .checked_add(1)
                            .ok_or(Error::Invalid("revision overflow"))?
                    || entry.parents != vec![tomb.prior.clone()]
                    || entry.supersedes.as_ref() != Some(&tomb.prior)
                {
                    return Err(Error::Invalid("restore lineage"));
                }
                // Archive reader is independent of write permission.
                g.authorize(actor, &scope(g, &self.store, Action::ArchiveRead), now)?;
                let local = FileArchive { files: &self.files };
                let sink = archive.unwrap_or(&local);
                let bytes = sink.read(&tomb.archive)?;
                if Digest::from_bytes(&bytes) != tomb.archive {
                    return Err(Error::Invalid("archive receipt binding"));
                }
                let bundle: ArchiveBundle = decode(&bytes)?;
                if bundle.entry != entry.id || !bundle.revisions.contains_key(&tomb.prior) {
                    return Err(Error::Invalid("archive restore identity"));
                }
                let old = &bundle.revisions[&tomb.prior];
                if entry.created != old.created
                    || entry.body != old.body
                    || entry.title != old.title
                    || entry.kind != old.kind
                    || entry.sources != old.sources
                    || entry.sensitivity != old.sensitivity
                {
                    return Err(Error::Invalid(
                        "restore must preserve exact retired subject; revise separately",
                    ));
                }
                self.stage_entry(&entry, content.as_deref(), actor, now)?;
                s.active.insert(entry.id.clone(), binding(&entry)?);
                s.restored.insert(entry.id.clone(), purge);
            }
        }
        // Native authorization rechecked immediately before publishing the exact new head.
        g.recheck(&cap, cap.scope(), now)?;
        let bytes = encode(&s)?;
        self.files.put_immutable(
            &format!("snapshots/{}.json", hex(&Digest::from_bytes(&bytes))),
            &bytes,
        )?;
        let prepared =
            PreparedCommit::new(StoreKind::Knowledge, request, Some(expected), bytes, cap);
        Ok(match validity {
            Some((start, end)) => prepared.with_validity(start, end),
            None => prepared,
        })
    }
    fn stage_entry(
        &self,
        e: &Entry,
        content: Option<&[u8]>,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<()> {
        e.validate()?;
        if e.author != actor.principal() || e.changed > now || !e.validity.current(now) {
            return Err(Error::Denied);
        }
        match &e.body {
            Body::Held { digest } => {
                if let Some(bytes) = content {
                    if bytes.len() > MAX_CONTENT_BYTES
                        || std::str::from_utf8(bytes).is_err()
                        || Digest::from_bytes(bytes) != *digest
                    {
                        return Err(Error::Invalid("body binding/bound"));
                    }
                    self.files
                        .put_immutable(&format!("content/{}.md", hex(digest)), bytes)?;
                } else {
                    self.files
                        .get_immutable(&format!("content/{}.md", hex(digest)), digest)?;
                }
            }
            Body::External { .. } => {
                if content.is_some() {
                    return Err(Error::Invalid(
                        "external originals cannot be written into Git",
                    ));
                }
            }
        }
        let d = binding(e)?;
        self.files
            .put_immutable(&format!("entries/{}/{}.json", e.id, hex(&d)), &encode(e)?)?;
        Ok(())
    }
    fn entry(&self, id_value: &str, d: &Digest) -> Result<Entry> {
        id(id_value)?;
        let e: Entry = decode(
            &self
                .files
                .get_immutable(&format!("entries/{}/{}.json", id_value, hex(d)), d)?,
        )?;
        if e.id != id_value {
            return Err(Error::Invalid("entry identity"));
        }
        Ok(e)
    }
    fn body(&self, e: &Entry, held: &HeldExternal) -> Result<String> {
        match &e.body {
            Body::Held { digest } => String::from_utf8(
                self.files
                    .get_immutable(&format!("content/{}.md", hex(digest)), digest)?,
            )
            .map_err(|_| Error::Invalid("body UTF-8")),
            Body::External { digest, .. } => {
                held.content.get(digest).cloned().ok_or(Error::Unavailable)
            }
        }
    }
    fn bundle(&self, id_value: &str, tip: &Digest, held: &HeldExternal) -> Result<ArchiveBundle> {
        let mut result = ArchiveBundle {
            format: "critx-knowledge-archive/1".into(),
            entry: id_value.into(),
            revisions: BTreeMap::new(),
            content: BTreeMap::new(),
            restricted: false,
        };
        let mut queue = vec![tip.clone()];
        while let Some(d) = queue.pop() {
            if result.revisions.contains_key(&d) {
                continue;
            }
            if result.revisions.len() >= MAX_ENTITIES {
                return Err(Error::Invalid("archive history bound"));
            }
            let e = self.entry(id_value, &d)?;
            result.restricted |=
                e.sensitivity == Sensitivity::Restricted || matches!(e.body, Body::External { .. });
            let body = self.body(&e, held)?;
            result.content.insert(e.body.digest().clone(), body);
            queue.extend(e.parents.iter().cloned());
            result.revisions.insert(d, e);
        }
        result.validate()?;
        Ok(result)
    }
    fn selected(
        &self,
        attachment: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Access<Selection>> {
        attachment.validate()?;
        if attachment.store != self.store
            || !attachment.read
            || g.authorize(actor, &scope(g, &self.store, Action::Read), now)
                .is_err()
        {
            return Ok(Access::Denied);
        }
        let (head, current) = match self.current() {
            Ok(current) => current,
            Err(error) if missing(&error) => return Ok(Access::Unavailable),
            Err(error) => return Err(error),
        };
        if current.mission != g.mission().id {
            return Ok(Access::Denied);
        }
        if current.policy_generation != g.mission().policy_generation {
            return Ok(Access::Stale);
        }
        if current.readonly_history {
            return Ok(Access::Denied);
        }
        let pinned = match &attachment.mode {
            AttachmentMode::Pinned { snapshot } if snapshot != &head.digest => {
                let s = match self.backend.knowledge_pin(&current, snapshot) {
                    Ok(snapshot) => snapshot,
                    Err(Error::Capacity(_)) => return Ok(Access::Unavailable),
                    Err(error) if missing(&error) => return Ok(Access::Unavailable),
                    Err(error) => return Err(error),
                };
                if s.store != self.store || s.mission != current.mission || s.readonly_history {
                    return Ok(Access::Denied);
                }
                Some(s)
            }
            _ => None,
        };
        let selection = Selection {
            head,
            current,
            pinned,
        };
        if !selection.snapshot().indexed {
            return Ok(Access::Unindexed);
        }
        Ok(Access::Ready(selection))
    }
    pub fn list(
        &self,
        attachment: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Access<Vec<Entry>>> {
        let selection = match self.selected(attachment, g, actor, now)? {
            Access::Ready(v) => v,
            Access::Denied => return Ok(Access::Denied),
            Access::Unavailable => return Ok(Access::Unavailable),
            Access::Stale => return Ok(Access::Stale),
            Access::Unindexed => return Ok(Access::Unindexed),
            Access::Empty => return Ok(Access::Empty),
        };
        let mut entries = Vec::new();
        for (entry, digest) in &selection.snapshot().active {
            if attachment.allowed_entries.contains(entry) {
                let entry = self.entry(entry, digest)?;
                if selection.visible(&entry, now) {
                    entries.push(entry);
                }
            }
        }
        if entries.is_empty() {
            Ok(Access::Empty)
        } else {
            Ok(Access::Ready(entries))
        }
    }
    pub fn inspect(
        &self,
        id_value: &str,
        attachment: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        held: &HeldExternal,
        now: u64,
    ) -> Result<Access<(Entry, String)>> {
        match self.list(attachment, g, actor, now)? {
            Access::Ready(entries) => match entries.into_iter().find(|e| e.id == id_value) {
                Some(e) => {
                    if matches!(e.body, Body::External { .. })
                        && g.authorize(actor, &scope(g, &self.store, Action::ArchiveRead), now)
                            .is_err()
                    {
                        return Ok(Access::Denied);
                    }
                    match self.body(&e, held) {
                        Ok(body) => Ok(Access::Ready((e, body))),
                        Err(Error::Unavailable) => Ok(Access::Unavailable),
                        Err(e) => Err(e),
                    }
                }
                None => Ok(Access::Empty),
            },
            Access::Denied => Ok(Access::Denied),
            Access::Unavailable => Ok(Access::Unavailable),
            Access::Stale => Ok(Access::Stale),
            Access::Unindexed => Ok(Access::Unindexed),
            Access::Empty => Ok(Access::Empty),
        }
    }
    pub fn search(
        &self,
        query: &str,
        attachment: &Attachment,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        held: &HeldExternal,
        now: u64,
    ) -> Result<Access<Vec<Entry>>> {
        text(query, 1024)?;
        match self.list(attachment, g, actor, now)? {
            Access::Ready(entries) => {
                let mut found = Vec::new();
                for e in entries {
                    if matches!(e.body, Body::External { .. })
                        && g.authorize(actor, &scope(g, &self.store, Action::ArchiveRead), now)
                            .is_err()
                    {
                        return Ok(Access::Denied);
                    }
                    let body = match self.body(&e, held) {
                        Ok(b) => b,
                        Err(Error::Unavailable) => return Ok(Access::Unavailable),
                        Err(e) => return Err(e),
                    };
                    if e.title.contains(query) || body.contains(query) {
                        found.push(e);
                    }
                }
                if found.is_empty() {
                    Ok(Access::Empty)
                } else {
                    Ok(Access::Ready(found))
                }
            }
            Access::Denied => Ok(Access::Denied),
            Access::Unavailable => Ok(Access::Unavailable),
            Access::Stale => Ok(Access::Stale),
            Access::Unindexed => Ok(Access::Unindexed),
            Access::Empty => Ok(Access::Empty),
        }
    }
    /// Archived history requires current archive-read permission and never feeds list/search.
    pub fn history(
        &self,
        id_value: &str,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
        archive: Option<&dyn ArchiveSink>,
        held: &HeldExternal,
    ) -> Result<Access<ArchiveBundle>> {
        if g.authorize(actor, &scope(g, &self.store, Action::ArchiveRead), now)
            .is_err()
        {
            return Ok(Access::Denied);
        }
        let (_, s) = self.current()?;
        if s.mission != g.mission().id {
            return Ok(Access::Denied);
        }
        if s.policy_generation != g.mission().policy_generation {
            return Ok(Access::Stale);
        }
        if let Some(t) = s.tombstones.get(id_value) {
            let local = FileArchive { files: &self.files };
            let sink = archive.unwrap_or(&local);
            let bytes = match sink.read(&t.archive) {
                Ok(b) => b,
                Err(_) => return Ok(Access::Unavailable),
            };
            if Digest::from_bytes(&bytes) != t.archive {
                return Err(Error::Invalid("archive digest"));
            }
            let mut bundle: ArchiveBundle = decode(&bytes)?;
            if let Some(tip) = s.active.get(id_value) {
                let active = match self.bundle(id_value, tip, held) {
                    Ok(bundle) => bundle,
                    Err(Error::Unavailable) => return Ok(Access::Unavailable),
                    Err(error) => return Err(error),
                };
                bundle.revisions.extend(active.revisions);
                bundle.content.extend(active.content);
                bundle.restricted |= active.restricted;
            }
            Ok(Access::Ready(bundle))
        } else if let Some(tip) = s.active.get(id_value) {
            match self.bundle(id_value, tip, held) {
                Ok(b) => Ok(Access::Ready(b)),
                Err(Error::Unavailable) => Ok(Access::Unavailable),
                Err(e) => Err(e),
            }
        } else {
            Ok(Access::Empty)
        }
    }
    pub fn diff(
        &self,
        id_value: &str,
        before: &Digest,
        after: &Digest,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<EntryDiff> {
        g.authorize(actor, &scope(g, &self.store, Action::ArchiveRead), now)?;
        let (_, current) = self.current()?;
        if current.mission != g.mission().id {
            return Err(Error::Denied);
        }
        if current.policy_generation != g.mission().policy_generation {
            return Err(Error::StaleAuthorization);
        }
        let a = self.entry(id_value, before)?;
        let b = self.entry(id_value, after)?;
        Ok(EntryDiff {
            body_changed: a.body != b.body,
            before: a,
            after: b,
        })
    }
    /// Admission check for a manually merged proposal. It grants no write permission.
    pub fn validate_proposal(&self, expected: &Head, proposal: &KnowledgeSnapshot) -> Result<()> {
        let (head, current) = self.current()?;
        if &head != expected
            || proposal.parent.as_ref() != Some(&head.digest)
            || proposal.revision
                != head
                    .revision
                    .checked_add(1)
                    .ok_or(Error::Invalid("revision overflow"))?
        {
            return Err(Error::StaleHead);
        }
        proposal.validate()?;
        if proposal.store != current.store
            || proposal.mission != current.mission
            || proposal.policy_generation != current.policy_generation
            || proposal.owners != current.owners
            || proposal.readonly_history != current.readonly_history
        {
            return Err(Error::Invalid("proposal identity/policy"));
        }
        for (id_value, t) in &current.tombstones {
            if proposal.tombstones.get(id_value) != Some(t) {
                return Err(Error::Invalid("replicated tombstone must survive merge"));
            }
            if let Some(d) = proposal.active.get(id_value) {
                // A Git proposal cannot manufacture the native restore receipt.
                if current.active.get(id_value) != Some(d)
                    || proposal.restored.get(id_value) != current.restored.get(id_value)
                {
                    return Err(Error::Invalid("Git merge cannot authorize restore"));
                }
            }
        }
        Ok(())
    }
    pub fn reconcile(&self, request: &str, binding: &Digest) -> Result<crate::store::Readback>
    where
        B: StateStore,
    {
        self.backend.reconcile(request, binding)
    }
}
fn missing(error: &Error) -> bool {
    matches!(error, Error::Unavailable)
        || matches!(error, Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
}
struct Selection {
    head: Head,
    current: KnowledgeSnapshot,
    pinned: Option<KnowledgeSnapshot>,
}
impl Selection {
    fn snapshot(&self) -> &KnowledgeSnapshot {
        self.pinned.as_ref().unwrap_or(&self.current)
    }
    fn visible(&self, entry: &Entry, now: u64) -> bool {
        entry.validity.current(now)
            && self
                .current
                .tombstones
                .get(&entry.id)
                .is_none_or(|t| entry.revision > t.revision)
    }
}
fn scope(g: &Governance, store: &str, action: Action) -> Scope {
    Scope {
        mission: g.mission().id.clone(),
        resource: store.into(),
        action,
        destination: None,
        artifact: None,
    }
}
/// Deterministic attachment identity for cache keys; never an access grant.
pub fn attachment_binding(a: &Attachment) -> Result<Digest> {
    a.validate()?;
    Ok(Digest::from_bytes(&canonical_json_bytes(a)?))
}
/// Cache keys must include all three generations, not merely the entry content digest.
pub fn retrieval_binding(s: &KnowledgeSnapshot, authorization: &Digest) -> Result<Digest> {
    Ok(Digest::from_bytes(&canonical_json_bytes(&(
        binding(s)?,
        s.tombstone_generation,
        s.policy_generation,
        authorization,
    ))?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    #[test]
    fn recall_only_pins_published_ancestors_and_rechecks_validity() -> Result<()> {
        use lookup::{Layer, Query, lookup};
        let path = crate::store_parent::fixture()?;
        let trust = crate::governance::HostTrust::default();
        trust.enroll("owner", Some("human"), 1000, 1)?;
        let actor = trust.authenticate("owner", 1, 10, 1, 1)?;
        let g = Governance::initialize("space", &actor, trust, 10)?;
        let mut store = KnowledgeStore::open(&path, "domain")?;
        store.initialize("init", &g, &actor, 10)?;
        let initial = store.head()?.ok_or(Error::Unavailable)?;
        let change = |body: &str| Change::Add {
            entry: Entry {
                id: "freshness".into(),
                revision: 1,
                parents: vec![],
                kind: KnowledgeKind::Convention,
                title: "Sample age".into(),
                author: "owner".into(),
                created: 1,
                changed: 1,
                sources: vec![],
                sensitivity: Sensitivity::Repository,
                validity: Validity {
                    not_before: 0,
                    expires: 20,
                    revoked: false,
                },
                body: Body::Held {
                    digest: Digest::from_bytes(body.as_bytes()),
                },
                supersedes: None,
                restored_from: None,
            },
            content: Some(body.as_bytes().to_vec()),
        };
        let held = HeldExternal::default();
        let staged = store.prepare_change(
            "proposal",
            &initial,
            change("not committed"),
            &g,
            &actor,
            10,
            None,
            &held,
        )?;
        store.apply("commit", &initial, change("10 ms"), &g, &actor, 10)?;
        let published = store.head()?.ok_or(Error::Unavailable)?;
        store.rebind_policy("advance", &published, &g, &actor, 10)?;
        let ceiling = Attachment {
            store: "domain".into(),
            owner: "owner".into(),
            mode: AttachmentMode::Live,
            required: true,
            allowed_entries: ["freshness".into()].into(),
            read: true,
            write: false,
            disclose: false,
        };
        let read = |snapshot, now| {
            let attachment = Attachment {
                mode: AttachmentMode::Pinned { snapshot },
                ..ceiling.clone()
            };
            lookup(
                &[Layer {
                    store: &store,
                    attachment: &attachment,
                    ceiling: &ceiling,
                    governance: &g,
                    actor: &actor,
                    held: &held,
                }],
                &Query::Inspect {
                    entry: "freshness".into(),
                },
                now,
            )
        };
        let denied = read(Digest::from_bytes(staged.bytes()), 10)?;
        assert!(denied.held && denied.content.is_none());
        assert_eq!(
            denied.layers.first().map(|s| &s.access),
            Some(&Access::Unavailable)
        );
        let active = read(published.digest.clone(), 19)?;
        assert_eq!(active.content.as_deref(), Some("10 ms"));
        assert_eq!(
            active.layers.first().and_then(|s| s.selected.as_ref()),
            Some(&published)
        );
        let expired = read(published.digest, 20)?;
        assert!(!expired.held && expired.hits.is_empty());
        assert_eq!(
            expired.layers.first().map(|s| &s.access),
            Some(&Access::Empty)
        );
        Ok(())
    }

    #[test]
    fn readonly_recovery_and_unindexed_are_not_active_retrieval() {
        let path = crate::store_parent::fixture().unwrap();
        let trust = crate::governance::HostTrust::default();
        trust.enroll("owner", Some("human"), 1000, 1).unwrap();
        let actor = trust.authenticate("owner", 1, 10, 1, 1).unwrap();
        let g = Governance::initialize("mission", &actor, trust, 10).unwrap();
        let mut k = KnowledgeStore::open(&path, "history").unwrap();
        let a = Attachment {
            store: "history".into(),
            owner: "owner".into(),
            mode: AttachmentMode::Live,
            required: true,
            allowed_entries: std::collections::BTreeSet::new(),
            read: true,
            write: false,
            disclose: false,
        };
        let cap = g
            .authorize(&actor, &scope(&g, "history", Action::Curate), 10)
            .unwrap();
        let mut s = KnowledgeSnapshot {
            format: KNOWLEDGE_SCHEMA_ID.into(),
            store: "history".into(),
            mission: "mission".into(),
            revision: 1,
            parent: None,
            owners: std::collections::BTreeSet::from(["owner".into()]),
            policy_generation: 1,
            tombstone_generation: 0,
            active: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            restored: BTreeMap::new(),
            indexed: true,
            readonly_history: true,
        };
        let prepared = PreparedCommit::new(
            StoreKind::Knowledge,
            "recovery",
            None,
            encode(&s).unwrap(),
            cap.clone(),
        );
        let h = match k.files.commit(prepared.request(&g, 10)).unwrap() {
            Publication::Published(r) => r.head,
            _ => panic!(),
        };
        assert_eq!(k.list(&a, &g, &actor, 10).unwrap(), Access::Denied);
        s.revision = 2;
        s.parent = Some(h.digest.clone());
        s.readonly_history = false;
        s.indexed = false;
        let prepared = PreparedCommit::new(
            StoreKind::Knowledge,
            "unindexed",
            Some(&h),
            encode(&s).unwrap(),
            cap,
        );
        k.files.commit(prepared.request(&g, 10)).unwrap();
        assert_eq!(k.list(&a, &g, &actor, 10).unwrap(), Access::Unindexed);
        let page = lookup::lookup(
            &[lookup::Layer {
                store: &k,
                attachment: &a,
                ceiling: &a,
                governance: &g,
                actor: &actor,
                held: &HeldExternal::default(),
            }],
            &lookup::Query::Inspect {
                entry: "note".into(),
            },
            10,
        )
        .unwrap();
        assert!(page.held);
        assert_eq!(
            page.layers.first().map(|s| &s.access),
            Some(&Access::Unindexed)
        );
        drop(k);
        path.close().unwrap();
    }
}
