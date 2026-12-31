use crate::{Error, Result, governance::Capability};
use crate::{
    ledger::OperationRecord,
    runtime::{self as checks, ArtifactBinding, ExecutionState, ReconciliationState},
};
use critx_wire::{Digest, canonical_json_bytes, parse_bounded_json};
use serde::{Deserialize, Serialize};

pub const EXPIRY_OBSERVATION_FORMAT: &str = "critx-execution-expiry/1";
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpiryObservation {
    format: String,
    attempt: String,
    plan: Digest,
    observed_at_ms: u64,
    activities: Vec<String>,
}
/// Prepare native non-execution evidence. A later shared native transaction must
/// authorize and publish the mutation; this function grants no effect or write.
pub fn retire_reserved(
    operation: &mut OperationRecord,
    observe: &Capability,
    now: u64,
) -> Result<Option<(ArtifactBinding, Vec<u8>)>> {
    if now < operation.deadline_ms && now < operation.authority.expires_at_ms {
        return Ok(None);
    }
    let activities: Vec<_> = operation
        .activities
        .iter()
        .filter(|(_, activity)| activity.state == ExecutionState::Reserved)
        .map(|(id, _)| id.clone())
        .collect();
    if activities.is_empty() {
        return Ok(None);
    }
    let record = ExpiryObservation {
        format: EXPIRY_OBSERVATION_FORMAT.into(),
        attempt: operation.attempt.clone(),
        plan: operation.plan.digest.clone(),
        observed_at_ms: now,
        activities,
    };
    let bytes = canonical_json_bytes(&record)?;
    let digest = Digest::from_bytes(&bytes);
    let reference = ArtifactBinding {
        id: format!("expiry:{}", &digest.as_str()[7..]),
        format: EXPIRY_OBSERVATION_FORMAT.into(),
        bytes: bytes.len() as u64,
        digest,
    };
    let observer = observe.observation(&operation.authority.issuer)?;
    for id in &record.activities {
        let activity = operation
            .activities
            .get_mut(id)
            .ok_or(Error::Invalid("expiry activity population"))?;
        activity.state = ExecutionState::Skipped;
        activity.reconciliation = ReconciliationState::NotRequired;
        activity.last_observation = Some(reference.clone());
        activity.observer = Some(observer.clone());
    }
    super::derive_operation(operation)?;
    Ok(Some((reference, bytes)))
}
pub(crate) fn validate_retirement(
    operation: &OperationRecord,
    bytes: &[u8],
    now: u64,
) -> Result<()> {
    let value = parse_bounded_json(bytes, checks::limits())?;
    let record: ExpiryObservation =
        serde_json::from_value(value).map_err(|_| Error::Invalid("expiry observation shape"))?;
    if record.format != EXPIRY_OBSERVATION_FORMAT
        || record.attempt != operation.attempt
        || record.plan != operation.plan.digest
        || record.observed_at_ms != now
        || now < operation.deadline_ms && now < operation.authority.expires_at_ms
        || !record.activities.iter().map(String::as_str).eq(operation
            .activities
            .iter()
            .filter(|(_, activity)| activity.state == ExecutionState::Reserved)
            .map(|(id, _)| id.as_str()))
    {
        return Err(Error::Invalid(
            "expiry observation identity/time/population",
        ));
    }
    Ok(())
}
