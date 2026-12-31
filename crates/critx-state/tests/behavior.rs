#![allow(clippy::unwrap_used, clippy::panic)]
#[path = "support/store_parent.rs"]
mod store_parent;
use critx_state::{Error, Result, governance::*, knowledge::*, records::*, store::*};
use critx_wire::Digest;
use std::collections::{BTreeMap, BTreeSet};
fn setup() -> (HostTrust, Governance, AuthenticatedPrincipal) {
    let trust = HostTrust::default();
    trust.enroll("alice", Some("human-a"), 10000, 1).unwrap();
    let actor = trust.authenticate("alice", 1, 10, 1, 1).unwrap();
    let g = Governance::initialize("mission", &actor, trust.clone(), 10).unwrap();
    (trust, g, actor)
}
fn auth(trust: &HostTrust, g: &Governance, p: &str) -> AuthenticatedPrincipal {
    trust
        .authenticate(
            p,
            1,
            10,
            g.mission().policy_generation,
            g.mission().entity_generation,
        )
        .unwrap()
}
fn validity() -> Validity {
    Validity {
        not_before: 0,
        expires: 1000,
        revoked: false,
    }
}
fn entry(body: &[u8]) -> Entry {
    Entry {
        id: "note".into(),
        revision: 1,
        parents: vec![],
        kind: KnowledgeKind::Observation,
        title: "Observation".into(),
        author: "alice".into(),
        created: 10,
        changed: 10,
        sources: vec![],
        sensitivity: Sensitivity::Repository,
        validity: validity(),
        body: Body::Held {
            digest: Digest::from_bytes(body),
        },
        supersedes: None,
        restored_from: None,
    }
}
fn attachment() -> Attachment {
    Attachment {
        store: "knowledge".into(),
        owner: "alice".into(),
        mode: AttachmentMode::Live,
        required: true,
        allowed_entries: BTreeSet::from(["note".into()]),
        read: true,
        write: false,
        disclose: false,
    }
}
fn head(p: Publication) -> Head {
    match p {
        Publication::Published(r) | Publication::Replayed(r) => r.head,
        Publication::Uncertain { .. } => panic!("unexpected publication uncertainty in test"),
    }
}
fn snapshot(store: &str, revision: u64, parent: Option<Digest>) -> KnowledgeSnapshot {
    KnowledgeSnapshot {
        format: KNOWLEDGE_SCHEMA_ID.into(),
        store: store.into(),
        mission: "mission".into(),
        revision,
        parent,
        owners: BTreeSet::from(["alice".into()]),
        policy_generation: 1,
        tombstone_generation: 0,
        active: BTreeMap::new(),
        tombstones: BTreeMap::new(),
        restored: BTreeMap::new(),
        indexed: true,
        readonly_history: false,
    }
}

#[test]
fn bounded_closed_unique_parsing_and_exact_binding() {
    assert!(decode::<Mission>(b"{\"format\":1,\"format\":2}").is_err());
    let (_, g, _) = setup();
    let bytes = encode(g.mission()).unwrap();
    assert_eq!(binding(g.mission()).unwrap(), Digest::from_bytes(&bytes));
    assert_eq!(decode::<Mission>(&bytes).unwrap(), *g.mission());
    let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["unknown"] = true.into();
    assert!(decode::<Mission>(&serde_json::to_vec(&v).unwrap()).is_err());
    v.as_object_mut().unwrap().remove("unknown");
    v["memberships"]["alice"]["roles"] = serde_json::json!(["owner", "owner"]);
    assert!(decode::<Mission>(&serde_json::to_vec(&v).unwrap()).is_err());
    assert!(decode::<Mission>(&vec![b' '; MAX_RECORD_BYTES + 1]).is_err());
    assert!(id("..").is_err());
    assert!(id("../escape").is_err());
    let mut s = snapshot("knowledge", 1, None);
    s.format = "critx-knowledge/99".into();
    assert!(encode(&s).is_err());
}
#[test]
fn solo_owner_transfer_is_atomic_and_last_owner_is_preserved() {
    let (trust, mut g, actor) = setup();
    assert!(g.deactivate(&actor, "alice", 10).is_err());
    assert_eq!(g.mission().owners(10).count(), 1);
    assert!(g.remove_principal(&actor, "alice", 10).is_err());
    assert_eq!(g.mission().owners(10).count(), 1);
    trust.enroll("bob", Some("human-b"), 1000, 1).unwrap();
    let bob = auth(&trust, &g, "bob");
    assert!(matches!(
        g.add_principal(
            &actor,
            Principal {
                id: "bob".into(),
                kind: PrincipalKind::Human,
                human: Some("human-b".into()),
                active: true,
                generation: 1
            },
            10
        ),
        Err(Error::Protocol(StateError::RequiresMultiUser))
    ));
    assert!(g.define_role(&actor, "reviewer", 10).is_err());
    g.transfer_owner(&actor, &bob, 10).unwrap();
    assert_eq!(
        g.mission()
            .owners(10)
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["bob"]
    );
    assert!(g.deactivate(&actor, "bob", 10).is_err());
    let bob = auth(&trust, &g, "bob");
    assert!(g.deactivate(&bob, "bob", 10).is_err());
    let external = Scope {
        mission: "mission".into(),
        resource: "publish".into(),
        action: Action::ExternalOperation,
        destination: Some("registry:private".into()),
        artifact: Some(Digest::from_bytes(b"release")),
    };
    assert!(g.authorize(&bob, &external, 10).is_err());
    trust.revoke("bob").unwrap();
    assert!(
        g.authorize(
            &bob,
            &Scope {
                action: Action::Read,
                ..external
            },
            10
        )
        .is_err()
    );
}
#[test]
fn files_retry_conflict_stale_head_and_reconciliation() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let first = k.initialize("init", &g, &actor, 10).unwrap();
    let h = head(first);
    assert!(matches!(
        k.initialize("init", &g, &actor, 11).unwrap(),
        Publication::Replayed(_)
    ));
    let add = Change::Add {
        entry: entry(b"exact\n"),
        content: Some(b"exact\n".to_vec()),
    };
    let p = k.apply("add", &h, add.clone(), &g, &actor, 10).unwrap();
    let receipt = match &p {
        Publication::Published(r) => r.clone(),
        _ => panic!(),
    };
    assert!(matches!(
        k.apply("add", &h, add, &g, &actor, 11).unwrap(),
        Publication::Replayed(_)
    ));
    assert!(matches!(
        k.apply(
            "add",
            &h,
            Change::Add {
                entry: entry(b"changed"),
                content: Some(b"changed".to_vec())
            },
            &g,
            &actor,
            10
        ),
        Err(Error::RequestConflict)
    ));
    assert!(matches!(
        k.apply(
            "old",
            &h,
            Change::Add {
                entry: entry(b"other"),
                content: Some(b"other".to_vec())
            },
            &g,
            &actor,
            10
        ),
        Err(Error::StaleHead)
    ));
    assert_eq!(
        k.reconcile("add", &receipt.binding).unwrap(),
        Readback::Published(receipt)
    );
    assert!(matches!(
        k.reconcile("add", &Digest::from_bytes(b"different")),
        Err(Error::RequestConflict)
    ));
}
struct BrokenArchive;
impl ArchiveSink for BrokenArchive {
    fn preserve(&self, _: &[u8], _: bool) -> Result<Digest> {
        Err(Error::Unavailable)
    }
    fn read(&self, _: &Digest) -> Result<Vec<u8>> {
        Err(Error::Unavailable)
    }
}
#[test]
fn purge_holds_on_archive_failure_and_restore_is_new_explicit_revision() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let h = head(k.initialize("init", &g, &actor, 10).unwrap());
    let e = entry(b"first\n");
    let h = head(
        k.apply(
            "add",
            &h,
            Change::Add {
                entry: e.clone(),
                content: Some(b"first\n".to_vec()),
            },
            &g,
            &actor,
            10,
        )
        .unwrap(),
    );
    let mut revised = e.clone();
    revised.revision = 2;
    revised.parents = vec![binding(&e).unwrap()];
    revised.supersedes = Some(binding(&e).unwrap());
    revised.body = Body::Held {
        digest: Digest::from_bytes(b"second\n"),
    };
    let h = head(
        k.apply(
            "revise",
            &h,
            Change::Revise {
                entry: revised.clone(),
                content: Some(b"second\n".to_vec()),
            },
            &g,
            &actor,
            10,
        )
        .unwrap(),
    );
    let purge = Change::Purge {
        entry: "note".into(),
        reason: "retired conclusion".into(),
        time: 10,
    };
    assert!(matches!(
        k.apply_using(
            "purge",
            &h,
            purge.clone(),
            &g,
            &actor,
            10,
            Some(&BrokenArchive),
            &HeldExternal::default()
        ),
        Err(Error::Unavailable)
    ));
    assert_eq!(k.head().unwrap(), Some(h.clone()));
    let old = h.clone();
    let h = head(k.apply("purge", &h, purge.clone(), &g, &actor, 10).unwrap());
    assert!(matches!(
        k.apply("purge", &old, purge, &g, &actor, 10).unwrap(),
        Publication::Replayed(_)
    ));
    assert!(matches!(
        k.list(&attachment(), &g, &actor, 10).unwrap(),
        Access::Empty
    ));
    let mut pinned = attachment();
    pinned.mode = AttachmentMode::Pinned {
        snapshot: old.digest.clone(),
    };
    assert!(matches!(
        k.list(&pinned, &g, &actor, 10).unwrap(),
        Access::Empty
    ));
    let archive = match k
        .history("note", &g, &actor, 10, None, &HeldExternal::default())
        .unwrap()
    {
        Access::Ready(a) => a,
        _ => panic!(),
    };
    assert_eq!(archive.content[&Digest::from_bytes(b"first\n")], "first\n");
    assert_eq!(
        archive.content[&Digest::from_bytes(b"second\n")],
        "second\n"
    );
    assert_eq!(archive.revisions.len(), 2);
    let s: KnowledgeSnapshot = decode(&k.files().read(&h).unwrap()).unwrap();
    let tomb = &s.tombstones["note"];
    let purge_binding = binding(tomb).unwrap();
    let mut stale = s.clone();
    stale.revision += 1;
    stale.parent = Some(h.digest.clone());
    stale
        .active
        .insert("note".into(), binding(&revised).unwrap());
    assert!(k.validate_proposal(&h, &stale).is_err());
    let mut forged = stale.clone();
    forged.restored.insert("note".into(), purge_binding.clone());
    assert!(k.validate_proposal(&h, &forged).is_err());
    let mut restored = revised.clone();
    restored.revision = 3;
    restored.parents = vec![binding(&revised).unwrap()];
    restored.supersedes = Some(binding(&revised).unwrap());
    restored.restored_from = Some(purge_binding.clone());
    let h = head(
        k.apply(
            "restore",
            &h,
            Change::Restore {
                entry: restored.clone(),
                purge: purge_binding,
                content: None,
            },
            &g,
            &actor,
            10,
        )
        .unwrap(),
    );
    assert_eq!(h.revision, 5);
    assert!(
        matches!(k.inspect("note",&attachment(),&g,&actor,&HeldExternal::default(),10).unwrap(),Access::Ready((_,body)) if body=="second\n")
    );
    assert!(matches!(
        k.list(&pinned, &g, &actor, 10).unwrap(),
        Access::Empty
    ));
    let diff = k
        .diff(
            "note",
            &binding(&e).unwrap(),
            &binding(&restored).unwrap(),
            &g,
            &actor,
            10,
        )
        .unwrap();
    assert!(diff.body_changed);
}
#[test]
fn restricted_external_content_never_acquires_ambient_authority() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let h = head(k.initialize("init", &g, &actor, 10).unwrap());
    let mut e = entry(b"private");
    e.sensitivity = Sensitivity::Restricted;
    e.body = Body::External {
        reference: "object:private".into(),
        digest: Digest::from_bytes(b"private"),
    };
    let h = head(
        k.apply(
            "add",
            &h,
            Change::Add {
                entry: e,
                content: None,
            },
            &g,
            &actor,
            10,
        )
        .unwrap(),
    );
    assert!(matches!(
        k.inspect(
            "note",
            &attachment(),
            &g,
            &actor,
            &HeldExternal::default(),
            10
        )
        .unwrap(),
        Access::Unavailable
    ));
    assert!(matches!(
        k.apply(
            "purge",
            &h,
            Change::Purge {
                entry: "note".into(),
                reason: "retired".into(),
                time: 10
            },
            &g,
            &actor,
            10
        ),
        Err(Error::Unavailable)
    ));
    let mut held = HeldExternal::default();
    held.supply(
        &g,
        &actor,
        "knowledge",
        b"private",
        &Digest::from_bytes(b"private"),
        10,
    )
    .unwrap();
    assert!(
        matches!(k.inspect("note",&attachment(),&g,&actor,&held,10).unwrap(),Access::Ready((_,body)) if body=="private")
    );
    assert!(matches!(
        k.apply_using(
            "purge",
            &h,
            Change::Purge {
                entry: "note".into(),
                reason: "retired".into(),
                time: 10
            },
            &g,
            &actor,
            10,
            None,
            &held
        ),
        Err(Error::Unavailable)
    ));
}
#[test]
fn current_native_capability_is_required_even_for_replayed_delivery() {
    let dir = store_parent::fixture().unwrap();
    let (trust, g, actor) = setup();
    let mut store = FileStore::open(dir.path(), "mission", StoreKind::Mission).unwrap();
    let scope = Scope {
        mission: "mission".into(),
        resource: "mission".into(),
        action: Action::Govern,
        destination: None,
        artifact: None,
    };
    let cap = g.authorize(&actor, &scope, 10).unwrap();
    let bytes = encode(g.mission()).unwrap();
    let receipt = store
        .commit(CommitRequest::mission("init", None, &bytes, &cap, &g, 10))
        .unwrap();
    let h = head(receipt);
    assert_eq!(Digest::from_bytes(&store.read(&h).unwrap()), h.digest);
    trust.revoke("alice").unwrap();
    assert!(matches!(
        store.commit(CommitRequest::mission("init", None, &bytes, &cap, &g, 10)),
        Err(Error::Denied)
    ));
}
#[test]
fn two_cooperating_writers_cannot_replace_the_same_head() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let h = head(k.initialize("init", &g, &actor, 10).unwrap());
    let change = Change::Add {
        entry: entry(b"one"),
        content: Some(b"one".to_vec()),
    };
    let p = k
        .prepare_change(
            "one",
            &h,
            change.clone(),
            &g,
            &actor,
            10,
            None,
            &HeldExternal::default(),
        )
        .unwrap();
    let q = k
        .prepare_change(
            "two",
            &h,
            change,
            &g,
            &actor,
            10,
            None,
            &HeldExternal::default(),
        )
        .unwrap();
    let mut a = FileStore::open(dir.path(), "knowledge", StoreKind::Knowledge).unwrap();
    let mut b = FileStore::open(dir.path(), "knowledge", StoreKind::Knowledge).unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let left = s.spawn(|| {
            barrier.wait();
            a.commit(p.request(&g, 10))
        });
        let right = s.spawn(|| {
            barrier.wait();
            b.commit(q.request(&g, 10))
        });
        let l = left.join().unwrap();
        let r = right.join().unwrap();
        assert_eq!(usize::from(l.is_ok()) + usize::from(r.is_ok()), 1);
        let rejected = if l.is_err() { l } else { r };
        assert!(matches!(
            rejected,
            Err(Error::StaleHead) | Err(Error::WriterBusy(_))
        ));
    });
}
#[test]
fn lookup_refuses_corrupt_optional_history_instead_of_returning_the_baseline() -> Result<()> {
    use lookup::{Layer, Query, lookup};
    let (_, g, actor) = setup();
    let dir = store_parent::fixture()?;
    let project = Attachment {
        store: "project".into(),
        required: false,
        ..attachment()
    };
    let domain = attachment();
    let mut upper = KnowledgeStore::open(dir.path().join("project"), &project.store)?;
    let mut lower = KnowledgeStore::open(dir.path().join("domain"), &domain.store)?;
    let first = head(upper.initialize("init", &g, &actor, 10)?);
    let middle = head(upper.rebind_policy("advance", &first, &g, &actor, 10)?);
    let latest = head(upper.rebind_policy("again", &middle, &g, &actor, 10)?);
    let initial = head(lower.initialize("init", &g, &actor, 10)?);
    lower.apply(
        "baseline",
        &initial,
        Change::Add {
            entry: entry(b"domain"),
            content: Some(b"domain".to_vec()),
        },
        &g,
        &actor,
        10,
    )?;
    let pinned = Attachment {
        mode: AttachmentMode::Pinned {
            snapshot: first.digest.clone(),
        },
        ..project.clone()
    };
    let held = HeldExternal::default();
    let layers = [
        Layer {
            store: &upper,
            attachment: &pinned,
            ceiling: &project,
            governance: &g,
            actor: &actor,
            held: &held,
        },
        Layer {
            store: &lower,
            attachment: &domain,
            ceiling: &domain,
            governance: &g,
            actor: &actor,
            held: &held,
        },
    ];
    let read = || {
        lookup(
            &layers,
            &Query::Inspect {
                entry: "note".into(),
            },
            10,
        )
    };
    assert_eq!(read()?.content.as_deref(), Some("domain"));
    for h in [first, middle, latest] {
        let path = upper.files().root().join(format!(
            "snapshots/{}.json",
            h.digest.as_str().trim_start_matches("sha256:")
        ));
        let bytes = std::fs::read(&path)?;
        std::fs::write(&path, b"{}")?;
        assert!(matches!(read(), Err(Error::Invalid(_))));
        std::fs::write(path, bytes)?;
    }
    let catalog = upper.files().root().join(".native/catalog.json");
    std::fs::write(&catalog, b"{}")?;
    assert!(matches!(read(), Err(Error::Protocol(_))));
    std::fs::remove_file(catalog)?;
    let page = read()?;
    assert_eq!(page.content.as_deref(), Some("domain"));
    assert_eq!(
        page.layers.first().map(|s| &s.access),
        Some(&Access::Unavailable)
    );
    Ok(())
}

#[test]
fn lookup_holds_a_required_pin_on_policy_change_or_revocation() -> Result<()> {
    use lookup::{Layer, Query, lookup};
    let (trust, mut g, actor) = setup();
    let dir = store_parent::fixture()?;
    let mut store = KnowledgeStore::open(&dir, "knowledge")?;
    let first = head(store.initialize("init", &g, &actor, 10)?);
    store.rebind_policy("advance", &first, &g, &actor, 10)?;
    let pinned = Attachment {
        mode: AttachmentMode::Pinned {
            snapshot: first.digest,
        },
        ..attachment()
    };
    trust.enroll("bob", Some("human-b"), 1000, 1)?;
    g.transfer_owner(&actor, &auth(&trust, &g, "bob"), 10)?;
    let current = auth(&trust, &g, "bob");
    let read = || {
        lookup(
            &[Layer {
                store: &store,
                attachment: &pinned,
                ceiling: &pinned,
                governance: &g,
                actor: &current,
                held: &HeldExternal::default(),
            }],
            &Query::Inspect {
                entry: "note".into(),
            },
            10,
        )
    };
    let stale = read()?;
    assert!(stale.held);
    assert_eq!(
        stale.layers.first().map(|s| &s.access),
        Some(&Access::Stale)
    );
    trust.revoke("bob")?;
    let denied = read()?;
    assert!(denied.held);
    assert_eq!(
        denied.layers.first().map(|s| &s.access),
        Some(&Access::Denied)
    );
    Ok(())
}

#[test]
fn optional_and_required_dispositions_are_distinct() {
    assert!(Access::<()>::Unavailable.holds_required(true));
    assert!(!Access::<()>::Unavailable.holds_required(false));
    assert!(Access::<()>::Empty.holds_required(true));
    assert_ne!(Access::<()>::Denied, Access::Unavailable);
    assert_ne!(Access::<()>::Stale, Access::Unindexed);
}

#[cfg(feature = "redb-store")]
#[test]
fn redb_obeys_shared_receipt_semantics() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let db = critx_state::redb_store::RedbStore::open(
        dir.path().join("state.redb"),
        "knowledge",
        StoreKind::Knowledge,
    )
    .unwrap();
    let k = KnowledgeStore::with_backend(dir.path().join("assets"), "knowledge", db).unwrap();
    exercise_authoritative_knowledge(k, &g, &actor);
    assert!(!dir.path().join("assets/.native/catalog.json").exists());
}
#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_obeys_shared_receipt_semantics() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let db = critx_state::sqlite_store::SqliteStore::open(
        dir.path().join("state.sqlite"),
        "knowledge",
        StoreKind::Knowledge,
    )
    .unwrap();
    let k = KnowledgeStore::with_backend(dir.path().join("assets"), "knowledge", db).unwrap();
    exercise_authoritative_knowledge(k, &g, &actor);
    assert!(!dir.path().join("assets/.native/catalog.json").exists());
}

#[test]
fn uncertain_projection_publication_reconciles_without_new_request() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let h = head(k.initialize("init", &g, &actor, 10).unwrap());
    // A real projection publication failure after the native catalog CAS.
    std::fs::remove_file(dir.path().join("store.json")).unwrap();
    std::fs::create_dir(dir.path().join("store.json")).unwrap();
    std::fs::write(
        dir.path().join("store.json/block"),
        b"owned test obstruction",
    )
    .unwrap();
    let p = k
        .apply(
            "add",
            &h,
            Change::Add {
                entry: entry(b"retained"),
                content: Some(b"retained".to_vec()),
            },
            &g,
            &actor,
            10,
        )
        .unwrap();
    let binding = match p {
        Publication::Uncertain { request, binding } => {
            assert_eq!(request, "add");
            binding
        }
        _ => panic!(),
    };
    let receipt = match k.reconcile("add", &binding).unwrap() {
        Readback::Published(r) => r,
        _ => panic!(),
    };
    assert_eq!(receipt.head.revision, 2);
    std::fs::remove_dir_all(dir.path().join("store.json")).unwrap();
    let mut native = FileStore::open(dir.path(), "knowledge", StoreKind::Knowledge).unwrap();
    native.repair_manifest().unwrap();
    assert!(native.manifest_is_current().unwrap());
    // Restoring a stale Git projection cannot replace the native accepted head.
    std::fs::write(dir.path().join("store.json"), b"{\"stale_git_merge\":true}").unwrap();
    assert!(!native.manifest_is_current().unwrap());
    assert_eq!(native.head().unwrap(), Some(receipt.head));
}

#[test]
fn attachment_selection_cannot_widen_host_policy() {
    let ceiling = attachment();
    let mut a = ceiling.clone();
    a.allowed_entries.insert("ungranted".into());
    assert!(a.constrain_to(&ceiling).is_err());
    a = ceiling.clone();
    a.write = true;
    assert!(a.constrain_to(&ceiling).is_err());
    a = ceiling.clone();
    a.disclose = true;
    assert!(a.constrain_to(&ceiling).is_err());
    a = ceiling.clone();
    a.required = false;
    assert!(a.constrain_to(&ceiling).is_err());
    a = ceiling.clone();
    a.allowed_entries.clear();
    a.constrain_to(&ceiling).unwrap();
}

#[test]
fn simultaneous_expected_head_writers_publish_exactly_one_revision() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let h = head(k.initialize("init", &g, &actor, 10).unwrap());
    let held = HeldExternal::default();
    let p = k
        .prepare_change(
            "parallel-one",
            &h,
            Change::Add {
                entry: entry(b"one"),
                content: Some(b"one".to_vec()),
            },
            &g,
            &actor,
            10,
            None,
            &held,
        )
        .unwrap();
    let q = k
        .prepare_change(
            "parallel-two",
            &h,
            Change::Add {
                entry: entry(b"two"),
                content: Some(b"two".to_vec()),
            },
            &g,
            &actor,
            10,
            None,
            &held,
        )
        .unwrap();
    let mut a = FileStore::open(dir.path(), "knowledge", StoreKind::Knowledge).unwrap();
    let mut b = FileStore::open(dir.path(), "knowledge", StoreKind::Knowledge).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let (one, two) = std::thread::scope(|s| {
        let first = s.spawn(|| {
            barrier.wait();
            a.commit(p.request(&g, 10))
        });
        let second = s.spawn(|| {
            barrier.wait();
            b.commit(q.request(&g, 10))
        });
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(
        usize::from(matches!(&one, Ok(Publication::Published(_))))
            + usize::from(matches!(&two, Ok(Publication::Published(_)))),
        1
    );
    for (result, prepared) in [(one, &p), (two, &q)] {
        match result {
            Ok(Publication::Published(_)) => (),
            Err(Error::WriterBusy(_) | Error::StaleHead) => assert!(matches!(
                a.commit(prepared.request(&g, 10)),
                Err(Error::StaleHead)
            )),
            other => panic!("unexpected concurrent publication: {other:?}"),
        }
    }
    assert_eq!(a.head().unwrap().unwrap().revision, 2);
}

#[test]
fn another_mission_with_equal_generations_cannot_read_or_take_over_knowledge() {
    let dir = store_parent::fixture().unwrap();
    let (trust, g, actor) = setup();
    let other = Governance::initialize("other-mission", &actor, trust, 10).unwrap();
    assert_eq!(
        g.mission().policy_generation,
        other.mission().policy_generation
    );
    let mut store = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let initial = head(store.initialize("init", &g, &actor, 10).unwrap());
    let current = head(
        store
            .apply(
                "add",
                &initial,
                Change::Add {
                    entry: entry(b"mission-private"),
                    content: Some(b"mission-private".to_vec()),
                },
                &g,
                &actor,
                10,
            )
            .unwrap(),
    );
    assert_eq!(
        store.list(&attachment(), &other, &actor, 10).unwrap(),
        Access::Denied
    );
    assert!(matches!(
        store.prepare_policy_rebind("takeover", &current, &other, &actor, 10),
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .history("note", &other, &actor, 10, None, &HeldExternal::default())
            .unwrap(),
        Access::Denied
    ));
    assert_eq!(store.files().head().unwrap(), Some(current));
}

#[test]
fn restored_external_history_reports_unavailable_without_held_source_bytes() {
    #[derive(Default)]
    struct PrivateArchive(std::cell::RefCell<BTreeMap<Digest, Vec<u8>>>);
    impl ArchiveSink for PrivateArchive {
        fn preserve(&self, bytes: &[u8], _: bool) -> Result<Digest> {
            let digest = Digest::from_bytes(bytes);
            self.0.borrow_mut().insert(digest.clone(), bytes.to_vec());
            Ok(digest)
        }
        fn read(&self, digest: &Digest) -> Result<Vec<u8>> {
            self.0
                .borrow()
                .get(digest)
                .cloned()
                .ok_or(Error::Unavailable)
        }
    }
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut store = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let initial = head(store.initialize("init", &g, &actor, 10).unwrap());
    let mut note = entry(b"private");
    note.sensitivity = Sensitivity::Restricted;
    note.body = Body::External {
        reference: "object:private".into(),
        digest: Digest::from_bytes(b"private"),
    };
    let created = head(
        store
            .apply(
                "add",
                &initial,
                Change::Add {
                    entry: note.clone(),
                    content: None,
                },
                &g,
                &actor,
                10,
            )
            .unwrap(),
    );
    let mut held = HeldExternal::default();
    held.supply(&g, &actor, "knowledge", b"private", note.body.digest(), 10)
        .unwrap();
    let archive = PrivateArchive::default();
    let purged = head(
        store
            .apply_using(
                "purge",
                &created,
                Change::Purge {
                    entry: "note".into(),
                    reason: "retirement".into(),
                    time: 10,
                },
                &g,
                &actor,
                10,
                Some(&archive),
                &held,
            )
            .unwrap(),
    );
    let snapshot: KnowledgeSnapshot = decode(&store.files().read(&purged).unwrap()).unwrap();
    let purge = binding(&snapshot.tombstones["note"]).unwrap();
    let prior = binding(&note).unwrap();
    note.revision = 2;
    note.parents = vec![prior.clone()];
    note.supersedes = Some(prior);
    note.restored_from = Some(purge.clone());
    store
        .apply_using(
            "restore",
            &purged,
            Change::Restore {
                entry: note,
                purge,
                content: None,
            },
            &g,
            &actor,
            10,
            Some(&archive),
            &held,
        )
        .unwrap();
    assert!(matches!(
        store
            .history(
                "note",
                &g,
                &actor,
                10,
                Some(&archive),
                &HeldExternal::default()
            )
            .unwrap(),
        Access::Unavailable
    ));
    assert!(
        matches!(store.history("note", &g, &actor, 10, Some(&archive), &held).unwrap(), Access::Ready(bundle) if bundle.revisions.len()==2 && bundle.content[&Digest::from_bytes(b"private")]=="private")
    );
}

#[cfg(any(feature = "redb-store", feature = "sqlite-store"))]
fn exercise_authoritative_knowledge<B: KnowledgeBackend + StateStore>(
    mut k: KnowledgeStore<B>,
    g: &Governance,
    actor: &AuthenticatedPrincipal,
) {
    let prepared = k.prepare_initialize("init", g, actor, 10).unwrap();
    let initial = head(k.backend_mut().commit(prepared.request(g, 10)).unwrap());
    assert_eq!(k.head().unwrap(), Some(initial.clone()));
    assert!(matches!(
        k.backend_mut().commit(prepared.request(g, 11)).unwrap(),
        Publication::Replayed(_)
    ));
    let active = head(
        k.apply(
            "add",
            &initial,
            Change::Add {
                entry: entry(b"DB-authoritative"),
                content: Some(b"DB-authoritative".to_vec()),
            },
            g,
            actor,
            10,
        )
        .unwrap(),
    );
    assert!(matches!(
        k.list(&attachment(), g, actor, 10).unwrap(),
        Access::Ready(_)
    ));
    let pinned = Attachment {
        mode: AttachmentMode::Pinned {
            snapshot: active.digest.clone(),
        },
        ..attachment()
    };
    assert!(
        matches!(k.inspect("note", &pinned, g, actor, &HeldExternal::default(), 10).unwrap(),
        Access::Ready((_, body)) if body == "DB-authoritative")
    );
    let retired = head(
        k.apply(
            "purge",
            &active,
            Change::Purge {
                entry: "note".into(),
                reason: "retired".into(),
                time: 10,
            },
            g,
            actor,
            10,
        )
        .unwrap(),
    );
    assert_eq!(k.head().unwrap(), Some(retired));
    assert_eq!(k.list(&pinned, g, actor, 10).unwrap(), Access::Empty);
    assert_eq!(
        k.search("DB", &pinned, g, actor, &HeldExternal::default(), 10)
            .unwrap(),
        Access::Empty
    );
    assert!(
        matches!(k.history("note", g, actor, 10, None, &HeldExternal::default()).unwrap(),
        Access::Ready(bundle) if bundle.content[&Digest::from_bytes(b"DB-authoritative")] == "DB-authoritative")
    );
}

fn exercise_unbounded_receipt_history<B: KnowledgeBackend + StateStore>(mut k: KnowledgeStore<B>) {
    let (_, g, actor) = setup();
    let first = k.prepare_initialize("old-request", &g, &actor, 10).unwrap();
    let receipt = match k.backend_mut().commit(first.request(&g, 10)).unwrap() {
        Publication::Published(receipt) => receipt,
        _ => panic!("initial publication"),
    };
    let mut current = receipt.head.clone();
    let mut retained = Vec::with_capacity(MAX_ENTITIES + 1);
    for n in 0..MAX_ENTITIES + 1 {
        let published = match k
            .rebind_policy(&format!("rebind-{n}"), &current, &g, &actor, 10)
            .unwrap()
        {
            Publication::Published(receipt) => receipt,
            _ => panic!("new request publication"),
        };
        current = published.head.clone();
        retained.push(published);
    }
    assert!(current.revision > MAX_ENTITIES as u64);
    assert_eq!(
        k.backend_mut().commit(first.request(&g, 10)).unwrap(),
        Publication::Replayed(receipt.clone())
    );
    assert_eq!(
        k.reconcile("old-request", &receipt.binding).unwrap(),
        Readback::Published(receipt)
    );
    for receipt in retained {
        assert_eq!(
            k.reconcile(&receipt.request, &receipt.binding).unwrap(),
            Readback::Published(receipt)
        );
    }
    let changed = k
        .prepare_policy_rebind("old-request", &current, &g, &actor, 10)
        .unwrap();
    assert!(matches!(
        k.backend_mut().commit(changed.request(&g, 10)),
        Err(Error::RequestConflict)
    ));
    assert_eq!(k.head().unwrap(), Some(current));
}

#[test]
fn files_retains_replay_history_beyond_4096_commits_and_reopens() {
    let dir = store_parent::fixture().unwrap();
    exercise_unbounded_receipt_history(KnowledgeStore::open(dir.path(), "knowledge").unwrap());
    let reopened = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    assert!(reopened.head().unwrap().unwrap().revision > MAX_ENTITIES as u64);
    let (_, g, actor) = setup();
    let old = reopened
        .prepare_initialize("old-request", &g, &actor, 10)
        .unwrap();
    let mut reopened = reopened;
    assert!(matches!(
        reopened.backend_mut().commit(old.request(&g, 10)).unwrap(),
        Publication::Replayed(_)
    ));
}

#[cfg(feature = "redb-store")]
#[test]
fn redb_retains_replay_history_beyond_4096_commits() {
    let dir = store_parent::fixture().unwrap();
    let backend = critx_state::redb_store::RedbStore::open(
        dir.path().join("state.redb"),
        "knowledge",
        StoreKind::Knowledge,
    )
    .unwrap();
    exercise_unbounded_receipt_history(
        KnowledgeStore::with_backend(dir.path().join("assets"), "knowledge", backend).unwrap(),
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_retains_replay_history_beyond_4096_commits() {
    let dir = store_parent::fixture().unwrap();
    let backend = critx_state::sqlite_store::SqliteStore::open(
        dir.path().join("state.sqlite"),
        "knowledge",
        StoreKind::Knowledge,
    )
    .unwrap();
    exercise_unbounded_receipt_history(
        KnowledgeStore::with_backend(dir.path().join("assets"), "knowledge", backend).unwrap(),
    );
}

#[test]
fn unpublished_receipt_index_leaves_never_become_replay_authority() {
    let dir = store_parent::fixture().unwrap();
    let (_, g, actor) = setup();
    let mut k = KnowledgeStore::open(dir.path(), "knowledge").unwrap();
    let initial = head(k.initialize("init", &g, &actor, 10).unwrap());
    let obstruction = dir.path().join(".native/head-aborted.pending");
    std::fs::create_dir(&obstruction).unwrap();
    let prepared = k
        .prepare_policy_rebind("aborted", &initial, &g, &actor, 10)
        .unwrap();
    let binding = match k.backend_mut().commit(prepared.request(&g, 10)).unwrap() {
        Publication::Uncertain { binding, .. } => binding,
        _ => panic!("obstructed head must be uncertain"),
    };
    assert_eq!(
        k.reconcile("aborted", &binding).unwrap(),
        Readback::NotPublished
    );
    std::fs::remove_dir(&obstruction).unwrap();
    let committed = head(k.rebind_policy("winner", &initial, &g, &actor, 10).unwrap());
    assert_eq!(
        k.reconcile("aborted", &binding).unwrap(),
        Readback::NotPublished
    );
    assert!(matches!(
        k.backend_mut().commit(prepared.request(&g, 10)),
        Err(Error::StaleHead)
    ));
    assert_eq!(k.head().unwrap(), Some(committed));
}

#[cfg(feature = "redb-store")]
#[test]
fn retained_redb_refuses_missing_database_catalog_and_head_without_repair() {
    use critx_state::redb_store::RedbStore;
    use redb::{Database, ReadableDatabase, TableDefinition};
    let dir = store_parent::fixture().unwrap();
    let path = dir.path().join("retained.redb");
    assert!(RedbStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    assert!(!path.exists());
    let store = RedbStore::open(&path, "knowledge", StoreKind::Knowledge).unwrap();
    assert!(store.head().unwrap().is_none());
    drop(store);
    assert!(RedbStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    const DATA: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("critx_state_v1");
    let database = Database::open(&path).unwrap();
    let transaction = database.begin_write().unwrap();
    {
        transaction
            .open_table(DATA)
            .unwrap()
            .remove("catalog")
            .unwrap();
    }
    transaction.commit().unwrap();
    drop(database);
    assert!(RedbStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    let database = Database::open(&path).unwrap();
    let transaction = database.begin_read().unwrap();
    assert!(
        transaction
            .open_table(DATA)
            .unwrap()
            .get("catalog")
            .unwrap()
            .is_none()
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn retained_sqlite_refuses_missing_database_catalog_and_head_without_repair() {
    use critx_state::sqlite_store::SqliteStore;
    let dir = store_parent::fixture().unwrap();
    let path = dir.path().join("retained.sqlite");
    assert!(SqliteStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    assert!(!path.exists());
    let store = SqliteStore::open(&path, "knowledge", StoreKind::Knowledge).unwrap();
    assert!(store.head().unwrap().is_none());
    drop(store);
    assert!(SqliteStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    let database = rusqlite::Connection::open(&path).unwrap();
    database
        .execute(
            "DELETE FROM critx_state_catalog_v1 WHERE store='knowledge'",
            [],
        )
        .unwrap();
    drop(database);
    assert!(SqliteStore::open_existing(&path, "knowledge", StoreKind::Knowledge).is_err());
    let database = rusqlite::Connection::open(&path).unwrap();
    let count: i64 = database
        .query_row("SELECT COUNT(*) FROM critx_state_catalog_v1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}
