//! Project the original round at exactly one journal sequence. Implements: DD-06.
use super::{
    Attempt, AttemptState, Cell, ExecutionState, ObservationState, ReadError, ReadResult, Round,
    StageView,
};
use critx_duroxide::OpenProvider;
use critx_state::governance::{Capability, Governance};
use critx_wire::Digest;
use std::collections::BTreeSet;
/// Round identity comes from the host's frozen operation membership, not a plan digest alone.
#[derive(Debug)]
pub struct RoundScope<'a> {
    pub id: &'a str,
    pub plan: &'a Digest,
    pub required: &'a [critx_protocol::Cell],
    pub operations: &'a BTreeSet<String>,
}
pub async fn capture(
    provider: &OpenProvider,
    scope: RoundScope<'_>,
    g: &Governance,
    observe: &Capability,
    now_ms: u64,
) -> ReadResult<Round> {
    let captured = provider
        .capture_plan(scope.plan, g, observe, now_ms)
        .await
        .map_err(|_| ReadError::Unavailable)?;
    project(
        scope,
        captured.operations.into_values(),
        captured.journal_sequence,
        now_ms,
    )
}
/// The reader's clock, used only to say when a capture was taken.
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Read one release round through one journal capture, and project it. `access` carries an
/// Observe capability for the whole ledger; nothing here can write. A round the history does not
/// hold is shown as missing, never as an empty round. Take this capture before the round's
/// checks, and add them with [`attach`].
///
/// # Errors
/// `Unavailable` when the provider cannot be read, refuses the capability, or its history does
/// not replay.
pub async fn release(
    provider: &OpenProvider,
    round: &str,
    access: critx_duroxide::round::Access<'_>,
) -> ReadResult<Round> {
    let mut view = match provider.capture_round(round, None, access).await {
        Ok(capture) => super::release::view(&capture),
        Err(critx_duroxide::Error::RoundMissing) => super::release::missing(round),
        Err(_unavailable) => return Err(ReadError::Unavailable),
    };
    view.captured_at = Some(super::release::utc(wall_ms()));
    Ok(Round {
        id: round.into(),
        plan: String::new(),
        sequence: view.sequence,
        cells: vec![],
        release: Some(Box::new(view)),
    })
}

/// Add a release round's checks, captured from the execution ledger after the round's journal,
/// as a separate capture with that ledger's `sequence` and the time it was read.
pub fn attach(round: &mut Round, checks: Round) {
    let results: Vec<super::release::CheckResult> = checks.cells.iter().map(check).collect();
    if let Some(v) = round.release.as_deref_mut() {
        super::release::attach_checks(v, &results, checks.sequence, wall_ms());
    }
    round.cells = checks.cells;
}

/// What the execution ledger shows for one frozen check: its latest attempt.
fn check(c: &Cell) -> super::release::CheckResult {
    use super::release::CheckOutcome;
    super::release::CheckResult {
        target: c.target.clone(),
        outcome: match c.attempts.last().map(|a| a.state) {
            None => CheckOutcome::NotRun,
            Some(AttemptState::Succeeded) => CheckOutcome::Completed,
            Some(AttemptState::Failed) => CheckOutcome::Failed,
            Some(_) => CheckOutcome::Unsettled,
        },
    }
}

fn project(
    scope: RoundScope<'_>,
    operations: impl IntoIterator<Item = critx_state::ledger::OperationRecord>,
    sequence: u64,
    now_ms: u64,
) -> ReadResult<Round> {
    let mut cells = scope
        .required
        .iter()
        .map(|c| Cell {
            id: c.id.clone(),
            suite: c.suite.clone(),
            target: c.target.clone(),
            features: c.features.clone(),
            attempts: vec![],
            collection: ObservationState::NotObserved,
            cleanup: ObservationState::NotObserved,
            reason: Some("No admitted attempt in this capture".into()),
        })
        .collect::<Vec<_>>();
    let mut ops = operations
        .into_iter()
        .filter(|op| scope.operations.contains(&op.operation_id))
        .collect::<Vec<_>>();
    ops.sort_by(|a, b| (a.admitted_at_ms, &a.attempt).cmp(&(b.admitted_at_ms, &b.attempt)));
    for op in ops {
        use critx_state::runtime::{ExecutionState as State, ReconciliationState as Rec};
        let mut grouped = std::collections::BTreeMap::<String, Vec<StageView>>::new();
        for (stage, a) in op.activities {
            let c = cells
                .iter()
                .find(|c| c.id == a.cell_id)
                .ok_or(ReadError::NotListed)?;
            if c.target != a.target || c.features != a.selection.features {
                return Err(ReadError::Unavailable);
            }
            let reason = if a.state == State::Failed {
                Some("Stage failed")
            } else if matches!(
                a.reconciliation,
                Rec::Required | Rec::Unknown | Rec::InProgress
            ) {
                Some("Reconciliation pending")
            } else if !a.state.terminal() && a.admitted_fence > 0 && a.admitted_fence != a.fence {
                Some("Fence superseded")
            } else if !a.state.terminal() && a.lease_expires_at_ms.is_some_and(|t| t <= now_ms) {
                Some("Lease expired")
            } else if a.state == State::Unknown {
                Some("Stage outcome unknown")
            } else {
                None
            };
            grouped.entry(a.cell_id).or_default().push(StageView {
                activity: stage,
                check: a.check,
                state: a.state,
                fence: a.fence,
                lease_until: a.lease_expires_at_ms,
                stop_observed: a.stop_observed,
                reconciliation: a.reconciliation,
                result: a.result.map(|b| b.digest.to_string()),
                evidence: a.last_observation.map(|b| b.digest.to_string()),
                reason: reason.map(str::to_owned),
            });
        }
        for (id, stages) in grouped {
            let c = cells
                .iter_mut()
                .find(|c| c.id == id)
                .ok_or(ReadError::NotListed)?;
            let (state, reason) = attempt_state(&stages);
            c.reason = reason;
            c.attempts.push(Attempt {
                id: op.attempt.clone(),
                state,
                stages,
                cancellation_requested: op.cancellation_latched,
            });
        }
    }
    Ok(Round {
        id: scope.id.into(),
        plan: scope.plan.to_string(),
        sequence,
        cells,
        release: None,
    })
}

fn attempt_state(stages: &[StageView]) -> (AttemptState, Option<String>) {
    if let Some(s) = stages.iter().find(|s| s.state == ExecutionState::Failed) {
        return (AttemptState::Failed, Some(format!("{} failed", s.activity)));
    }
    if let Some(s) = stages
        .iter()
        .find(|s| s.reason.is_some() || s.state == ExecutionState::Unknown)
    {
        return (AttemptState::Uncertain, s.reason.clone());
    }
    if stages.iter().any(|s| !s.state.terminal()) {
        return (AttemptState::Running, None);
    }
    if stages.iter().any(|s| s.state == ExecutionState::Cancelled) {
        return (AttemptState::Cancelled, Some("Stage cancelled".into()));
    }
    if stages.iter().any(|s| s.state == ExecutionState::Skipped) {
        return (AttemptState::Skipped, Some("Stage not executed".into()));
    }
    if stages.is_empty() {
        (AttemptState::Running, None)
    } else {
        (AttemptState::Succeeded, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use critx_state::{
        ledger::LedgerSnapshot,
        records,
        runtime::{ExecutionState, ReconciliationState},
    };
    #[test]
    fn stages_form_one_attempt_and_failure_precedes_uncertainty_and_success() -> records::Result<()>
    {
        let mut ledger: LedgerSnapshot = records::decode(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/crates/critx-state/tests/fixtures/execution.json"
        )))?;
        let mut op = ledger.operations.remove("first").unwrap();
        let digest = op.plan.digest.clone();
        let members = BTreeSet::from([op.operation_id.clone()]);
        let c = critx_protocol::Cell {
            id: "cell".into(),
            suite: "demo".into(),
            target: "linux".into(),
            features: vec![],
            units: vec!["unit".into()],
        };
        let cells = [c];
        let scope = || RoundScope {
            id: "round",
            plan: &digest,
            required: &cells,
            operations: &members,
        };
        let mut end = op.activities["verify"].clone();
        end.state = ExecutionState::Succeeded;
        op.activities.insert("zzz".into(), end);
        for (stage, rec, expected) in [
            (
                ExecutionState::Failed,
                ReconciliationState::Required,
                AttemptState::Failed,
            ),
            (
                ExecutionState::Unknown,
                ReconciliationState::Required,
                AttemptState::Uncertain,
            ),
            (
                ExecutionState::Running,
                ReconciliationState::NotRequired,
                AttemptState::Running,
            ),
            (
                ExecutionState::Succeeded,
                ReconciliationState::NotRequired,
                AttemptState::Succeeded,
            ),
        ] {
            let a = op.activities.get_mut("verify").unwrap();
            a.state = stage;
            a.reconciliation = rec;
            let round = project(scope(), [op.clone()], 1, 10).unwrap();
            let attempts = &round.cells[0].attempts;
            assert_eq!(attempts.len(), 1);
            assert_eq!(attempts[0].stages.len(), 2);
            assert_eq!(attempts[0].state, expected);
        }
        op.activities.get_mut("verify").unwrap().target = "foreign".into();
        assert!(matches!(
            project(scope(), [op], 1, 10),
            Err(ReadError::Unavailable)
        ));
        Ok(())
    }
}
