//! Native retention agreement. These bounds describe bytes, never effect authority.
use super::{LocalError, OutputFile, Result};
use crate::engine::EvidenceRequirements;
use critx_state::runtime::{self as checks, ExecutionLimits};

/// Complete local capture bound, including the result, both immutable observer
/// projections, environment, six process triples, bounded logs and framing.
/// Inputs are included because assessment requires the original readable closure.
/// No output or log quota is silently reduced to make a backend fit.
pub fn local_evidence_requirements(
    limits: &ExecutionLimits,
    input_bytes: u64,
    largest_input: u64,
    input_files: usize,
    outputs: &[OutputFile],
) -> Result<EvidenceRequirements> {
    limits.validate()?;
    let objects = input_files
        .checked_add(outputs.len())
        .and_then(|n| n.checked_add(22))
        .ok_or(LocalError::Capacity(
            "complete evidence population overflow",
        ))?;
    if objects > checks::MAX_ARTIFACTS {
        return Err(LocalError::Capacity("complete evidence population"));
    }
    let output_bytes = super::enrolled_output_ceiling(outputs).map_err(|error| match error {
        LocalError::Bound(message) => LocalError::Capacity(message),
        other => other,
    })?;
    if output_bytes > limits.output_bytes {
        return Err(LocalError::Capacity(
            "declared outputs exceed admitted output quota",
        ));
    }
    let maximum_total_bytes = input_bytes
        .checked_add(output_bytes)
        .and_then(|n| n.checked_add(limits.log_bytes))
        .and_then(|n| n.checked_add(3 * checks::MAX_RECORD_BYTES as u64 + 192 * 1024))
        .ok_or(LocalError::Capacity("complete evidence byte overflow"))?;
    let maximum_object_bytes = outputs
        .iter()
        .map(|output| output.maximum_bytes)
        .chain([
            largest_input,
            limits.log_bytes,
            checks::MAX_RECORD_BYTES as u64,
        ])
        .max()
        .ok_or(LocalError::Capacity("complete evidence object bound"))?;
    if largest_input > input_bytes {
        return Err(LocalError::Invalid("largest input exceeds input closure"));
    }
    Ok(EvidenceRequirements {
        maximum_object_bytes,
        maximum_total_bytes,
        maximum_objects: objects,
    })
}
