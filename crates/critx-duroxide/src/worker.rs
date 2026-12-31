//! Worker lifetime and local process custody. A stop request closes the fetch
//! gate before notifying handlers. Only the single enrolled writer drains leases.
use crate::{Error, Result, SqliteProvider};
use duroxide::{
    OrchestrationRegistry,
    providers::{Provider, TagFilter},
    runtime::{Runtime, RuntimeOptions, registry::ActivityRegistry},
};
use std::{
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

#[derive(Clone, Debug)]
pub struct WorkerShutdown {
    store: Weak<SqliteProvider>,
    stop: watch::Sender<bool>,
}
impl WorkerShutdown {
    pub(crate) fn new(store: &Arc<SqliteProvider>) -> Self {
        Self {
            store: Arc::downgrade(store),
            stop: watch::channel(false).0,
        }
    }
    pub fn cancel(&self) {
        if *self.stop.borrow() {
            return;
        }
        if let Some(p) = self.store.upgrade() {
            p.stopping.store(true, Ordering::Release);
            p.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
        self.stop.send_replace(true);
    }
    pub async fn cancelled(&self) {
        let mut rx = self.stop.subscribe();
        let _stopped = rx.wait_for(|v| *v).await;
    }
    /// # Errors
    /// Returns an I/O failure if the OS cannot register the signal listener.
    pub async fn listen(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut term = signal(SignalKind::terminate())?;
            let mut interrupt = signal(SignalKind::interrupt())?;
            tokio::select! {
                _=term.recv()=>(),
                _=interrupt.recv()=>(),
                ()=self.cancelled()=>(),
            }
        }
        #[cfg(not(unix))]
        tokio::select! {result=tokio::signal::ctrl_c()=>result?,()=self.cancelled()=>()}
        self.cancel();
        Ok(())
    }
}
pub struct SqliteWorker {
    store: Arc<SqliteProvider>,
    dispatcher: Option<(oneshot::Sender<u64>, std::thread::JoinHandle<Result<()>>)>,
    stop: WorkerShutdown,
}
impl std::fmt::Debug for SqliteWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteWorker")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}
impl SqliteWorker {
    pub(crate) async fn start(
        store: Arc<SqliteProvider>,
        stop: WorkerShutdown,
        activities: ActivityRegistry,
        orchestrations: OrchestrationRegistry,
        workers: u16,
    ) -> Result<Self> {
        if !(1..=64).contains(&workers) {
            return Err(Error::Invalid("worker concurrency"));
        }
        if store.running.swap(true, Ordering::AcqRel) {
            return Err(Error::Busy);
        }
        store.stopping.store(false, Ordering::Release);
        // Flock proves the previous process no longer owns these provider
        // leases. Never clear a delegate's independent worktree hold here.
        if let Err(e) = store.write(|db| {
            db.execute(
                "UPDATE queue SET token=NULL,expiry=0 WHERE token IS NOT NULL",
                [],
            )?;
            db.execute("DELETE FROM sessions", [])?;
            Ok(())
        }) {
            store.running.store(false, Ordering::Release);
            return Err(e);
        }
        let options = RuntimeOptions {
            worker_node_id: Some("workstation".into()),
            worker_concurrency: usize::from(workers),
            orchestration_concurrency: 2,
            worker_tag_filter: TagFilter::Any,
            dispatcher_min_poll_interval: Duration::from_millis(10),
            max_attempts: 8,
            ..RuntimeOptions::default()
        };
        // Duroxide spawns session and activity tasks below its dispatcher
        // handles. Own the executor so even detached tasks release their Arc
        // and child guards before we transfer custody to the next worker.
        let (ready, started) = oneshot::channel();
        let (drain, grace) = oneshot::channel();
        let provider = Arc::clone(&store);
        let thread = std::thread::Builder::new()
            .name("workstation-dispatch".into())
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let executor = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|_e| Error::Storage)?;
                    executor.block_on(async {
                        let runtime = Runtime::start_with_options(
                            provider.clone(),
                            activities,
                            orchestrations,
                            options,
                        )
                        .await;
                        let _ready = ready.send(());
                        runtime.shutdown(Some(grace.await.unwrap_or(1))).await;
                        provider.abandon_leases().await
                    })?;
                    drop(executor);
                    provider.checkpoint()
                })();
                provider.running.store(false, Ordering::Release);
                result
            })
            .map_err(|_e| {
                store.running.store(false, Ordering::Release);
                Error::Storage
            })?;
        started.await.map_err(|_e| Error::Storage)?;
        Ok(Self {
            store,
            dispatcher: Some((drain, thread)),
            stop,
        })
    }
    #[must_use]
    pub fn shutdown_token(&self) -> WorkerShutdown {
        self.stop.clone()
    }
    /// Listen for SIGTERM, SIGINT or programmatic cancellation, then drain.
    /// # Errors
    /// Reports signal registration, lease release and WAL checkpoint failures.
    pub async fn run(self, grace_ms: u64) -> Result<()> {
        let signal = self.stop.listen().await;
        self.shutdown(grace_ms).await?;
        signal.map_err(|_e| Error::Storage)
    }
    /// # Errors
    /// Refuses a grace period longer than ten minutes or an incomplete drain.
    pub async fn shutdown(mut self, grace_ms: u64) -> Result<()> {
        self.stop.cancel();
        let (drain, thread) = self.dispatcher.take().ok_or(Error::Conflict)?;
        let _sent = drain.send(grace_ms.clamp(1, 600_000));
        tokio::task::spawn_blocking(move || thread.join())
            .await
            .map_err(|_e| Error::Storage)?
            .map_err(|_e| Error::Storage)??;
        if grace_ms > 600_000 {
            return Err(Error::Invalid("shutdown grace bound"));
        }
        Ok(())
    }
}
impl Drop for SqliteWorker {
    fn drop(&mut self) {
        if let Some((drain, thread)) = self.dispatcher.take() {
            self.stop.cancel();
            let _sent = drain.send(1);
            let _joined = thread.join();
        }
    }
}
impl SqliteProvider {
    async fn abandon_leases(&self) -> Result<()> {
        let leases = self.read_db(|db| {
            let mut q =
                db.prepare("SELECT DISTINCT worker,token FROM queue WHERE token IS NOT NULL")?;
            Ok(
                q.query_map([], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<std::result::Result<Vec<_>, _>>()?,
            )
        })?;
        for (worker, token) in leases {
            let result = if worker {
                self.abandon_work_item(&token, None, true).await
            } else {
                self.abandon_orchestration_item(&token, None, true).await
            };
            if result.is_err() {
                // An acknowledgement may have won the race. Never clear a
                // replacement token or leave an expired attempt charged.
                self.write(|db| {
                    db.execute(
                        "UPDATE queue SET token=NULL,expiry=0,attempts=max(0,attempts-1)
                         WHERE token=?",
                        [token],
                    )?;
                    Ok(())
                })?;
            }
        }
        self.write(|db| {
            db.execute("DELETE FROM sessions", [])?;
            Ok(())
        })
    }
}
#[cfg(unix)]
pub use group::ChildGroupGuard;
#[cfg(unix)]
mod group {
    use super::{Duration, Error, Result};
    use critx_state::durable_sqlite::rustix::process::{
        Pid, Signal, kill_process_group, test_kill_process_group,
    };
    use std::process::ExitStatus;
    use tokio::process::{Child, Command};
    #[derive(Debug)]
    pub struct ChildGroupGuard {
        child: Child,
        group: Pid,
        stopped: bool,
    }
    impl ChildGroupGuard {
        /// # Errors
        /// Refuses launch failures or an unavailable group identity.
        pub fn spawn(command: &mut Command) -> Result<Self> {
            let child = command
                .process_group(0)
                .kill_on_drop(true)
                .spawn()
                .map_err(|_e| Error::Storage)?;
            let group = child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .filter(|id| *id > 1)
                .and_then(Pid::from_raw)
                .ok_or(Error::Denied)?;
            Ok(Self {
                child,
                group,
                stopped: false,
            })
        }
        #[must_use]
        pub fn pid(&self) -> i32 {
            self.group.as_raw_pid()
        }
        /// # Errors
        /// Returns Unknown on timeout or a missing exit status. Dropping this
        /// future still drops the guard and stops the entire process group.
        pub async fn wait(mut self, limit: Duration) -> Result<ExitStatus> {
            if limit.is_zero() || limit > Duration::from_hours(24) {
                return Err(Error::Invalid("delegate timeout"));
            }
            let status = tokio::time::timeout(limit, self.child.wait())
                .await
                .map_err(|_e| Error::Unknown)?
                .map_err(|_e| Error::Unknown)?;
            self.stop();
            Ok(status)
        }
        fn stop(&mut self) {
            use critx_state::durable_sqlite::rustix::io::Errno;
            if self.stopped {
                return;
            }
            for (signal, polls) in [(Signal::TERM, 10), (Signal::KILL, 100)] {
                if test_kill_process_group(self.group) != Err(Errno::SRCH) {
                    let _sent = kill_process_group(self.group, signal);
                }
                for _ in 0..polls {
                    let _status = self.child.try_wait();
                    if test_kill_process_group(self.group) == Err(Errno::SRCH) {
                        self.stopped = true;
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            self.stopped = true;
        }
    }
    impl Drop for ChildGroupGuard {
        fn drop(&mut self) {
            self.stop();
        }
    }
}
