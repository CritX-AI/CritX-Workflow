//! Operator-admitted local or enrolled transport for an existing native dispatch.
#[cfg(feature = "engine-bridge")]
#[path = "engine_bridge.rs"]
pub mod engine_bridge;
#[path = "execution.rs"]
mod execution;
#[path = "installation.rs"]
mod installation;
#[path = "qualification.rs"]
mod qualification;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
#[path = "transport.rs"]
pub mod transport;
use super::{
    Error, Result,
    custody::{self, Custody},
    decode, *,
};
use critx_runners::engine::TypedValue;
use critx_runners::engine::provider::*;
use critx_runners::engine::{CompiledPlan, Registry, RuntimeSelection};
use critx_state::{
    execution::{ExecutionStore, FileAnchor},
    governance::{AuthenticatedPrincipal, Capability, Governance, HostTrust},
    records::{Mission, Subject, Validity},
    store::Publication,
};
use critx_state::{
    ledger::{OperationRecord, Permission},
    records::Head,
    runtime::*,
};
use critx_wire::Digest;
use critx_wire::{ArtifactSet, SealedArtifact};
pub use execution::{
    NativeCheckpoint, NativeCheckpointObserver, NativeJobIntent, NativeJobProjection,
};
pub use installation::*;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::File,
    path::{Path, PathBuf},
};

pub(super) fn published(p: Publication) -> Result<Head> {
    match p {
        Publication::Published(r) | Publication::Replayed(r) => Ok(r.head),
        Publication::Uncertain { .. } => Err(Error::Unresolved),
    }
}
pub(crate) fn binary() -> Result<Digest> {
    Digest::from_reader(
        File::open(std::env::current_exe().map_err(|_| Error::Custody)?)
            .map_err(|_| Error::Custody)?,
    )
    .map_err(|_| Error::Custody)
}

/// No effect capabilities, ledger open, transport connection or host probes are
/// acquired by load/prepare. They capture private, already-enrolled metadata.
#[derive(Debug)]
pub struct NativeProvider {
    custody: Custody,
    installation: Installation,
    #[cfg(feature = "engine-bridge")]
    enrollment: Enrollment,
    trust: HostTrust,
    governance: Governance,
    registry: Registry,
    runtime: RuntimeSelection,
    artifacts: Vec<OwnedArtifact>,
    binding: ProviderBinding,
    captured_at_ms: u64,
    /// Explicit single-use native allocations; never selected by evidence.
    pub roots: BTreeMap<String, WorkspaceRoots>,
    readers: BTreeMap<String, std::sync::Arc<dyn critx_runners::engine::local::ReportReader>>,
    checkpoints: Option<std::sync::Arc<dyn NativeCheckpointObserver>>,
}
impl NativeProvider {
    /// Explicit native enrollment of one cooperating OS account and immutable
    /// installation. Calling this API is an operator action, never an evidence
    /// loader, policy resolver or remote request. No test enrollment is installed.
    pub fn install(root: &Path, installation: &Installation) -> Result<()> {
        let custody = Custody::open(root, true)?;
        let _lock = custody.lock()?;
        if custody.root.join("enrollment.json").exists() {
            return Err(Error::Conflict);
        }
        let bytes = critx_wire::canonical_json_bytes(installation).map_err(|_| Error::Invalid)?;
        if bytes.len() > MAX_INSTALLATION {
            return Err(Error::Bound);
        }
        let time = now()?;
        qualification::admit(installation, time)?;
        let (trust, actor) = account(custody.uid, time)?;
        let governance =
            Governance::initialize(&installation.mission, &actor, trust.clone(), time)?;
        // Registry admission checks the exact complete qualification population.
        // It does not infer empirical truth from an operator's qualification file.
        let _ = assemble(&custody, installation, &governance, &actor, time)?;
        let enrollment = Enrollment {
            format: "critx-workflow-enrollment/1".into(),
            uid: custody.uid,
            installation: Digest::from_bytes(&bytes),
            binary: binary()?,
            nonce: custody::random()?,
            installed_at_ms: time,
        };
        // Retain incomplete installation on uncertainty. Never overwrite/rebootstrap.
        custody.save_bytes("installation.json", &bytes, false)?;
        custody.save("governance.json", governance.mission(), false)?;
        if installation.remote.is_none() {
            let mut store = open_store(&custody, installation)?;
            published(store.initialize(&actor, &governance, time)?)?;
        }
        custody.save("enrollment.json", &enrollment, false)
    }
    pub fn load(root: &Path) -> Result<Self> {
        let custody = Custody::open(root, false)?;
        let enrollment: Enrollment = custody.load("enrollment.json", 4096)?;
        let bytes = custody.read("installation.json", MAX_INSTALLATION)?;
        if enrollment.format != "critx-workflow-enrollment/1"
            || enrollment.uid != custody.uid
            || enrollment.binary != binary()?
            || enrollment.installation != Digest::from_bytes(&bytes)
        {
            return Err(Error::Custody);
        }
        let installation: Installation = decode(&bytes, MAX_INSTALLATION)?;
        let captured_at_ms = now()?;
        let (trust, _) = account(custody.uid, captured_at_ms)?;
        let mission: Mission = custody.load("governance.json", 1024 * 1024)?;
        if mission.id != installation.mission {
            return Err(Error::Custody);
        }
        let governance = Governance::from_committed(mission, trust.clone(), captured_at_ms)?;
        let actor = authenticate(&trust, &governance, custody.uid, captured_at_ms)?;
        // Recover the installed immutable qualification at its original observation
        // instant; current effect admission still rechecks its actual expiry.
        // Authenticated reads must not acquire fresh execution qualification.
        let (mut registry, runtime, artifacts, binding) = assemble(
            &custody,
            &installation,
            &governance,
            &actor,
            enrollment.installed_at_ms,
        )?;
        registry.refresh(&governance, &actor, captured_at_ms)?;
        Ok(Self {
            custody,
            installation,
            #[cfg(feature = "engine-bridge")]
            enrollment,
            trust,
            governance,
            registry,
            runtime,
            artifacts,
            binding,
            captured_at_ms,
            roots: BTreeMap::new(),
            readers: BTreeMap::new(),
            checkpoints: None,
        })
    }
    /// Bind executable report interpretation to an installed registration, never to an artifact-selected command.
    pub fn attach_reader(
        &mut self,
        registration: &str,
        reader: std::sync::Arc<dyn critx_runners::engine::local::ReportReader>,
    ) -> Result<()> {
        if !self
            .installation
            .local
            .iter()
            .any(|l| l.registration == registration)
        {
            return Err(Error::Invalid);
        }
        self.readers.insert(registration.into(), reader);
        Ok(())
    }
    fn registration(
        &self,
        binding: &ArtifactBinding,
    ) -> Result<critx_runners::engine::local::LocalRegistration> {
        let local = self
            .installation
            .local
            .iter()
            .find(|r| &r.capability == binding)
            .ok_or(Error::Invalid)?;
        Ok(local.native(
            self.readers
                .get(&local.registration)
                .ok_or(Error::Denied)?
                .clone(),
        ))
    }
    pub fn runtime(&self) -> &RuntimeSelection {
        &self.runtime
    }
    pub fn installation(&self) -> &Installation {
        &self.installation
    }
    /// Prepare an exact source-owned native plan against this installed closure.
    /// This is an operator embedding API, not a registration factory or admission:
    /// it performs the same compile/local-host gate as supplied-plan preparation.
    pub fn prepare_plan(&mut self, bytes: Box<[u8]>) -> Result<PreparedPlan> {
        self.refresh()?;
        let artifacts = self
            .installation
            .artifacts
            .iter()
            .map(CapturedArtifact::open)
            .collect::<Result<Vec<_>>>()?;
        let plan = self.compile(bytes, &artifacts, now()?)?;
        self.validate_local_plan(&plan, &artifacts, now()?)?;
        Ok(PreparedPlan { plan, artifacts })
    }
    /// Native capability lookup. The supplied string is only a nonsecret label;
    /// current private governance and authenticated account decide permission.
    fn check_admitted_dispatch(&self, plan: &CompiledPlan) -> Result<()> {
        let actual: Digest = self.custody.load(
            &format!("dispatch-{}.json", &plan.binding().digest.as_str()[7..]),
            256,
        )?;
        if actual != *plan.admission().intent() {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn capability(
        &self,
        permission: Permission,
        plan: Option<&Digest>,
        time: u64,
    ) -> Result<Capability> {
        let actor = authenticate(&self.trust, &self.governance, self.custody.uid, time)?;
        Ok(self.governance.authorize(
            &actor,
            &critx_state::ledger::permission_scope(
                &self.installation.mission,
                &self.runtime.ledger,
                &self.runtime.provider,
                plan,
                permission,
            ),
            time,
        )?)
    }
    pub(super) fn refresh(&mut self) -> Result<()> {
        let time = now()?;
        let mission: Mission = self.custody.load("governance.json", 1024 * 1024)?;
        self.governance = Governance::from_committed(mission, self.trust.clone(), time)?;
        let actor = authenticate(&self.trust, &self.governance, self.custody.uid, time)?;
        self.registry.refresh(&self.governance, &actor, time)?;
        Ok(())
    }
    /// Explicit operator-scoped local-computation authorization. External and
    /// physical effect descriptors are rejected at installation. This API does
    /// not issue domain acceptance or authorize those external effect classes.
    pub fn authorize_plan(
        &mut self,
        plan_bytes: &[u8],
        expires_at_ms: u64,
        permissions: &[Permission],
    ) -> Result<()> {
        self.refresh()?;
        let artifacts = self
            .installation
            .artifacts
            .iter()
            .map(CapturedArtifact::open)
            .collect::<Result<Vec<_>>>()?;
        let checked = self.compile(plan_bytes.into(), &artifacts, now()?)?;
        self.authorize_compiled(&checked, expires_at_ms, permissions)
    }
    /// Authorize the exact already-compiled dispatch, including closure bytes supplied for this work only.
    pub fn authorize_compiled(
        &mut self,
        checked: &CompiledPlan,
        expires_at_ms: u64,
        permissions: &[Permission],
    ) -> Result<()> {
        let _lock = self.custody.lock()?;
        self.refresh()?;
        checked.recheck(
            &self.registry,
            &self.runtime,
            &checked.plan().semantic_preferences,
            &self.governance,
            now()?,
        )?;
        let plan = checked.plan();
        if plan.provider != self.runtime.provider
            || plan.registry != *self.registry.binding()
            || plan.authority.policy != *self.registry.policy_binding()
            || plan.executor != self.runtime.executor
            || plan.profile != self.runtime.profile
            || plan.ledger != self.runtime.ledger
            || plan.authority.mission != self.installation.mission
            || expires_at_ms > plan.authority.expires_at_ms
        {
            return Err(Error::Invalid);
        }
        let time = now()?;
        if expires_at_ms <= time {
            return Err(Error::Denied);
        }
        let digest = checked.binding().digest.clone();
        let name = format!("dispatch-{}.json", &digest.as_str()[7..]);
        if self.custody.root.join(&name).exists() {
            self.check_admitted_dispatch(&checked)?;
        } else {
            self.custody
                .save(&name, checked.admission().intent(), false)?;
        }
        for permission in permissions {
            let actor = authenticate(&self.trust, &self.governance, self.custody.uid, time)?;
            if !matches!(
                permission,
                Permission::Admit
                    | Permission::Execute
                    | Permission::Pause
                    | Permission::Resume
                    | Permission::Cancel
            ) {
                return Err(Error::Invalid);
            }
            let scope = critx_state::ledger::permission_scope(
                &self.installation.mission,
                &self.runtime.ledger,
                &self.runtime.provider,
                Some(&digest),
                *permission,
            );
            let authority = self.trust.attest_authority(
                &self.governance,
                &actor,
                scope,
                Validity {
                    not_before: time,
                    expires: expires_at_ms,
                    revoked: false,
                },
                time,
            )?;
            let grant = format!("grant-{}-{}", &digest.as_str()[7..39], permission.label());
            self.governance.issue_authority_grant(
                &authority,
                &grant,
                Subject::Principal(actor.principal().into()),
                time,
            )?;
        }
        self.custody
            .save("governance.json", self.governance.mission(), true)?;
        self.refresh()
    }
    pub fn revoke_grant(&mut self, grant: &str) -> Result<()> {
        let _lock = self.custody.lock()?;
        self.refresh()?;
        let time = now()?;
        let actor = authenticate(&self.trust, &self.governance, self.custody.uid, time)?;
        self.governance.revoke_grant(&actor, grant, time)?;
        self.custody
            .save("governance.json", self.governance.mission(), true)?;
        self.refresh()
    }
    pub(super) fn store(&self) -> Result<ExecutionStore> {
        if self.installation.remote.is_some() {
            return Err(Error::Invalid);
        }
        original_store(
            &self.custody,
            &self.runtime.ledger,
            &self.installation.mission,
            &self.runtime.provider,
        )
    }
    fn compile(
        &self,
        plan_bytes: Box<[u8]>,
        artifacts: &[OwnedArtifact],
        time: u64,
    ) -> Result<CompiledPlan> {
        let limits = critx_wire::Limits::default();
        let admission = critx_state::execution::RetainedDispatch::candidate(&plan_bytes, &limits)?
            .reopen(|b| {
                artifacts
                    .iter()
                    .find(|a| a.binding.binds(b))
                    .map(|a| std::sync::Arc::from(a.bytes.as_ref()))
                    .ok_or(critx_state::Error::Unavailable)
            })?;
        if admission.spec().stages.iter().any(|s| {
            !self
                .installation
                .definitions
                .iter()
                .any(|d| d.binds(&s.definition))
        }) {
            return Err(Error::Denied);
        }
        let native = supplied(&self.artifacts);
        let sources = ArtifactSet::new(&native, evidence_limits().artifact_limits())
            .map_err(|_| Error::Invalid)?;
        let preferences = admission.spec().semantic_preferences.clone();
        Ok(CompiledPlan::compile_admission(
            admission,
            &limits,
            &sources,
            &self.registry,
            &self.runtime,
            &preferences,
            &self.governance,
            time,
        )?)
    }
    fn validate_local_plan(
        &self,
        plan: &CompiledPlan,
        artifacts: &[OwnedArtifact],
        time: u64,
    ) -> Result<()> {
        let total = artifacts.iter().try_fold(0u64, |n, a| {
            n.checked_add(a.binding.bytes).ok_or(Error::Bound)
        })?;
        let largest = artifacts.iter().map(|a| a.binding.bytes).max().unwrap_or(0);
        let mut combined = critx_runners::engine::EvidenceRequirements {
            maximum_object_bytes: largest,
            maximum_total_bytes: total,
            maximum_objects: artifacts.len(),
        };
        for planned in &plan.plan().stages {
            let check = plan.check(&planned.activity)?;
            let registration = self.registration(check.registered().binding())?;
            let agreement = critx_runners::engine::local::local_evidence_requirements(
                &check.definition().limits,
                total,
                largest,
                artifacts.len(),
                &registration.outputs,
            )?;
            combined.maximum_object_bytes = combined
                .maximum_object_bytes
                .max(agreement.maximum_object_bytes);
            combined.maximum_total_bytes = combined
                .maximum_total_bytes
                .checked_add(
                    agreement
                        .maximum_total_bytes
                        .checked_sub(total)
                        .ok_or(Error::Bound)?,
                )
                .ok_or(Error::Bound)?;
            combined.maximum_objects = combined
                .maximum_objects
                .checked_add(
                    agreement
                        .maximum_objects
                        .checked_sub(artifacts.len())
                        .ok_or(Error::Bound)?,
                )
                .ok_or(Error::Bound)?;
            critx_runners::engine::local::LocalRunner::prepare(
                registration,
                plan,
                &planned.activity,
                time,
                evidence_limits(),
                agreement,
            )?;
        }
        evidence_limits().admit(combined)?;
        Ok(())
    }
    /// Immutable enrolled inputs for downstream source-owned plan composition.
    /// Capturing these does not acquire an effect capability or probe a runtime.
    pub fn planning_inputs(&self) -> PlanningInputs<'_> {
        PlanningInputs {
            installation: &self.installation,
            runtime: &self.runtime,
            artifacts: &self.artifacts,
            registry: self.registry.binding(),
            policy_binding: self.registry.policy_binding(),
            policy: self.registry.policy(),
            principal: principal(self.custody.uid),
            captured_at_ms: self.captured_at_ms,
        }
    }
    pub fn binding(&self) -> &ProviderBinding {
        &self.binding
    }
    pub fn prepare_with_artifacts(
        &mut self,
        bytes: Box<[u8]>,
        artifacts: Vec<OwnedArtifact>,
    ) -> Result<PreparedPlan> {
        self.refresh()?;
        let compiled = self.compile(bytes, &artifacts, self.captured_at_ms)?;
        if self.installation.remote.is_none() {
            self.validate_local_plan(&compiled, &artifacts, self.captured_at_ms)?;
        }
        Ok(PreparedPlan {
            plan: compiled,
            artifacts,
        })
    }
}
fn principal(uid: u32) -> String {
    format!("local-uid-{uid}")
}
pub(crate) fn account(uid: u32, time: u64) -> Result<(HostTrust, AuthenticatedPrincipal)> {
    let trust = HostTrust::default();
    let id = principal(uid);
    trust.enroll(&id, Some(&id), u64::MAX, 1)?;
    let actor = trust.authenticate(&id, 1, time, 1, 1)?;
    Ok((trust, actor))
}
pub(crate) fn authenticate(
    trust: &HostTrust,
    g: &Governance,
    uid: u32,
    time: u64,
) -> Result<AuthenticatedPrincipal> {
    if rustix::process::geteuid().as_raw() != uid || rustix::process::getuid().as_raw() != uid {
        return Err(Error::Custody);
    }
    Ok(trust.authenticate(
        &principal(uid),
        1,
        time,
        g.mission().policy_generation,
        g.mission().entity_generation,
    )?)
}
fn open_store(custody: &Custody, i: &Installation) -> Result<ExecutionStore> {
    let anchor = FileAnchor::open(
        custody.root.join("anchor"),
        &i.ledger,
        &i.mission,
        &i.provider,
    )?;
    Ok(ExecutionStore::open(
        custody.root.join("ledger"),
        anchor,
        &i.ledger,
        &i.mission,
        i.provider.clone(),
    )?)
}
/// Enrolled runtime paths are original state, never implicit initialization.
/// Constructors may initialize missing roots only at the explicit install call.
fn original_store(
    custody: &Custody,
    ledger: &str,
    mission: &str,
    provider: &ProviderIdentity,
) -> Result<ExecutionStore> {
    let anchor = Custody::open(&custody.root.join("anchor"), false)?;
    let files = Custody::open(&custody.root.join("ledger"), false)?;
    let anchor = FileAnchor::open(anchor.root, ledger, mission, provider)?;
    Ok(ExecutionStore::open(
        files.root,
        anchor,
        ledger,
        mission,
        provider.clone(),
    )?)
}
fn assemble(
    custody: &Custody,
    i: &Installation,
    g: &Governance,
    actor: &AuthenticatedPrincipal,
    time: u64,
) -> Result<(
    Registry,
    RuntimeSelection,
    Vec<OwnedArtifact>,
    ProviderBinding,
)> {
    if i.format != "critx-workflow-installation/2"
        || i.plan_ttl_ms == 0
        || i.plan_ttl_ms > 600_000
        || i.artifacts.len() > 254
        || i.definitions.is_empty()
        || i.definitions.len() > 256
        || i.qualifications.len() > 256
        || i.local.len() > 256
    {
        return Err(Error::Invalid);
    }
    for s in [&i.mission, &i.executor, &i.profile, &i.ledger] {
        id(s).map_err(|_| Error::Invalid)?;
    }
    i.provider.validate().map_err(|_| Error::Invalid)?;
    let artifacts = i
        .artifacts
        .iter()
        .map(CapturedArtifact::open)
        .collect::<Result<Vec<_>>>()?;
    let supplied = supplied(&artifacts);
    let sources = ArtifactSet::new(&supplied, evidence_limits().artifact_limits())
        .map_err(|_| Error::Invalid)?;
    let policy = i.policy.bound(&sources).map_err(|_| Error::Invalid)?;
    let registry_bytes = i.registry.bound(&sources).map_err(|_| Error::Invalid)?;
    let registry = Registry::admit(
        i.policy.clone(),
        policy,
        i.registry.clone(),
        registry_bytes,
        &sources,
        i.qualifications
            .iter()
            .map(QualificationRecord::native)
            .collect(),
        g,
        actor,
        time,
    )?;
    if registry.policy().issuer != principal(custody.uid)
        || registry.policy().profiles.get(&i.profile).is_none_or(|p| {
            p.runtime != i.executor
                || p.permitted_effects
                    .iter()
                    .any(|e| matches!(e, EffectClass::External | EffectClass::Physical))
        })
    {
        return Err(Error::Denied);
    }
    for definition in &i.definitions {
        definition.bound(&sources).map_err(|_| Error::Invalid)?;
    }
    let binding = if let Some(remote) = &i.remote {
        if !i.local.is_empty()
            || !remote.socket.is_absolute()
            || !remote.credential_file.is_absolute()
        {
            return Err(Error::Invalid);
        }
        let service =
            transport::Service::read(remote.service.bound(&sources).map_err(|_| Error::Invalid)?)?;
        if service.provider != i.provider
            || service.registry != i.registry
            || !service.profiles.contains(&i.profile)
        {
            return Err(Error::Invalid);
        }
        let b = critx_wire::Bytes::of(
            critx_wire::Key::parse(&remote.service.id).map_err(|_| Error::Invalid)?,
            remote.service.bound(&sources).map_err(|_| Error::Invalid)?,
        );
        ProviderBinding::remote(i.executor.clone(), b, &sources).map_err(|_| Error::Invalid)?
    } else {
        ProviderBinding::local(i.executor.clone()).map_err(|_| Error::Invalid)?
    };
    let runtime = RuntimeSelection {
        executor: i.executor.clone(),
        profile: i.profile.clone(),
        ledger: i.ledger.clone(),
        provider: i.provider.clone(),
    };
    Ok((registry, runtime, artifacts, binding))
}
pub(super) fn evidence_limits() -> critx_runners::engine::EvidenceLimits {
    critx_runners::engine::EvidenceLimits::FILES
}
pub(super) fn supplied(artifacts: &[OwnedArtifact]) -> Vec<SealedArtifact<'_>> {
    artifacts
        .iter()
        .map(|a| SealedArtifact {
            key: &a.binding.id,
            bytes: &a.bytes,
        })
        .collect()
}
pub(super) fn add_artifact(
    artifacts: &mut Vec<OwnedArtifact>,
    reference: ArtifactBinding,
    bytes: &[u8],
) -> Result<()> {
    if !reference.matches(bytes) {
        return Err(Error::Invalid);
    }
    if let Some(old) = artifacts
        .iter()
        .find(|a| a.binding.id == reference.id && a.binding.digest == reference.digest)
    {
        return if old.binding == reference {
            Ok(())
        } else {
            Err(Error::Conflict)
        };
    }
    artifacts.push(OwnedArtifact {
        binding: reference,
        bytes: bytes.into(),
    });
    Ok(())
}
impl NativeProvider {
    pub fn submit(&mut self, request: SubmitRequest<'_>) -> Result<Submission> {
        if self.installation.remote.is_some() {
            return transport::submit(self, request);
        }
        self.submit_local(request)
    }
    pub fn job(&mut self, request: JobRequest<'_>) -> Result<JobOutcome> {
        if self.installation.remote.is_some() {
            return transport::job(self, request);
        }
        self.job_local(request)
    }
}
#[derive(Debug)]
pub struct PlanningInputs<'a> {
    pub installation: &'a Installation,
    pub runtime: &'a RuntimeSelection,
    pub artifacts: &'a [OwnedArtifact],
    pub registry: &'a ArtifactBinding,
    pub policy_binding: &'a ArtifactBinding,
    pub policy: &'a critx_runners::engine::PolicyDefinition,
    pub principal: String,
    pub captured_at_ms: u64,
}
