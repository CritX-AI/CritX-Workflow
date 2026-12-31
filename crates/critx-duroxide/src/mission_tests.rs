use super::{
    EngineeringMissionHost, MissionCursor, MissionStatus as Status, SubmissionHandle, registry,
    worktree_id,
};
use crate::{
    Error, NativeFuture, Result, SqliteProvider,
    engineering::{
        ArtifactReceipt, Attempt, ContextCompact, DelegateAttempt, EngineeringActivities,
        MissionIntent, MissionStep, Stage, StageReceipt, Verdict,
    },
    sqlite_provider::tests::{Fixture, Test},
};
use critx_wire::Digest;
use duroxide::{
    EventKind,
    providers::{Provider, ProviderAdmin},
    runtime::replay_engine::{ReplayEngine, TurnResult},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

fn hash(s: &str) -> Digest {
    Digest::from_bytes(s.as_bytes())
}
const LIMIT: Duration = Duration::from_secs(10);
fn worktree(f: &Fixture, name: &str) -> std::io::Result<PathBuf> {
    let dir = f.0.join(name);
    let admin = f.0.join("worktrees").join(name);
    fs::create_dir(&dir)?;
    fs::create_dir_all(&admin)?;
    fs::write(dir.join(".git"), format!("gitdir: {}\n", admin.display()))?;
    fs::write(admin.join("gitdir"), format!("{}/.git\n", dir.display()))?;
    Ok(dir)
}
fn verify() -> MissionStep {
    let stage = Stage {
        suite: "json-syntax".into(),
        target: critx_runners::HOST.into(),
        source: hash("input"),
        needs: BTreeSet::new(),
    };
    let check = Stage {
        suite: "json-keys".into(),
        needs: BTreeSet::from(["json-syntax".into()]),
        ..stage.clone()
    };
    MissionStep::VerifyCampaign(BTreeMap::from([
        ("json-keys".into(), check),
        ("json-syntax".into(), stage),
    ]))
}
fn gate() -> MissionStep {
    MissionStep::Wait {
        key: hash("subject"),
        revision: 7,
        until_ms: None,
    }
}
fn compact() -> MissionStep {
    MissionStep::ContextCompact(ContextCompact {
        boundary: hash("turn"),
        tiers: 2,
    })
}
fn delegate() -> MissionStep {
    MissionStep::DelegatedWork(DelegateAttempt {
        brief: hash("brief"),
        timeout_ms: 5000,
    })
}
fn plan(steps: Vec<MissionStep>) -> MissionIntent {
    MissionIntent {
        capture: hash("manifest"),
        projection: hash("projection"),
        worktree: hash("tree"),
        steps,
        parent_checkpoint: None,
    }
}
#[derive(Default)]
struct Native {
    calls: Mutex<Vec<(String, Option<Digest>)>>,
    tree: PathBuf,
    verdict: Option<Verdict>,
    lost: bool,
    observations: Mutex<Vec<StageReceipt>>,
    corrupt: bool,
    live: bool,
}
impl EngineeringActivities for Native {
    fn execute_once<'a>(&'a self, a: &'a Attempt, s: &'a Stage) -> NativeFuture<'a, StageReceipt> {
        Box::pin(async move {
            self.calls
                .lock()
                .map_err(|_e| Error::Storage)?
                .push((s.suite.clone(), a.steering.clone()));
            let bytes = vec![42; 3 * 1024 * 1024];
            let id =
                s.runner_attempt(&a.campaign, a.stage_key.as_deref().ok_or(Error::Conflict)?)?;
            let observed = StageReceipt {
                campaign: a.campaign.clone(),
                fence: a.fence.clone(),
                source: s.source.clone(),
                attempt_sha256: id.digest().map_err(|_e| Error::Conflict)?,
                stage: a.job.clone(),
                verdict: self.verdict.unwrap_or(Verdict::Passed),
                artifacts: vec![
                    ArtifactReceipt {
                        sha256: Digest::from_bytes(&bytes),
                        bytes: bytes.len() as u64,
                    },
                    ArtifactReceipt {
                        sha256: hash("examination"),
                        bytes: 11,
                    },
                ],
            };
            self.observations
                .lock()
                .map_err(|_e| Error::Storage)?
                .push(observed.clone());
            if self.lost {
                return Err(Error::Unknown);
            }
            Ok(observed)
        })
    }
    fn delegate(
        &self,
        _a: &Attempt,
        _task: &DelegateAttempt,
    ) -> Result<(PathBuf, tokio::process::Command)> {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            if self.live {
                "trap '' TERM; exec sleep 30"
            } else {
                "exit 0"
            },
        ]);
        Ok((self.tree.clone(), cmd))
    }
    fn manifest<'a>(&'a self, _: &'a Digest) -> NativeFuture<'a, Vec<Digest>> {
        Box::pin(async { Ok(vec![hash("original")]) })
    }
    fn chunk<'a>(&'a self, _: &'a Digest) -> NativeFuture<'a, Vec<u8>> {
        Box::pin(async move {
            Ok(if self.corrupt {
                b"Original".to_vec()
            } else {
                b"original".to_vec()
            })
        })
    }
    fn project<'a>(&'a self, _: &'a Attempt, _: &'a Digest) -> NativeFuture<'a, Digest> {
        Box::pin(async { Ok(hash("latched")) })
    }
    fn summarize<'a>(
        &'a self,
        _: &'a Attempt,
        _: u8,
        source: &'a Digest,
    ) -> NativeFuture<'a, Digest> {
        Box::pin(async move { Ok(hash(source.as_str())) })
    }
}
async fn until(p: &SqliteProvider, mut condition: impl FnMut() -> Result<bool>) -> Result<()> {
    let mut changes = p.changes.subscribe();
    tokio::time::timeout(LIMIT, async {
        while !condition()? {
            changes.changed().await.map_err(|_e| Error::Storage)?;
        }
        Ok(())
    })
    .await
    .map_err(|_e| Error::Invalid("event timeout"))?
}
async fn finished(host: &EngineeringMissionHost, h: &SubmissionHandle) -> Test {
    until(&host.store, || {
        host.store.read_db(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM executions WHERE instance=?
                 AND status='Completed')",
                [&h.instance],
                |r| r.get(0),
            )?)
        })
    })
    .await?;
    Ok(())
}
#[test]
fn active_missions_reserve_shared_capacity_and_replay_at_the_limit() -> Test {
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let payload = plan(vec![compact(); 60]);
    let first = host.submit("one", &payload)?;
    let second = host.submit("two", &payload)?;
    assert!(matches!(
        host.submit("three", &payload),
        Err(Error::Capacity(_))
    ));
    assert_eq!(host.submit("one", &payload)?, first);
    host.cancel(&second)?;
    host.submit("three", &payload)?;
    Ok(())
}

#[tokio::test]
async fn f10_canonical_request_conflict_and_unclaimed_reconciliation() -> Test {
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let payload = plan(vec![verify()]);
    let (h, new) = host.reserve("one", &payload)?;
    assert!(new);
    drop(host);
    let host = EngineeringMissionHost::new(Arc::new(SqliteProvider::open(f.selection()?)?));
    assert_eq!(host.wait(&h).await?, Status::HeldUnknown);
    assert_eq!(host.submit("one", &payload)?, h);
    let mut changed = payload;
    if let Some(MissionStep::VerifyCampaign(s)) = changed.steps.first_mut() {
        s.get_mut("json-keys").ok_or("stage")?.suite = "Tests".into();
    }
    assert!(matches!(host.submit("one", &changed), Err(Error::Conflict)));
    assert_eq!(host.store.get_queue_depths().await?.orchestrator_queue, 0);
    assert_eq!(host.reconcile(&h)?, Status::Queued);
    assert_eq!(host.reconcile(&h)?, Status::Queued);
    assert_eq!(host.store.get_queue_depths().await?.orchestrator_queue, 1);
    Ok(())
}
#[tokio::test]
async fn f11_park_seven_days_no_polling_turns_and_exact_wake() -> Test {
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let h = host.submit("park", &plan(vec![gate()]))?;
    let worker = host.worker(Arc::new(Native::default()), 2).await?;
    until(&host.store, || {
        host.store.read_db(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM history
                 WHERE json_extract(CAST(body AS
                 TEXT),'$.type')='ExternalSubscribedPersistent') AND NOT EXISTS(SELECT 1
                 FROM queue)",
                [],
                |r| r.get(0),
            )?)
        })
    })
    .await?;
    assert_eq!(host.status(&h)?, Status::Parked);
    let history = host.store.read(&h.instance).await?;
    assert!(
        !history
            .iter()
            .any(|e| matches!(e.kind, EventKind::TimerCreated { .. }))
    );
    worker.shutdown(20).await?;
    let week = crate::sqlite_provider::now_ms()? + 7 * 86_400_000;
    host.store.read_db(|db| {
        assert_eq!(
            db.query_row("SELECT count(*) FROM queue WHERE visible<=?", [week], |r| r
                .get::<_, usize>(0))?,
            0
        );
        Ok(())
    })?;
    assert_eq!(history, host.store.read(&h.instance).await?);
    assert!(host.wake(&h, &hash("Subject"), 7).is_err());
    assert!(host.wake(&h, &hash("subject"), 8).is_err());
    host.wake(&h, &hash("subject"), 7)?;
    assert!(host.wake(&h, &hash("subject"), 7).is_err());
    let worker = host.worker(Arc::new(Native::default()), 1).await?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::Completed
    );
    // A real deadline wakes the predicate once. Expiration alone cannot
    // stand in for the missing decision.
    let deadline = MissionStep::Wait {
        key: hash("expires"),
        revision: 1,
        until_ms: Some(crate::sqlite_provider::now_ms()? + 1200),
    };
    let timed = host.submit("with-deadline", &plan(vec![deadline]))?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&timed)).await??,
        Status::Refused
    );
    assert_eq!(
        host.store
            .read(&timed.instance)
            .await?
            .iter()
            .filter(|e| matches!(e.kind, EventKind::TimerCreated { .. }))
            .count(),
        1
    );
    worker.shutdown(20).await?;
    Ok(())
}
async fn replay(p: &SqliteProvider, id: &str) -> Test {
    let mut events = p.read(id).await?;
    let Some(EventKind::OrchestrationCompleted { output }) = events.pop().map(|e| e.kind) else {
        return Err("missing completion".into());
    };
    let Some(EventKind::OrchestrationStarted {
        name,
        version,
        input,
        ..
    }) = events.first().map(|e| e.kind.clone())
    else {
        return Err("missing start".into());
    };
    let (_, handler) = registry().resolve_handler(&name).ok_or("handler")?;
    let mut engine = ReplayEngine::new(id.into(), 1, events);
    let result = engine.execute_orchestration(handler, input, name, version, "replay");
    assert!(
        matches!(result,TurnResult::Completed(ref v) if v==&output),
        "{result:?}"
    );
    assert!(engine.pending_actions().is_empty());
    Ok(())
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn f12_all_four_histories_replay_without_transports_after_restart() -> Test {
    // Exit in a separate process while the runtime and WAL are live.
    // No shutdown, checkpoint or provider destructor runs in that process.
    if let Ok(raw) = std::env::var("CRITX_TEST_CRASH_HANDLE") {
        let h: SubmissionHandle = serde_json::from_str(&raw)?;
        let dir = std::env::current_dir()?;
        let native = Arc::new(Native {
            tree: dir.join("checkout"),
            ..Native::default()
        });
        let host = EngineeringMissionHost::new(Arc::new(SqliteProvider::open(Fixture::at(&dir)?)?));
        let _worker = host.worker(native.clone(), 2).await?;
        until(&host.store, || {
            Ok(matches!(
                host.status(&h)?,
                Status::Parked | Status::HeldUnknown | Status::Refused
            ))
        })
        .await?;
        assert_eq!(host.status(&h)?, Status::Parked);
        assert_eq!(
            *native.calls.lock().map_err(|_e| Error::Storage)?,
            [("json-syntax".into(), None), ("json-keys".into(), None)]
        );
        std::process::exit(76);
    }
    let f = Fixture::new()?;
    let tree = worktree(&f, "checkout")?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let mut intent = plan(vec![verify(), delegate(), compact(), gate()]);
    intent.worktree = worktree_id(&tree)?;
    let h = host.submit("all", &intent)?;
    drop(host);
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "mission::tests::f12_all_four_histories_replay_without_transports_after_restart",
        ])
        .env("CRITX_TEST_CRASH_HANDLE", serde_json::to_string(&h)?)
        .current_dir(&f.0)
        .status()?;
    assert_eq!(status.code(), Some(76));
    let host = EngineeringMissionHost::new(Arc::new(SqliteProvider::open(f.selection()?)?));
    host.wake(&h, &hash("subject"), 7)?;
    let worker = host.worker(Arc::new(Native::default()), 1).await?;
    finished(&host, &h).await?;
    worker.shutdown(20).await?;
    drop(host);
    let p = SqliteProvider::open(f.selection()?)?;
    let ids = p.list_instances().await?;
    assert_eq!(ids.len(), 4);
    for id in ids {
        assert!(
            p.get_instance_stats(&id)
                .await?
                .ok_or("stats")?
                .history_size_bytes
                < 64 * 1024
        );
        replay(&p, &id).await?;
    }
    Ok(())
}

#[tokio::test]
async fn f13_refusal_and_failed_test_are_distinct_and_block_successors() -> Test {
    for (verdict, expected) in [
        (Verdict::TestFailed, Status::TestFailed),
        (Verdict::Refused, Status::Refused),
    ] {
        let f = Fixture::new()?;
        let native = Arc::new(Native {
            verdict: Some(verdict),
            ..Native::default()
        });
        let host = EngineeringMissionHost::new(Arc::new(f.store()?));
        let h = host.submit("verify", &plan(vec![verify(), compact()]))?;
        let worker = host.worker(native.clone(), 1).await?;
        assert_eq!(tokio::time::timeout(LIMIT, host.wait(&h)).await??, expected);
        assert_eq!(native.calls.lock().map_err(|_e| Error::Storage)?.len(), 1);
        worker.shutdown(10).await?;
    }
    // Transport failure before the first boundary must also wake waiters.
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let h = host.submit("failed-turn", &plan(vec![verify()]))?;
    let (_, token, _) = host
        .store
        .fetch_orchestration_item(LIMIT, Duration::ZERO, None)
        .await?
        .ok_or("start")?;
    let failed = duroxide::providers::ExecutionMetadata {
        orchestration_name: Some(super::MISSION.into()),
        orchestration_version: Some("1".into()),
        status: Some("Failed".into()),
        ..Default::default()
    };
    host.store
        .ack_orchestration_item(&token, 1, vec![], vec![], vec![], failed, vec![])
        .await?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::Refused
    );
    Ok(())
}
#[tokio::test]
async fn f14_lost_ack_retains_fence_and_reconciles_without_second_execution() -> Test {
    let f = Fixture::new()?;
    let native = Arc::new(Native {
        lost: true,
        ..Native::default()
    });
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let payload = plan(vec![verify()]);
    let h = host.submit("lost", &payload)?;
    let worker = host.worker(native.clone(), 2).await?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::HeldUnknown
    );
    let events = host.watch(&h, MissionCursor::default())?;
    let fence = events
        .last()
        .and_then(|e| e.receipt.as_ref())
        .ok_or("missing fence")?;
    let a = native
        .observations
        .lock()
        .map_err(|_e| Error::Storage)?
        .first()
        .cloned()
        .ok_or("receipt")?;
    assert_eq!(host.reconcile(&h)?, Status::HeldUnknown);
    assert!(host.reconcile_attempt(&h, &hash("other"), &a).is_err());
    let other = host.submit("another", &payload)?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&other)).await??,
        Status::HeldUnknown
    );
    let b = native
        .observations
        .lock()
        .map_err(|_e| Error::Storage)?
        .last()
        .cloned()
        .ok_or("receipt")?;
    assert_eq!(a.stage, b.stage);
    assert_ne!(a.campaign, b.campaign);
    assert_ne!(a.fence, b.fence);
    assert_ne!(a.attempt_sha256, b.attempt_sha256);
    assert!(host.reconcile_attempt(&other, &b.fence, &a).is_err());
    for wrong in [
        StageReceipt {
            attempt_sha256: a.attempt_sha256.clone(),
            ..b.clone()
        },
        StageReceipt {
            campaign: a.campaign.clone(),
            ..b.clone()
        },
        StageReceipt {
            fence: a.fence.clone(),
            ..b.clone()
        },
        StageReceipt {
            artifacts: vec![],
            ..b.clone()
        },
    ] {
        assert!(host.reconcile_attempt(&other, &b.fence, &wrong).is_err());
        assert_eq!(host.status(&other)?, Status::HeldUnknown);
    }
    host.reconcile_attempt(&other, &b.fence, &b)?;
    host.reconcile_attempt(
        &h,
        fence,
        &StageReceipt {
            verdict: Verdict::Refused,
            ..a
        },
    )?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::Refused
    );
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&other)).await??,
        Status::HeldUnknown
    );
    let last = native
        .observations
        .lock()
        .map_err(|_e| Error::Storage)?
        .last()
        .cloned()
        .ok_or("last")?;
    assert_ne!(last.fence, b.fence);
    host.reconcile_attempt(&other, &last.fence, &last)?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&other)).await??,
        Status::Completed
    );
    assert_eq!(native.calls.lock().map_err(|_e| Error::Storage)?.len(), 3);
    worker.shutdown(10).await?;
    Ok(())
}
#[tokio::test]
async fn f15_invalid_chunk_refuses_before_projection_and_dag() -> Test {
    let f = Fixture::new()?;
    let native = Arc::new(Native {
        corrupt: true,
        ..Native::default()
    });
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let h = host.submit("compact", &plan(vec![compact()]))?;
    let worker = host.worker(native, 1).await?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::Refused
    );
    assert_eq!(
        host.store.read_db(|db| Ok(db.query_row(
            "SELECT count(*) FROM projections",
            [],
            |r| r.get::<_, usize>(0)
        )?))?,
        0
    );
    worker.shutdown(10).await?;
    Ok(())
}
#[tokio::test]
async fn f16_branch_cursor_and_boundary_steering_are_isolated() -> Test {
    let f = Fixture::new()?;
    let original = worktree(&f, "main-tree")?;
    let fresh = worktree(&f, "fresh")?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let mut payload = plan(vec![gate(), verify()]);
    payload.worktree = worktree_id(&original)?;
    let h = host.submit("steer", &payload)?;
    let native = Arc::new(Native::default());
    let worker = host.worker(native.clone(), 2).await?;
    until(&host.store, || Ok(host.status(&h)? == Status::Parked)).await?;
    let events = host.watch(&h, MissionCursor::default())?;
    let last = events.last().ok_or("missing checkpoint")?;
    assert_eq!(last.status, Status::Parked);
    let key = last.receipt.as_ref().ok_or("checkpoint")?;
    assert_eq!(host.checkpoint(&h, key)?.next, 0);
    assert!(host.branch(&h, key, "reused", &original).is_err());
    let branch = host.branch(&h, key, "fork", &fresh)?;
    assert!(host.branch(&h, key, "another", &fresh).is_err());
    host.steer(&h, &hash("direction"))?;
    host.wake(&h, &hash("subject"), 7)?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&h)).await??,
        Status::Completed
    );
    assert!(
        host.watch(&h, last.cursor)?
            .iter()
            .all(|e| e.cursor.0 > last.cursor.0)
    );
    assert_eq!(host.status(&branch)?, Status::Parked);
    assert!(
        native
            .calls
            .lock()
            .map_err(|_e| Error::Storage)?
            .iter()
            .all(|(_, v)| v == &Some(hash("direction")))
    );
    host.cancel(&branch)?;
    assert_eq!(host.status(&branch)?, Status::Cancelled);
    worker.shutdown(10).await?;
    Ok(())
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn f17_live_worktree_is_fenced_across_shutdown_and_cancel() -> Test {
    let f = Fixture::new()?;
    let tree = worktree(&f, "linked")?;
    let mut payload = plan(vec![delegate()]);
    payload.worktree = worktree_id(&tree)?;
    let native = Arc::new(Native {
        tree,
        live: true,
        ..Native::default()
    });
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let first = host.submit("first", &payload)?;
    let worker = host.worker(native.clone(), 2).await?;
    until(&host.store, || {
        host.store.read_db(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM worktree_holds WHERE pid IS NOT NULL
                 AND incarnation IS NOT NULL)",
                [],
                |r| r.get(0),
            )?)
        })
    })
    .await?;
    let second = host.submit("second", &payload)?;
    assert_eq!(
        tokio::time::timeout(LIMIT, host.wait(&second)).await??,
        Status::Refused
    );
    worker.shutdown(150).await?;
    drop(host);
    let host = EngineeringMissionHost::new(Arc::new(SqliteProvider::open(f.selection()?)?));
    assert_eq!(host.status(&first)?, Status::HeldUnknown);
    let events = host.watch(&first, MissionCursor(0))?;
    let fence = events
        .last()
        .and_then(|e| e.receipt.as_ref())
        .ok_or("fence")?;
    host.cancel(&first)?;
    let (child, parent) = host.store.read_db(|db| {
        let mut q = db.prepare(
            "SELECT instance FROM queue
             WHERE json_extract(CAST(body AS TEXT),'$.CancelInstance') IS NOT NULL
             ORDER BY seq",
        )?;
        let mut rows = q.query([])?;
        Ok((
            rows.next()?.ok_or(Error::Conflict)?.get::<_, String>(0)?,
            rows.next()?.ok_or(Error::Conflict)?.get::<_, String>(0)?,
        ))
    })?;
    assert_eq!(child, format!("{}-step-0", first.instance));
    assert_eq!(parent, first.instance);
    host.reconcile_delegate(
        &first,
        &crate::engineering::DelegateReceipt {
            fence: fence.clone(),
            observation: hash("stopped and inspected"),
            finished: false,
        },
    )?;
    let after = host.watch(&first, MissionCursor(0))?;
    let reconciled = after.last().ok_or("cancelled receipt")?;
    assert_eq!(reconciled.status, Status::Cancelled);
    let key = reconciled.receipt.as_ref().ok_or("receipt")?;
    assert_ne!(key, fence);
    assert_eq!(Digest::from_bytes(&host.receipt(&first, key)?), *key);
    assert_eq!(
        host.store.read_db(|db| Ok(db.query_row(
            "SELECT count(*) FROM worktree_holds",
            [],
            |r| r.get::<_, usize>(0)
        )?))?,
        0
    );
    Ok(())
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn f18_group_drop_stops_term_resistant_grandchild() -> Test {
    use std::{
        io::{BufRead, BufReader},
        os::{fd::OwnedFd, unix::net::UnixStream},
    };
    let (read, write) = UnixStream::pair()?;
    read.set_read_timeout(Some(LIMIT))?;
    let mut command = tokio::process::Command::new("/bin/sh");
    command
        .args(["-c", "trap '' TERM; sleep 40 & echo $!; wait"])
        .stdout(OwnedFd::from(write));
    let guard = crate::ChildGroupGuard::spawn(&mut command)?;
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line)?;
    let grandchild = line.trim().parse::<i32>()?;
    let proc = format!("/proc/{grandchild}/stat");
    let group = fs::read_to_string(&proc)?
        .split_whitespace()
        .nth(4)
        .ok_or("group")?
        .parse::<i32>()?;
    assert_eq!(group, guard.pid());
    drop(guard);
    tokio::time::timeout(LIMIT, async {
        while fs::read_to_string(&proc).is_ok_and(|s| !s.contains(") Z ")) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}
#[tokio::test]
async fn f19_programmatic_stop_abandons_locked_batches_and_jobs() -> Test {
    use crate::sqlite_provider::{enqueue, tests::start};
    use duroxide::providers::{TagFilter, WorkItem};
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let worker = host.worker(Arc::new(Native::default()), 1).await?;
    let job = WorkItem::ActivityExecute {
        instance: "root".into(),
        execution_id: 1,
        id: 1,
        name: "work".into(),
        input: String::new(),
        tag: None,
        session_id: None,
    };
    host.store.write(|db| {
        enqueue(db, &start(), None)?;
        db.execute(
            "INSERT INTO queue(instance,worker,visible,body,execution,activity)
             VALUES('root',1,0,?,1,1)",
            [serde_json::to_vec(&job)?],
        )?;
        db.execute(
            "UPDATE queue SET
             attempts=1,token=hex(randomblob(24)),expiry=9223372036854775807",
            [],
        )?;
        Ok(())
    })?;
    worker.shutdown_token().cancel();
    worker.run(10).await?;
    drop(host);
    let store = SqliteProvider::open(f.selection()?)?;
    assert_eq!(
        store
            .fetch_work_item(LIMIT, Duration::ZERO, None, &TagFilter::Any)
            .await?
            .ok_or("work")?
            .2,
        1
    );
    assert_eq!(
        store
            .fetch_orchestration_item(LIMIT, Duration::ZERO, None)
            .await?
            .ok_or("turn")?
            .2,
        1
    );
    Ok(())
}
#[tokio::test]
async fn f20_sigterm_and_sigint_drain_then_transfer_lock() -> Test {
    use critx_state::durable_sqlite::rustix::process::{Signal, getpid, kill_process};
    // Keep signal handlers and delivery isolated from the harness and sibling tests.
    let Ok(which) = std::env::var("CRITX_TEST_WORKER_SIGNAL") else {
        for signal in ["term", "int"] {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "mission::tests::f20_sigterm_and_sigint_drain_then_transfer_lock",
                ])
                .env("CRITX_TEST_WORKER_SIGNAL", signal)
                .output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
        }
        return Ok(());
    };
    let f = Fixture::new()?;
    let host = EngineeringMissionHost::new(Arc::new(f.store()?));
    let worker = host.worker(Arc::new(Native::default()), 1).await?;
    let run = worker.run(20);
    tokio::pin!(run);
    tokio::select! {
        biased;
        _=&mut run=>return Err("listener ended before signal".into()),
        ()=tokio::task::yield_now()=>kill_process(getpid(),if which=="term"{Signal::TERM}else{Signal::INT})?,
    }
    tokio::time::timeout(LIMIT, run).await??;
    drop(host);
    let _next = SqliteProvider::open(f.selection()?)?;
    Ok(())
}
