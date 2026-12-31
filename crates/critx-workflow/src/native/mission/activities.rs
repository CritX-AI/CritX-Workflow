//! Only local registrations resolve intent digests to paths or commands.
use super::{Custody, LIMIT, decode, read};
use critx_duroxide::{
    Error, NativeFuture, Result,
    engineering::{
        ArtifactReceipt, Attempt, DelegateAttempt, EngineeringActivities, Stage, StageReceipt,
        Verdict,
    },
};
use critx_runners::{
    HOST, RunOptions,
    engine::{StageAttemptId, StageExecutor, StageReceipt as RunnerReceipt, StageReconciliation},
};
use critx_wire::{Digest, Sha256Hex};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::process::Command;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    #[serde(skip)]
    private: PathBuf,
    verification: Option<Verification>,
    delegation: Option<Delegation>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    context: Option<Context>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Verification {
    workspace: PathBuf,
    output: PathBuf,
    source: Digest,
    suites: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    worktree: PathBuf,
    brief: PathBuf,
    config: PathBuf,
    role: String,
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    args: Vec<String>,
    boundary: Digest,
    capacity: u64,
    capture: Digest,
    #[serde(skip)]
    chunks: std::sync::Mutex<std::collections::BTreeMap<Digest, Vec<u8>>>,
}

pub(super) fn open(
    path: Option<&Path>,
    private: &Path,
) -> super::Result<Arc<dyn EngineeringActivities>> {
    let mut registry: Registry = match path {
        Some(p) => decode(&read(p)?, LIMIT)?,
        None => Registry::default(),
    };
    registry.private = private.into();
    Ok(Arc::new(registry))
}
fn hex(d: &Digest) -> &str {
    d.as_str().trim_start_matches("sha256:")
}
fn digest(raw: &str) -> Option<Digest> {
    Digest::parse(&format!("sha256:{raw}")).ok()
}
// Only the enrolled worker supplies the paths. Keep them beside the private
// journal so reconciliation can re-examine an attempt after worker shutdown.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    workspace: PathBuf,
    output: PathBuf,
    id: StageAttemptId,
    source: Digest,
    stage: Digest,
    campaign: Digest,
    fence: Digest,
}

fn name(fence: &Digest) -> String {
    format!("stage-{}.json", hex(fence))
}

type ActivityResult<T> = std::result::Result<T, Box<Error>>;

fn live_source(workspace: &Path) -> ActivityResult<Digest> {
    let root = crate::RepositoryRoot::open_absolute(workspace).map_err(|_e| Error::Denied)?;
    let snapshot = crate::repo_graph::snapshot::working(&root, &[])
        .and_then(|s| s.digest())
        .map_err(|_e| Error::Invalid("source_drift"))?;
    let providers =
        crate::verify::providers(root.canonical_path()).ok_or(Error::Invalid("source_drift"))?;
    Ok(crate::verify::mission_source(snapshot.as_str(), &providers))
}

impl Registration {
    fn compact(&self, receipt: RunnerReceipt) -> ActivityResult<StageReceipt> {
        if receipt.attempt != self.id
            || receipt.attempt_sha256 != self.id.digest().map_err(|_e| Error::Conflict)?
        {
            return Err(Error::Conflict.into());
        }
        let artifacts = [receipt.run, receipt.examination]
            .into_iter()
            .map(|b| {
                Some(ArtifactReceipt {
                    sha256: digest(b.sha256.as_str())?,
                    bytes: b.byte_len,
                })
            })
            .collect::<Option<_>>()
            .ok_or(Error::Conflict)?;
        Ok(StageReceipt {
            campaign: self.campaign.clone(),
            fence: self.fence.clone(),
            source: self.source.clone(),
            stage: self.stage.clone(),
            attempt_sha256: receipt.attempt_sha256,
            verdict: match receipt.exit {
                0 if receipt.outcome == critx_protocol::Outcome::Completed => Verdict::Passed,
                1 => Verdict::TestFailed,
                _ => Verdict::Refused,
            },
            artifacts,
        })
    }
}

pub(super) fn reopen(
    private: &Path,
    fence: &Digest,
) -> super::Result<(StageReceipt, Box<RunnerReceipt>)> {
    let record: Registration = Custody::open(private, false)?.load(&name(fence), LIMIT)?;
    if record.fence != *fence {
        return Err(Error::Conflict.into());
    }
    let executor = StageExecutor::new(RunOptions::new(&record.workspace, &record.output));
    let StageReconciliation::Recorded(receipt) = executor.reconcile_stage(&record.id)? else {
        return Err(Error::Unknown.into());
    };
    Ok((record.compact((*receipt).clone())?, receipt))
}

impl EngineeringActivities for Registry {
    fn execute_once<'a>(&'a self, a: &'a Attempt, s: &'a Stage) -> NativeFuture<'a, StageReceipt> {
        Box::pin(async move {
            let v = self.verification.as_ref().ok_or(Error::Denied)?;
            if s.target != HOST || !v.suites.contains(&s.suite) || v.source != s.source {
                return Err(Error::Denied);
            }
            let private = self.private.clone();
            let record = Registration {
                workspace: std::path::absolute(&v.workspace).map_err(|_e| Error::Denied)?,
                output: std::path::absolute(&v.output).map_err(|_e| Error::Denied)?,
                id: s
                    .runner_attempt(&a.campaign, a.stage_key.as_deref().ok_or(Error::Conflict)?)?,
                source: s.source.clone(),
                stage: a.job.clone(),
                campaign: a.campaign.clone(),
                fence: a.fence.clone(),
            };
            tokio::task::spawn_blocking(move || {
                if live_source(&record.workspace)? != record.source {
                    return Err(Error::Invalid("source_drift").into());
                }
                Custody::open(&private, false)
                    .and_then(|store| store.save(&name(&record.fence), &record, false))
                    .map_err(|_e| Error::Storage)?;
                let config = record.workspace.join("ci/cargo-siblings.toml");
                let mut options = RunOptions::new(&record.workspace, &record.output);
                if config.is_file() {
                    options.cargo_config = Some(&config);
                }
                let receipt = StageExecutor::new(options)
                    .execute_once(&record.id)
                    .map_err(|_e| Error::Unknown)?;
                record.compact(receipt)
            })
            .await
            .map_err(|_e| Error::Unknown)?
            .map_err(|error| *error)
        })
    }
    fn delegate(&self, _a: &Attempt, task: &DelegateAttempt) -> Result<(PathBuf, Command)> {
        let d = self.delegation.as_ref().ok_or(Error::Denied)?;
        if !d.brief.is_absolute()
            || !d.config.is_absolute()
            || !d.worktree.is_absolute()
            || Digest::from_bytes(&read(&d.brief).map_err(|_e| Error::Denied)?) != task.brief
        {
            return Err(Error::Denied);
        }
        let mut cmd = Command::new(std::env::current_exe().map_err(|_e| Error::Denied)?);
        cmd.arg("delegate")
            .arg("--config")
            .arg(&d.config)
            .arg("run")
            .arg(&d.role)
            .arg("--brief")
            .arg(&d.brief)
            .arg("--cwd")
            .arg(&d.worktree)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok((d.worktree.clone(), cmd))
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn manifest<'a>(&'a self, capture: &'a Digest) -> NativeFuture<'a, Vec<Digest>> {
        Box::pin(async move {
            let (ctx, service, original) = self.archive(capture).ok_or(Error::Denied)?;
            let raw = service
                .archive
                .authenticated_bytes(&original)
                .map_err(|_e| Error::Conflict)?;
            let mut chunks = ctx.chunks.lock().map_err(|_e| Error::Storage)?;
            Ok(raw
                .chunks(critx_context::CHUNK_BYTES)
                .map(|part| {
                    let key = Digest::from_bytes(part);
                    chunks.entry(key.clone()).or_insert_with(|| part.to_vec());
                    key
                })
                .collect())
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn chunk<'a>(&'a self, key: &'a Digest) -> NativeFuture<'a, Vec<u8>> {
        Box::pin(async move {
            self.context
                .as_ref()
                .ok_or(Error::Denied)?
                .chunks
                .lock()
                .map_err(|_e| Error::Storage)?
                .get(key)
                .cloned()
                .ok_or(Error::Conflict)
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn project<'a>(&'a self, a: &'a Attempt, boundary: &'a Digest) -> NativeFuture<'a, Digest> {
        Box::pin(async move {
            let (ctx, mut service, original) = self.archive(&a.capture).ok_or(Error::Denied)?;
            if &ctx.boundary != boundary {
                return Err(Error::Denied);
            }
            let id = critx_context::project_latched(
                &mut service.archive,
                &original,
                None,
                ctx.capacity,
                0,
                critx_context::PrefixTelemetry::default(),
            )
            .and_then(|p| p.receipt.id())
            .map_err(|_e| Error::Conflict)?;
            digest(&id).ok_or(Error::Conflict)
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn summarize<'a>(
        &'a self,
        a: &'a Attempt,
        tier: u8,
        _source: &'a Digest,
    ) -> NativeFuture<'a, Digest> {
        Box::pin(async move {
            let (_, mut service, original) = self.archive(&a.capture).ok_or(Error::Denied)?;
            let id =
                extract(&mut service.archive, &original, tier).map_err(|_e| Error::Conflict)?;
            digest(&id).ok_or(Error::Conflict)
        })
    }
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Registry {
    fn archive(
        &self,
        key: &Digest,
    ) -> Option<(
        &Context,
        crate::memory::MemoryService,
        critx_context::CaptureRef,
    )> {
        let ctx = self.context.as_ref()?;
        if &ctx.capture != key {
            return None;
        }
        let args = std::iter::once("mission".into()).chain(ctx.args.iter().map(Into::into));
        let service = crate::memory::open_service(args).ok()?;
        let capture = service.archive.resolve(hex(key)).ok()?;
        Some((ctx, service, capture))
    }
}

// Extract bounded, verbatim previews. Each parent keeps both source ranges.
// The durable summary receipt names the graph and its prior activity receipt.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn extract<S: critx_context::Storage>(
    archive: &mut critx_context::Archive<S>,
    capture: &critx_context::CaptureRef,
    tier: u8,
) -> critx_context::Result<String> {
    use critx_context::{
        Error as ContextError, SummaryDag, SummaryNode,
        summary_dag::{KeepRecord, SourceSpan, SummaryTier},
    };
    let count = match tier {
        1 => 1,
        2 => 2,
        3 => 4,
        _ => return Err(ContextError::Integrity),
    };
    if capture.messages < count {
        return Err(ContextError::Capture);
    }
    let mut dag = SummaryDag::default();
    let raw = archive.authenticated_bytes(capture)?;
    let rule =
        Sha256Hex::from_bytes(b"critx.extract/1: equal message intervals, first 256 characters")
            .to_string();
    let mut level = Vec::new();
    for i in 0..count {
        let span = SourceSpan::messages(
            archive,
            capture,
            i * capture.messages / count..(i + 1) * capture.messages / count,
        )?;
        let bytes = raw
            .get(span.raw_byte_offsets.clone())
            .ok_or(ContextError::Integrity)?;
        let text: String = std::str::from_utf8(bytes)
            .map_err(|_e| ContextError::Integrity)?
            .chars()
            .take(256)
            .collect();
        let node = SummaryNode::leaf(
            vec![span],
            rule.clone(),
            "critx.extract/1".into(),
            KeepRecord::default(),
            text,
        );
        level.push(dag.insert(node)?);
    }
    for kind in [SummaryTier::Tier2, SummaryTier::Tier3] {
        if level.len() == 1 {
            break;
        }
        let mut next = Vec::new();
        for pair in level.as_chunks::<2>().0 {
            let texts = pair
                .iter()
                .map(|id| {
                    dag.nodes
                        .get(id)
                        .map(|n| n.summary.as_str())
                        .ok_or(ContextError::Missing)
                })
                .collect::<critx_context::Result<Vec<_>>>()?;
            let parent = dag.parent(
                kind,
                pair.to_vec(),
                rule.clone(),
                "critx.extract/1".into(),
                KeepRecord::default(),
                texts.join("\n"),
            )?;
            next.push(dag.insert(parent)?);
        }
        level = next;
    }
    dag.save(archive)
}

#[cfg(test)]
#[tokio::test]
async fn queued_stage_rechecks_source_and_reopens_only_the_registered_receipt() -> super::Result<()>
{
    use std::fs;
    let private = crate::native::release::private_tempdir()?;
    let workspace = private.path().join("workspace");
    fs::create_dir(&workspace)?;
    let subject = workspace.join("subject.json");
    fs::write(&subject, "{}")?;
    let source = live_source(&workspace)?;
    let suite = "json-keys".to_owned();
    let output = private.path().join("runs");
    let registry = Registry {
        private: private.path().to_owned(),
        verification: Some(Verification {
            workspace: workspace.clone(),
            output: output.clone(),
            source: source.clone(),
            suites: BTreeSet::from([suite.clone()]),
        }),
        ..Registry::default()
    };
    let stage = Stage {
        suite: suite.clone(),
        target: HOST.into(),
        source: source.clone(),
        needs: BTreeSet::new(),
    };
    let queued = Attempt {
        stage_key: Some(suite),
        campaign: Digest::from_bytes(b"campaign"),
        fence: Digest::from_bytes(b"fence"),
        job: Digest::from_bytes(b"job"),
        worktree: source.clone(),
        capture: Digest::from_bytes(b"capture"),
        projection: Digest::from_bytes(b"projection"),
        steering: None,
        correlation: "fixture".into(),
        started_ms: 1,
    };
    fs::write(&subject, r#"{"edited":true}"#)?;
    assert!(matches!(
        registry.execute_once(&queued, &stage).await,
        Err(Error::Invalid("source_drift"))
    ));
    assert!(!output.exists());
    fs::write(&subject, "{}")?;
    let observed = registry.execute_once(&queued, &stage).await?;
    assert_eq!(observed.source, source);
    assert_eq!(observed.verdict, Verdict::Passed);
    let (recovered, original) = reopen(private.path(), &queued.fence)?;
    assert_eq!(recovered, observed);
    let executor = StageExecutor::new(RunOptions::new(&workspace, &output));
    fs::write(
        executor
            .evidence_root(&original.attempt)?
            .join(original.examination.key.as_str()),
        "{}",
    )?;
    assert!(reopen(private.path(), &queued.fence).is_err());
    Ok(())
}
