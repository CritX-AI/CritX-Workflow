use super::{Result, *};
use critx_duroxide::{ActivityOutcome, NativeActivity, NativeFuture, RunContext};
use critx_runners::engine::{CompiledCheck, EvidenceRequirements};
use critx_state::execution::StepPermit;
use critx_state::runtime::*;
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    sync::Weak,
};

fn kernel_release() -> Result<String> {
    let system = rustix::system::uname();
    let release = system
        .release()
        .to_str()
        .map_err(|_encoding| Error::Custody)?
        .trim();
    if release.is_empty() {
        return Err(Error::Custody);
    }
    Ok(release.to_owned())
}

pub(super) fn observe(
    destination: &std::path::Path,
) -> Result<(serde_json::Value, Option<Vec<u8>>)> {
    let d = Custody::open(destination, true)?;
    let _lock = d.lock()?;
    let baseline = read_optional(&d, "current")?;
    // A real bounded native exercise in the actual selected filesystem, not an
    // assertion about OCI, PG, power-loss behavior or universal resource bounds.
    let token = super::super::custody::random()?;
    let bytes = token.as_str().as_bytes();
    d.save_bytes(".release-enrollment-probe", bytes, false)?;
    if d.read(".release-enrollment-probe", 1024)? != bytes {
        return Err(Error::Conflict);
    }
    let duplicate_refused = matches!(
        d.save_bytes(".release-enrollment-probe", bytes, false),
        Err(Error::Conflict)
    );
    fs::rename(
        d.root.join(".release-enrollment-probe"),
        d.root.join(".release-enrollment-readback"),
    )
    .map_err(|_| Error::Unresolved)?;
    File::open(&d.root)
        .and_then(|f| f.sync_all())
        .map_err(|_| Error::Unresolved)?;
    if !duplicate_refused || d.read(".release-enrollment-readback", 1024)? != bytes {
        return Err(Error::Conflict);
    }
    fs::remove_file(d.root.join(".release-enrollment-readback")).map_err(|_| Error::Unresolved)?;
    File::open(&d.root)
        .and_then(|f| f.sync_all())
        .map_err(|_| Error::Unresolved)?;
    let m = fs::metadata(&d.root).map_err(|_| Error::Custody)?;
    let kernel = kernel_release()?;
    Ok((
        serde_json::json!({"format":"critx-workflow.local-file-observation/1","uid":d.uid,"device":m.dev(),"inode":m.ino(),"mode":m.mode()&0o777,"kernel":kernel,"write_sync_rename_readback":true,"duplicate_create_refused":true,"limitations":LIMITATIONS}),
        baseline,
    ))
}
pub(super) fn destination(e: &Enrollment) -> Result<Custody> {
    let d = Custody::open(&e.destination, false)?;
    let m = fs::metadata(&d.root).map_err(|_| Error::Custody)?;
    let kernel = kernel_release()?;
    if e.observation["uid"] != d.uid
        || e.observation["device"] != m.dev()
        || e.observation["inode"] != m.ino()
        || e.observation["kernel"] != kernel
    {
        return Err(Error::Custody);
    }
    Ok(d)
}
fn read_optional(d: &Custody, name: &str) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(d.root.join(name)) {
        Ok(_) => d.read(name, MAX_CANDIDATE).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Custody),
    }
}
fn matches_target(actual: &Option<Vec<u8>>, expected: Option<&[u8]>) -> bool {
    actual.as_deref() == expected
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    attempt: String,
    plan: Digest,
    activity: String,
    effect: String,
    fence: u64,
    deadline: u64,
    candidate: Digest,
    destination: Digest,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    marker: Marker,
    completed_at: u64,
    target: Option<ArtifactBinding>,
}
pub(super) struct Activity {
    pub host: Weak<host::State>,
    pub implementation: ArtifactBinding,
}
impl Activity {
    fn completion_name(activity: &str, action: ReleaseAction) -> String {
        format!("{}-{activity}-receipt.json", attempt(action))
    }
    fn outcome(
        &self,
        c: &RunContext,
        completed: Completed,
    ) -> critx_duroxide::Result<ActivityOutcome> {
        let m = &completed.marker;
        let planned = c
            .plan
            .plan()
            .stages
            .iter()
            .find(|p| p.activity == m.activity)
            .ok_or(critx_duroxide::Error::Conflict)?;
        if m.attempt != c.plan.plan().attempt
            || m.plan != c.plan.binding().digest
            || m.effect != planned.effect
            || completed.completed_at > m.deadline
        {
            return Err(critx_duroxide::Error::Conflict);
        }
        let raw = native(encoded(&completed))?;
        let output = binding(
            "local-target-readback",
            "critx-workflow.release-readback/1",
            &raw,
        );
        let limits = critx_wire::Limits::default();
        let admission = c.plan.admission();
        let pr = admission.plan().reference();
        let key = critx_wire::Key::parse(&format!("run-{}.json", planned.run_id))
            .map_err(|_| critx_duroxide::Error::Invalid("readback binding"))?;
        let original = &admission.originals().sets[admission.plan().view()];
        let mut input_keys = std::collections::BTreeSet::from([
            &planned.selection.catalog_entry,
            &planned.selection.policy,
        ]);
        input_keys.extend(
            planned
                .selection
                .subjects
                .values()
                .chain(planned.selection.inputs.values())
                .flatten(),
        );
        let rows = input_keys
            .into_iter()
            .map(|k| {
                original
                    .get(k)
                    .map(|b| critx_wire::Bytes::of(k.clone(), b))
                    .ok_or(critx_duroxide::Error::Conflict)
            })
            .collect::<critx_duroxide::Result<Vec<_>>>()?;
        let inventory = critx_wire::inventory_bytes(&rows, &limits)
            .map_err(|_| critx_duroxide::Error::Invalid("readback binding"))?;
        let ik = critx_wire::Key::parse("inputs.json")
            .map_err(|_| critx_duroxide::Error::Invalid("readback binding"))?;
        let ir =
            crate::lifecycle::store::bind(ik.clone(), &inventory, critx_wire::INVENTORY_FORMAT);
        let ob = critx_wire::Bytes::of(
            critx_wire::Key::parse(&output.id)
                .map_err(|_| critx_duroxide::Error::Invalid("readback binding"))?,
            &raw,
        );
        let b=critx_wire::canonical_json_bytes(&serde_json::json!({"format":critx_protocol::Run::FORMAT,"work_id":MISSION,"id":planned.run_id,"revision":1,"activity":planned.activity,"role":planned.role,"plan":pr,"stage_id":planned.stage_id,"cell_id":planned.cell_id,"target":planned.target,"inputs":ir,"outputs":[ob],"outcome":"completed","selection":planned.selection,"tool_receipt":{"tool":{"id":"release-readback","version":env!("CARGO_PKG_VERSION"),"sha256":&self.implementation.digest.as_str()[7..]},"argv":[m.activity],"configuration":{},"inputs":planned.selection.inputs,"outputs":{"readback":[output.id]},"termination":{"code":0},"coverage":["target"],"omissions":[]}})).map_err(|_|critx_duroxide::Error::Invalid("readback binding"))?;
        let mut views = admission.originals().views(&limits)?;
        let mut held: Vec<_> = original
            .iter()
            .map(|(k, b)| critx_wire::SealedArtifact {
                key: k.as_str(),
                bytes: b,
            })
            .collect();
        held.extend([
            critx_wire::SealedArtifact {
                key: key.as_str(),
                bytes: &b,
            },
            critx_wire::SealedArtifact {
                key: ik.as_str(),
                bytes: &inventory,
            },
            critx_wire::SealedArtifact {
                key: ob.key.as_str(),
                bytes: &raw,
            },
        ]);
        let view = critx_protocol::ViewId::Attempt(key.clone());
        views.sets.insert(
            view.clone(),
            critx_wire::ArtifactSet::new(&held, limits.artifacts)
                .map_err(|_| critx_duroxide::Error::Invalid("readback binding"))?,
        );
        let record = critx_state::lifecycle::ValidatedRecord::read(
            critx_protocol::Run::FORMAT,
            view,
            &key,
            &views,
            &limits,
        )
        .map_err(|_| critx_duroxide::Error::Conflict)?;
        Ok(ActivityOutcome::Run {
            record,
            completed_at_ms: Some(completed.completed_at),
            artifacts: vec![(output, raw), (ArtifactBinding::record(&ir), inventory)],
        })
    }
    async fn reconcile_original(
        &self,
        c: &RunContext,
        activity: &str,
        fence: u64,
    ) -> critx_duroxide::Result<ActivityOutcome> {
        let h = self.host.upgrade().ok_or(critx_duroxide::Error::Denied)?;
        let r = native(h.retained(&c.plan.plan().attempt))?;
        let d = native(destination(&h.enrollment))?;
        let _lock = native(d.lock())?;
        let name = Self::completion_name(activity, r.decision.action);
        if let Ok(completed) = d.load::<Completed>(&name, 64 * 1024) {
            if completed.marker.fence <= fence {
                return self.outcome(c, completed);
            }
        }
        // No completion receipt: observation preserves the original admitted
        // identity and actual current target. Never rerun a missing checkpoint.
        let op = h
            .store
            .postgres()?
            .observe_operation(
                &c.plan.plan().attempt,
                &c.plan.binding().digest,
                &c.governance,
                &c.observe,
                native(now())?,
            )
            .await?;
        let original = op
            .activities
            .get(activity)
            .ok_or(critx_duroxide::Error::Conflict)?;
        let planned = c
            .plan
            .plan()
            .stages
            .iter()
            .find(|p| p.activity == activity)
            .ok_or(critx_duroxide::Error::Conflict)?;
        let raw = native(encoded(
            &serde_json::json!({"original":op,"current_target":native(read_optional(&d,"current"))?.as_deref().map(Digest::from_bytes),"reason":"completion receipt unavailable; no effect repetition"}),
        ))?;
        let source = binding(
            "release-unknown-readback",
            "critx-workflow.release-unknown/1",
            &raw,
        );
        use critx_state::ledger::effect::*;
        let observation = EffectObservation {
            format: FORMAT.into(),
            plan: c.plan.binding().clone(),
            attempt: c.plan.plan().attempt.clone(),
            check: planned.stage_id.clone(),
            activity: activity.into(),
            effect: planned.effect.clone(),
            definition: ArtifactBinding::catalog(&planned.definition),
            capability: c.plan.check(activity)?.definition().capability.clone(),
            delivery: original.delivery,
            admitted_fence: original.admitted_fence,
            current_fence: fence,
            atomic_deadline_ms: original
                .atomic_deadline_ms
                .ok_or(critx_duroxide::Error::Conflict)?,
            observer: c.observe.observation(EXECUTOR)?,
            observed_at_ms: native(now())?,
            mechanism: ObserverMechanism::Handler {
                capability: c.plan.check(activity)?.definition().capability.clone(),
            },
            evidence: EffectEvidence::Unknown {
                adapter: EffectAdapter::NativeTask {
                    task: format!("release-{activity}"),
                },
                reason: UncertaintyKind::NativeStateUnavailable,
            },
            sources: vec![source.clone()],
        };
        let bytes = encode(&observation)
            .map_err(|_| critx_duroxide::Error::Invalid("release uncertainty"))?;
        Ok(ActivityOutcome::Effect {
            binding: binding("release-unknown", FORMAT, &bytes),
            bytes,
            artifacts: vec![(source, raw)],
        })
    }
}
impl NativeActivity for Activity {
    fn implementation(&self) -> &ArtifactBinding {
        &self.implementation
    }
    fn evidence_requirements(
        &self,
        _: &CompiledCheck,
    ) -> critx_duroxide::Result<EvidenceRequirements> {
        Ok(EvidenceRequirements {
            maximum_object_bytes: 128 * 1024,
            maximum_total_bytes: 384 * 1024,
            maximum_objects: 4,
        })
    }
    fn run<'a>(
        &'a self,
        permit: StepPermit,
        _: &'a CompiledCheck,
        _: &'a duroxide::ActivityContext,
        _: EvidenceRequirements,
    ) -> NativeFuture<'a, ActivityOutcome> {
        Box::pin(async move {
            let h = self.host.upgrade().ok_or(critx_duroxide::Error::Denied)?;
            let c = critx_duroxide::NativeActivities::context(h.as_ref(), permit.attempt())?;
            h.store
                .postgres()?
                .observe_step(&permit, &c.governance, &c.read, native(now())?)
                .await?;
            c.plan.validate_authority(
                &c.governance,
                &c.execute,
                critx_state::ledger::Permission::Execute,
                native(now())?,
            )?;
            let r = native(h.retained(permit.attempt()))?;
            native(r.decision.validate(
                &r.candidate,
                &h.enrollment.destination_binding,
                native(now())?,
            ))?;
            let d = native(destination(&h.enrollment))?;
            let _lock = native(d.lock())?;
            let marker = Marker {
                attempt: permit.attempt().into(),
                plan: permit.plan().clone(),
                activity: permit.activity().into(),
                effect: permit.effect().into(),
                fence: permit.fence(),
                deadline: permit.deadline_ms(),
                candidate: native(r.candidate.digest())?,
                destination: h.enrollment.destination_binding.clone(),
            };
            if native(now())? >= permit.deadline_ms() {
                return Err(critx_duroxide::Error::Denied);
            }
            // Marker precedes any effect, and is never replaced on duplicate delivery.
            native(d.save(
                &format!("{}-{}-marker.json", permit.attempt(), permit.activity()),
                &marker,
                false,
            ))?;
            let candidate = &r.candidate.bytes;
            match permit.activity() {
                "stage" => native(d.save_bytes("staged", candidate, false))?,
                "promote" => {
                    if native(d.read("staged", MAX_CANDIDATE))? != *candidate
                        || !matches_target(
                            &native(read_optional(&d, "current"))?,
                            h.enrollment.baseline.as_deref(),
                        )
                    {
                        return Err(critx_duroxide::Error::Conflict);
                    }
                    native(
                        fs::rename(d.root.join("staged"), d.root.join("current"))
                            .map_err(|_| Error::Unresolved),
                    )?;
                    native(
                        File::open(&d.root)
                            .and_then(|f| f.sync_all())
                            .map_err(|_| Error::Unresolved),
                    )?;
                }
                "verify" => {}
                "rollback" => {
                    if !matches_target(&native(read_optional(&d, "current"))?, Some(candidate)) {
                        return Err(critx_duroxide::Error::Conflict);
                    }
                    match &h.enrollment.baseline {
                        Some(bytes) => native(d.save_bytes("current", bytes, true))?,
                        None => {
                            native(
                                fs::remove_file(d.root.join("current"))
                                    .map_err(|_| Error::Unresolved),
                            )?;
                            native(
                                File::open(&d.root)
                                    .and_then(|f| f.sync_all())
                                    .map_err(|_| Error::Unresolved),
                            )?;
                        }
                    }
                }
                _ => return Err(critx_duroxide::Error::Denied),
            }
            let name = if permit.activity() == "stage" {
                "staged"
            } else {
                "current"
            };
            let actual = native(read_optional(&d, name))?;
            let expected = if r.decision.action == ReleaseAction::Rollback {
                h.enrollment.baseline.as_deref()
            } else {
                Some(candidate.as_slice())
            };
            if !matches_target(&actual, expected) {
                return Err(critx_duroxide::Error::Conflict);
            }
            let completed = Completed {
                marker,
                completed_at: native(now())?,
                target: actual
                    .as_deref()
                    .map(|b| binding("selected-target", "application/octet-stream", b)),
            };
            native(d.save(
                &Self::completion_name(permit.activity(), r.decision.action),
                &completed,
                false,
            ))?;
            self.outcome(&c, completed)
        })
    }
    fn stop<'a>(
        &'a self,
        c: &'a RunContext,
        a: &'a str,
        f: u64,
    ) -> NativeFuture<'a, ActivityOutcome> {
        Box::pin(async move { self.reconcile_original(c, a, f).await })
    }
    fn reconcile<'a>(
        &'a self,
        c: &'a RunContext,
        a: &'a str,
        f: u64,
    ) -> NativeFuture<'a, ActivityOutcome> {
        Box::pin(async move { self.reconcile_original(c, a, f).await })
    }
}
