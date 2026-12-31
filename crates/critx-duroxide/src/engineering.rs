//! Replay uses compact plans and recorded receipts. The native registry resolves
//! commands, immutable sources and archive objects outside orchestration code.
use crate::{Error, NativeFuture, Result};
use critx_wire::{Digest, canonical_json_bytes};
use duroxide::OrchestrationContext;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

pub const VERIFY: &str = "critx.duroxide.verify-campaign/1";
pub const DELEGATE: &str = "critx.duroxide.delegated-work/1";
pub const COMPACT: &str = "critx.duroxide.context-compact/1";
pub const SUMMARY: &str = "critx.context.summary-dag/1";
pub(crate) const EXECUTE: &str = "critx.duroxide.execute-once/1";
const MAX_JOBS: usize = 256;

pub(crate) fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    canonical_json_bytes(v).map_err(|_e| Error::Invalid("canonical engineering record"))
}
pub(crate) fn digest<T: Serialize>(v: &T) -> Result<Digest> {
    Ok(Digest::from_bytes(&encode(v)?))
}
pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let json = critx_wire::parse_bounded_json(bytes, critx_state::runtime::limits())
        .map_err(|_e| Error::Invalid("bounded engineering record"))?;
    Ok(serde_json::from_value(json)?)
}
pub(crate) fn id(s: &str) -> Result<()> {
    critx_state::runtime::id(s).map_err(|_e| Error::Invalid("engineering identifier"))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReceipt {
    pub sha256: Digest,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    TestFailed,
    Refused,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StageReceipt {
    pub campaign: Digest,
    pub fence: Digest,
    pub stage: Digest,
    pub source: Digest,
    pub attempt_sha256: critx_wire::Sha256Hex,
    pub verdict: Verdict,
    pub artifacts: Vec<ArtifactReceipt>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub suite: String,
    pub target: String,
    pub source: Digest,
    pub needs: BTreeSet<String>,
}
impl Stage {
    /// The reserved attempt is shared by the stages of this catalog cell.
    ///
    /// # Errors
    /// Refuses a malformed campaign identity or an uninstalled native stage.
    pub fn runner_attempt(
        &self,
        campaign: &Digest,
        key: &str,
    ) -> Result<critx_runners::engine::StageAttemptId> {
        let id = critx_runners::engine::StageAttemptId {
            suite: self.suite.clone(),
            stage: key.into(),
            attempt: 1,
            intent_sha256: critx_wire::Sha256Hex::parse(
                campaign.as_str().trim_start_matches("sha256:"),
            )
            .map_err(|_e| Error::Conflict)?,
        };
        id.digest().map_err(|_e| Error::Denied)?;
        Ok(id)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegateAttempt {
    pub brief: Digest,
    pub timeout_ms: u64,
}
/// A native reconciliation observation about a delegation. It carries no
/// build or verification credit.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegateReceipt {
    pub fence: Digest,
    pub observation: Digest,
    pub finished: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextCompact {
    pub boundary: Digest,
    pub tiers: u8,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionReceipt {
    pub capture: Digest,
    pub boundary: Digest,
    pub projection: Digest,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryNode {
    pub format: String,
    pub capture: Digest,
    pub tier: u8,
    pub source: Digest,
    pub summary: Digest,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum MissionStep {
    VerifyCampaign(BTreeMap<String, Stage>),
    DelegatedWork(DelegateAttempt),
    ContextCompact(ContextCompact),
    Wait {
        key: Digest,
        revision: u64,
        until_ms: Option<u64>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MissionIntent {
    pub capture: Digest,
    pub projection: Digest,
    pub worktree: Digest,
    pub steps: Vec<MissionStep>,
    pub parent_checkpoint: Option<Digest>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCheckpoint {
    pub instance: String,
    pub mission: Digest,
    pub next: usize,
    pub capture: Digest,
    pub projection: Digest,
    pub worktree: Digest,
    pub previous: Option<Digest>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Job {
    Stage { key: String, stage: Stage },
    Delegate(DelegateAttempt),
    VerifyArchive,
    Project(Digest),
    Summarize(u8),
}
impl MissionIntent {
    pub(crate) fn validate(&self) -> Result<crate::budget::Reservation> {
        if self.steps.is_empty() || self.steps.len() > 64 {
            return Err(Error::Capacity("mission requires 1..64 steps"));
        }
        let mut jobs = 0usize;
        let mut gates = BTreeSet::new();
        for step in &self.steps {
            if let MissionStep::Wait {
                key,
                revision,
                until_ms,
            } = step
                && (!gates.insert((key, revision))
                    || i64::try_from(*revision).is_err()
                    || until_ms.is_some_and(|ms| ms > 253_402_300_799_999))
            {
                return Err(Error::Invalid("duplicate or invalid governance revision"));
            }
            jobs += step.jobs()?.len();
            if jobs > MAX_JOBS {
                return Err(Error::Capacity("mission exceeds 256 single attempts"));
            }
        }
        let size = encode(self)?.len();
        if size > 256 * 1024 {
            return Err(Error::Capacity("mission intent exceeds 256 KiB"));
        }
        // A job and each checkpoint can publish one 64 KiB receipt. Reserve
        // a projection per compact step, and both park and resume decisions.
        let steps = self.steps.len() as u64;
        let projections = self
            .steps
            .iter()
            .filter(|s| matches!(s, MissionStep::ContextCompact(_)))
            .count() as u64;
        let records = jobs as u64 + projections + 3 * (steps + 1);
        // Claim, hold and settlement per job, boundary, wake and steer per
        // step, plus admission, start, cancellation and terminal observations.
        let events = 3 * jobs as u64 + 3 * steps + 5;
        Ok(crate::budget::Reservation {
            bytes: records * (64 * 1024 + 256) + events * 256 + 256,
            receipts: records + events,
            ..Default::default()
        })
    }
}
impl MissionStep {
    pub(crate) fn jobs(&self) -> Result<Vec<Job>> {
        match self {
            Self::VerifyCampaign(stages) => {
                if stages.is_empty() || stages.len() > MAX_JOBS {
                    return Err(Error::Capacity("campaign stage count"));
                }
                for (key, stage) in stages {
                    id(key)?;
                    id(&stage.suite)?;
                    id(&stage.target)?;
                    if stage.needs.len() > MAX_JOBS
                        || !stage.needs.iter().all(|n| stages.contains_key(n))
                    {
                        return Err(Error::Invalid("missing prerequisite"));
                    }
                }
                let mut ordered = Vec::new();
                let mut done = BTreeSet::new();
                while done.len() < stages.len() {
                    let (key, stage) = stages
                        .iter()
                        .find(|(k, v)| !done.contains(*k) && v.needs.is_subset(&done))
                        .ok_or(Error::Invalid("campaign dependency cycle"))?;
                    ordered.push(Job::Stage {
                        key: key.clone(),
                        stage: stage.clone(),
                    });
                    done.insert(key.clone());
                }
                Ok(ordered)
            }
            Self::DelegatedWork(a) if (1..=86_400_000).contains(&a.timeout_ms) => {
                Ok(vec![Job::Delegate(a.clone())])
            }
            Self::ContextCompact(c) if (1..=3).contains(&c.tiers) => {
                let mut jobs = vec![Job::VerifyArchive, Job::Project(c.boundary.clone())];
                jobs.extend((1..=c.tiers).map(Job::Summarize));
                Ok(jobs)
            }
            Self::Wait { .. } => Ok(vec![]),
            _ => Err(Error::Invalid("delegate duration or compaction tiers")),
        }
    }
    pub(crate) fn name(&self) -> Result<&'static str> {
        match self {
            Self::VerifyCampaign(_) => Ok(VERIFY),
            Self::DelegatedWork(_) => Ok(DELEGATE),
            Self::ContextCompact(_) => Ok(COMPACT),
            Self::Wait { .. } => Err(Error::Conflict),
        }
    }
}

/// Native adapters resolve only trusted registrations. Keep stdout, stderr,
/// transcripts, projection bodies and summaries in the external archive.
pub trait EngineeringActivities: Send + Sync {
    fn execute_once<'a>(
        &'a self,
        _attempt: &'a Attempt,
        _stage: &'a Stage,
    ) -> NativeFuture<'a, StageReceipt> {
        Box::pin(async { Err(Error::Denied) })
    }
    /// Resolve the linked worktree and a host-owned command.
    /// # Errors
    /// Refuse any unknown brief, worktree or command policy.
    #[cfg(unix)]
    fn delegate(
        &self,
        _attempt: &Attempt,
        _task: &DelegateAttempt,
    ) -> Result<(std::path::PathBuf, tokio::process::Command)> {
        Err(Error::Denied)
    }
    /// Resolve ordered chunk digests from the verified capture manifest.
    fn manifest<'a>(&'a self, _capture: &'a Digest) -> NativeFuture<'a, Vec<Digest>> {
        Box::pin(async { Err(Error::Denied) })
    }
    fn chunk<'a>(&'a self, _digest: &'a Digest) -> NativeFuture<'a, Vec<u8>> {
        Box::pin(async { Err(Error::Denied) })
    }
    fn project<'a>(
        &'a self,
        _attempt: &'a Attempt,
        _boundary: &'a Digest,
    ) -> NativeFuture<'a, Digest> {
        Box::pin(async { Err(Error::Denied) })
    }
    fn summarize<'a>(
        &'a self,
        _attempt: &'a Attempt,
        _tier: u8,
        _source: &'a Digest,
    ) -> NativeFuture<'a, Digest> {
        Box::pin(async { Err(Error::Denied) })
    }
    fn train(&self) -> Option<&dyn crate::round::NativeActivities> {
        None
    }
}
#[derive(Debug)]
pub struct Attempt {
    /// Stage name and shared campaign identity for a single catalog cell.
    pub stage_key: Option<String>,
    pub campaign: Digest,
    pub fence: Digest,
    pub job: Digest,
    pub worktree: Digest,
    pub capture: Digest,
    pub projection: Digest,
    pub steering: Option<Digest>,
    pub correlation: String,
    pub started_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Child {
    pub root: String,
    pub name: String,
    pub position: usize,
    pub jobs: Vec<Digest>,
    pub steering: Option<Digest>,
}
impl Child {
    pub(crate) fn instance(&self) -> String {
        format!("{}-step-{}", self.root, self.position)
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delivery {
    pub root: String,
    pub position: usize,
    pub index: usize,
    pub job: Digest,
    pub prior: Option<Digest>,
    pub correlation: String,
    pub started_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    pub verdict: Verdict,
    pub receipt: Digest,
}
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Observation {
    Settled(Outcome),
    Held(Digest),
}

pub(crate) fn wire<T: Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_string(v).map_err(|e| e.to_string())
}
pub(crate) fn read<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    if raw.len() > 64 * 1024 {
        return Err("engineering message exceeds 64 KiB".into());
    }
    decode(raw.as_bytes()).map_err(|e| e.to_string())
}
/// All nondeterminism crosses a recorded Duroxide activity boundary.
pub(crate) async fn child(ctx: OrchestrationContext, input: String) -> Result<String, String> {
    let child: Child = read(&input)?;
    if child.name != ctx.orchestration_name()
        || child.instance() != ctx.instance_id()
        || child.jobs.is_empty()
        || child.jobs.len() > MAX_JOBS
    {
        return Err("child binding".into());
    }
    let mut prior = None;
    let count = child.jobs.len();
    for (index, job) in child.jobs.into_iter().enumerate() {
        let correlation = ctx.new_guid().await?;
        let started_ms = u64::try_from(
            ctx.utc_now()
                .await?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_millis(),
        )
        .map_err(|e| e.to_string())?;
        let request = wire(&Delivery {
            root: child.root.clone(),
            position: child.position,
            index,
            job,
            prior,
            correlation,
            started_ms,
        })?;
        let observed: Observation = read(&ctx.schedule_activity(EXECUTE, request).await?)?;
        let outcome = match observed {
            Observation::Settled(result) => result,
            Observation::Held(fence) => read(&ctx.dequeue_event(fence.as_str()).await)?,
        };
        if outcome.verdict != Verdict::Passed || index + 1 == count {
            return wire(&outcome);
        }
        prior = Some(outcome.receipt);
    }
    Err("empty engineering step".into())
}
