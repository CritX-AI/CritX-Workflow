//! Frozen ReGen EngineBinding and paired gateway adapter for the real PG host.
use super::*;
use critx_state::runtime::ControlAction;
use regen_core::{ArtifactStorage, BindingStorage, Cancellation};
use regen_host::engine::{
    self, Artifact, BoundDocument, Bounds, EngineBinding, IntentRequest, Projection, Response,
    Snapshot, SubscriptionRequest,
};
use regen_state::wire::BytesIdentity;
use std::{collections::BTreeMap, sync::Mutex};
fn denied() -> regen_core::Error {
    regen_core::Error::invalid(
        "unauthorized",
        "current native release identity, approval, expected state or original request unavailable",
    )
}
fn convert<T>(r: Result<T>) -> regen_core::Result<T> {
    r.map_err(|_| denied())
}
fn schema(id: &str, bytes: &[u8]) -> regen_core::Result<BindingStorage> {
    BindingStorage::new(id, "1.0.0", regen_core::sha256(bytes))
}
pub const ACTION_SCHEMA:&[u8]=br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"required":["action","expected_state"],"properties":{"action":{"enum":["run","pause","resume","cancel"]},"expected_state":{"type":["string","null"],"pattern":"^sha256:[a-f0-9]{64}$"}}}"#;
const VIEW:&[u8]=b"critx-workflow.release-view/1: bounded native observation, distinct decision and effect authority";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    action: String,
    expected_state: Option<Digest>,
}
impl Payload {
    fn validate(&self) -> regen_core::Result<()> {
        if !matches!(self.action.as_str(), "run" | "pause" | "resume" | "cancel")
            || self.action != "run" && self.expected_state.is_none()
        {
            return Err(denied());
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Original {
    target: String,
    request: String,
    #[serde(with = "stored_bytes")]
    exact: Vec<u8>,
    #[serde(with = "stored_bytes")]
    payload: Vec<u8>,
    plan: Digest,
    principal: String,
}
struct Cached {
    bytes: Vec<u8>,
    revision: u64,
    expires: u64,
    issued: std::time::Instant,
    view: serde_json::Value,
}
struct Inner {
    host: ReleaseHost,
    cache: BTreeMap<String, Cached>,
    runtime: tokio::runtime::Runtime,
}
pub struct ReleaseEngine {
    inner: Mutex<Inner>,
    binding: engine::Binding,
    descriptor: Vec<u8>,
    epoch: String,
    boot: String,
}
impl std::fmt::Debug for ReleaseEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseEngine").finish_non_exhaustive()
    }
}
pub struct ReadAuthority {
    principal: String,
}
pub struct ActionAuthority {
    principal: String,
    action: String,
    target: String,
}
impl std::fmt::Debug for ReadAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadAuthority").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for ActionAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionAuthority").finish_non_exhaustive()
    }
}
fn action(target: &str) -> regen_core::Result<ReleaseAction> {
    match target {
        "selected-release" => Ok(ReleaseAction::Release),
        "selected-rollback" => Ok(ReleaseAction::Rollback),
        _ => Err(denied()),
    }
}
fn document(
    id: &str,
    role: &str,
    bytes: Vec<u8>,
    profile: BindingStorage,
    artifacts: &mut Vec<Artifact>,
) -> regen_core::Result<BoundDocument> {
    let artifact = ArtifactStorage::capture(id, role, "application/json", profile.clone(), &bytes)?;
    artifacts.push(Artifact {
        identity: artifact.clone(),
        bytes,
    });
    Ok(BoundDocument {
        artifact,
        schema: profile,
    })
}
fn opaque(r: &ArtifactBinding) -> regen_core::Result<ArtifactStorage> {
    use regen_core::contracts::{ArtifactRef, Digest as Raw, Id};
    let profile = schema("critx-workflow.release-view", VIEW)?;
    profile.with_view(|p| {
        ArtifactStorage::from_view(&ArtifactRef {
            id: &Id(&r.id),
            role: &Id(&r.format),
            media_type: "application/octet-stream",
            profile: p,
            bytes: r.bytes,
            sha256: &Raw(&r.digest.as_str()[7..]),
            display_name: None,
        })
    })
}
fn cancelled(c: &dyn Cancellation) -> regen_core::Result<()> {
    if c.is_cancelled() {
        Err(denied())
    } else {
        Ok(())
    }
}
fn name(request: &str) -> String {
    format!(
        "release-intent-{}.json",
        &Digest::from_bytes(request.as_bytes()).as_str()[7..]
    )
}
impl ReleaseEngine {
    /// Calling-thread constructor; invoke outside any entered async runtime.
    pub fn open(options: OperatorOptions) -> regen_core::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| denied())?;
        let host = convert(runtime.block_on(ReleaseHost::open(options)))?;
        let implementation = BindingStorage::new(
            "critx-workflow.release",
            "1.0.0",
            &host.state.enrollment.binary.as_str()[7..],
        )?;
        let descriptor = convert(encoded(
            &serde_json::json!({"format":"critx-workflow.release-engine/1","binary":host.state.enrollment.binary,"profile":PROFILE,"actions":["run","pause","resume","cancel"],"action_schema":regen_core::sha256(ACTION_SCHEMA),"limits":LIMITATIONS}),
        ))?;
        let common = |id| schema(id, regen_core::COMMON_SCHEMA_BYTES);
        let binding = engine::Binding {
            descriptor: schema("critx-workflow.release-descriptor", &descriptor)?,
            implementation,
            projection_schema: common("regen.engine-projection")?,
            intent_schema: common("regen.engine-intent")?,
            receipt_schema: common("regen.engine-receipt")?,
            subscription_schema: common("regen.engine-subscription")?,
        };
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|_| denied())?
            .trim()
            .into();
        Ok(Self {
            inner: Mutex::new(Inner {
                host,
                runtime,
                cache: BTreeMap::new(),
            }),
            binding,
            descriptor,
            epoch: convert(super::super::custody::random())?.as_str()[7..].into(),
            boot,
        })
    }
    fn read_authority(&self, principal_id: &str) -> regen_core::Result<ReadAuthority> {
        let i = self.inner.lock().map_err(|_| denied())?;
        if principal_id != principal(i.host.state.enrollment.uid) {
            return Err(denied());
        }
        Ok(ReadAuthority {
            principal: principal_id.into(),
        })
    }
    fn response(
        &self,
        o: &Original,
        observed: serde_json::Value,
        applied: bool,
        reconciled: bool,
    ) -> regen_core::Result<Response> {
        let mut artifacts = Vec::new();
        let requested = document(
            "original-intent",
            "engine-intent",
            o.exact.clone(),
            self.binding.intent_schema.clone(),
            &mut artifacts,
        )?;
        let body = document(
            "native-release-receipt",
            "release-receipt",
            convert(encoded(&observed))?,
            schema("critx-workflow.release-view", VIEW)?,
            &mut artifacts,
        )?;
        let receipt = engine::Receipt {
            format: "regen.engine-receipt/1".into(),
            engine: self.binding.clone(),
            request_id: o.request.clone(),
            request_sha256: regen_core::sha256(&o.exact),
            receipt_id: format!("receipt-{}", &regen_core::sha256(&o.exact)[..32]),
            requested,
            applied: applied.then_some(body.clone()),
            reconciled: reconciled.then_some(body),
        };
        Ok(Response {
            bytes: convert(encoded(&receipt))?,
            artifacts,
        })
    }
}
impl EngineBinding for ReleaseEngine {
    type ReadAuthority = ReadAuthority;
    type ActionAuthority = ActionAuthority;
    fn binding(&self) -> &engine::Binding {
        &self.binding
    }
    fn descriptor_bytes(&self) -> &[u8] {
        &self.descriptor
    }
    fn snapshot(
        &self,
        target: &str,
        a: &ReadAuthority,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Snapshot> {
        cancelled(cancel)?;
        bounds.validate()?;
        let selected = action(target)?;
        let mut i = self.inner.lock().map_err(|_| denied())?;
        if a.principal != principal(i.host.state.enrollment.uid) {
            return Err(denied());
        }
        let view = convert(i.runtime.block_on(i.host.inspect(selected)))?;
        let time = convert(now())?;
        let r = convert(i.host.state.retained(target))?;
        let (plan, _, _) = convert(i.host.state.compile(&r))?;
        let revision = i.cache.get(target).map_or(1, |c| c.revision + 1);
        let expires = (time / 1000 + 5) * 1000;
        let mut artifacts = Vec::new();
        let profile = schema("critx-workflow.release-view", VIEW)?;
        let mapping = document(
            "compiled-release-mapping",
            "compiled-mapping",
            plan.mapping_bytes().map_err(|_| denied())?,
            profile.clone(),
            &mut artifacts,
        )?;
        let payload = document(
            "release-projection",
            "release-projection",
            convert(encoded(&view))?,
            profile.clone(),
            &mut artifacts,
        )?;
        let acceptance = document(
            "release-domain-decision",
            "domain-decision",
            convert(encoded(&r.decision))?,
            profile.clone(),
            &mut artifacts,
        )?;
        let authority = document(
            "release-authority",
            "effect-authority",
            convert(encoded(
                &serde_json::json!({"candidate":r.decision.candidate,"destination":r.decision.destination,"explicit_effect_approval":r.decision.approve_effects,"expires_at_ms":r.decision.expires_at_ms,"review_is_not_effect_authority":true}),
            ))?,
            profile.clone(),
            &mut artifacts,
        )?;
        let assessment = document(
            "release-check-binding",
            "recorded-check",
            convert(encoded(
                &serde_json::json!({"check":r.candidate.check,"review":r.candidate.review,"build_executed_by_release_runtime":false,"claim_assessment":"not_performed"}),
            ))?,
            profile,
            &mut artifacts,
        )?;
        let mut counts = [0u64; 5];
        if !view["operation"].is_null() {
            let operation: critx_state::ledger::OperationRecord =
                serde_json::from_value(view["operation"].clone()).map_err(|_| denied())?;
            use critx_state::runtime::ExecutionState as S;
            for a in operation.activities.values() {
                let n = match a.state {
                    S::Running => 1,
                    S::Settling | S::PauseRequested | S::CancelRequested => 2,
                    S::Unknown | S::Paused => 3,
                    s if s.terminal() => 4,
                    _ => 0,
                };
                counts[n] += 1;
            }
        }
        let mono = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        let ns = (mono.tv_sec as u64) * 1_000_000_000 + mono.tv_nsec as u64;
        let projection = Projection {
            format: "regen.engine-projection/1".into(),
            engine: self.binding.clone(),
            stream_id: format!("release-{target}"),
            epoch: self.epoch.clone(),
            lineage: i.host.state.enrollment.history.as_str()[7..].into(),
            revision,
            run_id: target.into(),
            operation_id: r.plan.operation_id.clone(),
            provider_history: r.plan.provider.namespace.clone(),
            plan: engine::PlanRef {
                native_plan: opaque(plan.binding())?,
                compiled_mapping: mapping.artifact.clone(),
                registry: opaque(&r.plan.registry)?,
                inputs: plan
                    .admission()
                    .inputs()
                    .iter()
                    .map(opaque)
                    .collect::<regen_core::Result<_>>()?,
            },
            payload: payload.clone(),
            observed_at: regen_host::time::timestamp(time / 1000)?,
            lease: engine::Lease {
                boot_id: self.boot.clone(),
                process_generation: self.epoch.clone(),
                issued_boottime_ns: ns.to_string(),
                duration_ms: 5000,
                expires_at: regen_host::time::timestamp(expires / 1000)?,
                permission_binding: BytesIdentity::capture(a.principal.as_bytes()),
            },
            queued: counts[0],
            running: counts[1],
            settling: counts[2],
            blocked: counts[3],
            terminal: counts[4],
            runtime_lane: payload,
            assessment_lane: assessment,
            acceptance_lane: acceptance,
            authority_lane: authority,
        };
        let bytes = convert(encoded(&projection))?;
        Projection::decode(&bytes, bounds, time / 1000, cancel)?;
        i.cache.insert(
            target.into(),
            Cached {
                bytes: bytes.clone(),
                revision,
                expires,
                issued: std::time::Instant::now(),
                view,
            },
        );
        Ok(Snapshot { bytes, artifacts })
    }
    fn submit(
        &self,
        request: IntentRequest<'_>,
        a: &ActionAuthority,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Response> {
        cancelled(cancel)?;
        let intent =
            engine::Intent::decode(request.exact_intent_bytes, request.payload, bounds, cancel)?;
        let p: Payload = convert(decode(request.payload, 16384))?;
        p.validate()?;
        if intent.engine != self.binding
            || intent.payload.schema != schema("critx-workflow.release-action", ACTION_SCHEMA)?
            || intent.actor_correlation != a.principal
            || intent.action_id != a.action
            || intent.target_id != a.target
            || p.action != a.action
        {
            return Err(denied());
        }
        let mut i = self.inner.lock().map_err(|_| denied())?;
        let selected = action(&intent.target_id)?;
        let r = convert(i.host.state.retained(&intent.target_id))?;
        let file = name(&intent.request_id);
        let original = Original {
            target: intent.target_id.clone(),
            request: intent.request_id.clone(),
            exact: request.exact_intent_bytes.to_vec(),
            payload: request.payload.to_vec(),
            plan: r.schedule.digest.clone(),
            principal: a.principal.clone(),
        };
        let _lock = convert(i.host.state.custody.lock())?;
        if i.host.state.custody.root.join(&file).exists() {
            let old: Original = convert(i.host.state.custody.load(&file, 262144))?;
            if old.exact != original.exact
                || old.payload != original.payload
                || old.plan != original.plan
            {
                return Err(denied());
            }
            let view = convert(i.runtime.block_on(i.host.inspect(selected)))?;
            let applied = if p.action == "run" {
                !view["operation"].is_null()
            } else {
                view["operation"]["controls"]
                    .get(&intent.request_id)
                    .is_some()
            };
            return self.response(&old, view, applied, applied);
        }
        let cached = i.cache.get(&intent.target_id).ok_or_else(denied)?;
        if intent.expected_epoch != self.epoch
            || intent.expected_revision != cached.revision
            || intent.expected_projection_sha256 != regen_core::sha256(&cached.bytes)
            || convert(now())? >= cached.expires
            || cached.issued.elapsed() >= std::time::Duration::from_secs(5)
        {
            return Err(denied());
        }
        let fresh = convert(i.runtime.block_on(i.host.inspect(selected)))?;
        if fresh["head"] != cached.view["head"]
            || fresh["target_observed"] != cached.view["target_observed"]
            || fresh["expected_state"] != cached.view["expected_state"]
            || fresh["expected_state"]
                != serde_json::to_value(&p.expected_state).map_err(|_| denied())?
        {
            return Err(denied());
        }
        convert(
            i.runtime
                .block_on(i.host.preflight(selected, p.expected_state.as_ref())),
        )?;
        convert(i.host.state.custody.save(&file, &original, false))?;
        {
            let Inner { runtime, host, .. } = &mut *i;
            convert(runtime.block_on(host.start()))?;
        }
        match p.action.as_str() {
            "run" => {
                convert(i.runtime.block_on(i.host.submit(selected)))?;
            }
            "pause" | "resume" | "cancel" => {
                let control = match p.action.as_str() {
                    "pause" => ControlAction::Pause,
                    "resume" => ControlAction::Resume,
                    _ => ControlAction::Cancel,
                };
                convert(i.runtime.block_on(i.host.control(
                    selected,
                    &intent.request_id,
                    control,
                    p.expected_state.as_ref().ok_or_else(denied)?,
                )))?;
            }
            _ => return Err(denied()),
        }
        let view = convert(i.runtime.block_on(i.host.inspect(selected)))?;
        self.response(&original, view, true, false)
    }
    fn reconcile(
        &self,
        request: &str,
        digest: &str,
        target: &str,
        a: &ReadAuthority,
        bounds: &Bounds,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Response> {
        cancelled(cancel)?;
        bounds.validate()?;
        let i = self.inner.lock().map_err(|_| denied())?;
        if a.principal != principal(i.host.state.enrollment.uid) {
            return Err(denied());
        }
        let o: Original = convert(i.host.state.custody.load(&name(request), 262144))?;
        if o.target != target
            || o.request != request
            || o.principal != a.principal
            || regen_core::sha256(&o.exact) != digest
        {
            return Err(denied());
        }
        // Original request readback only. Missing/unknown acknowledgment is never
        // converted into a fresh submit or a duplicate filesystem effect.
        let view = convert(i.runtime.block_on(i.host.inspect(action(target)?)))?;
        let applied = if let Ok(p) = decode::<Payload>(&o.payload, 16384) {
            if p.action == "run" {
                !view["operation"].is_null()
            } else {
                view["operation"]["controls"].get(request).is_some()
            }
        } else {
            false
        };
        self.response(&o, view, applied, applied)
    }
    fn next(
        &self,
        r: &SubscriptionRequest,
        a: &ReadAuthority,
        b: &Bounds,
        c: &dyn Cancellation,
    ) -> regen_core::Result<Option<Snapshot>> {
        if r.engine != self.binding {
            return Err(denied());
        }
        self.snapshot(&r.run_id, a, b, c).map(Some)
    }
}
