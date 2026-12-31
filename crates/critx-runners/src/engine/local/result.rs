use super::custody::{leaf, read_body};
use super::{Assessment, ProcessCapture, ReportReader};
use super::{LocalError, LocalRegistration, Result};
use crate::engine::CompiledPlan;
use critx_state::runtime::{self as checks, ArtifactBinding, ExecutionState};
use critx_wire::Digest;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Exact raw native evidence, already flushed in the private owned work root.
/// Paths are native custody locators, never artifact authority or public exports.
#[derive(Debug)]
pub struct RetainedArtifact {
    pub binding: ArtifactBinding,
    pub bytes: Vec<u8>,
    pub path: PathBuf,
}
pub(crate) fn retain(
    directory: &Path,
    id: &str,
    format: &str,
    bytes: Vec<u8>,
) -> Result<RetainedArtifact> {
    let binding = ArtifactBinding {
        id: id.into(),
        format: format.into(),
        digest: Digest::from_bytes(&bytes),
        bytes: bytes.len() as u64,
    };
    binding.validate()?;
    let path = directory.join(&binding.digest.as_str()[7..]);
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if read_body(&path, binding.bytes)? != bytes {
                return Err(LocalError::Invalid("evidence collision"));
            }
        }
        Err(error) => return Err(error.into()),
    }
    File::open(directory)?.sync_all()?;
    Ok(RetainedArtifact {
        binding,
        bytes,
        path,
    })
}
pub(crate) fn evidence_directory(work: &Path) -> Result<PathBuf> {
    let directory = work.join("evidence");
    fs::DirBuilder::new().mode(0o700).create(&directory)?;
    File::open(work)?.sync_all()?;
    Ok(directory)
}
pub(crate) fn collect(
    registration: &LocalRegistration,
    output: &Path,
    evidence: &Path,
    observation: &mut ProcessCapture,
    artifacts: &mut Vec<RetainedArtifact>,
    output_budget: u64,
) -> Result<()> {
    leaf(&registration.result_file)?;
    let mut expected = BTreeSet::from([registration.result_file.as_str()]);
    for file in &registration.outputs {
        leaf(&file.name)?;
        if !expected.insert(&file.name) {
            return Err(LocalError::Invalid("duplicate output filename"));
        }
    }
    for (index, entry) in fs::read_dir(output)?.enumerate() {
        if index >= checks::MAX_ARTIFACTS {
            return Err(LocalError::Bound("output file population"));
        }
        let entry = entry?;
        if !entry.file_type()?.is_file()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(|name| expected.contains(name))
        {
            return Err(LocalError::Invalid("undeclared output, link or directory"));
        }
    }
    let mut used = 0u64;
    for spec in &registration.outputs {
        let path = output.join(&spec.name);
        if !path.try_exists()? {
            observation.missing.push(spec.id.clone());
            continue;
        }
        let bytes = read_body(
            &path,
            spec.maximum_bytes.min(output_budget.saturating_sub(used)),
        )?;
        used = used
            .checked_add(bytes.len() as u64)
            .ok_or(LocalError::Bound("output total"))?;
        let held = retain(evidence, &spec.id, &spec.format, bytes)?;
        observation.outputs.push(held.binding.clone());
        artifacts.push(held);
    }
    let path = output.join(&registration.result_file);
    if !path.try_exists()? {
        observation.missing.push(registration.result_id.clone());
        return Ok(());
    }
    let bytes = read_body(
        &path,
        (checks::MAX_RECORD_BYTES as u64).min(output_budget.saturating_sub(used)),
    )?;
    let held = retain(
        evidence,
        &registration.result_id,
        "application/octet-stream",
        bytes,
    )?;
    observation.result = Some(held.binding.clone());
    artifacts.push(held);
    Ok(())
}

/// Never promote an incomplete execution or treat exit zero as an assessment.
pub fn assess(
    plan: &CompiledPlan,
    activity: &str,
    observation: &mut ProcessCapture,
    generated: &[RetainedArtifact],
    reader: &dyn ReportReader,
) -> Result<Assessment> {
    let stage = plan.check(activity)?.definition();
    if reader.identity() != &stage.selection.reader
        || observation.activity != activity
        || observation.check != stage.stage_id
        || !observation.definition.binds(&stage.definition)
    {
        return Err(LocalError::Invalid(
            "report reader or capture outside selected stage",
        ));
    }
    let originals: Vec<_> = generated
        .iter()
        .map(|a| critx_wire::SealedArtifact {
            key: &a.binding.id,
            bytes: &a.bytes,
        })
        .collect();
    let set = critx_wire::ArtifactSet::new(
        &originals,
        crate::engine::EvidenceLimits::FILES.artifact_limits(),
    )?;
    let complete = observation.execution == ExecutionState::Succeeded
        && observation.process.exit_code == Some(0)
        && !observation.truncated
        && observation.missing.is_empty()
        && observation.environment_observed.is_some();
    let passed = if complete && let Some(report) = &observation.result {
        for r in observation
            .outputs
            .iter()
            .chain(&observation.logs)
            .chain(&observation.environment_observed)
        {
            r.bound(&set)?;
        }
        reader.passed(stage, report.bound(&set)?, &set)?
    } else {
        false
    };
    if !passed && observation.execution == ExecutionState::Succeeded {
        observation.execution = ExecutionState::Failed;
    }
    Ok(Assessment {
        satisfied: passed,
        execution_observation: observation.execution,
    })
}
pub(crate) fn environment(
    registration: &LocalRegistration,
    kernel: String,
    evidence: &Path,
) -> Result<RetainedArtifact> {
    let mut observed: super::ToolEnvironment = registration.observed_environment.clone();
    // This native measurement is independent of both producer result and request.
    observed.kernel = Some(kernel.trim().into());
    observed.limitations.push("Tool version metadata and image/runtime dependency closure are native qualification attestations; runtime --version and mounted ELF bytes are observed by this runner.".into());
    observed.limitations.push("Owned-path before/after hashing does not defeat mutation by a malicious owner of the host account; image identity does not bind host kernel or drivers.".into());
    observed.limitations.push("OCI inspection exposes an encoded exit code, not an independently measured tool signal; client exit/signal are retained separately and never substituted for the tool's result.".into());
    if registration.qualification.class == crate::engine::ExecutorClass::TrustedNative {
        observed.limitations.push("Trusted-native profile: bounded OCI execution under native trust; no sandbox assurance is asserted by this profile.".into());
    }
    retain(
        evidence,
        &format!("observed:{}", observed.id),
        "application/json",
        critx_wire::canonical_json_bytes(&observed)?,
    )
}
