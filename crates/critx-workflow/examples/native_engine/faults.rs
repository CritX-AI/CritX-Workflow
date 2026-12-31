//! Real disposable process faults against the original native provider and OCI IDs.
use super::*;
use critx_runners::engine::provider::OwnedArtifact;
use critx_state::ledger::effect::{
    self, EffectAdapter, EffectEvidence, EffectObservation, NoEffectJustification,
    ObserverMechanism,
};
use critx_state::{execution::Reconciliation, store::Publication};
use critx_workflow::native::{NativeCheckpoint, NativeCheckpointObserver};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::process::ExitStatusExt,
    process::{Child, Command, Stdio},
    sync::{
        Barrier,
        atomic::{AtomicU64, Ordering},
    },
};

pub(super) const POPULATION: &[&str] = &[
    "concurrent-original-submission-and-changed-request",
    "concurrent-control-replay-and-changed-request",
    "crash-before-admission",
    "crash-after-admission",
    "crash-before-effect",
    "crash-after-effect",
    "crash-after-result",
    "crash-before-projection",
    "crash-after-projection",
    "provider-outage-restored-anchor",
    "uncertain-owned-effect-hold",
    "large-complete-output",
    "independent-operation-control-isolation",
    "conflicting-control-cas-race",
    "revoked-execute-stops-original-descendants",
];
pub(super) const REQUIREMENT: &str = "- Real engine join: A||B→C measured barrier overlap, 1/2/N bounded concurrency, independent failure/control isolation; concurrent duplicate/changed request; crash before/after admission/effect/result/projection; stale leases/fences; provider outage/restored anchor; bounded pure retry vs uncertain nonidempotent hold; expiry/revocation/pause/resume/cancel races; large complete output/limits; secure read/write/effect separation; resync never duplicate intent. These are CritX engine validation, not producer invention or bundled provider dependency.";
pub(super) fn coverage() -> Value {
    json!({
        "barrier_and_concurrency":["serial-1","overlap-2","overlap-n-3"],
        "independent_failure_and_control":["independent-sibling-failure","independent-operation-control-isolation"],
        "concurrent_duplicate_changed_request":["concurrent-original-submission-and-changed-request","concurrent-control-replay-and-changed-request"],
        "crash_boundaries":["crash-before-admission","crash-after-admission","crash-before-effect","crash-after-effect","crash-after-result","crash-before-projection","crash-after-projection"],
        "stale_lease_fence":["expired-lease-stale-fence-no-spawn","crash-before-effect","crash-after-effect"],
        "outage_restored_anchor":["provider-outage-restored-anchor"],
        "bounded_pure_retry":["crash-before-effect","crash-after-effect","crash-after-result"],
        "uncertain_nonidempotent_hold":["uncertain-owned-effect-hold"],
        "expiry_revocation_controls":["natural-expiry-atomic-settlement-no-successor","revoked-execute-read-survives","expired-execute-read-survives","revoked-execute-stops-original-descendants","pause-atomic-settlement-resume","cancel-descendants-no-successor","conflicting-control-cas-race"],
        "complete_output_and_limits":["large-complete-output","combined-log-overflow","malformed-domain-result","undeclared-output","original-runtime-timeout"],
        "read_write_effect_separation":["revoked-execute-read-survives","expired-execute-read-survives","revoked-execute-stops-original-descendants"],
        "resync_no_duplicate_intent":["same-history-reopen-recovery","concurrent-original-submission-and-changed-request","concurrent-control-replay-and-changed-request","crash-after-projection"]
    })
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    engine: PathBuf,
    plan: Dispatch,
    roots: BTreeMap<String, WorkspaceRoots>,
    observations: PathBuf,
    stop_at: Option<NativeCheckpoint>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retained {
    binding: ArtifactBinding,
    path: PathBuf,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    record: Vec<u8>,
    activity: String,
    observation: ArtifactBinding,
    completed_at_ms: Option<u64>,
    artifacts: Vec<Retained>,
}
#[derive(Debug)]
struct Recorder {
    root: PathBuf,
    stop_at: Option<NativeCheckpoint>,
    sequence: AtomicU64,
}
impl NativeCheckpointObserver for Recorder {
    fn observe(
        &self,
        point: NativeCheckpoint,
        attempt: &str,
        activity: Option<&str>,
        runtime_id: Option<&str>,
    ) -> critx_workflow::native::Result<()> {
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst);
        let bytes=canonical_json_bytes(&json!({"point":point,"attempt":attempt,"activity":activity,"runtime_id":runtime_id,"observed_at_ms":unix_time_ms().map_err(|_|Error::Storage)?,"consumer_pid":std::process::id()})).map_err(|_|Error::Invalid)?;
        save(&self.root.join(format!("event-{sequence:06}.json")), &bytes)
            .map_err(|_| Error::Storage)?;
        if self.stop_at == Some(point) {
            save(&self.root.join("gate.json"), &bytes).map_err(|_| Error::Storage)?;
            loop {
                std::thread::park();
            }
        }
        Ok(())
    }
    fn completed(
        &self,
        attempt: &str,
        activity: &str,
        run: &LocalRun,
        record: &critx_state::lifecycle::ValidatedRecord,
    ) -> critx_workflow::native::Result<()> {
        let retained = run.retained_observation().map_err(|_| Error::Invalid)?;
        let completed = Completed {
            record: record.bytes().to_vec(),
            activity: activity.into(),
            observation: retained.binding.clone(),
            completed_at_ms: run.completed_at_ms(),
            artifacts: run
                .artifacts
                .iter()
                .map(|a| Retained {
                    binding: a.binding.clone(),
                    path: a.path.clone(),
                })
                .collect(),
        };
        let key = Digest::from_bytes(activity.as_bytes());
        let bytes = canonical_json_bytes(&completed).map_err(|_| Error::Invalid)?;
        save(
            &self
                .root
                .join(format!("completed-{}.json", &key.as_str()[7..])),
            &bytes,
        )
        .map_err(|_| Error::Storage)?;
        self.observe(NativeCheckpoint::AfterResult, attempt, Some(activity), None)
    }
}
fn decode_private<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let value = critx_wire::parse_bounded_json(
        bytes,
        critx_wire::JsonLimits {
            max_bytes: 1024 * 1024,
            max_depth: 32,
            max_nodes: 100_000,
            max_string_bytes: 64 * 1024,
            max_container_entries: 10_000,
        },
    )?;
    Ok(serde_json::from_value(value)?)
}
/// Internal source-owned child mode. The ticket contains an inert plan and fresh
/// roots, not a registration, observer attestation, credential or new authority.
pub(super) fn worker(path: &Path) -> Result<()> {
    require(path.is_absolute(), "worker ticket path must be absolute")?;
    let metadata = fs::symlink_metadata(path)?;
    require(
        metadata.is_file()
            && !metadata.file_type().is_symlink()
            && metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.mode() & 0o077 == 0
            && metadata.len() <= 1024 * 1024,
        "private bounded worker ticket required",
    )?;
    let bytes = fs::read(path)?;
    let ticket: Ticket = decode_private(&bytes)?;
    private_dir(&ticket.observations)?;
    let mut host = loaded(&ticket.engine)?;
    let prepared = prepare_round(&mut host, &ticket.plan)?;
    host.roots = ticket.roots;
    host.observe_checkpoints(Arc::new(Recorder {
        root: ticket.observations,
        stop_at: ticket.stop_at,
        sequence: AtomicU64::new(0),
    }));
    require(
        host.admit_local(&prepared, Delivery::SubmitOnly)?.admission
            == AdmissionDisposition::Admitted,
        "fault child did not retain original new admission",
    )?;
    host.work(&ticket.plan.attempt)?;
    Ok(())
}
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait_until(mut predicate: impl FnMut() -> Result<bool>, message: &'static str) -> Result<()> {
    let start = Instant::now();
    loop {
        if predicate()? {
            return Ok(());
        }
        require(start.elapsed() < Duration::from_secs(60), message)?;
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn child_gate(child: &mut Child, predicate: impl FnMut() -> Result<bool>) -> Result<()> {
    let mut predicate = predicate;
    wait_until(
        || {
            if predicate()? {
                return Ok(true);
            }
            require(
                child.try_wait()?.is_none(),
                "native fault child exited before actual selected boundary; inspect retained child stderr and work evidence",
            )?;
            Ok(false)
        },
        "native fault child did not reach actual selected boundary",
    )
}
fn one(
    i: &Installation,
    name: &str,
    definition: &str,
    outcome: &str,
    delay: u64,
) -> Result<Dispatch> {
    let mut p = plan(i, name, 1, 3, outcome, delay)?;
    p.stages = vec![stage(
        i,
        "a",
        definition
            .strip_prefix("check:native-")
            .ok_or("fixture name")?,
        name,
        outcome,
        delay,
    )?];
    Ok(p)
}
fn work_thread(
    mut host: NativeProvider,
    attempt: String,
) -> std::thread::JoinHandle<std::result::Result<(), String>> {
    std::thread::spawn(move || host.work(&attempt).map(|_| ()).map_err(|e| e.to_string()))
}
fn joined(
    handle: std::thread::JoinHandle<std::result::Result<(), String>>,
) -> Result<std::result::Result<(), String>> {
    Ok(handle.join().map_err(|_| "actual native worker panicked")?)
}
fn private_output(path: &Path) -> Result<fs::File> {
    Ok(fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?)
}
fn events(root: &Path) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("event-") {
            let bytes = fs::read(entry.path())?;
            rows.push(serde_json::from_slice(&bytes)?);
        }
    }
    Ok(rows)
}
/// The same bounded traced command path used by actual bootstrap qualification.
fn runtime(b: &mut Bootstrap, args: &[&str]) -> Result<Vec<u8>> {
    let command = b.command(args)?;
    let (exit, stdout, _) = b.traced(&command)?;
    require(
        exit == 0,
        &format!(
            "owned OCI {} failed ({exit}); inspect retained command stdout/stderr; no replacement or host fallback",
            args[0]
        ),
    )?;
    Ok(stdout)
}
/// Read only the explicitly selected disposable store. Never select or terminate
/// a foreign container: actual fixed profile mounts must match the ticket roots.
fn dispose(b: &mut Bootstrap, roots: &BTreeMap<String, WorkspaceRoots>) -> Result<Vec<Value>> {
    let listed = runtime(b, &["ps", "--all", "--no-trunc", "--format", "{{.ID}}"])?;
    let ids = String::from_utf8(listed)?;
    let mut disposed = Vec::new();
    for id in ids.lines().filter(|id| !id.is_empty()) {
        require(
            id.len() == 64
                && id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "unexpected runtime container identity",
        )?;
        let raw = runtime(b, &["inspect", id])?;
        let before: Value = serde_json::from_slice(&raw)?;
        let c = &before[0];
        let mounts = c["Mounts"]
            .as_array()
            .ok_or("original runtime mount observations unavailable")?;
        let owned = roots.values().any(|r| {
            [
                ("/critx/tool", r.work.join("tool")),
                ("/output", r.output.clone()),
                ("/scratch", r.scratch.clone()),
            ]
            .iter()
            .all(|(destination, source)| {
                mounts.iter().any(|m| {
                    m["Destination"] == *destination && m["Source"].as_str() == source.to_str()
                })
            })
        });
        require(
            owned,
            "unexpected foreign object in explicitly selected disposable OCI store; no stop or deletion authorized",
        )?;
        if c["State"]["Running"] == true || c["State"]["Paused"] == true {
            runtime(b, &["kill", "--signal", "KILL", id])?;
        }
        let stopped = runtime(b, &["inspect", id])?;
        let stopped: Value = serde_json::from_slice(&stopped)?;
        require(
            stopped[0]["State"]["Running"] == false && stopped[0]["State"]["Pid"] == 0,
            "original runtime descendants were not observably stopped",
        )?;
        runtime(b, &["rm", id])?;
        disposed.push(
            json!({"original_id":id,"before":before,"stopped":stopped,"remove_acknowledged":true}),
        );
    }
    Ok(disposed)
}
fn ledger<T>(
    root: &Path,
    i: &Installation,
    body: impl FnOnce(
        &mut ExecutionStore,
        &Governance,
        &critx_state::governance::AuthenticatedPrincipal,
        u64,
    ) -> Result<T>,
) -> Result<T> {
    let time = unix_time_ms()?;
    let trust = HostTrust::default();
    let id = format!("local-uid-{}", rustix::process::geteuid().as_raw());
    trust.enroll(&id, Some(&id), u64::MAX, 1)?;
    let mission: Mission = serde_json::from_slice(&fs::read(root.join("governance.json"))?)?;
    let g = Governance::from_committed(mission, trust.clone(), time)?;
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
    body(&mut store, &g, &actor, time)
}
fn observations(root: &Path, i: &Installation, attempt: &str) -> Result<Vec<ProcessCapture>> {
    ledger(root, i, |store, g, actor, time| {
        let read = g.authorize(actor, &store.scope(Permission::Read, None), time)?;
        let (_, op, _) = store.operation(attempt, g, &read, time)?;
        let mut rows = Vec::new();
        for activity in op.activities.values() {
            if let Some(reference) = &activity.last_observation
                && reference.format == critx_protocol::Run::FORMAT
            {
                let critx_protocol::Record::Run(run) = critx_protocol::decode(
                    critx_protocol::Run::FORMAT,
                    &store.body(reference, g, &read, time)?,
                    &Default::default(),
                )?
                else {
                    return Err("not a run".into());
                };
                for native in run.native.iter().flatten() {
                    let body = store.body(&ArtifactBinding::record(native), g, &read, time)?;
                    if let Ok(observation) = serde_json::from_slice::<ProcessCapture>(&body)
                        && observation.observer.is_some()
                    {
                        rows.push(observation);
                    }
                }
            }
        }
        Ok(rows)
    })
}
fn no_effect(
    root: &Path,
    i: &Installation,
    attempt: &str,
    activity: &str,
    proof: &OwnedArtifact,
    never_started: bool,
) -> Result<Value> {
    ledger(root, i, |store, g, actor, time| {
        let read = g.authorize(actor, &store.scope(Permission::Read, None), time)?;
        let (head, operation, _) = store.operation(attempt, g, &read, time)?;
        let selected = operation
            .activities
            .get(activity)
            .ok_or("original activity absent")?;
        require(
            selected.effect_class == EffectClass::Pure,
            "nonpure uncertainty cannot use pure recomputation evidence",
        )?;
        let observe = g.authorize(
            actor,
            &store.scope(Permission::Observe, Some(&operation.plan.digest)),
            time,
        )?;
        let mechanism = ObserverMechanism::Handler {
            capability: selected.capability.clone(),
        };
        let evidence = EffectEvidence::NoEffect {
            adapter: EffectAdapter::NativeTask {
                task: format!("disposable-oci:{}", selected.effect),
            },
            justification: if never_started {
                NoEffectJustification::OriginalTaskNeverStarted
            } else {
                NoEffectJustification::NativeEffectAbsent
            },
        };
        let record = EffectObservation::new(
            &operation,
            selected,
            observe.observation(&operation.authority.issuer)?,
            time,
            mechanism,
            evidence,
            vec![proof.binding.clone()],
        );
        let bytes = effect::encode(&record)?;
        let reference = ArtifactBinding {
            id: format!("reconcile:{attempt}:{activity}"),
            format: effect::FORMAT.into(),
            digest: Digest::from_bytes(&bytes),
            bytes: bytes.len() as u64,
        };
        let sources = [SealedArtifact {
            key: &proof.binding.id,
            bytes: &proof.bytes,
        }];
        let sources = ArtifactSet::new(&sources, Default::default())?;
        store.stage_artifacts(
            &operation.plan.digest,
            std::slice::from_ref(&proof.binding),
            &sources,
            g,
            &observe,
            time,
        )?;
        let publication = store.reconcile_effect(
            &head,
            attempt,
            activity,
            selected.fence,
            &format!("no-effect:{attempt}:{activity}"),
            Reconciliation::NoEffect {
                observation: &reference,
                bytes: &bytes,
            },
            g,
            &observe,
            time,
        )?;
        require(
            matches!(publication, Publication::Published(_)),
            "native pure reconciliation did not publish",
        )?;
        Ok(
            json!({"binding":reference,"record":record,"basis":"Actual source checkpoint/process kill, verified original OCI disposal, pure registered definition and unaccepted old private outputs. No nonpure no-effect inference."}),
        )
    })
}
fn reopen_completed(host: &mut NativeProvider, ticket: &Ticket) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(&ticket.observations)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("completed-")
        {
            continue;
        }
        let completed: Completed = decode_private(&fs::read(entry.path())?)?;
        let owned = ticket
            .roots
            .get(&completed.activity)
            .ok_or("completion belongs to another original activity")?;
        let mut artifacts = Vec::with_capacity(completed.artifacts.len());
        for retained in completed.artifacts {
            require(
                retained.path.starts_with(&owned.work),
                "completion path escaped original owned work root",
            )?;
            let m = fs::symlink_metadata(&retained.path)?;
            require(
                m.is_file()
                    && !m.file_type().is_symlink()
                    && m.uid() == rustix::process::geteuid().as_raw()
                    && m.len() == retained.binding.bytes
                    && m.len() <= 8 * 1024 * 1024,
                "completed native artifact custody or bound changed",
            )?;
            let bytes = fs::read(&retained.path)?;
            require(
                retained.binding.matches(&bytes),
                "completed original native bytes changed",
            )?;
            artifacts.push(OwnedArtifact {
                binding: retained.binding,
                bytes: bytes.into_boxed_slice(),
            });
        }
        let _original = artifacts
            .iter()
            .find(|a| a.binding == completed.observation)
            .ok_or("actual completed observation body missing")?;
        let current = host.project_job(&ticket.plan.attempt)?;
        let fence = current.operation.activities[&completed.activity].fence;
        let validated = host.validate_retained_run(
            &ticket.plan.attempt,
            &completed.activity,
            &completed.record,
            &artifacts,
        )?;
        let after = host.reconcile(
            &ticket.plan.attempt,
            &completed.activity,
            fence,
            &format!("completed:{}:{}", ticket.plan.attempt, completed.activity),
            &validated,
            completed.completed_at_ms,
            &artifacts,
        )?;
        records.push(json!({"actual_observation":completed.observation,"completed_at_ms":completed.completed_at_ms,"reconciled":job_value(&after)}));
    }
    Ok(records)
}
fn crash(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
    name: &str,
    point: Option<NativeCheckpoint>,
    owned: bool,
) -> Result<Value> {
    let plan = if owned {
        one(i, name, "check:native-owned", "owned", 60_000)?
    } else {
        plan(
            i,
            name,
            2,
            3,
            "pass",
            if point.is_none() { 5000 } else { 500 },
        )?
    };
    let prepared = prepare(host, &plan, plan.expires_at_ms)?;
    let directory = evidence.join(format!("{name}-fault"));
    new_dir(&directory)?;
    let mut roots = BTreeMap::new();
    for c in &plan.stages {
        roots.insert(c.activity.clone(), b.allocation()?);
    }
    let ticket = Ticket {
        engine: root.into(),
        plan: plan.clone(),
        roots,
        observations: directory.clone(),
        stop_at: point,
    };
    let ticket_path = directory.join("ticket.json");
    save(&ticket_path, &canonical_json_bytes(&ticket)?)?;
    let child = Command::new(std::env::current_exe()?)
        .arg("--qualification-worker")
        .arg(&ticket_path)
        .current_dir(&directory)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(private_output(&directory.join("stdout"))?)
        .stderr(private_output(&directory.join("stderr"))?)
        .spawn()?;
    let mut child = Worker(child);
    let boundary = if point.is_some() {
        child_gate(&mut child.0, || Ok(directory.join("gate.json").is_file()))
    } else {
        child_gate(&mut child.0, || {
            Ok(ticket
                .roots
                .iter()
                .filter(|(id, _)| *id == "a" || *id == "b")
                .all(|(_, r)| r.scratch.join("running").is_file()))
        })
    };
    let before = host.project_job(name).ok();
    let result_absent = point.is_some()
        || ticket
            .roots
            .values()
            .filter(|r| r.scratch.join("running").exists())
            .all(|r| !r.output.join("result.json").exists());
    let kill = child.0.kill();
    let status = child.0.wait()?;
    let disposed = dispose(b, &ticket.roots)?;
    boundary?;
    kill?;
    require(
        status.signal() == Some(9),
        "fault child was not actually killed at its retained boundary",
    )?;
    require(
        result_absent,
        "after-effect fault raced past result; no phase claim",
    )?;
    let events = events(&directory)?;
    let owned_effect = if owned {
        let bytes = fs::read(ticket.roots["a"].scratch.join("owned-effect"))?;
        require(
            bytes == b"one bounded private non-idempotent append\n",
            "original non-idempotent owned effect was not actually observed once",
        )?;
        let path = directory.join("owned-effect");
        save(&path, &bytes)?;
        Some(
            json!({"path":path,"binding":bind(&format!("owned-effect:{name}"),"critx-native-private-effect/1",&bytes)}),
        )
    } else {
        None
    };
    let proof_bytes = canonical_json_bytes(
        &json!({"format":"critx-native-crash-reconciliation/1","attempt":name,"phase":point,"after_effect_before_result":point.is_none(),"consumer_pid":child.0.id(),"wait_signal":status.signal(),"native_events":events,"original_runtime_disposal":disposed,"original":before,"owned_effect":owned_effect,"observed_at_ms":unix_time_ms()?}),
    )?;
    save(&directory.join("process-and-runtime.json"), &proof_bytes)?;
    let proof = OwnedArtifact {
        binding: ArtifactBinding {
            id: format!("crash-proof:{name}"),
            format: "critx-native-crash-reconciliation/1".into(),
            digest: Digest::from_bytes(&proof_bytes),
            bytes: proof_bytes.len() as u64,
        },
        bytes: proof_bytes.into_boxed_slice(),
    };
    if point == Some(NativeCheckpoint::BeforeAdmission) {
        require(
            before.is_none() && host.project_job(name).is_err(),
            "pre-admission crash reserved an operation",
        )?;
        admit(host, &prepared)?;
    }
    let original = host.project_job(name)?;
    let expiry = original
        .operation
        .activities
        .values()
        .filter(|a| {
            matches!(
                a.state,
                ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling
            )
        })
        .filter_map(|a| a.lease_expires_at_ms)
        .max();
    if let Some(expiry) = expiry {
        let time = unix_time_ms()?;
        if expiry >= time {
            std::thread::sleep(Duration::from_millis(expiry - time + 1));
        }
    }
    let recovered = host.recover(name, &format!("recover:{name}"))?;
    let mut completed = Vec::new();
    if point == Some(NativeCheckpoint::AfterResult) {
        completed = reopen_completed(host, &ticket)?;
        require(
            !completed.is_empty(),
            "after-result crash lost actual sealed native completion",
        )?;
    }
    let mut reconciliations = Vec::new();
    let uncertain = host.project_job(name)?;
    if !owned {
        for activity in uncertain
            .operation
            .activities
            .values()
            .filter(|a| a.state == ExecutionState::Unknown)
        {
            reconciliations.push(no_effect(
                root,
                i,
                name,
                &activity.activity,
                &proof,
                point == Some(NativeCheckpoint::BeforeEffect),
            )?);
        }
    }
    allocations(b, host, &plan)?;
    if owned {
        let original_effect = original.operation.activities["a"].effect.clone();
        let result = host.work(name);
        let held = host.project_job(name)?;
        require(
            held.operation.activities["a"].delivery == 1
                && held.operation.activities["a"].effect == original_effect
                && held.operation.activities["a"].state == ExecutionState::Unknown
                && held.operation.activities["a"].reconciliation == ReconciliationState::Required,
            "uncertain non-idempotent effect was retried or falsely resolved",
        )?;
        require(
            host.terminal(name)?.is_none()
                && host.roots.values().all(|r| {
                    fs::read_dir(&r.work).is_ok_and(|mut entries| entries.next().is_none())
                }),
            "held non-idempotent effect acquired a replacement execution or terminal success",
        )?;
        return Ok(
            json!({"case":name,"original":original,"recovered":job_value(&recovered),"held":held,"worker_result":result.map(|_|()).map_err(|e|e.to_string()),"native_process_proof":proof.binding,"expectation_matched":true}),
        );
    }
    host.work(name)?;
    let (receipt, _) = terminal(host, name, evidence)?;
    let after = host.project_job(name)?;
    require(
        receipt.execution == ExecutionState::Succeeded
            && after.operation.operation_id == original.operation.operation_id
            && after.operation.request == original.operation.request,
        "crash recovery changed original identity or lost completion",
    )?;
    for (id, a) in &after.operation.activities {
        require(
            a.effect == original.operation.activities[id].effect && a.delivery <= 2,
            "recovery changed effect identity or exceeded bounded pure delivery count",
        )?;
    }
    if matches!(point, Some(NativeCheckpoint::BeforeEffect) | None) {
        require(
            after.operation.activities["a"].delivery == 2
                && after.operation.activities["a"].fence > original.operation.activities["a"].fence,
            "pure recovery did not use one bounded next delivery and new fence",
        )?;
    }
    if point == Some(NativeCheckpoint::AfterResult) {
        require(
            after.operation.activities["a"].delivery == 1,
            "already observed completed result was executed again",
        )?;
    }
    let resync = host.admit_local(&prepared, Delivery::SubmitOnly)?;
    require(
        resync.admission == AdmissionDisposition::AlreadyKnown
            && host.project_job(name)?.state_sha256 == after.state_sha256,
        "post-crash resync created a duplicate intent or effect",
    )?;
    Ok(
        json!({"case":name,"original":original,"recovered":job_value(&recovered),"completed_native_records":completed,"pure_reconciliations":reconciliations,"receipt":receipt,"native_process_proof":proof.binding,"expectation_matched":true}),
    )
}
fn concurrent_submissions(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
) -> Result<Value> {
    let name = "concurrent-original-submission-and-changed-request";
    let plan = plan(i, name, 2, 3, "pass", 200)?;
    let original = Arc::new(prepare(host, &plan, plan.expires_at_ms)?);
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for _ in 0..2 {
        let mut h = loaded(root)?;
        let p = original.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(
            move || -> critx_workflow::native::Result<AdmissionDisposition> {
                barrier.wait();
                Ok(h.admit_local(&p, Delivery::SubmitOnly)?.admission)
            },
        ));
    }
    barrier.wait();
    let mut dispositions = Vec::new();
    for t in threads {
        dispositions.push(t.join().map_err(|_| "concurrent admission panicked")?);
    }
    require(
        dispositions
            .iter()
            .filter(|d| matches!(d, Ok(AdmissionDisposition::Admitted)))
            .count()
            == 1
            && dispositions.iter().all(|d| {
                matches!(
                    d,
                    Ok(AdmissionDisposition::Admitted | AdmissionDisposition::AlreadyKnown)
                        | Err(Error::Conflict)
                )
            }),
        "concurrent duplicate request did not produce exactly one original reservation",
    )?;
    require(
        host.admit_local(&original, Delivery::SubmitOnly)?.admission
            == AdmissionDisposition::AlreadyKnown,
        "contended matching request did not reconcile original reservation",
    )?;
    let mut changed = plan.clone();
    changed.request.push_str("-changed");
    let changed = Arc::new(prepare(host, &changed, changed.expires_at_ms)?);
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for p in [original.clone(), changed.clone()] {
        let mut h = loaded(root)?;
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(
            move || -> critx_workflow::native::Result<AdmissionDisposition> {
                barrier.wait();
                Ok(h.admit_local(&p, Delivery::SubmitOnly)?.admission)
            },
        ));
    }
    barrier.wait();
    let mut changed_results = Vec::new();
    for t in threads {
        changed_results.push(t.join().map_err(|_| "changed admission race panicked")?);
    }
    require(
        matches!(
            &changed_results[0],
            Ok(AdmissionDisposition::AlreadyKnown) | Err(Error::Conflict)
        ) && matches!(&changed_results[1], Err(Error::Conflict)),
        "concurrent changed request escaped native identity or bounded writer contention",
    )?;
    require(
        host.admit_local(&original, Delivery::SubmitOnly)?.admission
            == AdmissionDisposition::AlreadyKnown
            && matches!(
                host.admit_local(&changed, Delivery::SubmitOnly),
                Err(Error::Conflict)
            ),
        "post-contention lookup did not retain original identity and reject changed intent",
    )?;
    allocations(b, host, &plan)?;
    host.work(name)?;
    let (receipt, _) = terminal(host, name, evidence)?;
    require(
        receipt.checks.iter().all(|c| c.delivery == 1),
        "duplicate race delivered an effect more than once",
    )?;
    Ok(
        json!({"case":name,"matching_dispositions":dispositions.into_iter().map(|r|r.map_err(|e|e.to_string())).collect::<Vec<_>>(),"changed_race":changed_results.into_iter().map(|r|r.map_err(|e|e.to_string())).collect::<Vec<_>>(),"post_contention_original_resolved":true,"receipt":receipt,"expectation_matched":true}),
    )
}
fn control_race(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
    conflicting: bool,
) -> Result<Value> {
    let name = if conflicting {
        "conflicting-control-cas-race"
    } else {
        "concurrent-control-replay-and-changed-request"
    };
    let plan = plan(i, name, 2, 3, "pass", 2500)?;
    let p = prepare(host, &plan, plan.expires_at_ms)?;
    admit(host, &p)?;
    let mut worker = loaded(root)?;
    allocations(b, &mut worker, &plan)?;
    let running = worker
        .roots
        .iter()
        .filter(|(id, _)| *id == "a" || *id == "b")
        .map(|(_, r)| r.scratch.join("running"))
        .collect::<Vec<_>>();
    let handle = work_thread(worker, name.into());
    wait_until(
        || Ok(running.iter().all(|p| p.is_file())),
        "control race original workloads did not actually start",
    )?;
    let before = host.project_job(name)?;
    let actions = if conflicting {
        vec![
            ControlAction::Pause,
            ControlAction::Resume,
            ControlAction::Cancel,
        ]
    } else {
        vec![ControlAction::Pause, ControlAction::Pause]
    };
    let barrier = Arc::new(Barrier::new(actions.len() + 1));
    let mut threads = Vec::new();
    for (n, action) in actions.into_iter().enumerate() {
        let mut h = loaded(root)?;
        let barrier = barrier.clone();
        let expected = before.state_sha256.clone();
        let request = if conflicting {
            format!("race:{name}:{n}")
        } else {
            format!("same:{name}")
        };
        threads.push(std::thread::spawn(
            move || -> critx_workflow::native::Result<ControlReceipt> {
                barrier.wait();
                h.apply_intent(&NativeJobIntent {
                    attempt: name.into(),
                    request,
                    action,
                    expected_state_sha256: expected,
                })
            },
        ));
    }
    barrier.wait();
    let mut results = Vec::new();
    for t in threads {
        results.push(t.join().map_err(|_| "native control race panicked")?);
    }
    if conflicting {
        require(
            results.iter().filter(|r| r.is_ok()).count() == 1,
            "conflicting controls bypassed original native CAS",
        )?;
        control(host, name, "finish-with-cancel", ControlAction::Cancel)?;
    } else {
        require(
            results.iter().any(|r| r.is_ok())
                && results
                    .iter()
                    .all(|r| r.is_ok() || matches!(r, Err(Error::Conflict))),
            "concurrent same control failed outside bounded native contention",
        )?;
        let same = NativeJobIntent {
            attempt: name.into(),
            request: format!("same:{name}"),
            action: ControlAction::Pause,
            expected_state_sha256: before.state_sha256.clone(),
        };
        let reconciled = host.apply_intent(&same)?;
        require(
            results
                .iter()
                .filter_map(|r| r.as_ref().ok())
                .all(|r| r == &reconciled),
            "concurrent control resync changed original receipt",
        )?;
        let changed = NativeJobIntent {
            action: ControlAction::Cancel,
            ..same
        };
        require(
            matches!(host.apply_intent(&changed), Err(Error::Conflict)),
            "changed concurrent control was not rejected at native request identity",
        )?;
    }
    let worker_result = joined(handle)?;
    let paused = host.project_job(name)?;
    require(
        paused.operation.activities["c"].delivery == 0,
        "control race admitted an unauthorized successor",
    )?;
    if !conflicting {
        control(host, name, "resume-same-original", ControlAction::Resume)?;
        allocations(b, host, &plan)?;
        host.work(name)?;
    }
    let (receipt, _) = terminal(host, name, evidence)?;
    Ok(
        json!({"case":name,"controls":results.into_iter().map(|r|r.map_err(|e|e.to_string())).collect::<Vec<_>>(),"worker_result":worker_result,"controlled":paused,"receipt":receipt,"expectation_matched":true}),
    )
}
fn outage(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
) -> Result<Value> {
    let name = "provider-outage-restored-anchor";
    let plan = plan(i, name, 2, 3, "pass", 200)?;
    let p = prepare(host, &plan, plan.expires_at_ms)?;
    admit(host, &p)?;
    let original = host.project_job(name)?;
    let anchor = root.join("anchor");
    let held = root.join("anchor-held-for-disposable-outage");
    require(!held.exists(), "outage holding root already exists")?;
    fs::rename(&anchor, &held)?;
    let unavailable = host.project_job(name).is_err();
    let rejected = host.work(name).is_err();
    let load = loaded(root);
    let inert_load_succeeded = load.is_ok();
    let reopened_denied = match load {
        Ok(mut loaded) => loaded.project_job(name).is_err() && loaded.work(name).is_err(),
        Err(_) => true,
    };
    let original_unreplaced = !anchor.exists();
    fs::rename(&held, &anchor)?;
    require(
        unavailable && rejected && reopened_denied && original_unreplaced,
        "native provider outage silently used another anchor/history",
    )?;
    *host = loaded(root)?;
    let restored = host.project_job(name)?;
    require(
        restored.state_sha256 == original.state_sha256,
        "restored anchor did not retain exact original operation",
    )?;
    host.recover(name, "restore-exact-anchor")?;
    allocations(b, host, &plan)?;
    host.work(name)?;
    let (receipt, _) = terminal(host, name, evidence)?;
    require(
        receipt.checks.iter().all(|c| c.delivery == 1),
        "provider outage caused duplicate dispatch",
    )?;
    Ok(
        json!({"case":name,"original":original,"inert_load_succeeded":inert_load_succeeded,"restored":restored,"receipt":receipt,"expectation_matched":true}),
    )
}
fn large(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    evidence: &Path,
) -> Result<Value> {
    let name = "large-complete-output";
    let plan = one(i, name, "check:native-large", "large", 100)?;
    let p = prepare(host, &plan, plan.expires_at_ms)?;
    admit(host, &p)?;
    allocations(b, host, &plan)?;
    host.work(name)?;
    let (receipt, _) = terminal(host, name, evidence)?;
    require(
        receipt.execution == ExecutionState::Succeeded && receipt.checks.len() == 1,
        "large complete output did not succeed",
    )?;
    let terminal = host
        .terminal(name)?
        .ok_or("large output terminal closure missing")?;
    let output = terminal
        .artifacts
        .iter()
        .find(|a| a.binding.id == "native-payload")
        .ok_or("large output body absent from original native closure")?;
    require(
        output.binding.bytes == 2 * 1024 * 1024
            && output.binding.matches(&output.bytes)
            && output.bytes.iter().all(|b| *b == b'x')
            && receipt.checks[0].outputs.contains(&output.binding),
        "large output was truncated, changed, or omitted from complete native inventory",
    )?;
    Ok(
        json!({"case":name,"receipt":receipt,"complete_output":output.binding,"opaque_payload_validation":"complete independently checked length, digest, inventory and every byte; no format-schema claim","expectation_matched":true}),
    )
}
fn independent(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
) -> Result<Value> {
    let name = "independent-operation-control-isolation";
    let mut plans = Vec::new();
    let mut handles = Vec::new();
    let mut running = Vec::new();
    for suffix in ["cancelled", "survivor"] {
        let attempt = format!("{name}-{suffix}");
        let plan = one(i, &attempt, "check:native-a", "pass", 5000)?;
        let p = prepare(host, &plan, plan.expires_at_ms)?;
        admit(host, &p)?;
        let mut worker = loaded(root)?;
        allocations(b, &mut worker, &plan)?;
        running.push(worker.roots["a"].scratch.join("running"));
        handles.push(work_thread(worker, attempt));
        plans.push(plan);
    }
    wait_until(
        || Ok(running.iter().all(|p| p.is_file())),
        "independent operations did not both actually start",
    )?;
    let cancelled = control(
        host,
        &plans[0].attempt,
        "cancel-only-first-original",
        ControlAction::Cancel,
    )?;
    let mut worker_results = Vec::new();
    for h in handles {
        worker_results.push(joined(h)?);
    }
    let (first, _) = terminal(host, &plans[0].attempt, evidence)?;
    let (second, _) = terminal(host, &plans[1].attempt, evidence)?;
    require(
        first.execution == ExecutionState::Cancelled
            && first.checks[0].process.stop_observed
            && second.execution == ExecutionState::Succeeded
            && second.controls.is_empty()
            && second.checks[0].delivery == 1,
        "one original operation's control affected another operation or duplicated its effect",
    )?;
    Ok(
        json!({"case":name,"control":cancelled,"cancelled":first,"unaffected":second,"worker_results":worker_results,"expectation_matched":true}),
    )
}
fn active_revocation(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
) -> Result<Value> {
    let name = "revoked-execute-stops-original-descendants";
    let plan = plan(i, name, 2, 3, "pass", 8000)?;
    let p = prepare(host, &plan, plan.expires_at_ms)?;
    admit(host, &p)?;
    let mut worker = loaded(root)?;
    allocations(b, &mut worker, &plan)?;
    let running = worker
        .roots
        .iter()
        .filter(|(id, _)| *id == "a" || *id == "b")
        .map(|(_, r)| r.scratch.join("running"))
        .collect::<Vec<_>>();
    let handle = work_thread(worker, name.into());
    wait_until(
        || Ok(running.iter().all(|p| p.is_file())),
        "revocation original workloads and descendants did not actually start",
    )?;
    host.revoke_grant(&format!(
        "grant-{}-execute",
        &p.plan.binding().digest.as_str()[7..39]
    ))?;
    let worker_result = joined(handle)?;
    let held = host.project_job(name)?;
    let observations = observations(root, i, name)?;
    require(
        held.operation.activities["c"].delivery == 0
            && observations.len() == 2
            && observations.iter().all(|o| {
                o.execution != ExecutionState::Succeeded
                    && o.process.stop_requested
                    && o.process.stop_observed
            }),
        "revoked authority did not stop original descendants or allowed a successor/success",
    )?;
    require(
        host.project_job(name).is_ok(),
        "execute revocation removed independent native read",
    )?;
    Ok(
        json!({"case":name,"held":held,"actual_observations":observations,"worker_result":worker_result,"expectation_matched":true}),
    )
}
pub(super) fn run(
    b: &mut Bootstrap,
    i: &Installation,
    host: &mut NativeProvider,
    root: &Path,
    evidence: &Path,
    rows: &mut Vec<Value>,
) -> Result<()> {
    rows.push(concurrent_submissions(b, i, host, root, evidence)?);
    rows.push(control_race(b, i, host, root, evidence, false)?);
    for (name, point) in [
        (
            "crash-before-admission",
            Some(NativeCheckpoint::BeforeAdmission),
        ),
        (
            "crash-after-admission",
            Some(NativeCheckpoint::AfterAdmission),
        ),
        ("crash-before-effect", Some(NativeCheckpoint::BeforeEffect)),
        ("crash-after-effect", None),
        ("crash-after-result", Some(NativeCheckpoint::AfterResult)),
        (
            "crash-before-projection",
            Some(NativeCheckpoint::BeforeProjection),
        ),
        (
            "crash-after-projection",
            Some(NativeCheckpoint::AfterProjection),
        ),
    ] {
        rows.push(crash(b, i, host, root, evidence, name, point, false)?);
    }
    rows.push(outage(b, i, host, root, evidence)?);
    rows.push(crash(
        b,
        i,
        host,
        root,
        evidence,
        "uncertain-owned-effect-hold",
        None,
        true,
    )?);
    rows.push(large(b, i, host, evidence)?);
    rows.push(independent(b, i, host, root, evidence)?);
    rows.push(control_race(b, i, host, root, evidence, true)?);
    rows.push(active_revocation(b, i, host, root)?);
    Ok(())
}
