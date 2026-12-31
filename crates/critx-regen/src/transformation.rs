//! Transform original artifacts and inspect native transformation evidence without
//! opening paths, starting processes, installing outputs, or granting authority.
//!
//! [`transform`] composes ReGen's compiled JSON/string baseline, preserving exact
//! source/configuration/declaration bytes, native occurrence selections, diagnostics,
//! resource closure, evaluation report and move-owned output payloads. The caller
//! supplies an observed [`ExecutionIdentity`]; a package digest is not loaded-code
//! custody or independent qualification. The baseline report explicitly leaves
//! independent semantics, inverse/round-trip and coverage unestablished.
//!
//! [`evaluate_plan`] is the general artifact path: arbitrary original bytes enter
//! through native [`ArtifactStorage`] bindings and a closed, borrowed byte reader.
//! The host supplies its existing native registry; this module neither discovers
//! implementations nor registers executable providers. A trusted compiled provider
//! is still trusted code, not a confinement claim. Plan destinations remain data;
//! no installation or other host operation is performed here.
//!
//! [`evaluate_assurance`] runs only an explicitly selected, precommitted native
//! assurance experiment through that same registry. Its original report, evidence,
//! coverage and dimension dispositions are returned unchanged, including rejected
//! attempts. This is distinct from validating an already supplied receipt and must
//! never be invoked implicitly by opening evidence or rendering a CERT report.
//!
//! No successful transform, schema check or digest comparison establishes Domain
//! Acceptance, external authority, independent semantics or universal equivalence.

use regen_build::{
    Evaluation, EvaluationFailure, ExecutionIdentity, ProviderRegistry,
    baseline::{self, BaselineClosure, JsonSelection},
};
use regen_core::{
    ArtifactStorage, BorrowedReader, Cancellation, Error, Result,
    contracts::{BuildNodeKind, Limits},
};
use regen_formats::json::Document;

/// An original JSON input occurrence. Equal bytes under distinct IDs stay distinct.
pub struct Source<'a> {
    pub id: &'a str,
    pub bytes: &'a [u8],
}

/// Select the owning native operation; no copied operation/configuration schema.
#[derive(Clone, Copy, Debug)]
pub enum BaselineOperation {
    Json(BuildNodeKind),
    ExtractText,
}

/// Exact caller-supplied bytes, not a generalized JSON intermediate representation.
pub struct BaselineRequest<'a> {
    pub operation: BaselineOperation,
    pub inputs: &'a [Source<'a>],
    pub configuration: &'a [u8],
    pub declaration: &'a [u8],
    pub request_id: &'a str,
}

/// The original native selection and its explicit loss/provenance boundary.
pub enum Selection {
    Json(JsonSelection),
    Text(regen_build::text::Selection),
}

/// Complete native result. Outputs remain in ReGen's owned payload custody; use
/// `generation.get(id).read_bytes(maximum, cancellation)` or its ArtifactReader
/// implementation rather than converting binary bytes to text or base64.
pub struct Transformation {
    pub generation: regen_build::AcceptedGeneration,
    pub closure: BaselineClosure,
    pub selection: Selection,
    pub evaluation: Box<serde_json::value::RawValue>,
    pub provider_diagnostics: regen_build::ProviderDiagnostics,
}

/// Run a compiled native baseline operation on the supplied exact input closure.
/// The native failure preserves every admitted provider diagnostic and offset.
pub fn transform(
    request: BaselineRequest<'_>,
    identity: &ExecutionIdentity<'_>,
    limits: &Limits,
) -> std::result::Result<Transformation, EvaluationFailure> {
    limits.validate()?;
    if request.inputs.is_empty() || request.inputs.len() as u64 > limits.artifacts {
        return Err(Error::invalid(
            "baseline_inputs",
            "bounded nonempty input population required",
        )
        .into());
    }
    if matches!(request.operation, BaselineOperation::ExtractText)
        && (request.inputs.len() != 1 || request.inputs[0].id != "input")
    {
        // The native string baseline declares this exact port, unlike JSON's
        // multi-input baseline. Do not silently relabel the caller's occurrence.
        return Err(Error::invalid(
            "text_inputs",
            "native text baseline requires the single input port named input",
        )
        .into());
    }
    let total = request.inputs.iter().try_fold(
        (request.configuration.len() as u64)
            .checked_add(request.declaration.len() as u64)
            .ok_or_else(|| Error::limit("baseline supplied bytes"))?,
        |total, input| {
            total
                .checked_add(input.bytes.len() as u64)
                .ok_or_else(|| Error::limit("baseline supplied bytes"))
        },
    )?;
    if total > limits.input_resource_bytes
        || total > limits.memory_bytes / 8
        || request.configuration.len() as u64 > limits.control_bytes
        || request.declaration.len() as u64 > limits.control_bytes
    {
        return Err(Error::limit("baseline supplied closure").into());
    }
    // Charge the aggregate native syntax-view population before parsing the next
    // document, not N independent maximum-sized allocations followed by rejection.
    let mut remaining = limits.memory_bytes / 4;
    let configuration = parse_view(request.configuration, limits, &mut remaining)?;
    let declaration = parse_view(request.declaration, limits, &mut remaining)?;
    let documents = request
        .inputs
        .iter()
        .map(|input| parse_view(input.bytes, limits, &mut remaining))
        .collect::<Result<Vec<_>>>()?;
    match request.operation {
        BaselineOperation::Json(kind) => {
            let inputs: Vec<_> = request
                .inputs
                .iter()
                .zip(&documents)
                .map(|(source, document)| (source.id, document))
                .collect();
            let native = baseline::transform_json(
                kind,
                &inputs,
                &configuration,
                &declaration,
                request.request_id,
                identity,
                limits,
            )?;
            Ok(Transformation {
                generation: native.generation,
                closure: native.closure,
                selection: Selection::Json(native.selection),
                evaluation: native.evaluation,
                provider_diagnostics: native.provider_diagnostics,
            })
        }
        BaselineOperation::ExtractText => {
            let native = baseline::extract_text(
                &documents[0],
                &configuration,
                &declaration,
                request.request_id,
                identity,
                limits,
            )?;
            Ok(Transformation {
                generation: native.generation,
                closure: native.closure,
                selection: Selection::Text(native.selection),
                evaluation: native.evaluation,
                provider_diagnostics: native.provider_diagnostics,
            })
        }
    }
}

fn parse_view<'a>(bytes: &'a [u8], limits: &Limits, remaining: &mut u64) -> Result<Document<'a>> {
    let mut selected = *limits;
    selected.memory_bytes = *remaining;
    let document = Document::parse(bytes, &selected)?;
    *remaining = remaining
        .checked_sub(document.storage_bytes())
        .ok_or_else(|| Error::limit("baseline syntax views"))?;
    Ok(document)
}

/// A native metadata binding paired with original bytes, never a filesystem name.
/// This includes configuration, schema, descriptor, policy and resource artifacts,
/// not just the primary input/output. IDs and roles are not inferred from content.
#[derive(Clone, Copy)]
pub struct SuppliedArtifact<'a> {
    pub metadata: &'a ArtifactStorage,
    pub bytes: &'a [u8],
}

/// Construct the owning native reader. It verifies every original byte binding
/// and rejects duplicate identities before making any artifact available.
pub fn supplied_reader<'a>(
    artifacts: &[SuppliedArtifact<'a>],
    limits: &Limits,
) -> Result<BorrowedReader<'a>> {
    limits.validate()?;
    if artifacts.len() as u64 > limits.artifacts.saturating_add(limits.resources) {
        return Err(Error::limit("supplied artifact population"));
    }
    let mut total = 0u64;
    for artifact in artifacts {
        total = total
            .checked_add(artifact.bytes.len() as u64)
            .ok_or_else(|| Error::limit("supplied artifact bytes"))?;
        if artifact.bytes.len() as u64 > limits.stream_bytes || total > limits.input_resource_bytes
        {
            return Err(Error::limit("supplied artifact bytes"));
        }
    }
    let mut reader = BorrowedReader::default();
    for artifact in artifacts {
        reader.insert(artifact.metadata, artifact.bytes)?;
    }
    Ok(reader)
}

// The plan carries its own native ceilings. Reject relaxation against the host's
// selected limits instead of silently mutating/re-encoding the original manifest.
fn admit_plan_limits(selected: &Limits, host: &Limits) -> Result<()> {
    selected.validate()?;
    macro_rules! bounded {
        ($($field:ident),+ $(,)?) => { $(
            if selected.$field > host.$field {
                return Err(Error::limit(concat!(stringify!($field), " exceeds host-selected ceiling")));
            }
        )+ };
    }
    bounded!(
        control_bytes,
        frame_bytes,
        stream_bytes,
        input_resource_bytes,
        output_bytes,
        report_bytes,
        stderr_bytes,
        spool_bytes,
        memory_bytes,
        artifacts,
        resources,
        outputs,
        streams,
        open_streams,
        frames,
        units,
        diagnostics,
        depth,
        dag_nodes,
        dag_edges,
        wall_ms,
        cpu_ms,
        cancel_grace_ms,
        kill_grace_ms,
        handshake_ms,
        credit_bytes,
        queue_bytes,
        expansion_nodes,
        alias_depth
    );
    Ok(())
}

/// Evaluate a real, caller-supplied native BuildPlan against original artifact
/// bytes. Registry construction remains the native host's responsibility. Native
/// errors include its diagnostic snapshot; no partial generation is fabricated.
pub fn evaluate_plan(
    plan_json: &[u8],
    request_id: &str,
    artifacts: &[SuppliedArtifact<'_>],
    registry: &ProviderRegistry<'_>,
    limits: &Limits,
    cancellation: &dyn Cancellation,
) -> std::result::Result<Evaluation, EvaluationFailure> {
    let result = (|| {
        if plan_json.len() as u64 > limits.control_bytes {
            return Err(Error::limit("plan control bytes"));
        }
        let reader = supplied_reader(artifacts, limits)?;
        let document = Document::parse_with_cancel(plan_json, limits, cancellation)?;
        regen_build::wire::with_plan(&document, |plan| {
            admit_plan_limits(plan.limits, limits)?;
            regen_build::evaluate(plan, request_id, &reader, registry, cancellation)
        })
    })();
    result.map_err(|error| EvaluationFailure {
        error,
        provider_diagnostics: registry.provider_diagnostics(),
    })
}

/// Explicit native assurance experiment, never receipt re-execution by default.
/// The complete native attempted result retains rejection evidence and diagnostics.
pub fn evaluate_assurance(
    manifest_json: &[u8],
    request_id: &str,
    artifacts: &[SuppliedArtifact<'_>],
    registry: &ProviderRegistry<'_>,
    limits: &Limits,
    cancellation: &dyn Cancellation,
) -> Result<regen_build::assurance::AssuranceAttempt> {
    if manifest_json.len() as u64 > limits.control_bytes {
        return Err(Error::limit("assurance manifest control bytes"));
    }
    let reader = supplied_reader(artifacts, limits)?;
    let document = Document::parse_with_cancel(manifest_json, limits, cancellation)?;
    regen_build::wire::with_plan(&document, |plan| {
        admit_plan_limits(plan.limits, limits)?;
        Ok(regen_build::assurance::evaluate_bound_observed(
            plan,
            manifest_json,
            request_id,
            &reader,
            registry,
            cancellation,
        ))
    })
}

/// Verify a supplied native `regen.assurance/1` or `regen.db.verification/1`
/// receipt against the original manifest, invocation and complete artifact bytes.
///
/// `Ok` means the native schema and byte/role/resource/declaration bindings were
/// validated, NOT that a reported assurance dimension passed or was established.
/// Match the native result variant; inspect its assurance `dimensions`,
/// `byte_comparisons`, `missing_dimensions` and unchanged `report` for original
/// coverage/provenance/diagnostics/isolation/independence. The DB variant also
/// retains its exact wrapper, codec policy binding, finite cases and losses.
/// DB receipts additionally use the DB owner's real config, selected policy,
/// sealed/ordinal package and snapshot verification APIs without running a codec.
/// `Unsupported`, `Unknown`, `NotRun` and absent dimensions stay unestablished;
/// even a supplied `Pass` remains a producer assertion, not fresh execution.
///
/// Missing original bytes (including package, descriptor or runtime closure) are
/// native dependency errors, never a fabricated receipt or reconstructed original.
/// This optional pure adapter does not replace CERT's wire-only baseline.
pub fn verify_receipt<'a>(
    report: &'a [u8],
    manifest: &'a [u8],
    invocation: &'a [u8],
    artifacts: &[SuppliedArtifact<'a>],
    limits: &Limits,
    cancellation: &dyn Cancellation,
) -> Result<regen_build::verification::VerifiedTransformation<'a>> {
    let reader = supplied_reader(artifacts, limits)?;
    let bindings: Vec<_> = artifacts.iter().map(|artifact| artifact.metadata).collect();
    let mut verified = regen_build::verification::verify_transformation_json(
        report,
        manifest,
        invocation,
        &bindings,
        &reader,
        limits,
        cancellation,
    )?;
    if let regen_build::verification::VerifiedTransformation::Database(receipt) = &mut verified {
        let selected = regen_db::Limits::effective(
            limits,
            regen_db::Limits::default(),
            regen_db::Limits::default(),
        )?;
        let budget = regen_db::Budget::new(selected, cancellation)?;
        let document = Document::parse_with_cancel(manifest, limits, cancellation)?;
        receipt.codec_policy_artifact = receipt.codec_policy.with_view(|policy| {
            regen_build::wire::with_plan(&document, |plan| {
                let selected =
                    regen_db::provider::validate_receipt_binding(plan, policy, &reader, &budget)?;
                artifacts
                    .iter()
                    .find(|artifact| artifact.metadata.matches(selected))
                    .map(|artifact| artifact.metadata)
                    .ok_or_else(|| {
                        Error::missing("original selected DB policy artifact unavailable")
                    })
            })
        })?;
    }
    Ok(verified)
}

#[cfg(test)]
#[path = "transformation_tests.rs"]
mod tests;
