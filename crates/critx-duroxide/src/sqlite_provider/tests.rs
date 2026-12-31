use super::{Connection, Digest, Error, SqliteProvider, SqliteSelection};
use duroxide::{
    Event, EventKind,
    providers::{
        ExecutionMetadata, Provider, ProviderAdmin, ScheduledActivityIdentifier,
        SessionFetchConfig, TagFilter, WorkItem,
    },
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub(crate) type Test = Result<(), Box<dyn std::error::Error>>;
const LOCK: Duration = Duration::from_secs(60);
pub(crate) struct Fixture(pub PathBuf);
impl Fixture {
    pub(crate) fn new() -> std::io::Result<Self> {
        static ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::current_dir()?.join(format!(
            ".sqlite-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
    pub(crate) fn selection(&self) -> crate::Result<SqliteSelection> {
        Self::at(&self.0)
    }
    pub(crate) fn at(dir: &std::path::Path) -> crate::Result<SqliteSelection> {
        SqliteSelection::new(
            dir.join("db"),
            "critx_fixture".into(),
            Digest::from_bytes(b"policy"),
            Digest::from_bytes(b"original"),
            "ledger".into(),
            "mission".into(),
        )
    }
    pub(crate) fn store(&self) -> crate::Result<SqliteProvider> {
        SqliteProvider::bootstrap(self.selection()?)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _cleanup = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn f01_every_connection_is_full_wal_and_immediate() -> Test {
    let f = Fixture::new()?;
    for create in [true, false] {
        let p = if create {
            f.store()?
        } else {
            SqliteProvider::open(f.selection()?)?
        };
        p.write(|db| {
            let (mode, sync, fk, timeout): (String, u32, u32, u32) = db.query_row(
                "SELECT journal_mode,synchronous,foreign_keys,timeout
                     FROM pragma_journal_mode,pragma_synchronous,pragma_foreign_keys,
                     pragma_busy_timeout",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            assert_eq!((mode.as_str(), sync, fk), ("wal", 2, 1));
            assert!(timeout >= 5000);
            let probe = Connection::open(f.0.join("db"))?;
            probe.busy_timeout(Duration::ZERO)?;
            assert!(probe.execute_batch("BEGIN IMMEDIATE").is_err());
            Ok(())
        })?;
        p.checkpoint()?;
    }
    Ok(())
}
#[test]
fn f02_custody_is_exclusive_and_private() -> Test {
    let f = Fixture::new()?;
    let p = f.store()?;
    for name in ["db", "db.lock"] {
        assert_eq!(
            fs::metadata(f.0.join(name))?.permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(matches!(
        SqliteProvider::open(f.selection()?),
        Err(Error::Busy)
    ));
    drop(p);
    assert!(matches!(f.store(), Err(Error::Conflict)));
    fs::set_permissions(&f.0, fs::Permissions::from_mode(0o755))?;
    assert!(SqliteProvider::open(f.selection()?).is_err());
    Ok(())
}
#[test]
fn f03_reopen_never_enrolls_missing_or_foreign_history() -> Test {
    let f = Fixture::new()?;
    assert!(matches!(
        SqliteProvider::open(f.selection()?),
        Err(Error::Restore(_))
    ));
    assert!(!f.0.join("db").exists());
    let p = f.store()?;
    assert_eq!(p.identity(), f.selection()?.identity());
    let mut other = f.selection()?;
    other.identity.namespace = "critx_other".into();
    let another_history = SqliteSelection::new(
        format!("sqlite://{}", f.0.join("db").display()),
        "critx_fixture".into(),
        Digest::from_bytes(b"policy"),
        Digest::from_bytes(b"different"),
        "ledger".into(),
        "mission".into(),
    )?;
    assert_ne!(p.identity(), another_history.identity());
    drop(p);
    assert!(matches!(
        SqliteProvider::open(another_history),
        Err(Error::Restore(_))
    ));
    assert!(matches!(
        SqliteProvider::open(other),
        Err(Error::Restore(_))
    ));
    for sql in [
        "UPDATE critx_history SET binding='wrong'",
        "DROP TABLE critx_history",
    ] {
        Connection::open(f.0.join("db"))?.execute_batch(sql)?;
        assert!(matches!(
            SqliteProvider::open(f.selection()?),
            Err(Error::Restore(_))
        ));
    }
    Ok(())
}
pub(crate) fn start() -> WorkItem {
    WorkItem::StartOrchestration {
        instance: "root".into(),
        orchestration: "test".into(),
        input: String::new(),
        version: None,
        parent_instance: None,
        parent_id: None,
        parent_execution_id: None,
        execution_id: 1,
    }
}
pub(crate) fn job(id: u64) -> WorkItem {
    WorkItem::ActivityExecute {
        instance: "root".into(),
        execution_id: 1,
        id,
        name: "task".into(),
        input: String::new(),
        session_id: Some("session".into()),
        tag: Some("local".into()),
    }
}
fn metadata() -> ExecutionMetadata {
    ExecutionMetadata {
        orchestration_name: Some("test".into()),
        orchestration_version: Some("1".into()),
        status: Some("Running".into()),
        ..ExecutionMetadata::default()
    }
}
async fn batch(p: &SqliteProvider) -> Result<String, Box<dyn std::error::Error>> {
    let (b, t, n) = p
        .fetch_orchestration_item(LOCK, Duration::ZERO, None)
        .await?
        .ok_or("missing batch")?;
    assert_eq!((b.messages.len(), n), (1, 1));
    Ok(t)
}
#[tokio::test]
async fn f04_arrivals_during_a_turn_survive_atomic_ack() -> Test {
    let f = Fixture::new()?;
    let p = f.store()?;
    p.enqueue_for_orchestrator(
        WorkItem::QueueMessage {
            instance: "root".into(),
            name: "before-start".into(),
            data: String::new(),
        },
        None,
    )
    .await?;
    assert!(
        p.fetch_orchestration_item(LOCK, Duration::ZERO, None)
            .await?
            .is_none()
    );
    assert_eq!(p.get_queue_depths().await?.orchestrator_queue, 0);
    p.enqueue_for_orchestrator(start(), None).await?;
    let t = batch(&p).await?;
    p.enqueue_for_orchestrator(
        WorkItem::QueueMessage {
            instance: "root".into(),
            name: "resume".into(),
            data: String::new(),
        },
        None,
    )
    .await?;
    assert!(
        p.fetch_orchestration_item(LOCK, Duration::ZERO, None)
            .await?
            .is_none()
    );
    p.ack_orchestration_item(&t, 1, vec![], vec![], vec![], metadata(), vec![])
        .await?;
    assert!(p.renew_orchestration_item_lock(&t, LOCK).await.is_err());
    let next = batch(&p).await?;
    p.abandon_orchestration_item(&next, None, true).await?;
    assert_ne!(batch(&p).await?, next);
    Ok(())
}
#[tokio::test]
async fn f05_bad_ack_rolls_back_history_workers_and_lease() -> Test {
    let f = Fixture::new()?;
    let p = f.store()?;
    p.enqueue_for_orchestrator(start(), None).await?;
    let t = batch(&p).await?;
    let event = Event::with_event_id(1, "root", 1, None, EventKind::KeyValuesCleared);
    assert!(
        p.ack_orchestration_item(
            &t,
            1,
            vec![event],
            vec![job(1)],
            vec![job(2)],
            metadata(),
            vec![]
        )
        .await
        .is_err()
    );
    assert_eq!(p.read("root").await?, vec![]);
    assert_eq!(p.list_instances().await?, Vec::<String>::new());
    assert_eq!(p.get_queue_depths().await?.worker_queue, 0);
    p.renew_orchestration_item_lock(&t, LOCK).await?;
    Ok(())
}
#[tokio::test]
async fn f06_session_ownership_tag_filter_and_cancellation_steal() -> Test {
    let f = Fixture::new()?;
    let p = f.store()?;
    let owner = SessionFetchConfig {
        owner_id: "one".into(),
        lock_timeout: LOCK,
    };
    let other = SessionFetchConfig {
        owner_id: "two".into(),
        lock_timeout: LOCK,
    };
    p.enqueue_for_worker(job(1)).await?;
    p.enqueue_for_worker(job(2)).await?;
    let fetch = |session, tag| p.fetch_work_item(LOCK, Duration::ZERO, session, tag);
    assert!(fetch(None, &TagFilter::Any).await?.is_none());
    assert!(
        fetch(Some(&owner), &TagFilter::DefaultOnly)
            .await?
            .is_none()
    );
    let (_, t, _) = fetch(Some(&owner), &TagFilter::Any)
        .await?
        .ok_or("missing job")?;
    assert!(fetch(Some(&other), &TagFilter::Any).await?.is_none());
    assert_eq!(p.renew_session_lock(&["one"], LOCK, LOCK).await?, 1);
    p.enqueue_for_orchestrator(start(), None).await?;
    p.ack_orchestration_item(
        &batch(&p).await?,
        1,
        vec![],
        vec![],
        vec![],
        metadata(),
        vec![ScheduledActivityIdentifier {
            instance: "root".into(),
            execution_id: 1,
            activity_id: 1,
        }],
    )
    .await?;
    assert!(p.ack_work_item(&t, None).await.is_err());
    let (_, t, _) = fetch(Some(&owner), &TagFilter::Any)
        .await?
        .ok_or("missing second job")?;
    p.abandon_work_item(&t, None, true).await?;
    let (_, next, n) = fetch(Some(&owner), &TagFilter::Any)
        .await?
        .ok_or("lost abandoned job")?;
    assert_eq!(n, 1);
    assert_ne!(next, t);
    Ok(())
}
#[tokio::test]
async fn f07_kv_and_custom_status_survive_reopen() -> Test {
    let f = Fixture::new()?;
    let p = f.store()?;
    p.enqueue_for_orchestrator(start(), None).await?;
    let t = batch(&p).await?;
    let delta = vec![
        Event::with_event_id(
            1,
            "root",
            1,
            None,
            EventKind::KeyValueSet {
                key: "key".into(),
                value: "value".into(),
                last_updated_at_ms: 30,
            },
        ),
        Event::with_event_id(
            2,
            "root",
            1,
            None,
            EventKind::CustomStatusUpdated {
                status: Some("ready".into()),
            },
        ),
    ];
    p.ack_orchestration_item(&t, 1, delta.clone(), vec![], vec![], metadata(), vec![])
        .await?;
    drop(p);
    let p = SqliteProvider::open(f.selection()?)?;
    assert_eq!(p.read("root").await?, delta);
    assert_eq!(
        p.get_custom_status("root", 0).await?,
        Some((Some("ready".into()), 1))
    );
    assert_eq!(p.get_custom_status("root", 1).await?, None);
    assert_eq!(
        p.get_kv_value("root", "key").await?.as_deref(),
        Some("value")
    );
    assert_eq!(p.get_system_metrics().await?.total_events, 2);
    assert_eq!(
        p.get_instance_stats("root")
            .await?
            .ok_or("stats")?
            .kv_total_value_bytes,
        5
    );
    Ok(())
}

use crate::round::{Access, Wake};
use critx_state::{
    governance::{Capability, Governance, HostTrust},
    ledger::{Permission, permission_scope},
    release::{Closure, Entry},
};

fn scopes(
    p: &SqliteProvider,
) -> Result<(Governance, Capability, Capability), Box<dyn std::error::Error>> {
    let trust = HostTrust::default();
    trust.enroll("owner", Some("person"), 100, 1)?;
    let actor = trust.authenticate("owner", 1, 10, 1, 1)?;
    let g = Governance::initialize("mission", &actor, trust, 10)?;
    let cap = |permission| {
        g.authorize(
            &actor,
            &permission_scope("mission", "ledger", p.identity(), None, permission),
            10,
        )
    };
    let manage = cap(Permission::Manage)?;
    let observe = cap(Permission::Observe)?;
    Ok((g, manage, observe))
}
#[tokio::test]
async fn f08_publisher_commits_head_receipt_and_original_together() -> Test {
    use critx_state::{
        execution::transaction::{PreparedTransaction, TransactionOutcome},
        ledger::{self, LedgerSnapshot},
    };
    let f = Fixture::new()?;
    let p = f.store()?;
    let (g, manage, _) = scopes(&p)?;
    let access = Access {
        governance: &g,
        capability: &manage,
        now: || 10,
    };
    let (input, mut publisher) = p.publisher(access).await?;
    let intent = Digest::from_bytes(b"initialize");
    let next = LedgerSnapshot {
        format: ledger::FORMAT.into(),
        store: input.store.clone(),
        mission: input.mission.clone(),
        provider: input.provider.clone(),
        revision: 1,
        parent: None,
        next_fence: 0,
        operations: std::collections::BTreeMap::new(),
        last_request: "init".into(),
        intent: intent.clone(),
        last_scope: manage.scope().clone(),
    };
    let prepared = PreparedTransaction::prepare(
        input,
        "init",
        intent,
        next,
        Permission::Manage,
        None,
        &g,
        &manage,
        10,
    )?;
    assert!(matches!(
        prepared.publish(&mut publisher).await?,
        TransactionOutcome::Published { .. }
    ));
    drop(publisher);
    drop(p);
    let p = SqliteProvider::open(f.selection()?)?;
    let (input, _publisher) = p.publisher(access).await?;
    assert_eq!(
        input.head.as_ref(),
        input.receipts.get("init").map(|r| &r.head)
    );
    assert_eq!(input.snapshots.len(), 1);
    Ok(())
}
struct Train {
    round: String,
    genesis: Digest,
    deliveries: AtomicU64,
}
impl crate::engineering::EngineeringActivities for Train {
    fn train(&self) -> Option<&dyn crate::round::NativeActivities> {
        Some(self)
    }
}
impl crate::round::NativeActivities for Train {
    fn ready<'a>(
        &'a self,
        round: &'a str,
        genesis: &'a Digest,
    ) -> crate::NativeFuture<'a, crate::round::Ready> {
        Box::pin(async move {
            if self.round != round || self.genesis != *genesis {
                return Err(Error::Conflict);
            }
            Ok(crate::round::Ready {
                members: if self.deliveries.load(Ordering::Acquire) == 0 {
                    vec!["scan".into()]
                } else {
                    vec![]
                },
                retry_ms: None,
            })
        })
    }
    fn deliver<'a>(
        &'a self,
        round: &'a str,
        genesis: &'a Digest,
        member: &'a str,
        _: &'a duroxide::ActivityContext,
    ) -> crate::NativeFuture<'a, ()> {
        Box::pin(async move {
            if self.round != round || self.genesis != *genesis || member != "scan" {
                return Err(Error::Conflict);
            }
            self.deliveries.fetch_add(1, Ordering::Release);
            Ok(())
        })
    }
}
async fn run_train(provider: &Arc<SqliteProvider>, id: &str, genesis: &Digest) -> Test {
    let train = Arc::new(Train {
        round: id.into(),
        genesis: genesis.clone(),
        deliveries: AtomicU64::new(0),
    });
    let host = crate::EngineeringMissionHost::new(Arc::clone(provider));
    let worker = host.worker(train.clone(), 2).await?;
    let mut changes = provider.changes.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = provider.read(&crate::round::instance(id)).await?;
            if events
                .iter()
                .any(|e| matches!(e.kind, EventKind::QueueSubscribed { .. }))
            {
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e.kind, EventKind::TimerCreated { .. }))
                );
                return Ok::<(), Box<dyn std::error::Error>>(());
            }
            changes.changed().await?;
        }
    })
    .await??;
    assert_eq!(train.deliveries.load(Ordering::Acquire), 1);
    worker.shutdown(100).await?;
    Ok(())
}
#[tokio::test]
async fn f09_round_replays_original_jsonl_and_objects_and_fences_wake() -> Test {
    use critx_wire::{Bytes, Key};
    let fixture = Fixture::new()?;
    let provider = Arc::new(fixture.store()?);
    let (g, manage, observe) = scopes(&provider)?;
    let write = Access {
        governance: &g,
        capability: &manage,
        now: || 10,
    };
    let read = Access {
        capability: &observe,
        ..write
    };
    let Entry::Admission {
        membership: Some(mut membership),
        revision,
    } = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/unique-destinations.json"
    ))?
    else {
        return Err("admission required".into());
    };
    membership.provider = provider.identity().clone();
    membership.history = fixture.selection()?.history().clone();
    let id = membership.round.clone();
    let r = provider.admit_round(write, *membership, revision)?;
    assert!(
        provider
            .wake_round(&id, &Digest::from_bytes(b"wrong"), write)
            .is_err()
    );
    assert_eq!(
        provider.wake_round(&id, &r.genesis, write)?,
        Wake::Submitted
    );
    assert_eq!(provider.wake_round(&id, &r.genesis, write)?, Wake::Pending);
    assert_eq!(provider.get_queue_depths().await?.orchestrator_queue, 1);
    run_train(&provider, &id, &r.genesis).await?;
    assert_eq!(provider.wake_round(&id, &r.genesis, write)?, Wake::Visible);
    let b = Bytes::of(Key::parse("original")?, b"data");
    provider.retain_round_object(write, &b, b"data")?;
    assert!(provider.retain_round_object(write, &b, b"Data").is_err());
    provider.append_round(
        &id,
        &r.head,
        write,
        vec![Entry::Closed {
            closure: Closure::Retired,
        }],
    )?;
    let journal = provider.observe_round(&id, read, true)?.journal;
    assert_eq!(journal.split(|c| *c == b'\n').count(), 3);
    drop(provider);
    let provider = SqliteProvider::open(fixture.selection()?)?;
    assert_eq!(provider.observe_round(&id, read, true)?.journal, journal);
    assert_eq!(provider.capture_at(&id, 1, read)?.head, r.genesis);
    assert_eq!(
        provider.capture_round(&id, None, read)?.closure,
        Some(Closure::Retired)
    );
    assert_eq!(provider.round_object(read, &b)?, b"data");
    assert_eq!(provider.round_history(&id, read)?.len(), 2);
    provider.write(|db| {
        db.execute("UPDATE round_journal SET body=x'00' WHERE sequence=2", [])?;
        Ok(())
    })?;
    assert!(provider.capture_at(&id, 1, read).is_err());
    Ok(())
}
