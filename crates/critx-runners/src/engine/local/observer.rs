use super::{LiveControl, LocalError, Result};
use crate::engine::CompiledPlan;
use critx_state::ledger::OperationRecord;
use critx_state::{
    execution::{ExecutionStore, StepPermit},
    governance::{Capability, Governance},
};
use std::{
    pin::Pin,
    time::{Duration, Instant},
};

/// Native, non-serde host attestation seam, never artifact-provided authority.
///
/// Implementations MUST validate the supplied permit against the actual provider's
/// enrolled native backend/root identity, retained plan, current worker/fence,
/// lease/deadline and a current exact scoped Read capability. Returned records are
/// authenticated observations, not arbitrary producer data. All provider I/O must
/// be bounded and cancellation-safe: dropping a read future may not submit an
/// effect or create a replacement delivery. Invoke only in a native activity,
/// never orchestration replay. This seam is an attestation, not a verifier of a
/// host implementation; absent qualification it must not be enrolled.
pub trait NativeExecutionObserver: Sync {
    fn observe<'a>(
        &'a self,
        permit: &'a StepPermit,
        governance: &'a Governance,
        read: &'a Capability,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<OperationRecord>> + Send + 'a>>;
    /// Optional source-native observation of the exact runtime-created identity,
    /// after durable Ready and custody checks, before its single start command.
    /// This notification grants no permission and is never decoded from evidence.
    fn container_created(&self, _permit: &StepPermit, _runtime_id: &str) -> Result<()> {
        Ok(())
    }
}

/// Actual file-ledger read adapter; governance is a pinned native snapshot.
/// Shared HostTrust revocation and ledger controls remain live. External policy
/// cutovers require a refreshing host observer or cancellation before cutover.
#[derive(Debug)]
pub struct FileExecutionObserver {
    store: std::sync::Arc<ExecutionStore>,
    governance: std::sync::Arc<Governance>,
    read: std::sync::Arc<Capability>,
}
impl FileExecutionObserver {
    pub fn new(
        store: std::sync::Arc<ExecutionStore>,
        governance: std::sync::Arc<Governance>,
        read: std::sync::Arc<Capability>,
    ) -> Self {
        Self {
            store,
            governance,
            read,
        }
    }
}
impl NativeExecutionObserver for FileExecutionObserver {
    fn observe<'a>(
        &'a self,
        permit: &'a StepPermit,
        governance: &'a Governance,
        read: &'a Capability,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<OperationRecord>> + Send + 'a>> {
        Box::pin(async move {
            if !std::ptr::eq(governance, self.governance.as_ref())
                || !std::ptr::eq(read, self.read.as_ref())
            {
                return Err(LocalError::Invalid(
                    "file observer requires its current native governance/read enrollment",
                ));
            }
            let store = self.store.clone();
            let governance = self.governance.clone();
            let read = self.read.clone();
            let identity = permit.read_identity();
            tokio::task::spawn_blocking(move || {
                let now = super::unix_time_ms()?.max(now_ms);
                Ok(store.observe_permit(&identity, &governance, &read, now)?)
            })
            .await
            .map_err(|_| LocalError::Invalid("native file observation task unavailable"))?
        })
    }
}

pub(crate) struct LiveObserver<'a> {
    pub observer: &'a dyn NativeExecutionObserver,
    pub plan: &'a CompiledPlan,
    pub permit: &'a StepPermit,
    pub governance: &'a Governance,
    pub execute: &'a Capability,
    pub read: &'a Capability,
    pub deadline: Instant,
    pub poll_timeout: Duration,
    pub last_poll: Option<Instant>,
    pub stop_started: Option<Instant>,
    pub cancelled: bool,
    pub authority_lost: bool,
}
impl super::process::ProcessControl for LiveObserver<'_> {
    async fn live(&mut self) -> bool {
        let before = Instant::now();
        if before >= self.deadline {
            self.stop_started.get_or_insert(self.deadline);
            return false;
        }
        if self
            .last_poll
            .is_some_and(|last| before.duration_since(last) < Duration::from_millis(25))
        {
            return !self.cancelled && !self.authority_lost;
        }
        self.last_poll = Some(before);
        let decision = async {
            let now = super::unix_time_ms()?;
            let operation = self
                .observer
                .observe(self.permit, self.governance, self.read, now)
                .await?;
            // Database locks and any other awaited read consume the original
            // deadline. An old pre-await timestamp can never admit a process.
            let now = super::unix_time_ms()?;
            if Instant::now() >= self.deadline {
                return Err(LocalError::Invalid(
                    "original atomic deadline elapsed during native observation",
                ));
            }
            self.governance.recheck(self.read, self.read.scope(), now)?;
            super::continuation_control(
                self.plan,
                self.permit,
                &operation,
                self.governance,
                self.execute,
                now,
            )
        };
        match tokio::time::timeout(
            self.poll_timeout
                .min(self.deadline.saturating_duration_since(before)),
            decision,
        )
        .await
        {
            Ok(Ok(LiveControl::Cancel)) => self.cancelled = true,
            Ok(Ok(LiveControl::Continue | LiveControl::Pause)) => {}
            Ok(Err(_)) | Err(_) => self.authority_lost = true,
        }
        if self.cancelled || self.authority_lost {
            self.stop_started.get_or_insert(before);
        }
        !self.cancelled && !self.authority_lost
    }
}
