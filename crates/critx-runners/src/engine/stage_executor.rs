//! Execute and reconcile one explicitly identified catalog stage.
use crate::{
    Basis, Report, Result, RunOptions,
    basis::PlanBasis,
    catalog::{self, HOST, Suite},
    check::check_stage,
    dispatch::run_single,
    files::{binding, read},
    invalid, refusal,
};
use critx_protocol::{Outcome, Record, Run};
use critx_wire::{Bytes, Sha256Hex, canonical_json_bytes, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const MAX_RECEIPT: u64 = 16 * 1024;

/// The orchestrator pins its canonical intent, including the selected input revision.
/// Stages of the same suite attempt share frozen evidence and build products.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageAttemptId {
    pub intent_sha256: Sha256Hex,
    pub suite: String,
    pub stage: String,
    pub attempt: u32,
}

impl StageAttemptId {
    fn selection(&self) -> Result<Suite> {
        if self.attempt == 0 || self.suite.len() > 128 || self.stage.len() > 128 {
            return Err(invalid(
                "positive attempt and bounded suite and stage names required",
            ));
        }
        let suite = catalog::suite(&self.suite)?;
        if !suite.targets.iter().any(|target| target == HOST) || !suite.stages.contains(&self.stage)
        {
            return Err(invalid("stage outside the selected native cell"));
        }
        Ok(suite)
    }
    fn group(&self) -> Result<String> {
        Ok(sha256_hex(&canonical_json_bytes(&(
            "critx.runner.cell-attempt/1",
            HOST,
            &self.intent_sha256,
            &self.suite,
            self.attempt,
        ))?)
        .to_string())
    }
    fn work_id(&self) -> Result<String> {
        let group = self.group()?;
        Ok(format!(
            "stage-{}",
            group.get(..32).ok_or_else(|| invalid("attempt digest"))?
        ))
    }
    fn run_id(&self) -> Result<String> {
        Ok(format!(
            "{}-a{}-{}",
            self.work_id()?,
            self.attempt,
            self.stage
        ))
    }

    /// # Errors
    /// Refuses uninstalled stages and malformed attempt identities.
    pub fn digest(&self) -> Result<Sha256Hex> {
        self.selection()?;
        Ok(sha256_hex(&canonical_json_bytes(&(
            "critx.runner.stage-attempt/1",
            HOST,
            self,
        ))?))
    }
}

/// Compact bindings only. The original run and examination remain in the evidence directory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageReceipt {
    pub attempt: StageAttemptId,
    pub attempt_sha256: Sha256Hex,
    pub run: Bytes,
    pub examination: Bytes,
    pub outcome: Outcome,
    pub exit: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StageReconciliation {
    NotStarted,
    /// An admitted attempt has no complete receipt. Never launch it again on replay.
    HeldUnknown,
    Recorded(Box<StageReceipt>),
}

/// Private single-writer attempt directory. The caller chooses all retry identities.
#[derive(Clone, Debug)]
pub struct StageExecutor<'a> {
    options: RunOptions<'a>,
}

fn publish(root: &Path, key: &str, bytes: &[u8]) -> Result<()> {
    let mut pending = tempfile::NamedTempFile::new_in(root)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending
        .persist_noclobber(root.join(key))
        .map_err(|e| e.error)?;
    sync_directory(root)
}
fn sync_directory(root: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(root)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

impl<'a> StageExecutor<'a> {
    #[must_use]
    pub fn new(options: RunOptions<'a>) -> Self {
        Self { options }
    }

    fn root(&self, id: &StageAttemptId) -> Result<PathBuf> {
        Ok(self.options.output.join(id.group()?))
    }

    /// # Errors
    /// Refuses malformed identities or failed canonical encoding.
    pub fn evidence_root(&self, id: &StageAttemptId) -> Result<PathBuf> {
        id.selection()?;
        Ok(self.root(id)?.join("evidence"))
    }

    fn request(&self, id: &StageAttemptId) -> Result<Vec<u8>> {
        let o = &self.options;
        let basis = match o.basis {
            Basis::Workspace => json!("workspace"),
            Basis::Plan(plan) => json!({"plan":plan}),
            Basis::Context(context) => json!({"context":context}),
        };
        let request = json!({"id":id,"target":HOST,"basis":basis,"dispatch_basis":o.dispatch_basis,
            "observed_commits":o.observed_commits,"cells":o.cells,"changed":o.changed,"sink":o.sink.is_some(),
            "planless":o.planless.map(|p|(p.id,p.requirements,p.subjects)),
            "memory_bytes":o.memory_bytes,"deadline":(o.deadline.as_secs(),o.deadline.subsec_nanos())});
        canonical_json_bytes(&sha256_hex(&canonical_json_bytes(&request)?)).map_err(Into::into)
    }

    /// Inspect only retained bytes. Recheck the run and its closure without invoking a sink.
    ///
    /// # Errors
    /// Refuses conflicting requests, damaged records and changed examination results.
    pub fn reconcile_stage(&self, id: &StageAttemptId) -> Result<StageReconciliation> {
        let digest = id.digest()?;
        let dir = self.root(id)?.join(digest.as_str());
        if !dir.try_exists()? {
            return Ok(StageReconciliation::NotStarted);
        }
        if !dir.join("intent").try_exists()? {
            return Ok(StageReconciliation::HeldUnknown);
        }
        if read(&dir, "intent", MAX_RECEIPT)? != self.request(id)? {
            return Err(refusal(
                "stage_conflict",
                "intent",
                "/attempt",
                "Restore the original attempt inputs.",
            ));
        }
        if !dir.join("receipt").try_exists()? {
            return Ok(StageReconciliation::HeldUnknown);
        }
        let raw = read(&dir, "receipt", MAX_RECEIPT)?;
        let value = critx_wire::parse_bounded_json(&raw, self.options.limits.json)?;
        let receipt: StageReceipt =
            serde_json::from_value(value).map_err(|_syntax| invalid("stage receipt"))?;
        if canonical_json_bytes(&receipt)? != raw
            || receipt.attempt != *id
            || receipt.attempt_sha256 != id.digest()?
            || self.receipt(id, None)? != receipt
        {
            return Err(invalid("stage receipt or retained evidence differs"));
        }
        Ok(StageReconciliation::Recorded(Box::new(receipt)))
    }

    fn receipt(&self, id: &StageAttemptId, original: Option<&Report>) -> Result<StageReceipt> {
        let out = self.evidence_root(id)?;
        let rid = id.run_id()?;
        let key = format!("{rid}.json");
        let check_key = format!("{rid}-check.json");
        let limits = &self.options.limits;
        let raw = read(&out, &key, limits.json.max_bytes as u64)?;
        let check = read(&out, &check_key, limits.json.max_bytes as u64)?;
        let run_binding = binding(&key, &raw)?;
        let Record::Run(run) = critx_protocol::decode(Run::FORMAT, &raw, limits)? else {
            return Err(invalid("stage run"));
        };
        let cell = catalog::cell_id(&id.selection()?, HOST);
        if run.id != rid
            || run.stage_id.as_ref() != Some(&id.stage)
            || run.cell_id.as_ref() != Some(&cell)
            || run.target != HOST
        {
            return Err(invalid("run differs from stage attempt"));
        }
        let recorded = critx_wire::parse_bounded_json(&check, limits.json)?;
        let exit = if let Some(report) = original {
            let rows = report
                .detail
                .get("attempted_stages")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| invalid("stage result"))?;
            let [row] = rows.as_slice() else {
                return Err(invalid("expected one stage result"));
            };
            if row.get("run_binding") != Some(&json!(run_binding))
                || row.get("check") != recorded.get("detail")
            {
                return Err(invalid("stage publication differs from checked bytes"));
            }
            report.exit
        } else {
            let plan = PlanBasis::load(&self.options)?;
            let verified = check_stage(
                &out.join(&key),
                Some(&out),
                limits,
                plan.as_ref(),
                Some(&run_binding),
            )
            .unwrap_or_else(|error| Report {
                exit: 2,
                detail: json!({"error":error.diagnostic()}),
            });
            if recorded.get("detail") != Some(&verified.detail) {
                return Err(invalid("stage examination changed"));
            }
            verified.exit
        };
        if recorded.get("exit") != Some(&json!(exit)) {
            return Err(invalid("stage exit changed"));
        }
        Ok(StageReceipt {
            attempt: id.clone(),
            attempt_sha256: id.digest()?,
            run: run_binding,
            examination: binding(&check_key, &check)?,
            outcome: run.outcome,
            exit,
        })
    }

    fn prerequisite(&self, id: &StageAttemptId) -> Result<()> {
        let tool = catalog::tool(&id.stage)?;
        if let Some(members) = tool.members {
            let (stage, _) = members
                .split_once('/')
                .ok_or_else(|| invalid("invalid producer"))?;
            let producer = StageAttemptId {
                stage: stage.into(),
                ..id.clone()
            };
            if !matches!(self.reconcile_stage(&producer)?,StageReconciliation::Recorded(r) if r.exit==0 && r.outcome==Outcome::Completed)
            {
                return Err(invalid("missing passing producer in this attempt"));
            }
        }
        Ok(())
    }

    /// Execute one admitted stage or return its existing verified receipt.
    ///
    /// # Errors
    /// Refuses unresolved attempts, changed intent, failed admission or partial publication.
    pub fn execute_once(&self, id: &StageAttemptId) -> Result<StageReceipt> {
        match self.reconcile_stage(id)? {
            StageReconciliation::Recorded(r) => return Ok(*r),
            StageReconciliation::HeldUnknown => {
                return Err(refusal(
                    "stage_held_unknown",
                    "intent",
                    "/attempt",
                    "Reconcile the existing stage before scheduling a successor.",
                ));
            }
            StageReconciliation::NotStarted => {}
        }
        let suite = id.selection()?;
        if self
            .options
            .cells
            .is_some_and(|cells| !cells.contains(&catalog::cell_id(&suite, HOST)))
        {
            return Err(invalid("stage outside the frozen cells"));
        }
        let plan = PlanBasis::load(&self.options)?;
        if let Some(plan) = &plan {
            plan.admit(&self.options, &suite)?;
        }
        self.prerequisite(id)?;
        let root = self.root(id)?;
        let dir = root.join(id.digest()?.as_str());
        let request = self.request(id)?;
        fs::create_dir_all(&root)?;
        sync_directory(self.options.output)?;
        fs::create_dir(&dir)?;
        sync_directory(&root)?;
        publish(&dir, "intent", &request)?;
        let report = run_single(
            &suite,
            &self.options,
            plan.as_ref(),
            &id.stage,
            &id.work_id()?,
            id.attempt,
            &root,
        )?;
        let receipt = self.receipt(id, Some(&report))?;
        publish(&dir, "receipt", &canonical_json_bytes(&receipt)?)?;
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn attempt() -> StageAttemptId {
        StageAttemptId {
            suite: "json-keys".into(),
            stage: "json-keys".into(),
            intent_sha256: sha256_hex(b"inputs"),
            attempt: 1,
        }
    }

    #[test]
    fn one_launch_interrupted_then_reconciled_without_retry() -> Result<()> {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let tmp = tempfile::tempdir()?;
        let out = tmp.path().join("attempts");
        fs::write(tmp.path().join("subject.json"), b"{}")?;
        let mut opts = RunOptions::new(tmp.path(), &out);
        opts.launch = Some(|_| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            Err(io::ErrorKind::Interrupted.into())
        });
        let executor = StageExecutor::new(opts.clone());
        let id = attempt();
        assert_eq!(
            executor.reconcile_stage(&id)?,
            StageReconciliation::NotStarted
        );
        assert!(!out.exists());
        let receipt = executor.execute_once(&id)?;
        assert_eq!(receipt.outcome, Outcome::Blocked);
        assert_eq!(executor.execute_once(&id)?, receipt);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        assert!(canonical_json_bytes(&receipt)?.len() < 2048);
        opts.deadline = std::time::Duration::from_secs(2);
        assert!(StageExecutor::new(opts).execute_once(&id).is_err());
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn replay_refusal_when_tool_exits_without_report() -> Result<()> {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let tmp = tempfile::tempdir()?;
        let out = tmp.path().join("attempts");
        fs::write(tmp.path().join("subject.json"), b"{}")?;
        let mut opts = RunOptions::new(tmp.path(), &out);
        opts.launch = Some(|_| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            Ok(crate::Exit {
                termination: critx_protocol::Termination::Code(3),
                containment: "fixture".into(),
            })
        });
        let executor = StageExecutor::new(opts);
        let id = attempt();
        let receipt = executor.execute_once(&id)?;
        assert_eq!(receipt.exit, 2);
        assert_eq!(
            executor.reconcile_stage(&id)?,
            StageReconciliation::Recorded(Box::new(receipt.clone()))
        );
        assert_eq!(executor.execute_once(&id)?, receipt);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn replay_checks_exact_retained_bytes_and_never_blindly_restarts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let out = tmp.path().join("attempts");
        fs::write(tmp.path().join("subject.json"), b"{}")?;
        let mut opts = RunOptions::new(tmp.path(), &out);
        opts.launch = Some(|i| {
            fs::write(i.stdout, b"{\"findings\":[]}")?;
            Ok(crate::Exit {
                termination: critx_protocol::Termination::Code(0),
                containment: "fixture".into(),
            })
        });
        let id = attempt();
        let executor = StageExecutor::new(opts.clone());
        let receipt = executor.execute_once(&id)?;
        assert_eq!(receipt.exit, 0);
        assert_eq!(
            StageExecutor::new(opts).reconcile_stage(&id)?,
            StageReconciliation::Recorded(Box::new(receipt.clone()))
        );
        fs::write(
            executor.evidence_root(&id)?.join(receipt.run.key.as_str()),
            b"{}",
        )?;
        assert!(executor.reconcile_stage(&id).is_err());
        let next = StageAttemptId {
            attempt: 2,
            ..id.clone()
        };
        assert_ne!(id.digest()?, next.digest()?);
        let dir = executor.root(&next)?.join(next.digest()?.as_str());
        fs::create_dir_all(&dir)?;
        publish(&dir, "intent", &executor.request(&next)?)?;
        assert_eq!(
            executor.reconcile_stage(&next)?,
            StageReconciliation::HeldUnknown
        );
        assert!(executor.execute_once(&next).is_err());
        let invalid = StageAttemptId {
            stage: "discover".into(),
            ..id
        };
        assert!(executor.execute_once(&invalid).is_err());
        Ok(())
    }
}
