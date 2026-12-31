//! Logical reservations are recomputed under the selected ledger transaction.
//! Immutable source-owned agreements are held in native outbox rows, never
//! inferred from artifact payloads. They do not promise physical availability.
use crate::{Error, Result};
use critx_runners::engine::{EvidenceLimits, EvidenceRequirements};
use critx_state::{
    ledger::{self as execution, LedgerSnapshot},
    records as state,
    runtime::{self as checks, ExecutionState},
};
use critx_wire::{Digest, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FORMAT: &str = "critx-native-evidence-budget/1";
// State receipts have two ASCII identifiers, three digests and two u64 heads.
const RECEIPT_BYTES: u64 = 4096;
// Four bound identities, actor, three bindings and one raw source fit 32KiB;
// the raw never-invoked record plus primary body fit 64KiB, even JSON-escaped.
pub(crate) const ENGINE_HOLD: EvidenceRequirements = EvidenceRequirements {
    maximum_object_bytes: 32 * 1024,
    maximum_total_bytes: 64 * 1024,
    maximum_objects: 2,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Agreement {
    #[serde(rename = "a_format")]
    format: String,
    pub(crate) attempt: String,
    pub(crate) plan: Digest,
    pub(crate) activities: BTreeMap<String, EvidenceRequirements>,
}
impl Agreement {
    pub(crate) fn new(attempt: String, plan: Digest) -> Self {
        Self {
            format: FORMAT.into(),
            attempt,
            plan,
            activities: BTreeMap::new(),
        }
    }
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let bytes = canonical_json_bytes(self)
            .map_err(|_| Error::Invalid("native evidence agreement encoding"))?;
        if bytes.len() > checks::MAX_RECORD_BYTES {
            return Err(Error::Capacity("native evidence agreement"));
        }
        Ok(bytes)
    }
    pub(crate) fn decode(bytes: &[u8], plan: &[u8]) -> Result<Self> {
        if bytes.len() > checks::MAX_RECORD_BYTES {
            return Err(Error::Capacity("native evidence agreement"));
        }
        let value: Self = serde_json::from_slice(bytes).map_err(|_| Error::Conflict)?;
        if value.format != FORMAT
            || value.plan.as_str().as_bytes() != plan
            || value.activities.is_empty()
            || value.activities.len() > execution::MAX_ACTIVITIES
            || value.encode()? != bytes
        {
            return Err(Error::Conflict);
        }
        Ok(value)
    }
}
pub(crate) fn required(
    all: &BTreeMap<String, Agreement>,
    attempt: &str,
    activity: &str,
    plan: &Digest,
) -> Result<EvidenceRequirements> {
    let agreement = all.get(attempt).ok_or(Error::Conflict)?;
    if &agreement.plan != plan {
        return Err(Error::Conflict);
    }
    agreement
        .activities
        .get(activity)
        .copied()
        .ok_or(Error::Conflict)
}
fn add(total: &mut u64, value: u64) -> Result<()> {
    *total = total
        .checked_add(value)
        .ok_or(Error::Capacity("prospective history arithmetic"))?;
    Ok(())
}
fn product(a: u64, b: u64) -> Result<u64> {
    a.checked_mul(b)
        .ok_or(Error::Capacity("prospective history arithmetic"))
}

/// A stable upper bound over every future snapshot for this exact operation
/// population. Immutable fields are measured, mutable fields are bounded from
/// protocol grammar: identifiers <=128 UTF-8 bytes (<=768 JSON bytes), two
/// bindings + actor + owner/request/timestamps fit 12KiB/activity; a control's
/// map key + request + fixed fields fit 2KiB. Cancellation IDs fit 1KiB/activity.
/// The 16KiB header allowance covers scope, request, heads and revision changes.
/// This ceiling does not grow as these mutable fields become populated.
fn snapshot_ceiling(snapshot: &LedgerSnapshot) -> Result<u64> {
    let mut bytes = canonical_json_bytes(&(
        &snapshot.format,
        &snapshot.store,
        &snapshot.mission,
        &snapshot.provider,
    ))
    .map_err(|_| Error::Invalid("snapshot capacity header"))?
    .len() as u64
        + 16 * 1024;
    for operation in snapshot.operations.values() {
        let mut value = serde_json::to_value(operation)?;
        let fields = value.as_object_mut().ok_or(Error::Conflict)?;
        for key in [
            "state",
            "cancellation_latched",
            "pause_latched",
            "cancellation_targets",
            "remaining_reservations",
            "controls",
            "receipt",
        ] {
            fields.remove(key);
        }
        let activities = fields
            .get_mut("activities")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or(Error::Conflict)?;
        for activity in activities.values_mut() {
            let fields = activity.as_object_mut().ok_or(Error::Conflict)?;
            for key in [
                "state",
                "delivery",
                "fence",
                "admitted_fence",
                "owner",
                "request",
                "authority_binding",
                "started_at_ms",
                "completed_at_ms",
                "atomic_deadline_ms",
                "lease_expires_at_ms",
                "reconciliation",
                "result",
                "last_observation",
                "observer",
                "reconciliation_observations",
                "stop_observed",
            ] {
                fields.remove(key);
            }
        }
        add(
            &mut bytes,
            canonical_json_bytes(&value)
                .map_err(|_| Error::Invalid("snapshot capacity operation"))?
                .len() as u64,
        )?;
        add(&mut bytes, 4096 + execution::MAX_CONTROLS as u64 * 2048)?;
        add(
            &mut bytes,
            product(operation.activities.len() as u64, 13 * 1024)?,
        )?;
    }
    if bytes > state::MAX_RECORD_BYTES as u64 {
        return Err(Error::Capacity("prospective snapshot object"));
    }
    Ok(bytes)
}

#[derive(Debug, Default)]
pub(crate) struct Reservation {
    pub(crate) bytes: u64,
    pub(crate) receipts: u64,
    pub(crate) objects: u64,
    pub(crate) evidence: u64,
}
pub(crate) fn reservation(
    snapshot: &LedgerSnapshot,
    all: &BTreeMap<String, Agreement>,
) -> Result<Reservation> {
    let ceiling = snapshot_ceiling(snapshot)?;
    let current = state::encode(snapshot)
        .map_err(|_| Error::Invalid("prospective snapshot"))?
        .len() as u64;
    let mut result = Reservation {
        bytes: ceiling
            .checked_sub(current)
            .ok_or(Error::Capacity("snapshot exceeds prospective envelope"))?,
        ..Reservation::default()
    };
    for operation in snapshot.operations.values() {
        if operation.receipt.is_some() {
            continue;
        }
        let agreement = all.get(&operation.attempt).ok_or(Error::Conflict)?;
        if agreement.plan != operation.plan.digest
            || agreement.activities.len() != operation.activities.len()
        {
            return Err(Error::Conflict);
        }
        add(
            &mut result.receipts,
            u64::from(operation.remaining_reservations),
        )?;
        // A complete domain receipt is a separate bounded immutable artifact.
        add(&mut result.bytes, checks::MAX_RECORD_BYTES as u64)?;
        add(&mut result.evidence, 1)?;
        for (id, activity) in &operation.activities {
            let required = *agreement.activities.get(id).ok_or(Error::Conflict)?;
            EvidenceLimits::POSTGRES.admit(required)?;
            if activity.state.terminal() {
                continue;
            }
            let future = u64::from(
                activity
                    .retry
                    .maximum_deliveries
                    .saturating_sub(activity.delivery),
            );
            let observations = u64::from(execution::MAX_RECONCILIATION_OBSERVATIONS) + 2;
            let active = match activity.state {
                ExecutionState::Unknown => {
                    observations - 1 - u64::from(activity.reconciliation_observations)
                }
                ExecutionState::Running | ExecutionState::Paused | ExecutionState::Settling => {
                    observations
                }
                _ => 0,
            };
            let closures = product(future, observations)?
                .checked_add(active)
                .ok_or(Error::Capacity("prospective observation population"))?;
            // The engine's never-invoked hold has its own two small typed bodies.
            add(
                &mut result.bytes,
                product(
                    closures,
                    required
                        .maximum_total_bytes
                        .max(ENGINE_HOLD.maximum_total_bytes),
                )?,
            )?;
            add(
                &mut result.evidence,
                product(
                    closures,
                    (required.maximum_objects as u64).max(ENGINE_HOLD.maximum_objects as u64),
                )?,
            )?;
        }
    }
    add(
        &mut result.bytes,
        product(result.receipts, ceiling + RECEIPT_BYTES)?,
    )?;
    result.objects = result
        .receipts
        .checked_add(result.evidence)
        .ok_or(Error::Capacity("prospective object population"))?;
    Ok(result)
}

pub(crate) fn check_capacity(
    current_bytes: u64,
    receipts: u64,
    objects: u64,
    evidence: u64,
    reserved: &Reservation,
) -> Result<()> {
    if current_bytes
        .checked_add(reserved.bytes)
        .is_none_or(|n| n > EvidenceLimits::POSTGRES.maximum_total_bytes)
        || receipts
            .checked_add(reserved.receipts)
            .is_none_or(|n| n > state::MAX_ENTITIES as u64)
        || objects
            .checked_add(reserved.objects)
            .is_none_or(|n| n > state::MAX_ENTITIES as u64)
        || evidence
            .checked_add(reserved.evidence)
            .is_none_or(|n| n > checks::MAX_ARTIFACTS as u64)
    {
        return Err(Error::Capacity(
            "prospective immutable history byte/population budget",
        ));
    }
    Ok(())
}

pub(crate) fn state_error(error: Error) -> critx_state::Error {
    match error {
        Error::Capacity(message)
        | Error::Engine(critx_runners::engine::EngineError::Capacity(message)) => {
            critx_state::Error::Capacity(message)
        }
        Error::State(error) => error,
        _ => critx_state::Error::Invalid("native evidence reservation binding"),
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
