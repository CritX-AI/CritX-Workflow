use super::*;
use critx_runners::engine::provider::PreparedPlan;
use critx_runners::engine::{AdmissionContext, Qualification, Registry, RuntimeSelection};
use critx_state::{
    execution::{ExecutionStore, FileAnchor, StepAdmission},
    governance::{Governance, HostTrust},
    records::Mission,
};
use std::sync::Arc;
#[path = "faults.rs"]
mod faults;
pub(super) fn population() -> Vec<&'static str> {
    POPULATION
        .iter()
        .chain(faults::POPULATION)
        .copied()
        .collect()
}
pub(super) fn worker(path: &Path) -> Result<()> {
    faults::worker(path)
}
/// Frozen denominator. Every row is exercised; a refusal is evidence only when
/// it matches its declared expectation, and never qualifies the refused feature.
pub const POPULATION: &[&str] = &[
    "serial-1",
    "overlap-2",
    "overlap-n-3",
    "matching-and-changed-submission",
    "pause-atomic-settlement-resume",
    "cancel-descendants-no-successor",
    "same-history-reopen-recovery",
    "natural-expiry-atomic-settlement-no-successor",
    "revoked-execute-read-survives",
    "expired-execute-read-survives",
    "expired-lease-stale-fence-no-spawn",
    "independent-sibling-failure",
    "combined-log-overflow",
    "malformed-domain-result",
    "undeclared-output",
    "original-runtime-timeout",
];
fn stage(
    i: &Installation,
    key: &str,
    name: &str,
    case: &str,
    outcome: &str,
    delay: u64,
) -> Result<Stage> {
    let path = format!("catalog/native-{name}.toml");
    let definition = i
        .definitions
        .iter()
        .find(|v| v.id == path)
        .ok_or("definition missing")?;
    let bytes = i
        .artifacts
        .iter()
        .find(|a| &a.binding == definition)
        .ok_or("definition absent")?
        .open()?;
    let doc: toml_edit::DocumentMut = std::str::from_utf8(&bytes.bytes)?.parse()?;
    let cap = doc["capability"].as_str().ok_or("capability missing")?;
    let cap = i
        .artifacts
        .iter()
        .find(|a| a.binding.id == cap)
        .ok_or("capability absent")?;
    let descriptor: CapabilityDescriptor = serde_json::from_slice(&cap.open()?.bytes)?;
    let selection = serde_json::from_value(
        json!({"catalog_entry":path,"policy":i.policy.id,"parameters":{"definition":String::from_utf8(canonical_json_bytes(definition)?)?,"delay":delay,"outcome":outcome},"reader":FixtureReader::new().0,"features":[],"inputs":{"configuration":["configuration"]},"subjects":{"definition":[path]},"required_outputs":["result"]}),
    )?;
    Ok(Stage {
        activity: key.into(),
        effect: format!("{case}-{key}-effect"),
        cell_id: "fixture".into(),
        stage_id: format!("native-{name}"),
        run_id: format!("{case}-{key}"),
        target: "x86_64-unknown-linux-gnu".into(),
        operation: descriptor.operations[0],
        class: ActivityClass::Tests,
        role: critx_protocol::Role::Verify,
        dispatch_basis: None,
        selection,
        definition: Bytes::of(Key::parse(&path)?, &bytes.bytes),
        capability: cap.binding.clone(),
        dependencies: vec![],
        effect_class: descriptor.effect,
        limits: descriptor.limits,
        retry: descriptor.retry,
        capability_parallel: descriptor.maximum_parallel,
    })
}
fn plan(
    i: &Installation,
    name: &str,
    parallel: u16,
    n: usize,
    outcome: &str,
    delay: u64,
) -> Result<Dispatch> {
    let time = unix_time_ms()?;
    let principal = format!("local-uid-{}", rustix::process::geteuid().as_raw());
    let mut stages = Vec::new();
    for (index, key) in ["a", "b", "d", "c"]
        .into_iter()
        .filter(|v| n == 4 || *v != "d")
        .enumerate()
    {
        let mut s = stage(
            i,
            key,
            key,
            name,
            if index == 0 { outcome } else { "pass" },
            if delay == 60000 && index > 0 {
                200
            } else {
                delay
            },
        )?;
        if key == "c" {
            s.dependencies = stages.iter().map(|s: &Stage| s.activity.clone()).collect();
        }
        stages.push(s);
    }
    Ok(Dispatch {
        attempt: name.into(),
        request: format!("request-{name}"),
        operation_id: format!("operation-{name}"),
        stages,
        semantic_preferences: Digest::from_bytes(b"native-engine-case-preferences/1"),
        registry: i.registry.clone(),
        executor: i.executor.clone(),
        profile: i.profile.clone(),
        ledger: i.ledger.clone(),
        provider: i.provider.clone(),
        authority: AuthorityRequirements {
            mission: i.mission.clone(),
            principal: principal.clone(),
            delegates: vec![],
            issuer: principal,
            scope: Digest::from_bytes(b"disposable-native-qualification-scopes/1"),
            policy: i.policy.clone(),
            gates: vec![],
            expires_at_ms: time + 600000,
        },
        maximum_parallel: parallel,
        limits: limits(),
        created_at_ms: time,
        expires_at_ms: time + 600000,
    })
}
fn prepare_round(host: &mut NativeProvider, dispatch: &Dispatch) -> Result<PreparedPlan> {
    let i = host.installation();
    let mut bodies = std::collections::BTreeMap::<Key, Arc<[u8]>>::new();
    let mut artifacts = i
        .artifacts
        .iter()
        .map(CapturedArtifact::open)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for a in &artifacts {
        bodies.insert(Key::parse(&a.binding.id)?, Arc::from(a.bytes.as_ref()));
    }
    let (pk, pb) = critx_protocol::BUILTIN_PROFILES
        .iter()
        .find(|(k, _)| k.contains("/quick/"))
        .unwrap();
    let profile = critx_cert::reference(
        &Bytes::of(Key::parse(pk)?, pb),
        critx_protocol::Profile::FORMAT,
    );
    let config = Bytes::of(
        Key::parse("configuration")?,
        &bodies[&Key::parse("configuration")?],
    );
    let dispatch_bytes = canonical_json_bytes(dispatch)?;
    let spec = Bytes::of(Key::parse("fixture-dispatch.json")?, &dispatch_bytes);
    let plan = canonical_json_bytes(
        &json!({"format":critx_protocol::Plan::FORMAT,"work_id":i.mission,"id":"fixture","revision":1,"objective":"Measure the selected native behavior in disposable roots","domain_owner":dispatch.authority.principal,"context":{"profile":profile,"rules":[spec],"guidelines":config,"catalog":dispatch.stages.iter().map(|s|&s.definition).collect::<Vec<_>>(),"risk_class":"consequential","rigor":"scope_limited","release_type":"development","triggers":["native qualification"]},"routes":[{"subject":"delivery","author":dispatch.authority.principal,"reviewer":dispatch.authority.principal}],"scope":{"in":["fixture"],"out":["deployment"],"outputs":[],"subjects":[config],"constraints":[],"effects":[],"reversibility":"Delete disposable roots"},"criteria":[],"cells":[{"id":"fixture","target":"x86_64-unknown-linux-gnu","features":[],"suite":"native-fixture@1","units":["fixture"]}]}),
    )?;
    let key = Key::parse("fixture-plan.json")?;
    for (k, b) in [
        (profile.key, pb.to_vec()),
        (spec.key, dispatch_bytes),
        (key.clone(), plan),
    ] {
        bodies.insert(k.clone(), Arc::from(b.as_slice()));
        artifacts.push(critx_runners::engine::provider::OwnedArtifact {
            binding: ArtifactBinding::raw_bytes(&Bytes::of(k, &b)),
            bytes: b.into(),
        });
    }
    let mut round = critx_runners::engine::RoundInputs::default();
    round
        .sets
        .insert(critx_protocol::ViewId::Baseline(key.clone()), bodies);
    let admission =
        critx_runners::engine::Admission::read(&key, round, &Default::default(), dispatch.clone())?;
    Ok(host.prepare_with_artifacts(
        admission.journal_objects().next().unwrap().1.into(),
        artifacts,
    )?)
}
fn prepare(host: &mut NativeProvider, plan: &Dispatch, expiry: u64) -> Result<PreparedPlan> {
    let prepared = prepare_round(host, plan)?;
    host.authorize_compiled(
        &prepared.plan,
        expiry,
        &[
            Permission::Admit,
            Permission::Execute,
            Permission::Pause,
            Permission::Resume,
            Permission::Cancel,
        ],
    )?;
    Ok(prepared)
}
fn allocations(b: &mut Bootstrap, host: &mut NativeProvider, plan: &Dispatch) -> Result<()> {
    for check in &plan.stages {
        host.roots.insert(check.activity.clone(), b.allocation()?);
    }
    Ok(())
}
fn admit(host: &mut NativeProvider, p: &PreparedPlan) -> Result<()> {
    require(
        host.admit_local(p, Delivery::SubmitOnly)?.admission == AdmissionDisposition::Admitted,
        "original native plan not newly admitted",
    )
}
fn control(
    host: &mut NativeProvider,
    attempt: &str,
    id: &str,
    action: ControlAction,
) -> Result<ControlReceipt> {
    let p = host.project_job(attempt)?;
    Ok(host.apply_intent(&NativeJobIntent {
        attempt: attempt.into(),
        request: id.into(),
        action,
        expected_state_sha256: p.state_sha256,
    })?)
}
#[derive(serde::Serialize)]
struct ExecutionSummary {
    execution: ExecutionState,
    operation_id: String,
    controls: BTreeMap<String, ControlReceipt>,
    checks: Vec<ProcessCapture>,
    inventory: Vec<Bytes>,
}
fn terminal(
    host: &mut NativeProvider,
    attempt: &str,
    root: &Path,
) -> Result<(ExecutionSummary, Vec<Value>)> {
    let result = host
        .terminal(attempt)?
        .ok_or("original operation has no terminal receipt")?;
    let raw = result
        .artifacts
        .iter()
        .find(|a| a.binding == result.receipt)
        .ok_or("receipt body missing")?;
    let inventory = critx_wire::read_inventory(&raw.bytes, &Default::default())?;
    let op = host.project_job(attempt)?.operation;
    let mut checks = Vec::new();
    for a in &result.artifacts {
        if let Ok(capture) = serde_json::from_slice::<ProcessCapture>(&a.bytes)
            && op.activities.get(&capture.activity).is_some_and(|stage| {
                stage.fence == capture.fence && stage.state == capture.execution
            })
            && capture.observer.is_some()
        {
            checks.push(capture);
        }
    }
    let receipt = ExecutionSummary {
        execution: op.state,
        operation_id: op.operation_id,
        controls: op.controls,
        checks,
        inventory,
    };
    let directory = root.join(attempt);
    new_dir(&directory)?;
    let mut inventory = Vec::new();
    let mut intervals = Vec::new();
    for artifact in &result.artifacts {
        let path = directory.join(&artifact.binding.digest.as_str()[7..]);
        if !path.exists() {
            save(&path, &artifact.bytes)?;
        }
        inventory.push(artifact.binding.clone());
        if let Ok(v) = serde_json::from_slice::<Value>(&artifact.bytes) {
            if v["format"] == "critx-native-interval/1" {
                intervals.push(v);
            }
        }
    }
    save(
        &directory.join("inventory.json"),
        &canonical_json_bytes(&json!({"receipt":result.receipt,"artifacts":inventory}))?,
    )?;
    Ok((receipt, intervals))
}
fn interval<'a>(all: &'a [Value], key: &str) -> Result<&'a Value> {
    all.iter()
        .find(|v| v["check"] == format!("catalog/native-{key}.toml"))
        .ok_or_else(|| "actual workload interval missing".into())
}
fn verify_schedule(
    receipt: &ExecutionSummary,
    all: &[Value],
    parallel: u16,
    n: usize,
) -> Result<()> {
    require(
        receipt.execution == ExecutionState::Succeeded && receipt.checks.len() == n,
        "complete successful engine population missing",
    )?;
    let a = interval(all, "a")?;
    let b = interval(all, "b")?;
    let c = interval(all, "c")?;
    let start = |v: &Value| v["start_ms"].as_u64().unwrap_or(0);
    let end = |v: &Value| v["end_ms"].as_u64().unwrap_or(0);
    require(
        start(a) > 0 && end(a) > start(a) && start(b) > 0 && end(b) > start(b),
        "invalid measured workload intervals",
    )?;
    if parallel == 1 {
        require(
            end(a) <= start(b) || end(b) <= start(a),
            "limit 1 did not intentionally serialize A/B",
        )?;
    } else {
        require(
            start(a) < end(b) && start(b) < end(a),
            "A and B did not demonstrably overlap at admitted limit 2/N",
        )?;
    }
    require(
        start(c) >= end(a).max(end(b)),
        "C began before both A and B succeeded",
    )?;
    if n == 4 {
        let d = interval(all, "d")?;
        require(
            start(d) < end(a).min(end(b)) && start(a).max(start(b)) < end(d),
            "N=3 did not overlap three independent prerequisites",
        )?;
        require(start(c) >= end(d), "C began before D succeeded")?;
    }
    Ok(())
}
fn wait_running(host: &mut NativeProvider, attempt: &str) -> Result<()> {
    let started = Instant::now();
    loop {
        let p = host.project_job(attempt)?;
        if p.operation
            .activities
            .values()
            .any(|a| a.state == ExecutionState::Running)
        {
            return Ok(());
        }
        require(
            started.elapsed() < Duration::from_secs(10),
            "original worker did not reach running state",
        )?;
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn fence(
    b: &mut Bootstrap,
    host: &mut NativeProvider,
    i: &Installation,
    native: &LocalRegistration,
    root: &Path,
) -> Result<Value> {
    let plan = plan(i, "fence", 2, 3, "pass", 100)?;
    let p = prepare(host, &plan, plan.expires_at_ms)?;
    admit(host, &p)?;
    let time = unix_time_ms()?;
    let trust = HostTrust::default();
    let id = format!("local-uid-{}", rustix::process::geteuid().as_raw());
    trust.enroll(&id, Some(&id), u64::MAX, 1)?;
    let mission: Mission = serde_json::from_slice(&fs::read(root.join("governance.json"))?)?;
    let g = Arc::new(Governance::from_committed(mission, trust.clone(), time)?);
    let actor = trust.authenticate(
        &id,
        1,
        time,
        g.mission().policy_generation,
        g.mission().entity_generation,
    )?;
    let anchor = FileAnchor::open(root.join("anchor"), &i.ledger, &i.mission, &i.provider)?;
    let mut store = ExecutionStore::open(
        root.join("ledger"),
        anchor,
        &i.ledger,
        &i.mission,
        i.provider.clone(),
    )?;
    let read = Arc::new(g.authorize(&actor, &store.scope(Permission::Read, None), time)?);
    let execute = g.authorize(&actor, &p.plan.required_scope(Permission::Execute), time)?;
    let observe = g.authorize(&actor, &p.plan.required_scope(Permission::Observe), time)?;
    let artifacts = i
        .artifacts
        .iter()
        .map(CapturedArtifact::open)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let supplied = artifacts
        .iter()
        .map(|a| SealedArtifact {
            key: &a.binding.id,
            bytes: &a.bytes,
        })
        .collect::<Vec<_>>();
    let sources = ArtifactSet::new(&supplied, Default::default())?;
    let raw = |reference: &ArtifactBinding| -> Result<&[u8]> { Ok(reference.bound(&sources)?) };
    let qualifications = i
        .qualifications
        .iter()
        .map(|q| Qualification {
            capability: q.capability.clone(),
            implementation: q.implementation.clone(),
            environment: q.environment.clone(),
            profile: q.profile.clone(),
            runtime: q.runtime.clone(),
            target: q.target.clone(),
            class: q.class,
            evidence: q.evidence.clone(),
            observed_at_ms: q.observed_at_ms,
            expires_at_ms: q.expires_at_ms,
            limits: q.limits.clone(),
            controls: q.controls.clone(),
            maximum_parallel: q.maximum_parallel,
        })
        .collect();
    let registry = Registry::admit(
        i.policy.clone(),
        raw(&i.policy)?,
        i.registry.clone(),
        raw(&i.registry)?,
        &sources,
        qualifications,
        &g,
        &actor,
        time,
    )?;
    let runtime = RuntimeSelection {
        executor: i.executor.clone(),
        profile: i.profile.clone(),
        ledger: i.ledger.clone(),
        provider: i.provider.clone(),
    };
    let context = AdmissionContext {
        registry: &registry,
        runtime: &runtime,
        semantic_preferences: &plan.semantic_preferences,
        governance: &g,
        gates: &[],
        now_ms: time,
    };
    let head = store.head(&g, &read, time)?;
    let permit = match p.plan.begin_files(
        &mut store,
        &head,
        "a",
        "fence-begin",
        "original-worker",
        50,
        &execute,
        &context,
    )? {
        StepAdmission::Ready { permit, .. } => permit,
        _ => return Err("fence case did not obtain original Ready permit".into()),
    };
    let identity = permit.read_identity();
    let original = store.observe_permit(&identity, &g, &read, time)?;
    std::thread::sleep(Duration::from_millis(100));
    host.recover("fence", "fence-recover")?;
    require(
        store
            .observe_permit(&identity, &g, &read, unix_time_ms()?)
            .is_err(),
        "expired worker retained live fence/read identity",
    )?;
    let roots = b.allocation()?;
    let work = roots.work.clone();
    let owned = OwnedRoots::claim(
        roots.work,
        roots.output,
        roots.scratch,
        limits().output_bytes,
        limits().scratch_bytes,
    )?;
    let total = artifacts.iter().map(|a| a.binding.bytes).sum();
    let largest = artifacts.iter().map(|a| a.binding.bytes).max().unwrap_or(0);
    let agreement =
        local_evidence_requirements(&limits(), total, largest, artifacts.len(), &native.outputs)?;
    let runner = LocalRunner::prepare(
        native.clone(),
        &p.plan,
        "a",
        unix_time_ms()?,
        critx_runners::engine::EvidenceLimits::FILES,
        agreement,
    )?;
    let observer = FileExecutionObserver::new(Arc::new(store), g.clone(), read.clone());
    let local: LocalSources = artifacts
        .into_iter()
        .map(|a| LocalSource {
            binding: a.binding,
            bytes: a.bytes.into_vec(),
        })
        .collect::<Vec<_>>()
        .into();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let result = rt.block_on(runner.execute(
        permit,
        Arc::new(p.plan),
        &observer,
        owned,
        local,
        &execute,
        &read,
        &observe,
        &context,
    ));
    match result {
        Err(failure) => require(
            !failure.may_have_started,
            "stale fence was not rejected before any runtime effect",
        )?,
        Ok(_) => return Err("stale fence executed".into()),
    };
    require(
        !work.join("container-id").exists(),
        "stale fence created a container",
    )?;
    let current = host.project_job("fence")?;
    require(
        current.operation.operation_id == original.operation_id
            && current.operation.activities["a"].delivery == 1,
        "fence recovery changed operation or delivered twice",
    )?;
    Ok(json!({"original":original,"recovered":current,"stale_permit_rejected_before_spawn":true}))
}
pub(super) fn run(b: &mut Bootstrap, i: &Installation, native: &LocalRegistration) -> Result<()> {
    let root = b.config.root.join("engine");
    NativeProvider::install(&root, i)?;
    let mut host = loaded(&root)?;
    let evidence = b.config.root.join("engine-evidence");
    new_dir(&evidence)?;
    let mut rows = Vec::new();
    for (name, parallel, n) in [
        ("serial-1", 1, 3),
        ("overlap-2", 2, 3),
        ("overlap-n-3", 3, 4),
    ] {
        let plan = plan(i, name, parallel, n, "pass", 1500)?;
        let p = prepare(&mut host, &plan, plan.expires_at_ms)?;
        admit(&mut host, &p)?;
        allocations(b, &mut host, &plan)?;
        host.work(name)?;
        let (receipt, intervals) = terminal(&mut host, name, &evidence)?;
        verify_schedule(&receipt, &intervals, parallel, n)?;
        let original = host.project_job(name)?;
        let repeat = host.admit_local(&p, Delivery::SubmitOnly)?;
        require(
            repeat.admission == AdmissionDisposition::AlreadyKnown,
            "matching request did not resolve original",
        )?;
        let mut changed = plan.clone();
        changed.request.push_str("-changed");
        let changed = prepare(&mut host, &changed, changed.expires_at_ms)?;
        require(
            host.admit_local(&changed, Delivery::SubmitOnly).is_err(),
            "changed plan reused original request identity",
        )?;
        require(
            host.project_job(name)?.state_sha256 == original.state_sha256,
            "duplicate/changed submission mutated terminal history",
        )?;
        rows.push(
            json!({"case":name,"receipt":receipt,"intervals":intervals,"expectation_matched":true}),
        );
    }
    rows.push(json!({"case":"matching-and-changed-submission","expectation_matched":true,"observed_in":["serial-1","overlap-2","overlap-n-3"]}));
    for (name, action) in [
        ("pause-atomic-settlement-resume", ControlAction::Pause),
        ("cancel-descendants-no-successor", ControlAction::Cancel),
    ] {
        let plan = plan(i, name, 2, 3, "pass", 5000)?;
        let p = prepare(&mut host, &plan, plan.expires_at_ms)?;
        admit(&mut host, &p)?;
        let mut worker = loaded(&root)?;
        allocations(b, &mut worker, &plan)?;
        let running = worker
            .roots
            .iter()
            .filter(|(key, _)| *key == "a" || *key == "b")
            .map(|(_, roots)| roots.scratch.join("running"))
            .collect::<Vec<_>>();
        let attempt = name.to_owned();
        let handle = std::thread::spawn(move || {
            worker.work(&attempt).map(|_| ()).map_err(|e| e.to_string())
        });
        wait_running(&mut host, name)?;
        let started = Instant::now();
        while !running.iter().all(|path| path.exists()) {
            require(
                started.elapsed() < Duration::from_secs(10),
                "actual original workloads/descendants did not start",
            )?;
            std::thread::sleep(Duration::from_millis(10));
        }
        let before = host.project_job(name)?;
        let intent = NativeJobIntent {
            attempt: name.into(),
            request: format!("control:{name}"),
            action,
            expected_state_sha256: before.state_sha256,
        };
        let applied = host.apply_intent(&intent)?;
        require(
            applied.requested && applied.applied,
            "control not natively applied",
        )?;
        let repeat = host.apply_intent(&intent)?;
        require(
            repeat == applied,
            "same control request did not retain receipt",
        )?;
        let changed = NativeJobIntent {
            action: if action == ControlAction::Pause {
                ControlAction::Cancel
            } else {
                ControlAction::Pause
            },
            ..intent
        };
        require(
            host.apply_intent(&changed).is_err(),
            "changed control request reused identity",
        )?;
        let worker_result = handle.join().map_err(|_| "native worker panicked")?;
        let after = host.project_job(name)?;
        require(
            after.operation.activities["c"].delivery == 0,
            "control allowed a successor to dispatch",
        )?;
        if action == ControlAction::Pause {
            require(
                after.operation.activities["a"].state == ExecutionState::Succeeded
                    && after.operation.activities["b"].state == ExecutionState::Succeeded,
                "pause did not allow original atomic siblings to settle",
            )?;
            control(&mut host, name, "resume-original", ControlAction::Resume)?;
            allocations(b, &mut host, &plan)?;
            host.work(name)?;
            let (receipt, intervals) = terminal(&mut host, name, &evidence)?;
            verify_schedule(&receipt, &intervals, 2, 3)?;
            rows.push(json!({"case":name,"control":applied,"paused":after,"receipt":receipt,"worker_result":worker_result,"expectation_matched":true}));
        } else {
            let (receipt, _) = terminal(&mut host, name, &evidence)?;
            require(
                receipt
                    .checks
                    .iter()
                    .filter(|v| v.delivery > 0)
                    .all(|v| v.process.stop_requested && v.process.stop_observed),
                "cancel did not observe original descendant stop",
            )?;
            rows.push(json!({"case":name,"control":applied,"receipt":receipt,"worker_result":worker_result,"expectation_matched":true}));
        }
    }
    {
        let name = "same-history-reopen-recovery";
        let plan = plan(i, name, 2, 3, "pass", 200)?;
        let p = prepare(&mut host, &plan, plan.expires_at_ms)?;
        admit(&mut host, &p)?;
        let original = host.project_job(name)?;
        drop(host);
        host = loaded(&root)?;
        host.recover(name, "recover-original-reservation")?;
        allocations(b, &mut host, &plan)?;
        host.work(name)?;
        let (receipt, _) = terminal(&mut host, name, &evidence)?;
        require(
            receipt.execution == ExecutionState::Succeeded
                && receipt.operation_id == original.operation.operation_id,
            "reopen did not complete exact original history",
        )?;
        rows.push(json!({"case":name,"receipt":receipt,"expectation_matched":true}));
    }
    {
        let name = "natural-expiry-atomic-settlement-no-successor";
        let plan = plan(i, name, 2, 3, "pass", 8000)?;
        let expiry = unix_time_ms()? + 5000;
        let prepared = prepare(&mut host, &plan, expiry)?;
        admit(&mut host, &prepared)?;
        let mut worker = loaded(&root)?;
        allocations(b, &mut worker, &plan)?;
        let running = worker
            .roots
            .iter()
            .filter(|(key, _)| *key == "a" || *key == "b")
            .map(|(_, roots)| roots.scratch.join("running"))
            .collect::<Vec<_>>();
        let handle =
            std::thread::spawn(move || worker.work(name).map(|_| ()).map_err(|e| e.to_string()));
        wait_running(&mut host, name)?;
        while !running.iter().all(|path| path.exists()) {
            require(
                unix_time_ms()? < expiry,
                "Execute grant expired before actual original workloads began",
            )?;
            std::thread::sleep(Duration::from_millis(10));
        }
        require(
            unix_time_ms()? < expiry,
            "expiry case did not begin with live authority",
        )?;
        let before = host.project_job(name)?;
        std::thread::sleep(Duration::from_millis(
            expiry.saturating_sub(unix_time_ms()?) + 25,
        ));
        let expired = host.project_job(name)?;
        require(
            expired.operation.operation_id == before.operation.operation_id,
            "expiry replaced original history",
        )?;
        let worker = handle.join().map_err(|_| "expiry worker panicked")?;
        require(worker.is_err(), "expired Execute admitted a successor")?;
        let settled = host.project_job(name)?;
        require(
            settled.operation.activities["a"].state == ExecutionState::Succeeded
                && settled.operation.activities["b"].state == ExecutionState::Succeeded
                && settled.operation.activities["c"].delivery == 0,
            "natural expiry did not preserve original atomic settlement while preventing fresh work",
        )?;
        rows.push(json!({"case":name,"grant_expired_at_ms":expiry,"before":before,"at_expiry":expired,"settled":settled,"worker":worker,"expectation_matched":true}));
    }
    for (name, expired) in [
        ("revoked-execute-read-survives", false),
        ("expired-execute-read-survives", true),
    ] {
        let plan = plan(i, name, 2, 3, "pass", 100)?;
        let expiry = if expired {
            unix_time_ms()? + 5000
        } else {
            plan.expires_at_ms
        };
        let p = prepare(&mut host, &plan, expiry)?;
        admit(&mut host, &p)?;
        if expired {
            std::thread::sleep(Duration::from_millis(
                expiry.saturating_sub(unix_time_ms()?) + 25,
            ));
        } else {
            host.revoke_grant(&format!(
                "grant-{}-execute",
                &p.plan.binding().digest.as_str()[7..39]
            ))?;
        }
        allocations(b, &mut host, &plan)?;
        require(
            host.work(name).is_err(),
            "unavailable Execute authority dispatched original work",
        )?;
        let observed = host.project_job(name)?;
        require(
            observed
                .operation
                .activities
                .values()
                .all(|v| v.delivery == 0),
            "unavailable Execute began an effect",
        )?;
        rows.push(json!({"case":name,"observation":observed,"expectation_matched":true}));
    }
    let observed = fence(b, &mut host, i, native, &root)?;
    rows.push(json!({"case":"expired-lease-stale-fence-no-spawn","observation":observed,"expectation_matched":true}));
    for (name, outcome, delay) in [
        ("independent-sibling-failure", "fail", 200),
        ("combined-log-overflow", "logs", 200),
        ("malformed-domain-result", "malformed", 200),
        ("undeclared-output", "extra", 200),
        ("original-runtime-timeout", "pass", 60000),
    ] {
        let plan = plan(i, name, 2, 3, outcome, delay)?;
        let p = prepare(&mut host, &plan, plan.expires_at_ms)?;
        admit(&mut host, &p)?;
        allocations(b, &mut host, &plan)?;
        let work = host.work(name);
        let (receipt, _) = terminal(&mut host, name, &evidence)?;
        require(
            receipt.execution != ExecutionState::Succeeded
                && receipt
                    .checks
                    .iter()
                    .any(|v| v.activity == "b" && v.execution == ExecutionState::Succeeded)
                && receipt
                    .checks
                    .iter()
                    .any(|v| v.activity == "c" && v.delivery == 0),
            "negative case lost sibling result, ran successor or falsely passed",
        )?;
        if name == "combined-log-overflow" {
            require(
                receipt.checks.iter().any(|v| v.truncated),
                "log overflow not observed",
            )?;
        }
        if name == "original-runtime-timeout" {
            require(
                receipt
                    .checks
                    .iter()
                    .any(|v| v.process.timed_out || v.process.exit_code == Some(137)),
                "original timeout not observed",
            )?;
        }
        rows.push(json!({"case":name,"receipt":receipt,"worker_returned_ok":work.is_ok(),"expectation_matched":true}));
    }
    faults::run(b, i, &mut host, &root, &evidence, &mut rows)?;
    let population = population();
    require(
        rows.len() == population.len()
            && population.iter().all(|name| {
                rows.iter()
                    .filter(|r| r["case"] == *name && r["expectation_matched"] == true)
                    .count()
                    == 1
            }),
        "native case denominator incomplete",
    )?;
    save(
        &b.config.root.join("cases.json"),
        &canonical_json_bytes(
            &json!({"format":"critx-native-engine-cases/1","population":population,"retained_engine_requirement":faults::REQUIREMENT,"coverage":faults::coverage(),"cases":rows,"provider":i.provider,"ledger":i.ledger,"source_only_definition_is_not_observation":true,"acceptance":"not_recorded","external_authority":"not_granted"}),
        )?,
    )?;
    Ok(())
}
