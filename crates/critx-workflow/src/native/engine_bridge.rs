//! Workflow bindings for the common `ReGen` engine wire format.
//! The bounded cache is a read view, never a second scheduler or execution store.
use super::*;
use regen_core::{ArtifactStorage, BindingStorage, Cancellation};
use regen_host::engine::{
    self, Artifact, Binding, BoundDocument, Bounds, EngineBinding, IntentRequest, Projection,
    Response, Snapshot, SubscriptionRequest,
};
use regen_state::wire::BytesIdentity;
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, sync::Mutex};

pub const CONTROL_INTENT_SCHEMA:&[u8]=br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","$id":"critx-workflow.job-control/1","type":"object","additionalProperties":false,"required":["attempt","request","action","expected_state_sha256"],"properties":{"attempt":{"type":"string","minLength":1,"maxLength":128},"request":{"type":"string","minLength":1,"maxLength":128},"action":{"enum":["pause","resume","cancel"]},"expected_state_sha256":{"type":"string","pattern":"^sha256:[a-f0-9]{64}$"}}}"#;
pub const CONTROL_RECEIPT_SCHEMA:&[u8]=br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","$id":"critx-workflow.job-control-receipt/1","type":"object","additionalProperties":false,"required":["request","action","binding","requested","applied","reconciled","observed_stop","time_ms"],"properties":{"request":{"type":"string"},"action":{"enum":["pause","resume","cancel"]},"binding":{"type":"string","pattern":"^sha256:[a-f0-9]{64}$"},"requested":{"type":"boolean"},"applied":{"type":"boolean"},"reconciled":{"type":"boolean"},"observed_stop":{"type":"boolean"},"time_ms":{"type":"integer","minimum":0}}}"#;
pub const VIEW_PROFILE:&[u8]=br#"{"format":"critx-workflow.engine-view-profile/1","meaning":"Exact opaque native bytes: artifact role retains native format. Lane status describes only what the selected execution ledger projects; no claim of domain acceptance or external authority.","digest":"sha256 over raw bytes"}"#;

/// CritX-specific descriptor carried by the frozen EngineBinding.descriptor.
/// Generic ReGen does not interpret or install these native capabilities.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeDescriptor {
    pub format: String,
    pub implementation: BindingStorage,
    pub package: BytesIdentity,
    pub dependency_inventory: ArtifactBinding,
    pub license: String,
    pub notices: Vec<ArtifactBinding>,
    pub control_payload: BindingStorage,
    pub control_receipt: BindingStorage,
    pub capabilities: Vec<String>,
    pub maximum_intent_bytes: u64,
}
#[derive(Debug)]
pub struct ActionAuthority {
    control: Capability,
    execute: Option<Capability>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentBinding {
    exact: BytesIdentity,
    exact_bytes: String,
    native: NativeJobIntent,
    operation_id: String,
    provider: ProviderIdentity,
    ledger: String,
    plan: ArtifactBinding,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompiledMapping {
    format: String,
    plan: ArtifactBinding,
    mapping: CapturedArtifact,
}
fn mapping_name(plan: &ArtifactBinding) -> String {
    format!("mapping-{}.json", &plan.digest.as_str()[7..])
}
fn mapping_id(plan: &ArtifactBinding) -> String {
    format!("mapping-{}", &plan.digest.as_str()[7..])
}
impl NativeProvider {
    /// Caller holds native admission custody. Freeze the actual compiler's
    /// mapping before acknowledgement; read views never recompile old plans.
    pub(super) fn retain_compiled_mapping(&self, plan: &CompiledPlan) -> Result<()> {
        let mapping = plan.mapping_bytes()?;
        if mapping.len() as u64 > Bounds::default().payload_bytes {
            return Err(Error::Bound);
        }
        let mapping = CapturedArtifact::capture(
            mapping_id(plan.binding()),
            "critx-engine.compiled-mapping/1".into(),
            &mapping,
        )?;
        let record = CompiledMapping {
            format: "critx-workflow.compiled-mapping/1".into(),
            plan: plan.binding().clone(),
            mapping,
        };
        let bytes = critx_wire::canonical_json_bytes(&record).map_err(|_| Error::Invalid)?;
        let name = mapping_name(plan.binding());
        let path = self.custody.root.join(&name);
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                if self.custody.read(&name, 32 * 1024 * 1024)? != bytes {
                    return Err(Error::Conflict);
                }
                // Re-observe and synchronize the exact immutable staging file;
                // no previous uncertain write is promoted by mere existence.
                File::open(&path)
                    .and_then(|f| f.sync_all())
                    .map_err(|_| Error::Unresolved)?;
                File::open(&self.custody.root)
                    .and_then(|f| f.sync_all())
                    .map_err(|_| Error::Unresolved)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.custody.save_bytes(&name, &bytes, false)
            }
            Err(_) => Err(Error::Custody),
        }
    }
    fn retained_compiled_mapping(&self, plan: &ArtifactBinding) -> Result<OwnedArtifact> {
        let record: CompiledMapping = self.custody.load(&mapping_name(plan), 32 * 1024 * 1024)?;
        if record.format != "critx-workflow.compiled-mapping/1"
            || record.plan != *plan
            || record.mapping.binding.id != mapping_id(plan)
            || record.mapping.binding.format != "critx-engine.compiled-mapping/1"
        {
            return Err(Error::Conflict);
        }
        record.mapping.open()
    }
}
struct Cached {
    bytes: Vec<u8>,
    operation: Digest,
    observed_at_ms: u64,
    fresh_until_ms: u64,
    issued_boottime_ns: u64,
    revision: u64,
    plan: engine::PlanRef,
    artifacts: Vec<Artifact>,
}
struct State {
    provider: NativeProvider,
    cache: BTreeMap<String, Cached>,
    epoch: String,
    boot_id: String,
    last_wall_ms: u64,
    last_boottime_ns: u64,
}
pub struct NativeEngineBinding {
    state: Mutex<State>,
    binding: Binding,
    descriptor_bytes: Vec<u8>,
    maximum_intent_bytes: u64,
}
impl std::fmt::Debug for NativeEngineBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeEngineBinding")
            .field("binding", &self.binding)
            .finish_non_exhaustive()
    }
}
fn error() -> regen_core::Error {
    regen_core::Error::invalid(
        "native_engine",
        "native authority, original identity, declaration or expected projection conflicts",
    )
}
fn native<T>(r: Result<T>) -> regen_core::Result<T> {
    r.map_err(|_| error())
}
fn cancelled(cancel: &dyn Cancellation) -> regen_core::Result<()> {
    if cancel.is_cancelled() {
        Err(regen_core::Error::new(
            regen_core::contracts::Disposition::Cancelled,
            "cancelled",
            "native engine dispatch cancelled",
        ))
    } else {
        Ok(())
    }
}
pub fn control_intent_profile() -> regen_core::Result<BindingStorage> {
    BindingStorage::new(
        "critx-workflow.job-control",
        "1.0.0",
        regen_core::sha256(CONTROL_INTENT_SCHEMA),
    )
}
pub fn control_receipt_profile() -> regen_core::Result<BindingStorage> {
    BindingStorage::new(
        "critx-workflow.job-control-receipt",
        "1.0.0",
        regen_core::sha256(CONTROL_RECEIPT_SCHEMA),
    )
}
fn view_profile() -> regen_core::Result<BindingStorage> {
    BindingStorage::new(
        "critx-workflow.engine-view",
        "1.0.0",
        regen_core::sha256(VIEW_PROFILE),
    )
}
fn opaque(reference: &ArtifactBinding) -> regen_core::Result<ArtifactStorage> {
    use regen_core::contracts::{ArtifactRef, Digest as RawDigest, Id};
    let profile = view_profile()?;
    let id = Id(&reference.id);
    let role = Id(&reference.format);
    let digest = RawDigest(&reference.digest.as_str()[7..]);
    profile.with_view(|profile| {
        ArtifactStorage::from_view(&ArtifactRef {
            id: &id,
            role: &role,
            media_type: "application/octet-stream",
            profile,
            bytes: reference.bytes,
            sha256: &digest,
            display_name: None,
        })
    })
}
fn document(
    id: &str,
    format: &str,
    bytes: Vec<u8>,
    schema: BindingStorage,
    artifacts: &mut Vec<Artifact>,
) -> regen_core::Result<BoundDocument> {
    let identity =
        ArtifactStorage::capture(id, format, "application/json", schema.clone(), &bytes)?;
    let document = BoundDocument {
        artifact: identity.clone(),
        schema,
    };
    artifacts.push(Artifact { identity, bytes });
    Ok(document)
}
fn clone_snapshot(cached: &Cached) -> Snapshot {
    Snapshot {
        bytes: cached.bytes.clone(),
        artifacts: cached
            .artifacts
            .iter()
            .map(|a| Artifact {
                identity: a.identity.clone(),
                bytes: a.bytes.clone(),
            })
            .collect(),
    }
}
fn boottime_ns() -> regen_core::Result<u64> {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    u64::try_from(t.tv_sec)
        .ok()
        .and_then(|s| s.checked_mul(1_000_000_000))
        .and_then(|s| s.checked_add(t.tv_nsec as u64))
        .ok_or_else(error)
}
fn boot_id() -> regen_core::Result<String> {
    let mut bytes = Vec::new();
    File::open("/proc/sys/kernel/random/boot_id")
        .and_then(|f| f.take(65).read_to_end(&mut bytes))
        .map_err(|_| error())?;
    if bytes.len() > 64 {
        return Err(error());
    }
    let id = std::str::from_utf8(&bytes).map_err(|_| error())?.trim();
    if !regen_core::valid_id(id) {
        return Err(error());
    }
    Ok(id.into())
}
fn stream(provider: &NativeProvider, run: &str) -> regen_core::Result<String> {
    let bytes = critx_wire::canonical_json_bytes(&(&provider.runtime.provider, run))
        .map_err(|_| error())?;
    Ok(format!(
        "native-{}",
        &Digest::from_bytes(&bytes).as_str()[7..]
    ))
}
fn delivery_bounds(
    bytes: &[u8],
    artifacts: &[Artifact],
    bounds: &Bounds,
) -> regen_core::Result<()> {
    if bytes.len() as u64 > bounds.metadata_bytes || artifacts.len() > bounds.artifacts {
        return Err(regen_core::Error::limit("native projection population"));
    }
    artifacts.iter().try_fold(0u64, |n, a| {
        n.checked_add(a.bytes.len() as u64)
            .filter(|n| *n <= bounds.payload_bytes)
            .ok_or_else(|| regen_core::Error::limit("native projection payload"))
    })?;
    Ok(())
}
fn check_read(
    provider: &NativeProvider,
    projection: &NativeJobProjection,
    authority: &Capability,
) -> regen_core::Result<()> {
    let scope = critx_state::ledger::permission_scope(
        &provider.installation.mission,
        &provider.runtime.ledger,
        &provider.runtime.provider,
        Some(&projection.operation.plan.digest),
        Permission::Read,
    );
    native(
        provider
            .governance
            .recheck(authority, &scope, native(now())?)
            .map_err(Into::into),
    )
}
impl NativeEngineBinding {
    /// Explicit native installation only. Exact descriptor/package/schema bytes
    /// are checked; no serialized descriptor authenticates or grants permission.
    pub fn new(
        provider: NativeProvider,
        binding: Binding,
        descriptor_bytes: Vec<u8>,
    ) -> regen_core::Result<Self> {
        binding.validate()?;
        let descriptor: NativeDescriptor = native(decode(&descriptor_bytes, 1024 * 1024))?;
        let binary_path = std::env::current_exe().map_err(|_| error())?;
        let binary_bytes = fs::metadata(binary_path).map_err(|_| error())?.len();
        let common = regen_core::sha256(regen_core::COMMON_SCHEMA_BYTES);
        if provider.installation.remote.is_some()
            || regen_core::sha256(&descriptor_bytes) != binding.descriptor.digest()
            || binding.implementation != descriptor.implementation
            || descriptor.format != "critx-workflow.engine-binding/1"
            || descriptor.package.sha256 != provider.enrollment.binary.as_str()[7..]
            || descriptor.package.bytes != binary_bytes
            || descriptor.implementation.digest() != descriptor.package.sha256
            || descriptor.license != env!("CARGO_PKG_LICENSE")
            || descriptor.control_payload != control_intent_profile()?
            || descriptor.control_receipt != control_receipt_profile()?
            || descriptor.capabilities != ["pause", "resume", "cancel"]
        {
            return Err(error());
        }
        for schema in [
            &binding.projection_schema,
            &binding.intent_schema,
            &binding.receipt_schema,
            &binding.subscription_schema,
        ] {
            if schema.digest() != common {
                return Err(error());
            }
        }
        for reference in
            std::iter::once(&descriptor.dependency_inventory).chain(&descriptor.notices)
        {
            if !provider.artifacts.iter().any(|a| a.binding == *reference) {
                return Err(error());
            }
        }
        if descriptor.maximum_intent_bytes == 0 || descriptor.maximum_intent_bytes > 65536 {
            return Err(error());
        }
        let epoch = native(custody::random())?.as_str()[7..].to_owned();
        let boot_id = boot_id()?;
        Ok(Self {
            state: Mutex::new(State {
                provider,
                cache: BTreeMap::new(),
                epoch,
                boot_id,
                last_wall_ms: native(now())?,
                last_boottime_ns: boottime_ns()?,
            }),
            binding,
            descriptor_bytes,
            maximum_intent_bytes: descriptor.maximum_intent_bytes,
        })
    }
    pub fn read_authority(&self, attempt: &str) -> regen_core::Result<Capability> {
        let mut state = self.state.lock().map_err(|_| error())?;
        let projection = native(state.provider.project_job(attempt))?;
        native(state.provider.capability(
            Permission::Read,
            Some(&projection.operation.plan.digest),
            native(now())?,
        ))
    }
    pub fn action_authority(
        &self,
        attempt: &str,
        action: ControlAction,
    ) -> regen_core::Result<ActionAuthority> {
        let mut state = self.state.lock().map_err(|_| error())?;
        let projection = native(state.provider.project_job(attempt))?;
        let time = native(now())?;
        let permission = match action {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        let control = native(state.provider.capability(
            permission,
            Some(&projection.operation.plan.digest),
            time,
        ))?;
        let execute = if action == ControlAction::Resume {
            Some(native(state.provider.capability(
                Permission::Execute,
                Some(&projection.operation.plan.digest),
                time,
            ))?)
        } else {
            None
        };
        Ok(ActionAuthority { control, execute })
    }
    /// Exact selected body lookup, not URL/path fetching or native enumeration.
    pub fn artifact_bytes(
        &self,
        attempt: &str,
        artifact: &ArtifactStorage,
        authority: &Capability,
    ) -> regen_core::Result<Vec<u8>> {
        let mut state = self.state.lock().map_err(|_| error())?;
        let projection = native(state.provider.project_job(attempt))?;
        check_read(&state.provider, &projection, authority)?;
        if let Some(a) = state.cache.get(attempt).and_then(|c| {
            c.artifacts
                .iter()
                .find(|a| artifact.with_view(|r| a.identity.matches(r)))
        }) {
            return Ok(a.bytes.clone());
        }
        if artifact.id() == mapping_id(&projection.operation.plan) {
            let mapping = native(
                state
                    .provider
                    .retained_compiled_mapping(&projection.operation.plan),
            )?;
            if !artifact.with_view(|r| opaque(&mapping.binding).map(|bound| bound.matches(r)))? {
                return Err(error());
            }
            return Ok(mapping.bytes.into_vec());
        }
        let reference = ArtifactBinding {
            id: artifact.id().into(),
            format: artifact.role().into(),
            digest: Digest::parse(&format!("sha256:{}", artifact.digest())).map_err(|_| error())?,
            bytes: artifact.len(),
        };
        if !artifact.with_view(|r| opaque(&reference).map(|bound| bound.matches(r)))? {
            return Err(error());
        }
        let store = native(state.provider.store())?;
        // The native ledger checks exact occurrence reachability under the
        // caller's plan-scoped read capability and verifies retained bytes.
        native(
            store
                .body(
                    &reference,
                    &state.provider.governance,
                    authority,
                    native(now())?,
                )
                .map_err(Into::into),
        )
    }
    fn snapshot_locked(
        &self,
        state: &mut State,
        attempt: &str,
        authority: &Capability,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Snapshot> {
        cancelled(cancel)?;
        bounds.validate()?;
        let projection = native(state.provider.project_job(attempt))?;
        check_read(&state.provider, &projection, authority)?;
        let time = native(now())?;
        let mono = boottime_ns()?;
        if boot_id()? != state.boot_id {
            return Err(error());
        }
        let discontinuity = time
            .checked_sub(state.last_wall_ms)
            .zip(mono.checked_sub(state.last_boottime_ns))
            .is_none_or(|(wall, monotonic)| wall.abs_diff(monotonic / 1_000_000) > 1000);
        if discontinuity {
            state.epoch = native(custody::random())?.as_str()[7..].into();
            state.cache.clear();
        }
        state.last_wall_ms = time;
        state.last_boottime_ns = mono;
        if let Some(cached) = state.cache.get(attempt) {
            if cached.operation == projection.state_sha256
                && time >= cached.observed_at_ms
                && time < cached.fresh_until_ms
                && mono >= cached.issued_boottime_ns
                && mono - cached.issued_boottime_ns < 5_000_000_000
            {
                delivery_bounds(&cached.bytes, &cached.artifacts, bounds)?;
                return Ok(clone_snapshot(cached));
            }
        }
        if state.cache.len() >= 64 && !state.cache.contains_key(attempt) {
            return Err(regen_core::Error::limit("native read-view population"));
        }
        let (plan_ref, mapping) = if let Some(cached) = state.cache.get(attempt) {
            let previous = &cached.plan.native_plan;
            if previous.id() != projection.operation.plan.id
                || previous.role() != projection.operation.plan.format
                || previous.len() != projection.operation.plan.bytes
                || previous.digest() != &projection.operation.plan.digest.as_str()[7..]
            {
                return Err(error());
            }
            let mapping = cached.artifacts.first().ok_or_else(error)?;
            (
                cached.plan.clone(),
                Artifact {
                    identity: mapping.identity.clone(),
                    bytes: mapping.bytes.clone(),
                },
            )
        } else {
            let store = native(state.provider.store())?;
            let read = native(state.provider.capability(Permission::Read, None, time))?;
            let admission = native(
                store
                    .reopen_admission(
                        attempt,
                        &state.provider.governance,
                        &read,
                        time,
                        &Default::default(),
                    )
                    .map_err(Into::into),
            )?;
            let plan = admission.spec();
            let mapping = native(
                state
                    .provider
                    .retained_compiled_mapping(&projection.operation.plan),
            )?;
            let plan_ref = engine::PlanRef {
                native_plan: opaque(&projection.operation.plan)?,
                compiled_mapping: opaque(&mapping.binding)?,
                registry: opaque(&plan.registry)?,
                inputs: admission
                    .inputs()
                    .iter()
                    .filter(|r| r.id != plan.registry.id && r.id != projection.operation.plan.id)
                    .map(opaque)
                    .collect::<regen_core::Result<_>>()?,
            };
            (
                plan_ref,
                Artifact {
                    identity: opaque(&mapping.binding)?,
                    bytes: mapping.bytes.into_vec(),
                },
            )
        };
        let mut artifacts = vec![mapping];
        let payload = document(
            "native-operation",
            "critx-workflow.job-projection/1",
            critx_wire::canonical_json_bytes(&projection).map_err(|_| error())?,
            view_profile()?,
            &mut artifacts,
        )?;
        let assessment=document("assessment-lane","critx-workflow.assessment-observation/1",critx_wire::canonical_json_bytes(&serde_json::json!({"format":"critx-workflow.assessment-observation/1","native_receipt":projection.operation.receipt,"pcx_assessment":"not_performed_by_execution_projection"})).map_err(|_|error())?,view_profile()?,&mut artifacts)?;
        let acceptance=document("acceptance-lane","critx-workflow.acceptance-observation/1",critx_wire::canonical_json_bytes(&serde_json::json!({"format":"critx-workflow.acceptance-observation/1","domain_acceptance":"not_projected_by_execution_ledger","decision":null})).map_err(|_|error())?,view_profile()?,&mut artifacts)?;
        let read_observation = native(
            authority
                .observation(&state.provider.registry.policy().issuer)
                .map_err(Into::into),
        )?;
        let read_bytes =
            critx_wire::canonical_json_bytes(&read_observation).map_err(|_| error())?;
        let permission_binding = BytesIdentity::capture(&read_bytes);
        let authority_lane=document("authority-lane","critx-workflow.authority-observation/1",critx_wire::canonical_json_bytes(&serde_json::json!({"format":"critx-workflow.authority-observation/1","read":read_observation,"effect_authority":"not_attested_by_view","external_authority":"not_projected_by_execution_ledger"})).map_err(|_|error())?,view_profile()?,&mut artifacts)?;
        let (mut queued, mut running, mut settling, mut blocked, mut terminal) = (0, 0, 0, 0, 0);
        for activity in projection.operation.activities.values() {
            match activity.state {
                ExecutionState::Reserved | ExecutionState::Admitted => queued += 1,
                ExecutionState::Running => running += 1,
                ExecutionState::Settling
                | ExecutionState::CancelRequested
                | ExecutionState::PauseRequested => settling += 1,
                s if s.terminal() => terminal += 1,
                _ => blocked += 1,
            }
        }
        let revision = match state.cache.get(attempt) {
            Some(c) => c.revision.checked_add(1).ok_or_else(error)?,
            None => 1,
        };
        let expires = (time / 1000)
            .checked_add(5)
            .and_then(|s| s.checked_mul(1000))
            .ok_or_else(error)?;
        let generic = Projection {
            format: "regen.engine-projection/1".into(),
            engine: self.binding.clone(),
            stream_id: stream(&state.provider, attempt)?,
            epoch: state.epoch.clone(),
            lineage: state.provider.enrollment.nonce.as_str()[7..].into(),
            revision,
            run_id: attempt.into(),
            operation_id: projection.operation.operation_id.clone(),
            provider_history: projection.provider.namespace.clone(),
            plan: plan_ref.clone(),
            payload: payload.clone(),
            observed_at: regen_host::time::timestamp(time / 1000)?,
            lease: engine::Lease {
                boot_id: state.boot_id.clone(),
                process_generation: state.epoch.clone(),
                issued_boottime_ns: mono.to_string(),
                duration_ms: 5000,
                expires_at: regen_host::time::timestamp(expires / 1000)?,
                permission_binding,
            },
            queued,
            running,
            settling,
            blocked,
            terminal,
            runtime_lane: payload,
            assessment_lane: assessment,
            acceptance_lane: acceptance,
            authority_lane,
        };
        let bytes = critx_wire::canonical_json_bytes(&generic).map_err(|_| error())?;
        Projection::decode(&bytes, bounds, time / 1000, cancel)?;
        delivery_bounds(&bytes, &artifacts, bounds)?;
        let cached = Cached {
            bytes,
            operation: projection.state_sha256,
            observed_at_ms: time,
            fresh_until_ms: expires,
            issued_boottime_ns: mono,
            revision,
            plan: plan_ref,
            artifacts,
        };
        let snapshot = clone_snapshot(&cached);
        state.cache.insert(attempt.into(), cached);
        Ok(snapshot)
    }
    fn response(
        &self,
        binding: &IntentBinding,
        receipt: ControlReceipt,
    ) -> regen_core::Result<Response> {
        let mut artifacts = Vec::new();
        let requested = document(
            &format!("intent-{}", &binding.exact.sha256[..32]),
            "engine-intent",
            binding.exact_bytes.as_bytes().to_vec(),
            self.binding.intent_schema.clone(),
            &mut artifacts,
        )?;
        let raw = critx_wire::canonical_json_bytes(&receipt).map_err(|_| error())?;
        let observed = document(
            &format!("control-{}", &binding.exact.sha256[..32]),
            "native-control-receipt",
            raw,
            control_receipt_profile()?,
            &mut artifacts,
        )?;
        let envelope = engine::Receipt {
            format: "regen.engine-receipt/1".into(),
            engine: self.binding.clone(),
            request_id: receipt.request.clone(),
            request_sha256: binding.exact.sha256.clone(),
            receipt_id: format!("receipt-{}", &binding.exact.sha256[..32]),
            requested,
            applied: receipt.applied.then_some(observed.clone()),
            reconciled: receipt.reconciled.then_some(observed),
        };
        Ok(Response {
            bytes: critx_wire::canonical_json_bytes(&envelope).map_err(|_| error())?,
            artifacts,
        })
    }
}
impl EngineBinding for NativeEngineBinding {
    type ReadAuthority = Capability;
    type ActionAuthority = ActionAuthority;
    fn binding(&self) -> &Binding {
        &self.binding
    }
    fn descriptor_bytes(&self) -> &[u8] {
        &self.descriptor_bytes
    }
    fn snapshot(
        &self,
        target_id: &str,
        authority: &Capability,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Snapshot> {
        let mut state = self.state.lock().map_err(|_| error())?;
        self.snapshot_locked(&mut state, target_id, authority, bounds, cancel)
    }
    fn submit(
        &self,
        request: IntentRequest<'_>,
        authority: &ActionAuthority,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Response> {
        cancelled(cancel)?;
        bounds.validate()?;
        let mut state = self.state.lock().map_err(|_| error())?;
        if request.exact_intent_bytes.len() as u64 > self.maximum_intent_bytes {
            return Err(regen_core::Error::limit("native raw intent bytes"));
        }
        let intent =
            engine::Intent::decode(request.exact_intent_bytes, request.payload, bounds, cancel)?;
        if intent.engine != self.binding
            || intent.payload.schema != control_intent_profile()?
            || intent.payload.artifact.profile() != &control_intent_profile()?
            || intent.payload.artifact.media_type() != "application/json"
            || critx_wire::canonical_json_bytes(&intent).map_err(|_| error())?
                != critx_wire::canonical_json_bytes(request.intent).map_err(|_| error())?
        {
            return Err(error());
        }
        let payload: NativeJobIntent = native(decode(request.payload, 16 * 1024))?;
        if payload.attempt != intent.target_id
            || payload.request != intent.request_id
            || action(payload.action) != intent.action_id
        {
            return Err(error());
        }
        let projection = native(state.provider.project_job(&intent.target_id))?;
        let permission = match payload.action {
            ControlAction::Pause => Permission::Pause,
            ControlAction::Resume => Permission::Resume,
            ControlAction::Cancel => Permission::Cancel,
        };
        let scope = critx_state::ledger::permission_scope(
            &state.provider.installation.mission,
            &state.provider.runtime.ledger,
            &state.provider.runtime.provider,
            Some(&projection.operation.plan.digest),
            permission,
        );
        native(
            state
                .provider
                .governance
                .recheck(&authority.control, &scope, native(now())?)
                .map_err(Into::into),
        )?;
        if payload.action == ControlAction::Resume {
            let cap = authority.execute.as_ref().ok_or_else(error)?;
            native(
                state
                    .provider
                    .governance
                    .recheck(
                        cap,
                        &critx_state::ledger::permission_scope(
                            &state.provider.installation.mission,
                            &state.provider.runtime.ledger,
                            &state.provider.runtime.provider,
                            Some(&projection.operation.plan.digest),
                            Permission::Execute,
                        ),
                        native(now())?,
                    )
                    .map_err(Into::into),
            )?;
        }
        let exact = BytesIdentity::capture(request.exact_intent_bytes);
        let name = intent_name(&intent.request_id);
        let _lock = native(state.provider.custody.lock())?;
        let retained = if state.provider.custody.root.join(&name).exists() {
            let retained: IntentBinding =
                native(state.provider.custody.load(&name, 2 * 1024 * 1024))?;
            verify_original(&retained, &exact.sha256, &intent.target_id, &projection)?;
            retained
        } else {
            let cached = state.cache.get(&intent.target_id).ok_or_else(error)?;
            let mono = boottime_ns()?;
            let wall = native(now())?;
            if intent.expected_epoch != state.epoch
                || intent.expected_revision != cached.revision
                || intent.expected_projection_sha256 != regen_core::sha256(&cached.bytes)
                || cached.operation != projection.state_sha256
                || payload.expected_state_sha256 != projection.state_sha256
                || wall >= cached.fresh_until_ms
                || wall < cached.observed_at_ms
                || mono < cached.issued_boottime_ns
                || mono - cached.issued_boottime_ns >= 5_000_000_000
                || (wall - cached.observed_at_ms)
                    .abs_diff((mono - cached.issued_boottime_ns) / 1_000_000)
                    > 1000
                || boot_id()? != state.boot_id
            {
                return Err(error());
            }
            let retained = IntentBinding {
                exact,
                exact_bytes: std::str::from_utf8(request.exact_intent_bytes)
                    .map_err(|_| error())?
                    .into(),
                native: payload,
                operation_id: projection.operation.operation_id.clone(),
                provider: projection.provider.clone(),
                ledger: projection.ledger.clone(),
                plan: projection.operation.plan.clone(),
            };
            native(state.provider.custody.save(&name, &retained, false))?;
            retained
        };
        // Native expected-state CAS and distinct current action capabilities are
        // checked again under the original ExecutionStore lock. Cache is no grant.
        let receipt = native(state.provider.apply_intent_authorized(
            &retained.native,
            &authority.control,
            authority.execute.as_ref(),
        ))?;
        self.response(&retained, receipt)
    }
    fn reconcile(
        &self,
        request_id: &str,
        exact_intent_sha256: &str,
        target_id: &str,
        authority: &Capability,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Response> {
        cancelled(cancel)?;
        bounds.validate()?;
        let mut state = self.state.lock().map_err(|_| error())?;
        let projection = native(state.provider.project_job(target_id))?;
        check_read(&state.provider, &projection, authority)?;
        let retained: IntentBinding = native(
            state
                .provider
                .custody
                .load(&intent_name(request_id), 2 * 1024 * 1024),
        )?;
        verify_original(&retained, exact_intent_sha256, target_id, &projection)?;
        if retained.native.request != request_id {
            return Err(error());
        }
        self.response(
            &retained,
            projection
                .operation
                .controls
                .get(request_id)
                .cloned()
                .ok_or_else(error)?,
        )
    }
    fn next(
        &self,
        request: &SubscriptionRequest,
        authority: &Capability,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Option<Snapshot>> {
        if request.engine != self.binding
            || request.maximum_events == 0
            || request.maximum_events > bounds.maximum_events as u64
            || request.maximum_bytes == 0
            || request.maximum_bytes > bounds.metadata_bytes
        {
            return Err(error());
        }
        let mut state = self.state.lock().map_err(|_| error())?;
        let snapshot =
            self.snapshot_locked(&mut state, &request.run_id, authority, bounds, cancel)?;
        let projection =
            Projection::decode(&snapshot.bytes, bounds, native(now())? / 1000, cancel)?;
        if request.stream_id != projection.stream_id {
            return Err(error());
        }
        if request.epoch == projection.epoch && request.after_revision == Some(projection.revision)
        {
            Ok(None)
        } else if snapshot.bytes.len() as u64 > request.maximum_bytes {
            Err(regen_core::Error::limit("native subscription bytes"))
        } else {
            Ok(Some(snapshot))
        }
    }
}
fn verify_original(
    retained: &IntentBinding,
    digest: &str,
    target: &str,
    projection: &NativeJobProjection,
) -> regen_core::Result<()> {
    if retained.exact.sha256 != digest
        || retained.exact != BytesIdentity::capture(retained.exact_bytes.as_bytes())
        || retained.native.attempt != target
        || retained.operation_id != projection.operation.operation_id
        || retained.provider != projection.provider
        || retained.ledger != projection.ledger
        || retained.plan != projection.operation.plan
    {
        return Err(error());
    }
    Ok(())
}
fn action(action: ControlAction) -> &'static str {
    match action {
        ControlAction::Pause => "pause",
        ControlAction::Resume => "resume",
        ControlAction::Cancel => "cancel",
    }
}
fn intent_name(request: &str) -> String {
    format!(
        "engine-intent-{}.json",
        &Digest::from_bytes(request.as_bytes()).as_str()[7..]
    )
}
