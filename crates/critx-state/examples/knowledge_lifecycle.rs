//! Run: cargo run -p critx-state --example knowledge_lifecycle --no-default-features
//! Creates and removes its own newly created temporary directory only.
use critx_state::{Error, Result, governance::*, knowledge::*, records::*, store::*};
use critx_wire::Digest;
use std::{collections::BTreeSet, path::PathBuf};
#[derive(Debug)]
struct OwnedTemp(PathBuf);
impl Drop for OwnedTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn published(p: Publication) -> Result<Head> {
    match p {
        Publication::Published(r) | Publication::Replayed(r) => Ok(r.head),
        Publication::Uncertain { request, binding } => {
            eprintln!(
                "Uncertain request {request}: {binding}; reconcile this same request before continuing"
            );
            Err(Error::Unavailable)
        }
    }
}
fn main() -> Result<()> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid("clock before epoch"))?
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "critx-owned-knowledge-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir(&path)?;
    let owned = OwnedTemp(path);
    // This example's host explicitly enrolls its synthetic example principal.
    // Real hosts perform credential/enrollment verification before these methods.
    let trust = HostTrust::default();
    trust.enroll("example-owner", Some("example-human"), 1000, 1)?;
    let actor = trust.authenticate("example-owner", 1, 10, 1, 1)?;
    let governance = Governance::initialize("example-mission", &actor, trust.clone(), 10)?;
    let mut store = KnowledgeStore::open(&owned.0, "example-store")?;
    let initial = published(store.initialize("initialize", &governance, &actor, 10)?)?;
    let mut e = Entry {
        id: "example-note".into(),
        revision: 1,
        parents: vec![],
        kind: KnowledgeKind::Observation,
        title: "Example retained observation".into(),
        author: "example-owner".into(),
        created: 10,
        changed: 10,
        sources: vec![],
        sensitivity: Sensitivity::Repository,
        validity: Validity {
            not_before: 0,
            expires: 1000,
            revoked: false,
        },
        body: Body::Held {
            digest: Digest::from_bytes(b"first exact narrative\n"),
        },
        supersedes: None,
        restored_from: None,
    };
    let created = published(store.apply(
        "create",
        &initial,
        Change::Add {
            entry: e.clone(),
            content: Some(b"first exact narrative\n".to_vec()),
        },
        &governance,
        &actor,
        10,
    )?)?;
    println!("create: revision {}", created.revision);
    let prior = binding(&e)?;
    e.revision = 2;
    e.parents = vec![prior.clone()];
    e.supersedes = Some(prior);
    e.body = Body::Held {
        digest: Digest::from_bytes(b"revised exact narrative\n"),
    };
    let revised = published(store.apply(
        "revise",
        &created,
        Change::Revise {
            entry: e.clone(),
            content: Some(b"revised exact narrative\n".to_vec()),
        },
        &governance,
        &actor,
        10,
    )?)?;
    println!("revise: revision {}", revised.revision);
    let conflict = store.apply(
        "stale-change",
        &initial,
        Change::Add {
            entry: Entry {
                id: "other-note".into(),
                revision: 1,
                parents: vec![],
                supersedes: None,
                ..e.clone()
            },
            content: None,
        },
        &governance,
        &actor,
        10,
    );
    if !matches!(conflict, Err(Error::StaleHead)) {
        return Err(Error::Invalid("expected stale head conflict"));
    }
    println!("conflict: stale expected head held");
    let purged = published(store.apply(
        "purge",
        &revised,
        Change::Purge {
            entry: e.id.clone(),
            reason: "example archive-preserving retirement".into(),
            time: 10,
        },
        &governance,
        &actor,
        10,
    )?)?;
    let s: KnowledgeSnapshot = decode(&store.files().read(&purged)?)?;
    let tomb = s
        .tombstones
        .get(&e.id)
        .ok_or(Error::Invalid("missing purge receipt"))?;
    println!(
        "purge: revision {}, verified archive {}",
        purged.revision, tomb.archive
    );
    let archive = store.history(
        &e.id,
        &governance,
        &actor,
        10,
        None,
        &HeldExternal::default(),
    )?;
    if !matches!(&archive,Access::Ready(b) if b.revisions.len()==2) {
        return Err(Error::Invalid("archive history incomplete"));
    }
    let prior = binding(&e)?;
    let purge = binding(tomb)?;
    e.revision = 3;
    e.parents = vec![prior.clone()];
    e.supersedes = Some(prior);
    e.restored_from = Some(purge.clone());
    let restored = published(store.apply(
        "restore",
        &purged,
        Change::Restore {
            entry: e.clone(),
            purge,
            content: None,
        },
        &governance,
        &actor,
        10,
    )?)?;
    let a = Attachment {
        store: "example-store".into(),
        owner: "example-owner".into(),
        mode: AttachmentMode::Live,
        required: true,
        allowed_entries: BTreeSet::from([e.id.clone()]),
        read: true,
        write: false,
        disclose: false,
    };
    if !matches!(store.inspect(&e.id,&a,&governance,&actor,&HeldExternal::default(),10)?,Access::Ready((_,body)) if body=="revised exact narrative\n")
    {
        return Err(Error::Invalid("restored content mismatch"));
    }
    println!(
        "restore: revision {}, new entry revision {}; old tombstone retained",
        restored.revision, e.revision
    );
    let other = Governance::initialize("other-mission", &actor, trust, 10)?;
    if !matches!(store.list(&a, &other, &actor, 10)?, Access::Denied)
        || !matches!(
            store.prepare_policy_rebind("takeover", &restored, &other, &actor, 10),
            Err(Error::Denied)
        )
    {
        return Err(Error::Invalid("cross-mission custody bypass"));
    }
    println!("isolation: equal-generation foreign mission cannot read or take over");
    Ok(())
}
