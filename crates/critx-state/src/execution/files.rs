//! Private, bounded effect ledger. The engine owns plan/registry/isolation admission.
//! This store enforces native scopes, CAS, reserve-before-dispatch, fencing,
//! continuity, lifecycle and same-request recovery; it never executes an artifact.
use super::anchor::{WriterGuard, private_root};
use super::{Admission, transaction::InputEvidence};
use super::{
    FileAnchor, Reconciliation, Settlement, StepAdmission, StepPermit, active, derive_operation,
};
use crate::records::Receipt;
use crate::{
    Error, Result,
    governance::{AuthenticatedPrincipal, Capability, Governance},
    store::{FileStore, PreparedCommit, Publication, StateStore, StoreKind},
};
use crate::{
    ledger::{
        self as execution, ActivityRecord, LedgerSnapshot, OperationRecord, Permission, effect,
    },
    records::{self as state, Head, Record, Scope},
    runtime::{
        self as checks, ArtifactBinding, ControlAction, ControlReceipt, ExecutionState,
        ProviderIdentity, ReconciliationState,
    },
};
use critx_wire::ArtifactSet;
use critx_wire::{Digest, canonical_json_bytes};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug)]
pub struct ExecutionStore {
    files: FileStore,
    anchor: FileAnchor,
    store: String,
    mission: String,
    provider: ProviderIdentity,
    identity: Digest,
}
fn check<T>(result: checks::Result<T>) -> Result<T> {
    result.map_err(|_| Error::Invalid("execution contract"))
}
fn request_key(request: &str) -> Result<String> {
    check(checks::id(request))?;
    Ok(format!(
        "request-{}",
        &Digest::from_bytes(request.as_bytes()).as_str()[7..]
    ))
}
fn advance(snapshot: &mut LedgerSnapshot, head: &Head) -> Result<()> {
    snapshot.revision = head
        .revision
        .checked_add(1)
        .ok_or(Error::Invalid("execution revision overflow"))?;
    snapshot.parent = Some(head.digest.clone());
    Ok(())
}
fn spend(operation: &mut OperationRecord) -> Result<()> {
    operation.remaining_reservations = operation
        .remaining_reservations
        .checked_sub(1)
        .ok_or(Error::Invalid("execution reservation budget exhausted"))?;
    Ok(())
}
fn operation_digest(operation: &OperationRecord) -> Result<Digest> {
    Ok(Digest::from_bytes(&canonical_json_bytes(operation)?))
}
fn intent(value: &impl serde::Serialize) -> Result<Digest> {
    Ok(Digest::from_bytes(&canonical_json_bytes(value)?))
}

impl ExecutionStore {
    pub fn open(
        root: impl AsRef<Path>,
        anchor: FileAnchor,
        store: &str,
        mission: &str,
        provider: ProviderIdentity,
    ) -> Result<Self> {
        state::id(store)?;
        state::id(mission)?;
        check(provider.validate())?;
        if !anchor.matches(store, mission, &provider) {
            return Err(Error::Invalid("anchor/store selection mismatch"));
        }
        let root = private_root(root.as_ref())?;
        if root.starts_with(anchor.root()) || anchor.root().starts_with(&root) {
            return Err(Error::Invalid(
                "continuity anchor requires a separate protected root",
            ));
        }
        let files = FileStore::open(root, store, StoreKind::Execution)?;
        let identity = intent(&(
            "critx-native-ledger-instance/1",
            store,
            mission,
            &provider,
            files.root(),
            anchor.root(),
        ))?;
        let result = Self {
            files,
            anchor,
            store: store.into(),
            mission: mission.into(),
            provider,
            identity,
        };
        if result.files.head()?.is_some() {
            result.current()?;
        } else if result.anchor.load()?.is_some_and(|head| head.revision != 1) {
            return Err(Error::Invalid("ledger missing behind retained anchor"));
        }
        Ok(result)
    }
    pub fn scope(&self, permission: Permission, plan: Option<&Digest>) -> Scope {
        execution::permission_scope(&self.mission, &self.store, &self.provider, plan, permission)
    }
    fn authorize(
        &self,
        g: &Governance,
        cap: &Capability,
        permission: Permission,
        plan: Option<&Digest>,
        now: u64,
    ) -> Result<()> {
        if g.mission().id != self.mission {
            return Err(Error::Denied);
        }
        g.recheck(cap, &self.scope(permission, plan), now)
    }
    fn snapshot(&self, head: &Head) -> Result<LedgerSnapshot> {
        let snapshot: LedgerSnapshot = state::decode(&self.files.read(head)?)?;
        if snapshot.store != self.store
            || snapshot.mission != self.mission
            || snapshot.provider != self.provider
        {
            return Err(Error::Invalid("ledger identity/provider"));
        }
        Ok(snapshot)
    }
    fn current(&self) -> Result<(Head, LedgerSnapshot)> {
        // Writers publish head before advancing anchor. Capture the anchor first
        // so a concurrent legitimate advance cannot make an older captured head
        // look like a rollback. Mutation callers already hold the writer guard.
        let anchor = self.anchor.load()?;
        let head = self.files.head()?.ok_or(Error::Unavailable)?;
        let snapshot = self.snapshot(&head)?;
        let anchor = anchor.ok_or(Error::Invalid("missing protected execution anchor"))?;
        if head.revision < anchor.revision {
            return Err(Error::Invalid("execution history rollback"));
        }
        let mut cursor = head.clone();
        let mut parent = snapshot.parent.clone();
        for _ in 0..state::MAX_ENTITIES {
            if cursor.revision == anchor.revision {
                if cursor != anchor {
                    return Err(Error::Invalid("execution anchor lineage conflict"));
                }
                return Ok((head, snapshot));
            }
            let digest = parent
                .take()
                .ok_or(Error::Invalid("execution anchor predecessor missing"))?;
            cursor = Head {
                revision: cursor
                    .revision
                    .checked_sub(1)
                    .ok_or(Error::Invalid("execution predecessor revision"))?,
                digest,
            };
            parent = self.snapshot(&cursor)?.parent;
        }
        Err(Error::Invalid("execution continuity traversal bound"))
    }
    #[allow(clippy::too_many_arguments)]
    fn commit(
        &mut self,
        request: &str,
        intent: &Digest,
        expected: Option<&Head>,
        snapshot: &mut LedgerSnapshot,
        cap: &Capability,
        g: &Governance,
        now: u64,
        resume_execute: Option<&Capability>,
    ) -> Result<Publication> {
        self.commit_bound(
            request,
            intent,
            expected,
            snapshot,
            cap,
            g,
            now,
            resume_execute,
            None,
        )
    }
    fn commit_bound(
        &mut self,
        request: &str,
        intent: &Digest,
        expected: Option<&Head>,
        snapshot: &mut LedgerSnapshot,
        cap: &Capability,
        g: &Governance,
        now: u64,
        resume_execute: Option<&Capability>,
        evidence: Option<InputEvidence<'_>>,
    ) -> Result<Publication> {
        snapshot.last_request = request.into();
        snapshot.intent = intent.clone();
        snapshot.last_scope = cap.scope().clone();
        snapshot.validate()?;
        let previous = expected.map(|head| self.snapshot(head)).transpose()?;
        let permission = [
            Permission::Manage,
            Permission::Admit,
            Permission::Execute,
            Permission::Observe,
            Permission::Pause,
            Permission::Resume,
            Permission::Cancel,
        ]
        .into_iter()
        .find(|permission| self.scope(*permission, cap.scope().artifact.as_ref()) == *cap.scope())
        .ok_or(Error::Denied)?;
        let _pending = super::transaction::validate_delta(
            previous.as_ref(),
            snapshot,
            permission,
            cap.scope().artifact.as_ref(),
            g,
            cap,
            now,
            resume_execute,
            evidence,
            |reference| {
                Ok(std::borrow::Cow::Owned(
                    self.files.get_execution_object(&reference.digest)?,
                ))
            },
        )?;
        let prepared = PreparedCommit::new(
            StoreKind::Execution,
            request,
            expected,
            state::encode(snapshot)?,
            cap.clone(),
        );
        let genesis = expected.is_none().then(|| Head {
            revision: snapshot.revision,
            digest: Digest::from_bytes(prepared.bytes()),
        });
        if let Some(genesis) = &genesis {
            if genesis.revision != 1 || snapshot.parent.is_some() || !snapshot.operations.is_empty()
            {
                return Err(Error::Invalid("invalid genesis"));
            }
            match self.anchor.load()? {
                Some(pinned) if &pinned != genesis => {
                    return Err(Error::Invalid("pending genesis differs"));
                }
                Some(_) => {}
                None => self.anchor.advance(None, genesis)?,
            }
        }
        let publication = self.files.commit(prepared.request(g, now))?;
        match publication {
            Publication::Published(receipt) => {
                if genesis
                    .as_ref()
                    .is_some_and(|pinned| pinned != &receipt.head)
                {
                    return Err(Error::Invalid(
                        "published genesis differs from protected pin",
                    ));
                }
                let anchor = match self.anchor.load() {
                    Ok(anchor) => anchor,
                    Err(_) => {
                        return Ok(Publication::Uncertain {
                            request: receipt.request,
                            binding: receipt.binding,
                        });
                    }
                };
                if self.anchor.advance(anchor.as_ref(), &receipt.head).is_err() {
                    return Ok(Publication::Uncertain {
                        request: receipt.request,
                        binding: receipt.binding,
                    });
                }
                Ok(Publication::Published(receipt))
            }
            other => Ok(other),
        }
    }
    pub fn initialize(
        &mut self,
        actor: &AuthenticatedPrincipal,
        g: &Governance,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let cap = g.authorize(actor, &self.scope(Permission::Manage, None), now)?;
        let intent = intent(&(
            "initialize",
            &self.store,
            &self.mission,
            &self.provider,
            actor.principal(),
        ))?;
        let mut snapshot = LedgerSnapshot {
            format: execution::FORMAT.into(),
            store: self.store.clone(),
            mission: self.mission.clone(),
            provider: self.provider.clone(),
            revision: 1,
            parent: None,
            next_fence: 0,
            operations: BTreeMap::new(),
            last_request: "initialize".into(),
            intent: intent.clone(),
            last_scope: cap.scope().clone(),
        };
        if self.files.head()?.is_some() {
            self.current()?;
            return self
                .replayed("initialize", &intent, cap.scope())?
                .map(Publication::Replayed)
                .ok_or(Error::RequestConflict);
        }
        self.commit(
            "initialize",
            &intent,
            None,
            &mut snapshot,
            &cap,
            g,
            now,
            None,
        )
    }
    pub fn head(&self, g: &Governance, read: &Capability, now: u64) -> Result<Head> {
        self.authorize(g, read, Permission::Read, None, now)?;
        Ok(self.current()?.0)
    }
    pub fn operation(
        &self,
        attempt: &str,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<(Head, OperationRecord, Digest)> {
        let (head, found) = self.find_operation(attempt, g, read, now)?;
        let (operation, digest) = found.ok_or(Error::Unavailable)?;
        Ok((head, operation, digest))
    }
    /// Authenticated exact lookup. `None` proves absence in this retained
    /// snapshot; missing/corrupt history remains an error, never absence.
    pub fn find_operation(
        &self,
        attempt: &str,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<(Head, Option<(OperationRecord, Digest)>)> {
        self.authorize(
            g,
            read,
            Permission::Read,
            read.scope().artifact.as_ref(),
            now,
        )?;
        check(checks::id(attempt))?;
        let (head, mut snapshot) = self.current()?;
        let Some(operation) = snapshot.operations.remove(attempt) else {
            return if read.scope().artifact.is_some() {
                Err(Error::Denied)
            } else {
                Ok((head, None))
            };
        };
        if read
            .scope()
            .artifact
            .as_ref()
            .is_some_and(|digest| digest != &operation.plan.digest)
        {
            return Err(Error::Denied);
        }
        let digest = operation_digest(&operation)?;
        Ok((head, Some((operation, digest))))
    }
    /// Read-only check of the actual native root, fence, lease and current owner.
    pub fn validate_permit(
        &self,
        permit: &StepPermit,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<()> {
        self.observe_permit(&permit.identity, g, read, now)
            .map(|_| ())
    }
    /// A clonable read identity cannot authorize a delivery or settlement.
    pub fn observe_permit(
        &self,
        identity: &super::PermitIdentity,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<OperationRecord> {
        self.authorize(
            g,
            read,
            Permission::Read,
            read.scope().artifact.as_ref(),
            now,
        )?;
        if read
            .scope()
            .artifact
            .as_ref()
            .is_some_and(|plan| plan != &identity.plan)
        {
            return Err(Error::Denied);
        }
        let (_, mut snapshot) = self.current()?;
        let operation = snapshot
            .operations
            .remove(&identity.attempt)
            .ok_or(Error::Unavailable)?;
        let activity = operation
            .activities
            .get(&identity.activity)
            .ok_or(Error::Unavailable)?;
        self.permit_matches(identity, &operation, activity)?;
        if !matches!(
            activity.state,
            ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
        ) || activity.lease_expires_at_ms.is_none_or(|end| now >= end)
            || now >= identity.deadline_ms
        {
            return Err(Error::StaleAuthorization);
        }
        Ok(operation)
    }
    /// Immutable staging only. No observation/head/effect permission is created.
    #[allow(clippy::too_many_arguments)]
    pub fn stage_artifacts(
        &self,
        plan: &Digest,
        artifacts: &[ArtifactBinding],
        sources: &ArtifactSet<'_>,
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<()> {
        self.authorize(g, observe, Permission::Observe, Some(plan), now)?;
        let (_, snapshot) = self.current()?;
        if !snapshot
            .operations
            .values()
            .any(|operation| &operation.plan.digest == plan)
        {
            return Err(Error::Denied);
        }
        if artifacts.len() > checks::MAX_ARTIFACTS {
            return Err(Error::Invalid("execution staging population"));
        }
        let mut total = 0u64;
        for reference in artifacts {
            total = total
                .checked_add(reference.bytes)
                .ok_or(Error::Invalid("execution staging overflow"))?;
            if total > 512 * 1024 * 1024 {
                return Err(Error::Invalid("execution staging byte bound"));
            }
            let bytes = reference.bound(sources)?;
            self.retain(reference, bytes)?;
        }
        Ok(())
    }
    pub fn body(
        &self,
        reference: &ArtifactBinding,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<Vec<u8>> {
        self.authorize(
            g,
            read,
            Permission::Read,
            read.scope().artifact.as_ref(),
            now,
        )?;
        check(reference.validate())?;
        let (_, snapshot) = self.current()?;
        if let Some(plan) = &read.scope().artifact {
            let mut reachable = false;
            for operation in snapshot
                .operations
                .values()
                .filter(|op| &op.plan.digest == plan)
            {
                let allowed = operation.retained_inputs.iter().any(|r| {
                    r.id == reference.id
                        && r.digest == reference.digest
                        && r.bytes == reference.bytes
                }) || &operation.plan == reference
                    || operation.receipt.as_ref() == Some(reference)
                    || operation.activities.values().any(|activity| {
                        &activity.definition == reference
                            || activity.result.as_ref() == Some(reference)
                            || activity.last_observation.as_ref() == Some(reference)
                    });
                if allowed || self.reachable_body(operation, reference)? {
                    reachable = true;
                    break;
                }
            }
            if !reachable {
                return Err(Error::Denied);
            }
        }
        let bytes = self.files.get_execution_object(&reference.digest)?;
        if reference.bytes != bytes.len() as u64 {
            return Err(Error::Invalid("execution body binding"));
        }
        Ok(bytes)
    }
    pub fn reopen_admission(
        &self,
        attempt: &str,
        g: &Governance,
        read: &Capability,
        now: u64,
        limits: &critx_wire::Limits,
    ) -> Result<Admission> {
        let (_, op, _) = self.operation(attempt, g, read, now)?;
        Admission::reopen(
            &op,
            |digest| self.files.get_execution_object(digest),
            limits,
        )
    }
    fn reachable_body(
        &self,
        operation: &OperationRecord,
        reference: &ArtifactBinding,
    ) -> Result<bool> {
        for activity in operation.activities.values() {
            if let Some(r) = &activity.result {
                let bytes = self.files.get_execution_object(&r.digest)?;
                let critx_protocol::Record::Run(run) = critx_protocol::decode(
                    critx_protocol::Run::FORMAT,
                    &bytes,
                    &Default::default(),
                )?
                else {
                    return Err(Error::Invalid("stored run"));
                };
                if run.outputs.iter().any(|b| reference.binds(b))
                    || run
                        .native
                        .iter()
                        .flatten()
                        .any(|r| ArtifactBinding::record(r) == *reference)
                {
                    return Ok(true);
                }
            }
            if let Some(observation) = &activity.last_observation
                && observation.format == effect::FORMAT
            {
                let bytes = self.files.get_execution_object(&observation.digest)?;
                let record = effect::decode(&bytes)?;
                if record.sources().any(|binding| binding == reference) {
                    return Ok(true);
                }
            }
            // Producer result references are assertions, not read grants. Only
            // pre-approved inputs or native observed inventories expand scope.
        }
        Ok(false)
    }
    fn retain(&self, reference: &ArtifactBinding, bytes: &[u8]) -> Result<()> {
        check(reference.validate())?;
        if reference.bytes != bytes.len() as u64 {
            return Err(Error::Invalid("execution body binding"));
        }
        self.files.put_execution_object(&reference.digest, bytes)?;
        Ok(())
    }
    fn replayed(&self, key: &str, intent: &Digest, scope: &Scope) -> Result<Option<Receipt>> {
        let Some(receipt) = self.files.request_receipt(key)? else {
            return Ok(None);
        };
        let snapshot = self.snapshot(&receipt.head)?;
        if snapshot.last_request != key
            || &snapshot.intent != intent
            || &snapshot.last_scope != scope
        {
            return Err(Error::RequestConflict);
        }
        Ok(Some(receipt))
    }
    /// Registry/capability qualifications are native engine inputs, not plan fields.
    #[allow(clippy::too_many_arguments)]
    pub fn reserve(
        &mut self,
        expected: &Head,
        selection: &Admission,
        sources: &ArtifactSet<'_>,
        g: &Governance,
        admit: &Capability,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let plan = selection.spec();
        let plan_ref = selection.binding();
        self.authorize(g, admit, Permission::Admit, Some(&plan_ref.digest), now)?;
        if plan.ledger != self.store
            || plan.authority.mission != self.mission
            || plan.authority.principal != admit.principal()
            || plan.provider != self.provider
            || now < plan.created_at_ms
            || now >= plan.expires_at_ms
            || now >= plan.authority.expires_at_ms
        {
            return Err(Error::Denied);
        }
        let (head, mut snapshot) = self.current()?;
        let key = request_key(&plan.request)?;
        let intent = intent(&(
            "reserve",
            expected,
            plan_ref,
            selection.intent(),
            admit.principal(),
        ))?;
        if let Some(receipt) = self.replayed(&key, &intent, admit.scope())? {
            return Ok(Publication::Replayed(receipt));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        if snapshot.operations.len() >= execution::MAX_OPERATIONS
            || snapshot.operations.contains_key(&plan.attempt)
            || snapshot
                .operations
                .values()
                .any(|o| o.operation_id == plan.operation_id || o.request == plan.request)
        {
            return Err(Error::RequestConflict);
        }
        let operation = selection.initial(admit, now)?;
        super::transaction::check_repeat(&snapshot, &operation)?;
        let budget = operation.remaining_reservations;
        for (r, b) in selection.journal_objects() {
            self.retain(&r, b)?;
        }
        for r in plan
            .authority
            .gates
            .iter()
            .chain([&plan.registry, &plan.authority.policy])
        {
            self.retain(r, r.bound(sources)?)?;
        }
        let reserved: u64 = snapshot
            .operations
            .values()
            .map(|o| u64::from(o.remaining_reservations))
            .sum();
        if self.files.request_count()? as u64 + reserved + u64::from(budget) + 1
            > state::MAX_ENTITIES as u64
        {
            return Err(Error::Invalid(
                "insufficient durable settlement/control capacity",
            ));
        }
        self.retain(plan_ref, selection.plan().bytes())?;
        snapshot.operations.insert(plan.attempt.clone(), operation);
        advance(&mut snapshot, &head)?;
        self.commit_bound(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            admit,
            g,
            now,
            None,
            Some(InputEvidence::Admission(selection)),
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        expected: &Head,
        admission: &Admission,
        activity: &str,
        request: &str,
        owner: &str,
        lease_ms: u64,
        g: &Governance,
        execute: &Capability,
        now: u64,
    ) -> Result<StepAdmission> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        check(checks::id(owner))?;
        if lease_ms == 0 || lease_ms > 600_000 {
            return Err(Error::Invalid("execution lease bound"));
        }
        let (head, mut snapshot) = self.current()?;
        let attempt = admission.spec().attempt.as_str();
        let operation = snapshot.operations.get(attempt).ok_or(Error::Unavailable)?;
        if operation.dispatch != *admission.intent() {
            return Err(Error::RequestConflict);
        }
        self.authorize(
            g,
            execute,
            Permission::Execute,
            Some(&operation.plan.digest),
            now,
        )?;
        if execute.principal() != operation.authority.principal
            && !operation
                .authority
                .delegates
                .iter()
                .any(|id| id == execute.principal())
        {
            return Err(Error::Denied);
        }
        let key = request_key(request)?;
        let intent = intent(&(
            "begin",
            expected,
            attempt,
            activity,
            request,
            owner,
            lease_ms,
            execute.principal(),
        ))?;
        if let Some(receipt) = self.replayed(&key, &intent, execute.scope())? {
            return Ok(StepAdmission::Known(receipt));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        if operation.cancellation_latched
            || operation.pause_latched
            || !matches!(
                operation.state,
                ExecutionState::Admitted | ExecutionState::Running | ExecutionState::Settling
            )
            || now >= operation.deadline_ms
            || now >= operation.authority.expires_at_ms
        {
            return Err(Error::Denied);
        }
        let selected = operation
            .activities
            .get(activity)
            .ok_or(Error::Unavailable)?;
        if selected.state != ExecutionState::Reserved
            || selected.delivery >= selected.retry.maximum_deliveries
            || selected
                .dependencies
                .iter()
                .any(|id| operation.activities[id].state != ExecutionState::Succeeded)
        {
            return Err(Error::Invalid("activity ineligible or unresolved"));
        }
        if operation
            .activities
            .values()
            .filter(|a| active(a.state))
            .count()
            >= usize::from(operation.maximum_parallel)
        {
            return Err(Error::Invalid("operation concurrency ceiling"));
        }
        let capability = selected.capability.clone();
        let running = snapshot
            .operations
            .values()
            .flat_map(|o| o.activities.values())
            .filter(|a| active(a.state) && a.capability == capability)
            .count();
        if running >= usize::from(selected.capability_parallel) {
            return Err(Error::Invalid("capability concurrency ceiling"));
        }
        if snapshot
            .operations
            .values()
            .flat_map(|o| o.activities.values())
            .filter(|a| active(a.state))
            .count()
            >= 64
        {
            return Err(Error::Invalid("files executor concurrency ceiling"));
        }
        let deadline = now
            .checked_add(selected.limits.wall_ms)
            .ok_or(Error::Invalid("atomic deadline overflow"))?
            .min(operation.deadline_ms);
        let lease = now
            .checked_add(lease_ms)
            .ok_or(Error::Invalid("lease overflow"))?
            .min(deadline);
        snapshot.next_fence = snapshot
            .next_fence
            .checked_add(1)
            .ok_or(Error::Invalid("execution fence overflow"))?;
        let fence = snapshot.next_fence;
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        spend(operation)?;
        let selected = operation
            .activities
            .get_mut(activity)
            .ok_or(Error::Unavailable)?;
        selected.delivery += 1;
        selected.fence = fence;
        selected.owner = Some(owner.into());
        selected.request = Some(request.into());
        selected.authority_binding = Some(execute.binding().clone());
        selected.started_at_ms = Some(now);
        selected.atomic_deadline_ms = Some(deadline);
        selected.lease_expires_at_ms = Some(lease);
        selected.state = ExecutionState::Running;
        selected.reconciliation = ReconciliationState::Required;
        selected.admitted_fence = fence;
        selected.reconciliation_observations = 0;
        selected.stop_observed = false;
        selected.result = None;
        selected.last_observation = None;
        selected.observer = None;
        selected.completed_at_ms = None;
        let permit = StepPermit::new(super::PermitIdentity {
            store: self.identity.clone(),
            attempt: attempt.into(),
            activity: activity.into(),
            effect: selected.effect.clone(),
            plan: operation.plan.digest.clone(),
            fence,
            deadline_ms: deadline,
            owner: owner.into(),
        });
        derive_operation(operation)?;
        advance(&mut snapshot, &head)?;
        match self.commit(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            execute,
            g,
            now,
            None,
        )? {
            Publication::Published(receipt) => Ok(StepAdmission::Ready { permit, receipt }),
            Publication::Replayed(receipt) => Ok(StepAdmission::Known(receipt)),
            Publication::Uncertain { request, binding } => {
                Ok(StepAdmission::Unresolved { request, binding })
            }
        }
    }
    fn permit_matches(
        &self,
        identity: &super::PermitIdentity,
        operation: &OperationRecord,
        activity: &ActivityRecord,
    ) -> Result<()> {
        if identity.store != self.identity
            || identity.plan != operation.plan.digest
            || identity.effect != activity.effect
            || identity.fence != activity.fence
            || activity.owner.as_deref() != Some(identity.owner.as_str())
            || activity.atomic_deadline_ms != Some(identity.deadline_ms)
        {
            return Err(Error::StaleAuthorization);
        }
        Ok(())
    }
    /// Settlement borrows the delivery permit for same-identity CAS retry, never dispatch.
    #[allow(clippy::too_many_arguments)]
    pub fn settle(
        &mut self,
        expected: &Head,
        permit: &StepPermit,
        request: &str,
        settlement: Settlement<'_>,
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        self.authorize(
            g,
            observe,
            Permission::Observe,
            Some(&permit.identity.plan),
            now,
        )?;
        let (head, mut snapshot) = self.current()?;
        let no_effect = matches!(settlement, Settlement::NoEffect { .. });
        let bound;
        let proof = if let Settlement::Run(run) = &settlement {
            Some(*run)
        } else {
            None
        };
        let (state, reconciliation, reference, bytes) = match settlement {
            Settlement::Run(run) => {
                let op = snapshot
                    .operations
                    .get(permit.attempt())
                    .ok_or(Error::Unavailable)?;
                let stage = op
                    .activities
                    .get(permit.activity())
                    .ok_or(Error::Unavailable)?;
                let state = super::check_run(run, op, stage)?;
                bound = ArtifactBinding::record(run.reference());
                (state, ReconciliationState::Resolved, &bound, run.bytes())
            }
            Settlement::Failed { observation, bytes } => (
                ExecutionState::Failed,
                ReconciliationState::Resolved,
                observation,
                bytes,
            ),
            Settlement::Stopped { observation, bytes }
            | Settlement::NoEffect { observation, bytes } => (
                ExecutionState::Cancelled,
                ReconciliationState::Resolved,
                observation,
                bytes,
            ),
            Settlement::Unknown { observation, bytes } => (
                ExecutionState::Unknown,
                ReconciliationState::Required,
                observation,
                bytes,
            ),
        };
        if !reference.matches(bytes) {
            return Err(Error::Invalid("settlement raw binding"));
        }
        let typed = if reference.format == effect::FORMAT {
            Some(effect::decode(bytes)?)
        } else {
            None
        };
        if no_effect
            != typed
                .as_ref()
                .is_some_and(effect::EffectObservation::is_no_effect)
        {
            return Err(Error::Invalid(
                "no-effect settlement requires typed justification",
            ));
        }
        let key = request_key(request)?;
        let intent = intent(&(
            "settle",
            expected,
            &permit.identity.attempt,
            &permit.identity.activity,
            permit.identity.fence,
            state,
            reference,
            observe.principal(),
        ))?;
        if let Some(receipt) = self.replayed(&key, &intent, observe.scope())? {
            return Ok(Publication::Replayed(receipt));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        let operation = snapshot
            .operations
            .get(&permit.identity.attempt)
            .ok_or(Error::Unavailable)?;
        let activity = operation
            .activities
            .get(&permit.identity.activity)
            .ok_or(Error::Unavailable)?;
        self.permit_matches(&permit.identity, operation, activity)?;
        if !matches!(
            activity.state,
            ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
        ) || activity
            .lease_expires_at_ms
            .is_none_or(|expires| now >= expires)
        {
            return Err(Error::StaleAuthorization);
        }
        if state == ExecutionState::Succeeded && now > permit.identity.deadline_ms {
            return Err(Error::Invalid("late success cannot extend atomic deadline"));
        }
        self.retain(reference, bytes)?;
        let operation = snapshot
            .operations
            .get_mut(&permit.identity.attempt)
            .ok_or(Error::Unavailable)?;
        spend(operation)?;
        let activity = operation
            .activities
            .get_mut(&permit.identity.activity)
            .ok_or(Error::Unavailable)?;
        activity.state = state;
        activity.reconciliation = reconciliation;
        activity.last_observation = Some(reference.clone());
        activity.observer = Some(observe.observation(&operation.authority.issuer)?);
        activity.stop_observed = state == ExecutionState::Cancelled;
        activity.completed_at_ms = state.terminal().then_some(now);
        if proof.is_some() {
            activity.result = Some(reference.clone());
        }
        if let Some(record) = typed {
            activity.stop_observed = record.stop_observed();
            activity.completed_at_ms = state.terminal().then_some(record.observed_at_ms);
        }
        derive_operation(operation)?;
        advance(&mut snapshot, &head)?;
        self.commit_bound(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            observe,
            g,
            now,
            None,
            proof.map(InputEvidence::Run),
        )
    }
    /// A restart/lease loss does not imply that a reserved effect never happened.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_pending(
        &mut self,
        expected: &Head,
        attempt: &str,
        request: &str,
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<Option<Publication>> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let (head, mut snapshot) = self.current()?;
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        self.authorize(
            g,
            observe,
            Permission::Observe,
            Some(&operation.plan.digest),
            now,
        )?;
        let key = request_key(request)?;
        let intent = intent(&("recover", expected, attempt, observe.principal()))?;
        if let Some(receipt) = self.replayed(&key, &intent, observe.scope())? {
            return Ok(Some(Publication::Replayed(receipt)));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        let mut changed = false;
        for activity in operation.activities.values_mut() {
            if matches!(
                activity.state,
                ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
            ) && activity
                .lease_expires_at_ms
                .is_some_and(|expires| now >= expires)
            {
                snapshot.next_fence = snapshot
                    .next_fence
                    .checked_add(1)
                    .ok_or(Error::Invalid("recovery fence overflow"))?;
                activity.fence = snapshot.next_fence;
                activity.owner = None;
                activity.lease_expires_at_ms = Some(now);
                activity.state = ExecutionState::Unknown;
                activity.reconciliation = ReconciliationState::Required;
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        spend(operation)?;
        derive_operation(operation)?;
        advance(&mut snapshot, &head)?;
        Ok(Some(self.commit(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            observe,
            g,
            now,
            None,
        )?))
    }
    /// Native registered reconcilers supply observations; artifacts cannot mint them.
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_effect(
        &mut self,
        expected: &Head,
        attempt: &str,
        activity: &str,
        fence: u64,
        request: &str,
        evidence: Reconciliation<'_>,
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let (head, mut snapshot) = self.current()?;
        let operation = snapshot.operations.get(attempt).ok_or(Error::Unavailable)?;
        self.authorize(
            g,
            observe,
            Permission::Observe,
            Some(&operation.plan.digest),
            now,
        )?;
        let proof = if let Reconciliation::Run { run, .. } = &evidence {
            Some(*run)
        } else {
            None
        };
        let bound;
        let run_state = proof
            .map(|run| {
                super::check_run(
                    run,
                    operation,
                    operation
                        .activities
                        .get(activity)
                        .ok_or(Error::Unavailable)?,
                )
            })
            .transpose()?;
        let (kind, reference, bytes, completed) = match &evidence {
            Reconciliation::Run {
                run,
                completed_at_ms,
            } => {
                let state = run_state.ok_or(Error::Invalid("stage run missing"))?;
                if state.terminal() != completed_at_ms.is_some() {
                    return Err(Error::Invalid("run completion time"));
                }
                bound = ArtifactBinding::record(run.reference());
                ("run", &bound, run.bytes(), *completed_at_ms)
            }
            Reconciliation::NoEffect { observation, bytes } => {
                ("no_effect", *observation, *bytes, None)
            }
            Reconciliation::Stopped { observation, bytes } => {
                ("stopped", *observation, *bytes, None)
            }
            Reconciliation::Unknown { observation, bytes } => {
                ("unknown", *observation, *bytes, None)
            }
        };
        if !reference.matches(bytes) {
            return Err(Error::Invalid("reconciliation raw binding"));
        }
        let typed = if reference.format == effect::FORMAT {
            Some(effect::decode(bytes)?)
        } else {
            None
        };
        if (kind == "no_effect")
            != typed
                .as_ref()
                .is_some_and(effect::EffectObservation::is_no_effect)
        {
            return Err(Error::Invalid(
                "no-effect reconciliation requires typed justification",
            ));
        }
        let key = request_key(request)?;
        let intent = intent(&(
            "reconcile",
            expected,
            attempt,
            activity,
            fence,
            kind,
            reference,
            completed,
            observe.principal(),
        ))?;
        if let Some(receipt) = self.replayed(&key, &intent, observe.scope())? {
            return Ok(Publication::Replayed(receipt));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        let selected = operation
            .activities
            .get(activity)
            .ok_or(Error::Unavailable)?;
        if selected.fence != fence
            || !matches!(
                selected.state,
                ExecutionState::Unknown | ExecutionState::Settling
            )
        {
            return Err(Error::StaleAuthorization);
        }
        if kind == "unknown"
            && selected.reconciliation_observations >= execution::MAX_RECONCILIATION_OBSERVATIONS
        {
            return Err(Error::Invalid(
                "unresolved observation budget exhausted; settlement capacity remains reserved",
            ));
        }
        let (next, reference, bytes) = match evidence {
            Reconciliation::Run {
                completed_at_ms, ..
            } => {
                let next = run_state.ok_or(Error::Invalid("run state missing"))?;
                if completed_at_ms.is_some_and(|end| {
                    end > now
                        || selected.started_at_ms.is_none_or(|start| end < start)
                        || next == ExecutionState::Succeeded
                            && selected.atomic_deadline_ms.is_none_or(|d| end > d)
                }) {
                    return Err(Error::Invalid("run completion outside original deadline"));
                }
                (next, reference, bytes)
            }
            Reconciliation::NoEffect { observation, bytes } => {
                if operation.cancellation_latched
                    || now >= operation.deadline_ms
                    || now >= operation.authority.expires_at_ms
                    || selected.delivery >= selected.retry.maximum_deliveries
                {
                    (ExecutionState::Cancelled, observation, bytes)
                } else {
                    (ExecutionState::Reserved, observation, bytes)
                }
            }
            Reconciliation::Stopped { observation, bytes } => {
                (ExecutionState::Cancelled, observation, bytes)
            }
            Reconciliation::Unknown { observation, bytes } => {
                (ExecutionState::Unknown, observation, bytes)
            }
        };
        self.retain(reference, bytes)?;
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        spend(operation)?;
        let selected = operation
            .activities
            .get_mut(activity)
            .ok_or(Error::Unavailable)?;
        selected.state = next;
        selected.reconciliation = if next == ExecutionState::Unknown {
            ReconciliationState::Required
        } else {
            ReconciliationState::Resolved
        };
        selected.last_observation = Some(reference.clone());
        selected.observer = Some(observe.observation(&operation.authority.issuer)?);
        selected.stop_observed = kind == "stopped";
        selected.completed_at_ms = if next == ExecutionState::Succeeded {
            completed
        } else if next == ExecutionState::Cancelled {
            Some(now)
        } else {
            None
        };
        if kind == "unknown" {
            selected.reconciliation_observations += 1;
        }
        selected.owner = None;
        selected.lease_expires_at_ms = Some(now);
        if proof.is_some() {
            selected.result = Some(reference.clone());
            selected.completed_at_ms = completed;
        }
        if let Some(record) = typed {
            selected.stop_observed = record.stop_observed();
            selected.completed_at_ms = next.terminal().then_some(record.observed_at_ms);
        }
        derive_operation(operation)?;
        advance(&mut snapshot, &head)?;
        self.commit_bound(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            observe,
            g,
            now,
            None,
            proof.map(InputEvidence::Run),
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn control(
        &mut self,
        expected_state: &Digest,
        attempt: &str,
        request: &str,
        action: ControlAction,
        g: &Governance,
        control: &Capability,
        execute: Option<&Capability>,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let (head, mut snapshot) = self.current()?;
        let operation = snapshot.operations.get(attempt).ok_or(Error::Unavailable)?;
        let permission = match action {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        self.authorize(g, control, permission, Some(&operation.plan.digest), now)?;
        let key = request_key(request)?;
        let intent = intent(&(
            "control",
            expected_state,
            attempt,
            request,
            action,
            control.principal(),
            execute.map(Capability::principal),
        ))?;
        if let Some(receipt) = self.replayed(&key, &intent, control.scope())? {
            return Ok(Publication::Replayed(receipt));
        }
        if &operation_digest(operation)? != expected_state {
            return Err(Error::StaleHead);
        }
        if operation.state.terminal()
            || operation.controls.len() >= execution::MAX_CONTROLS
            || action != ControlAction::Cancel
                && operation.controls.len() + 1 >= execution::MAX_CONTROLS
        {
            return Err(Error::Invalid("terminal operation/control capacity"));
        }
        if action == ControlAction::Resume {
            let execute = execute.ok_or(Error::Denied)?;
            self.authorize(
                g,
                execute,
                Permission::Execute,
                Some(&operation.plan.digest),
                now,
            )?;
            if execute.principal() != operation.authority.principal
                && !operation
                    .authority
                    .delegates
                    .iter()
                    .any(|id| id == execute.principal())
            {
                return Err(Error::Denied);
            }
            if operation.cancellation_latched
                || !operation.pause_latched
                || now >= operation.deadline_ms
                || now >= operation.authority.expires_at_ms
            {
                return Err(Error::Denied);
            }
        }
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        spend(operation)?;
        let binding = Digest::from_bytes(&canonical_json_bytes(&(
            attempt,
            request,
            action,
            expected_state,
        ))?);
        operation.controls.insert(
            request.into(),
            ControlReceipt {
                request: request.into(),
                action,
                binding,
                requested: true,
                applied: false,
                reconciled: false,
                observed_stop: false,
                time_ms: now,
            },
        );
        match action {
            ControlAction::Cancel => {
                if !operation.cancellation_latched {
                    operation.cancellation_targets = operation
                        .activities
                        .iter()
                        .filter(|(_, activity)| !activity.state.terminal())
                        .map(|(id, _)| id.clone())
                        .collect();
                }
                operation.cancellation_latched = true;
                operation.state = ExecutionState::CancelRequested;
            }
            ControlAction::Pause => {
                operation.pause_latched = true;
                operation.state = ExecutionState::PauseRequested;
                if let Some(receipt) = operation.controls.get_mut(request) {
                    receipt.applied = true;
                    receipt.reconciled = true;
                }
            }
            ControlAction::Resume => {
                operation.pause_latched = false;
                operation.state = ExecutionState::Admitted;
                if let Some(receipt) = operation.controls.get_mut(request) {
                    receipt.applied = true;
                    receipt.reconciled = true;
                }
            }
        }
        derive_operation(operation)?;
        advance(&mut snapshot, &head)?;
        self.commit(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            control,
            g,
            now,
            execute,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn publish_receipt(
        &mut self,
        expected: &Head,
        attempt: &str,
        request: &str,
        reference: &ArtifactBinding,
        bytes: &[u8],
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<Publication> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let (head, mut snapshot) = self.current()?;
        let operation = snapshot.operations.get(attempt).ok_or(Error::Unavailable)?;
        self.authorize(
            g,
            observe,
            Permission::Observe,
            Some(&operation.plan.digest),
            now,
        )?;
        if !reference.matches(bytes) {
            return Err(Error::Invalid("terminal receipt raw binding"));
        }
        let key = request_key(request)?;
        let intent = intent(&("receipt", expected, attempt, reference, observe.principal()))?;
        if let Some(receipt) = self.replayed(&key, &intent, observe.scope())? {
            return Ok(Publication::Replayed(receipt));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        if !operation.state.terminal() {
            return Err(Error::Invalid("operation is not terminal"));
        }
        super::transaction::terminal_inventory(operation, reference, bytes)?;
        if let Some(previous) = &operation.receipt {
            if previous != reference {
                return Err(Error::RequestConflict);
            }
            return Err(Error::Invalid(
                "receipt already published; read existing identity",
            ));
        }
        self.retain(reference, bytes)?;
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        spend(operation)?;
        operation.receipt = Some(reference.clone());
        operation.remaining_reservations = 0;
        advance(&mut snapshot, &head)?;
        self.commit(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            observe,
            g,
            now,
            None,
        )
    }
    /// Record that unstarted work cannot be admitted after its original bound.
    /// Active/unknown effects are not declared stopped or absent by this method.
    #[allow(clippy::too_many_arguments)]
    pub fn retire_expired(
        &mut self,
        expected: &Head,
        attempt: &str,
        request: &str,
        g: &Governance,
        observe: &Capability,
        now: u64,
    ) -> Result<Option<Publication>> {
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let (head, mut snapshot) = self.current()?;
        let operation = snapshot
            .operations
            .get_mut(attempt)
            .ok_or(Error::Unavailable)?;
        self.authorize(
            g,
            observe,
            Permission::Observe,
            Some(&operation.plan.digest),
            now,
        )?;
        let key = request_key(request)?;
        let intent = intent(&("retire_expired", expected, attempt, observe.principal()))?;
        if let Some(receipt) = self.replayed(&key, &intent, observe.scope())? {
            return Ok(Some(Publication::Replayed(receipt)));
        }
        if &head != expected {
            return Err(Error::StaleHead);
        }
        let Some((reference, bytes)) = super::retire_reserved(operation, observe, now)? else {
            return Ok(None);
        };
        spend(operation)?;
        self.retain(&reference, &bytes)?;
        advance(&mut snapshot, &head)?;
        Ok(Some(self.commit(
            &key,
            &intent,
            Some(&head),
            &mut snapshot,
            observe,
            g,
            now,
            None,
        )?))
    }
    /// Reconcile an uncertain metadata commit by the original store request/binding.
    pub fn reconcile_commit(
        &mut self,
        request: &str,
        binding: &Digest,
        g: &Governance,
        read: &Capability,
        now: u64,
    ) -> Result<crate::store::Readback> {
        self.authorize(g, read, Permission::Read, None, now)?;
        let _guard = WriterGuard::acquire(self.files.root(), ".execution.lock")?;
        let result = self.files.reconcile(request, binding)?;
        if let crate::store::Readback::Published(_) = &result {
            let (head, _) = self.current()?;
            let anchor = self.anchor.load()?;
            self.anchor.advance(anchor.as_ref(), &head)?;
        }
        Ok(result)
    }
}
