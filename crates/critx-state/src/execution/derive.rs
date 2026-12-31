use crate::{Error, Result};
use crate::{
    ledger::OperationRecord,
    runtime::{ControlAction, ExecutionState, ReconciliationState},
};
pub(crate) fn active(state: ExecutionState) -> bool {
    matches!(
        state,
        ExecutionState::Running
            | ExecutionState::Paused
            | ExecutionState::Settling
            | ExecutionState::Unknown
    )
}
/// Derive blocked descendants and aggregate control state from validated identities.
pub fn derive_operation(operation: &mut OperationRecord) -> Result<()> {
    if operation.activities.values().any(|activity| {
        activity
            .dependencies
            .iter()
            .any(|id| !operation.activities.contains_key(id))
    }) || operation
        .cancellation_targets
        .iter()
        .any(|id| !operation.activities.contains_key(id))
    {
        return Err(Error::Invalid(
            "operation derivation contains dangling identities",
        ));
    }
    // Failed dependencies are explicit non-execution, not successful empty checks.
    loop {
        let blocked: Vec<_> = operation
            .activities
            .iter()
            .filter(|(_, a)| {
                a.state == ExecutionState::Reserved
                    && (operation.cancellation_latched
                        || a.dependencies.iter().any(|id| {
                            matches!(
                                operation.activities[id].state,
                                ExecutionState::Failed
                                    | ExecutionState::Cancelled
                                    | ExecutionState::Skipped
                            )
                        }))
            })
            .map(|(id, _)| id.clone())
            .collect();
        if blocked.is_empty() {
            break;
        }
        for id in blocked {
            if let Some(activity) = operation.activities.get_mut(&id) {
                activity.state = if operation.cancellation_latched {
                    ExecutionState::Cancelled
                } else {
                    ExecutionState::Skipped
                };
                activity.reconciliation = ReconciliationState::NotRequired;
            }
        }
    }
    let active_count = operation
        .activities
        .values()
        .filter(|a| active(a.state))
        .count();
    if active_count == 0 {
        if operation.cancellation_latched {
            operation.state = ExecutionState::Cancelled;
        } else if operation
            .activities
            .values()
            .all(|a| a.state == ExecutionState::Succeeded)
        {
            operation.state = ExecutionState::Succeeded;
        } else if operation.activities.values().all(|a| a.state.terminal()) {
            operation.state = ExecutionState::Failed;
        } else if operation.pause_latched {
            operation.state = ExecutionState::Paused;
        } else {
            operation.state = ExecutionState::Admitted;
        }
        for receipt in operation.controls.values_mut() {
            if !receipt.applied
                && receipt.action == ControlAction::Cancel
                && operation.cancellation_targets.iter().all(|id| {
                    matches!(
                        operation.activities[id].state,
                        ExecutionState::Cancelled | ExecutionState::Skipped
                    )
                })
            {
                receipt.applied = true;
                receipt.reconciled = true;
                receipt.observed_stop = operation
                    .cancellation_targets
                    .iter()
                    .any(|id| operation.activities[id].stop_observed);
            } else if !receipt.applied
                && receipt.action == ControlAction::Pause
                && operation.state == ExecutionState::Paused
            {
                receipt.applied = true;
                receipt.reconciled = true;
            }
        }
    } else if operation.cancellation_latched {
        operation.state = ExecutionState::CancelRequested;
    } else if operation.pause_latched {
        operation.state = ExecutionState::PauseRequested;
    } else if operation
        .activities
        .values()
        .any(|a| a.state == ExecutionState::Unknown)
    {
        operation.state = ExecutionState::Settling;
    } else {
        operation.state = ExecutionState::Running;
    }
    Ok(())
}
