//! Closed, deterministic descriptive evaluation for the portable workflow crate.
//!
//! Evaluation is deliberately limited to declared baseline/treatment conditions,
//! paired participant/task observations, and descriptive arithmetic.  It does
//! not claim causality, confidence intervals, acceptance, or event truth.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use critx_wire::ArtifactSet;
use critx_wire::{parse_unique_json, sha256_digest};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::workspace::{
    ByteSource, bounded_items, bounded_nonempty, identifier, reject, safe_relative, valid_digest,
};
use crate::{RepositoryRoot, ToolingError};

pub(crate) const FORMAT: &str = "critx-evaluation/hephaestus";
const RESULT_FORMAT: &str = "critx-evaluation-result/hephaestus";
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
const MAX_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAIRS: usize = 4096;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_PATH_BYTES: usize = 512;

/// Validate a closed evaluation and return descriptive paired summaries.
///
/// The output reports declared study conditions and checked local evidence
/// bindings.  It does not infer causality or establish truth.
pub fn evaluate(root: &RepositoryRoot, input: &Path) -> Result<Value, ToolingError> {
    evaluate_from(root, input)
}

/// [`evaluate`] over an exact supplied closure: the evaluation and every
/// evidence file it binds, under their lexical keys. No file is read.
pub fn evaluate_artifacts(
    artifacts: &ArtifactSet<'_>,
    input: &Path,
) -> Result<Value, ToolingError> {
    evaluate_from(artifacts, input)
}

fn evaluate_from(source: &dyn ByteSource, input: &Path) -> Result<Value, ToolingError> {
    let (input_path, bytes) = source.read(input, MAX_DOCUMENT_BYTES)?;
    let value = parse_unique_json(&bytes).map_err(|_| {
        reject(
            input_path.display().to_string(),
            "evaluation is malformed or contains duplicate JSON keys",
        )
    })?;
    if !value.is_object() {
        return Err(reject(
            input_path.display().to_string(),
            "evaluation must be one JSON object",
        ));
    }
    let format = value
        .get("format")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match format.as_deref() {
        Some(FORMAT) => {
            let checked = load_and_validate(source, &input_path, value)?;
            evaluate_checked(checked)
        }
        Some(crate::domain_evaluation::FORMAT) => {
            crate::domain_evaluation::evaluate_value(source, &input_path, value)
        }
        _ => Err(reject(
            input_path.display().to_string(),
            "unsupported evaluation format",
        )),
    }
}

fn evaluate_checked(checked: CheckedEvaluation) -> Result<Value, ToolingError> {
    let document = checked.document;
    let observations_checked = document.observations.len();
    let mut status_counts = [0_u64; 3];
    for observation in &document.observations {
        match observation.status {
            ObservationStatus::Complete => status_counts[0] += 1,
            ObservationStatus::Failed => status_counts[1] += 1,
            ObservationStatus::Missing => status_counts[2] += 1,
        }
    }

    let index: HashMap<(&str, &str, ConditionName), &Observation> = document
        .observations
        .iter()
        .map(|observation| {
            (
                (
                    observation.participant_id.as_str(),
                    observation.task_id.as_str(),
                    observation.condition,
                ),
                observation,
            )
        })
        .collect();
    let exclusion_map: HashMap<(&str, &str), &Exclusion> = document
        .exclusions
        .iter()
        .map(|exclusion| {
            (
                (
                    exclusion.participant_id.as_str(),
                    exclusion.task_id.as_str(),
                ),
                exclusion,
            )
        })
        .collect();
    let mut summaries: Vec<MetricSummary> = document
        .metrics
        .iter()
        .map(|_| MetricSummary::new())
        .collect();
    let mut missing_pairs = Vec::new();
    let mut failed_outcomes = Vec::new();
    let mut eligible_pairs = 0_usize;
    for participant in &document.participants {
        for task in &document.tasks {
            if exclusion_map.contains_key(&(participant.id.as_str(), task.id.as_str())) {
                continue;
            }
            eligible_pairs += 1;
            let baseline = index
                .get(&(
                    participant.id.as_str(),
                    task.id.as_str(),
                    ConditionName::Baseline,
                ))
                .copied();
            let treatment = index
                .get(&(
                    participant.id.as_str(),
                    task.id.as_str(),
                    ConditionName::Treatment,
                ))
                .copied();
            let baseline_status = observation_status(baseline);
            let treatment_status = observation_status(treatment);
            if matches!(baseline_status, "absent" | "missing")
                || matches!(treatment_status, "absent" | "missing")
            {
                missing_pairs.push(serde_json::json!({
                    "participant_id": participant.id, "task_id": task.id,
                    "baseline": baseline_status, "treatment": treatment_status,
                }));
            }
            if baseline_status == "failed" || treatment_status == "failed" {
                failed_outcomes.push(serde_json::json!({
                    "participant_id": participant.id, "task_id": task.id,
                    "baseline": baseline_status, "treatment": treatment_status,
                }));
            }
            for (summary, metric) in summaries.iter_mut().zip(&document.metrics) {
                summary.baseline_complete_denominator += usize::from(baseline_status == "complete");
                summary.treatment_complete_denominator +=
                    usize::from(treatment_status == "complete");
                let baseline_value = baseline.and_then(|row| metric_value(row, &metric.id));
                let treatment_value = treatment.and_then(|row| metric_value(row, &metric.id));
                summary.baseline_measured_denominator += usize::from(baseline_value.is_some());
                summary.treatment_measured_denominator += usize::from(treatment_value.is_some());
                if let (Some(baseline_value), Some(treatment_value)) =
                    (baseline_value, treatment_value)
                {
                    let delta = treatment_value - baseline_value;
                    let sum = summary.delta_sum + delta;
                    if !delta.is_finite() || !sum.is_finite() {
                        return Err(reject(
                            "evaluation.arithmetic",
                            "paired difference or accumulated sum exceeds finite numeric range",
                        ));
                    }
                    summary.paired_denominator += 1;
                    summary.delta_sum = sum;
                    summary.deltas.push(serde_json::json!({
                        "participant_id": participant.id, "task_id": task.id,
                        "baseline": baseline_value, "treatment": treatment_value, "delta": delta,
                        "baseline_status": baseline_status, "treatment_status": treatment_status,
                    }));
                }
            }
        }
    }
    let metric_summaries: Vec<Value> = summaries
        .into_iter()
        .zip(&document.metrics)
        .map(|(summary, metric)| {
            let mean_delta = (summary.paired_denominator != 0)
                .then(|| summary.delta_sum / summary.paired_denominator as f64);
            serde_json::json!({
                "metric_id": metric.id, "label": metric.label, "unit": metric.unit,
                "direction": metric.direction,
                "paired_denominator": summary.paired_denominator,
                "unpaired_denominator": eligible_pairs - summary.paired_denominator,
                "baseline_complete_denominator": summary.baseline_complete_denominator,
                "treatment_complete_denominator": summary.treatment_complete_denominator,
                "baseline_measured_denominator": summary.baseline_measured_denominator,
                "treatment_measured_denominator": summary.treatment_measured_denominator,
                "deltas": summary.deltas,
                "descriptive_mean_delta": mean_delta,
            })
        })
        .collect();
    let data_origin_limits = match document.data_origin {
        DataOrigin::Synthetic => {
            "synthetic values are illustrative and do not represent independently observed measurements"
        }
        DataOrigin::Observed => {
            "observed values are reported as supplied and are not independently verified; data origin does not establish causality"
        }
    };

    Ok(serde_json::json!({
        "format": RESULT_FORMAT,
        "status": "evaluated",
        "semantics": "declared conditions, checked bindings, and descriptive paired arithmetic only; no causality, confidence intervals, proof, acceptance, or authority established",
        "evaluation_id": document.evaluation_id,
        "data_origin": document.data_origin,
        "data_origin_limits": data_origin_limits,
        "study": document.study,
        "conditions": document.conditions,
        "participants_declared": document.participants.len(),
        "tasks_declared": document.tasks.len(),
        "pairs_declared": document.participants.len() * document.tasks.len(),
        "eligible_pairs": eligible_pairs,
        "observations_checked": observations_checked,
        "observation_status_counts": {
            "complete": status_counts[0],
            "failed": status_counts[1],
            "missing": status_counts[2],
        },
        "exclusions": document.exclusions,
        "observations": document.observations,
        "missing_pairs": missing_pairs,
        "failed_outcomes": failed_outcomes,
        "arithmetic_population": "Available paired measurements in non-excluded tasks, including supplied failed-task measurements; inspect statuses, missingness and notes.",
        "evidence_checked": document.evidence.len(),
        "metric_summaries": metric_summaries,
        "causal_or_confidence_claim": Value::Null,
    }))
}

#[derive(Debug)]
struct CheckedEvaluation {
    document: EvaluationDocument,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EvaluationDocument {
    format: String,
    evaluation_id: String,
    title: String,
    data_origin: DataOrigin,
    study: Study,
    conditions: Conditions,
    metrics: Vec<Metric>,
    participants: Vec<Participant>,
    tasks: Vec<Task>,
    observations: Vec<Observation>,
    exclusions: Vec<Exclusion>,
    evidence: Vec<Evidence>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum DataOrigin {
    Synthetic,
    Observed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Study {
    question: String,
    description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Conditions {
    baseline: Condition,
    treatment: Condition,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    id: String,
    label: String,
    description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Metric {
    id: String,
    label: String,
    unit: String,
    direction: MetricDirection,
    minimum: Option<f64>,
    maximum: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum MetricDirection {
    HigherIsBetter,
    LowerIsBetter,
    Descriptive,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Participant {
    id: String,
    label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    label: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConditionName {
    Baseline,
    Treatment,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ObservationStatus {
    Complete,
    Failed,
    Missing,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    id: String,
    participant_id: String,
    task_id: String,
    condition: ConditionName,
    status: ObservationStatus,
    metrics: Vec<MetricValue>,
    note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MetricValue {
    metric_id: String,
    value: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Exclusion {
    participant_id: String,
    task_id: String,
    reason: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceKind {
    Synthetic,
    Observed,
    Research,
    Review,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    id: String,
    path: String,
    sha256: String,
    kind: EvidenceKind,
    subject: String,
    source_locator: String,
    provenance: String,
    observation_ids: Vec<String>,
}

struct MetricSummary {
    paired_denominator: usize,
    baseline_complete_denominator: usize,
    treatment_complete_denominator: usize,
    baseline_measured_denominator: usize,
    treatment_measured_denominator: usize,
    delta_sum: f64,
    deltas: Vec<Value>,
}

impl MetricSummary {
    fn new() -> Self {
        Self {
            paired_denominator: 0,
            baseline_complete_denominator: 0,
            treatment_complete_denominator: 0,
            baseline_measured_denominator: 0,
            treatment_measured_denominator: 0,
            delta_sum: 0.0,
            deltas: Vec::new(),
        }
    }
}

fn load_and_validate(
    source: &dyn ByteSource,
    input_path: &Path,
    value: Value,
) -> Result<CheckedEvaluation, ToolingError> {
    if !value.is_object() {
        return Err(reject(
            input_path.display().to_string(),
            "evaluation must be one JSON object",
        ));
    }
    let document: EvaluationDocument = serde_json::from_value(value).map_err(|_| {
        reject(
            input_path.display().to_string(),
            "evaluation does not match its closed format",
        )
    })?;
    validate_document(source, &document, input_path)?;
    Ok(CheckedEvaluation { document })
}

fn validate_document(
    source: &dyn ByteSource,
    document: &EvaluationDocument,
    input_path: &Path,
) -> Result<(), ToolingError> {
    if document.format != FORMAT {
        return Err(reject(
            input_path.display().to_string(),
            "unsupported evaluation format",
        ));
    }
    identifier(&document.evaluation_id, "evaluation.evaluation_id")?;
    bounded_nonempty(&document.title, "evaluation.title", MAX_TEXT_BYTES)?;
    bounded_nonempty(
        &document.study.question,
        "evaluation.study.question",
        MAX_TEXT_BYTES,
    )?;
    bounded_nonempty(
        &document.study.description,
        "evaluation.study.description",
        MAX_TEXT_BYTES,
    )?;
    bounded_items(document.metrics.len(), "evaluation.metrics")?;
    bounded_items(document.participants.len(), "evaluation.participants")?;
    bounded_items(document.tasks.len(), "evaluation.tasks")?;
    bounded_items(document.observations.len(), "evaluation.observations")?;
    bounded_items(document.exclusions.len(), "evaluation.exclusions")?;
    bounded_items(document.evidence.len(), "evaluation.evidence")?;
    if document.metrics.is_empty() || document.participants.is_empty() || document.tasks.is_empty()
    {
        return Err(reject(
            "evaluation",
            "at least one metric, participant, and task is required",
        ));
    }
    if document.participants.len() * document.tasks.len() > MAX_PAIRS {
        return Err(reject(
            "evaluation",
            "declared participant/task matrix exceeds 4096 pairs",
        ));
    }
    validate_condition(
        &document.conditions.baseline,
        "baseline",
        "evaluation.conditions.baseline",
    )?;
    validate_condition(
        &document.conditions.treatment,
        "treatment",
        "evaluation.conditions.treatment",
    )?;

    let mut metric_ids = HashSet::new();
    let mut metrics_by_id = HashMap::new();
    for metric in &document.metrics {
        identifier(&metric.id, "evaluation.metric.id")?;
        if !metric_ids.insert(metric.id.as_str()) {
            return Err(reject(
                "evaluation.metric.id",
                "duplicate metric identifier",
            ));
        }
        bounded_nonempty(&metric.label, "evaluation.metric.label", MAX_TEXT_BYTES)?;
        bounded_nonempty(&metric.unit, "evaluation.metric.unit", MAX_TEXT_BYTES)?;
        if let Some(minimum) = metric.minimum
            && !minimum.is_finite()
        {
            return Err(reject(
                "evaluation.metric.minimum",
                "metric bound must be finite",
            ));
        }
        if let Some(maximum) = metric.maximum
            && !maximum.is_finite()
        {
            return Err(reject(
                "evaluation.metric.maximum",
                "metric bound must be finite",
            ));
        }
        if let (Some(minimum), Some(maximum)) = (metric.minimum, metric.maximum)
            && minimum > maximum
        {
            return Err(reject(
                "evaluation.metric",
                "metric minimum must not exceed maximum",
            ));
        }
        metrics_by_id.insert(metric.id.as_str(), metric);
    }

    let mut participant_ids = HashSet::new();
    for participant in &document.participants {
        identifier(&participant.id, "evaluation.participant.id")?;
        if !participant_ids.insert(participant.id.as_str()) {
            return Err(reject(
                "evaluation.participant.id",
                "duplicate participant identifier",
            ));
        }
        bounded_nonempty(
            &participant.label,
            "evaluation.participant.label",
            MAX_TEXT_BYTES,
        )?;
    }
    let mut task_ids = HashSet::new();
    for task in &document.tasks {
        identifier(&task.id, "evaluation.task.id")?;
        if !task_ids.insert(task.id.as_str()) {
            return Err(reject("evaluation.task.id", "duplicate task identifier"));
        }
        bounded_nonempty(&task.label, "evaluation.task.label", MAX_TEXT_BYTES)?;
    }

    let mut observation_ids = HashSet::new();
    let mut observation_keys = HashSet::new();
    for observation in &document.observations {
        identifier(&observation.id, "evaluation.observation.id")?;
        if !observation_ids.insert(observation.id.as_str()) {
            return Err(reject(
                "evaluation.observation.id",
                "duplicate observation identifier",
            ));
        }
        if !participant_ids.contains(observation.participant_id.as_str()) {
            return Err(reject(
                "evaluation.observation.participant_id",
                "observation references an unknown participant",
            ));
        }
        if !task_ids.contains(observation.task_id.as_str()) {
            return Err(reject(
                "evaluation.observation.task_id",
                "observation references an unknown task",
            ));
        }
        if !observation_keys.insert((
            observation.participant_id.as_str(),
            observation.task_id.as_str(),
            observation.condition,
        )) {
            return Err(reject(
                "evaluation.observation",
                "duplicate participant/task/condition observation",
            ));
        }
        bounded_items(observation.metrics.len(), "evaluation.observation.metrics")?;
        match observation.status {
            ObservationStatus::Complete => {
                if let Some(note) = &observation.note {
                    bounded_nonempty(note, "evaluation.observation.note", MAX_TEXT_BYTES)?;
                }
                if observation.metrics.len() != metric_ids.len() {
                    return Err(reject(
                        "evaluation.observation.metrics",
                        "complete observations must provide every declared metric exactly once",
                    ));
                }
            }
            ObservationStatus::Failed | ObservationStatus::Missing => {
                if observation.status == ObservationStatus::Missing
                    && !observation.metrics.is_empty()
                {
                    return Err(reject(
                        "evaluation.observation.metrics",
                        "missing observations cannot provide metric values",
                    ));
                }
                let Some(note) = &observation.note else {
                    return Err(reject(
                        "evaluation.observation.note",
                        "failed or missing observations require a visible note",
                    ));
                };
                bounded_nonempty(note, "evaluation.observation.note", MAX_TEXT_BYTES)?;
            }
        }
        let mut seen_metrics = HashSet::new();
        for metric_value in &observation.metrics {
            if !metric_value.value.is_finite() {
                return Err(reject(
                    "evaluation.observation.metrics.value",
                    "metric value must be finite",
                ));
            }
            let Some(metric) = metrics_by_id.get(metric_value.metric_id.as_str()) else {
                return Err(reject(
                    "evaluation.observation.metrics.metric_id",
                    "observation references an unknown metric",
                ));
            };
            if !seen_metrics.insert(metric_value.metric_id.as_str()) {
                return Err(reject(
                    "evaluation.observation.metrics.metric_id",
                    "duplicate metric value in one observation",
                ));
            }
            if let Some(minimum) = metric.minimum
                && metric_value.value < minimum
            {
                return Err(reject(
                    "evaluation.observation.metrics.value",
                    "metric value is below its declared minimum",
                ));
            }
            if let Some(maximum) = metric.maximum
                && metric_value.value > maximum
            {
                return Err(reject(
                    "evaluation.observation.metrics.value",
                    "metric value exceeds its declared maximum",
                ));
            }
        }
    }

    let mut exclusion_keys = HashSet::new();
    for exclusion in &document.exclusions {
        if !participant_ids.contains(exclusion.participant_id.as_str())
            || !task_ids.contains(exclusion.task_id.as_str())
        {
            return Err(reject(
                "evaluation.exclusion",
                "exclusion references an unknown participant or task",
            ));
        }
        if !exclusion_keys.insert((
            exclusion.participant_id.as_str(),
            exclusion.task_id.as_str(),
        )) {
            return Err(reject("evaluation.exclusion", "duplicate exclusion pair"));
        }
        bounded_nonempty(
            &exclusion.reason,
            "evaluation.exclusion.reason",
            MAX_TEXT_BYTES,
        )?;
    }

    if document.evidence.is_empty() {
        return Err(reject(
            "evaluation.evidence",
            "at least one digest-bound evidence row is required",
        ));
    }
    let mut evidence_ids = HashSet::new();
    let mut evidence_paths = HashSet::new();
    let mut evidence_digests = HashSet::new();
    let mut referenced_observations = HashSet::new();
    for evidence in &document.evidence {
        identifier(&evidence.id, "evaluation.evidence.id")?;
        if !evidence_ids.insert(evidence.id.as_str()) {
            return Err(reject(
                "evaluation.evidence.id",
                "duplicate evidence identifier",
            ));
        }
        if evidence.subject != document.evaluation_id {
            return Err(reject(
                "evaluation.evidence.subject",
                "evidence subject must equal evaluation_id",
            ));
        }
        bounded_nonempty(
            &evidence.source_locator,
            "evaluation.evidence.source_locator",
            MAX_PATH_BYTES,
        )?;
        bounded_nonempty(
            &evidence.provenance,
            "evaluation.evidence.provenance",
            MAX_TEXT_BYTES,
        )?;
        if !valid_digest(&evidence.sha256) {
            return Err(reject(
                "evaluation.evidence.sha256",
                "expected sha256:<64 lowercase hexadecimal characters>",
            ));
        }
        let relative = safe_relative(&evidence.path, "evaluation.evidence.path")?;
        let (resource_path, bytes) = source.read(&relative, MAX_EVIDENCE_BYTES)?;
        if sha256_digest(&bytes).to_string() != evidence.sha256 {
            return Err(reject(
                resource_path.display().to_string(),
                "evidence digest does not match the bound local bytes",
            ));
        }
        if !evidence_paths.insert(evidence.path.as_str()) {
            return Err(reject(
                "evaluation.evidence.path",
                "byte resource path is repeated; de-duplicate evidence resources",
            ));
        }
        if !evidence_digests.insert(evidence.sha256.as_str()) {
            return Err(reject(
                "evaluation.evidence.sha256",
                "byte resource digest is repeated; de-duplicate evidence resources",
            ));
        }
        bounded_items(
            evidence.observation_ids.len(),
            "evaluation.evidence.observation_ids",
        )?;
        let mut local_observation_ids = HashSet::new();
        for observation_id in &evidence.observation_ids {
            if !local_observation_ids.insert(observation_id.as_str()) {
                return Err(reject(
                    "evaluation.evidence.observation_ids",
                    "duplicate observation reference in evidence row",
                ));
            }
            if !observation_ids.contains(observation_id.as_str()) {
                return Err(reject(
                    "evaluation.evidence.observation_ids",
                    "evidence references an unknown observation",
                ));
            }
            if matches!(
                (document.data_origin, evidence.kind),
                (DataOrigin::Synthetic, EvidenceKind::Synthetic)
                    | (DataOrigin::Observed, EvidenceKind::Observed)
            ) {
                referenced_observations.insert(observation_id.as_str());
            }
        }
    }
    if referenced_observations.len() != observation_ids.len() {
        return Err(reject(
            "evaluation.evidence.observation_ids",
            "every observation needs digest-bound evidence matching its declared data origin",
        ));
    }
    Ok(())
}

fn validate_condition(
    condition: &Condition,
    expected_id: &str,
    field: &str,
) -> Result<(), ToolingError> {
    if condition.id != expected_id {
        return Err(reject(
            field,
            "condition id must be exactly baseline or treatment",
        ));
    }
    bounded_nonempty(&condition.id, field, MAX_TEXT_BYTES)?;
    bounded_nonempty(&condition.label, field, MAX_TEXT_BYTES)?;
    bounded_nonempty(&condition.description, field, MAX_TEXT_BYTES)
}

fn metric_value(observation: &Observation, metric_id: &str) -> Option<f64> {
    observation
        .metrics
        .iter()
        .find(|metric| metric.metric_id == metric_id)
        .map(|metric| metric.value)
}

fn observation_status(observation: Option<&Observation>) -> &'static str {
    match observation {
        None => "absent",
        Some(observation) => match observation.status {
            ObservationStatus::Complete => "complete",
            ObservationStatus::Failed => "failed",
            ObservationStatus::Missing => "missing",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{fs, path::PathBuf};

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    struct Case {
        root: RepositoryRoot,
        directory: PathBuf,
    }

    impl Case {
        fn input(&self) -> &Path {
            Path::new("evaluation.json")
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    fn new_case(mut evaluation: Value) -> Result<Case, Box<dyn std::error::Error>> {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = std::env::temp_dir().canonicalize()?.join(format!(
            "evaluation-consumer-test-{}-{}-{}",
            std::process::id(),
            suffix,
            NEXT_CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory)?;
        let evidence = b"evaluation evidence bytes\n";
        fs::write(directory.join("evidence.txt"), evidence)?;
        evaluation["evidence"][0]["sha256"] = Value::String(sha256_digest(evidence).to_string());
        fs::write(
            directory.join("evaluation.json"),
            serde_json::to_vec(&evaluation)?,
        )?;
        let root = RepositoryRoot::open_absolute(&directory)?;
        Ok(Case { root, directory })
    }

    fn base_evaluation() -> Value {
        json!({
            "format": FORMAT,
            "evaluation_id": "evaluation-test",
            "title": "Consumer validation test",
            "data_origin": "synthetic",
            "study": {
                "question": "Can paired arithmetic retain visible boundaries?",
                "description": "A bounded test protocol."
            },
            "conditions": {
                "baseline": {
                    "id": "baseline",
                    "label": "Baseline",
                    "description": "Declared baseline."
                },
                "treatment": {
                    "id": "treatment",
                    "label": "Treatment",
                    "description": "Declared treatment."
                }
            },
            "metrics": [{
                "id": "correctness",
                "label": "Correctness",
                "unit": "proportion",
                "direction": "higher_is_better",
                "minimum": 0.0,
                "maximum": 1.0
            }],
            "participants": [
                {"id": "p1", "label": "Participant one"},
                {"id": "p2", "label": "Participant two"}
            ],
            "tasks": [
                {"id": "t1", "label": "Task one"},
                {"id": "t2", "label": "Task two"}
            ],
            "observations": [
                {
                    "id": "o-p1-t1-b",
                    "participant_id": "p1",
                    "task_id": "t1",
                    "condition": "baseline",
                    "status": "complete",
                    "metrics": [{"metric_id": "correctness", "value": 0.5}],
                    "note": null
                },
                {
                    "id": "o-p1-t1-x",
                    "participant_id": "p1",
                    "task_id": "t1",
                    "condition": "treatment",
                    "status": "complete",
                    "metrics": [{"metric_id": "correctness", "value": 0.75}],
                    "note": null
                },
                {
                    "id": "o-p2-t1-b",
                    "participant_id": "p2",
                    "task_id": "t1",
                    "condition": "baseline",
                    "status": "complete",
                    "metrics": [{"metric_id": "correctness", "value": 0.6}],
                    "note": null
                },
                {
                    "id": "o-p2-t1-x",
                    "participant_id": "p2",
                    "task_id": "t1",
                    "condition": "treatment",
                    "status": "failed",
                    "metrics": [],
                    "note": "timeout before outcome"
                }
            ],
            "exclusions": [{
                "participant_id": "p2",
                "task_id": "t2",
                "reason": "task was not assigned"
            }],
            "evidence": [{
                "id": "evidence-one",
                "path": "evidence.txt",
                "sha256": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "kind": "synthetic",
                "subject": "evaluation-test",
                "source_locator": "fixture:test",
                "provenance": "test-owned bytes",
                "observation_ids": [
                    "o-p1-t1-b",
                    "o-p1-t1-x",
                    "o-p2-t1-b",
                    "o-p2-t1-x"
                ]
            }]
        })
    }

    /// A supplied closure: each file's name and bytes.
    type SuppliedFiles = Vec<(String, Vec<u8>)>;
    /// The case directory as an exact supplied closure.
    fn supplied(case: &Case) -> Result<SuppliedFiles, Box<dyn std::error::Error>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&case.directory)? {
            let entry = entry?;
            files.push((
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path())?,
            ));
        }
        Ok(files)
    }

    fn with_set<T>(
        files: &[(String, Vec<u8>)],
        run: impl FnOnce(&ArtifactSet<'_>) -> T,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let sealed: Vec<_> = files
            .iter()
            .map(|(path, bytes)| critx_wire::SealedArtifact { key: path, bytes })
            .collect();
        Ok(run(&ArtifactSet::new(&sealed, Default::default())?))
    }

    #[test]
    fn supplied_closure_gets_the_checkout_result_and_refusals()
    -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_evaluation())?;
        let mut files = supplied(&case)?;
        let input = case.input();
        assert_eq!(
            with_set(&files, |set| evaluate_artifacts(set, input))??,
            evaluate(&case.root, input)?
        );
        for (path, bytes) in &mut files {
            if path == "evidence.txt" {
                bytes.push(b'!');
            }
        }
        let refused = with_set(&files, |set| evaluate_artifacts(set, input))?;
        assert!(
            matches!(
                &refused,
                Err(ToolingError::InvalidDocument { path, reason })
                    if path == "evidence.txt" && reason.contains("digest does not match")
            ),
            "{refused:?}"
        );
        Ok(())
    }

    #[test]
    fn positive_evaluation_reports_deltas_and_boundaries() -> Result<(), Box<dyn std::error::Error>>
    {
        let case = new_case(base_evaluation())?;
        let result = evaluate(&case.root, case.input())?;
        assert_eq!(result["status"], "evaluated");
        assert_eq!(result["data_origin"], "synthetic");
        assert_eq!(result["observations_checked"], 4);
        assert_eq!(result["observation_status_counts"]["failed"], 1);
        let summary = &result["metric_summaries"][0];
        assert_eq!(summary["paired_denominator"], 1);
        assert_eq!(summary["deltas"][0]["delta"], 0.25);
        assert_eq!(result["missing_pairs"][0]["participant_id"], "p1");
        assert_eq!(result["missing_pairs"][0]["task_id"], "t2");
        assert_eq!(result["failed_outcomes"][0]["participant_id"], "p2");
        assert_eq!(result["observations"][3]["note"], "timeout before outcome");
        assert_eq!(result["exclusions"][0]["reason"], "task was not assigned");
        Ok(())
    }

    #[test]
    fn evidence_mutation_is_rejected_after_initial_evaluation()
    -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_evaluation())?;
        evaluate(&case.root, case.input())?;
        fs::write(case.directory.join("evidence.txt"), b"mutated evidence\n")?;
        assert!(evaluate(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_observations_and_unknown_ids_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        let duplicate = evaluation["observations"][0].clone();
        evaluation["observations"]
            .as_array_mut()
            .ok_or_else(|| std::io::Error::other("observations"))?
            .push(duplicate);
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());

        let mut evaluation = base_evaluation();
        evaluation["observations"][0]["participant_id"] = json!("unknown-participant");
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn inconsistent_status_and_duplicate_metric_rows_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["observations"][3]["status"] = json!("missing");
        evaluation["observations"][3]["metrics"] =
            json!([{"metric_id": "correctness", "value": 0.25}]);
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());

        let mut evaluation = base_evaluation();
        evaluation["observations"][0]["metrics"] = json!([
            {"metric_id": "correctness", "value": 0.5},
            {"metric_id": "correctness", "value": 0.6}
        ]);
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn invalid_bounds_and_missing_failure_notes_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["metrics"][0]["minimum"] = json!(2.0);
        evaluation["metrics"][0]["maximum"] = json!(1.0);
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());

        let mut evaluation = base_evaluation();
        evaluation["observations"][3]["note"] = Value::Null;
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn failed_measurements_and_excluded_originals_remain_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["observations"][3]["metrics"] = json!([{"metric_id":"correctness","value":0.0}]);
        let case = new_case(evaluation.clone())?;
        let result = evaluate(&case.root, case.input())?;
        assert_eq!(result["metric_summaries"][0]["paired_denominator"], 2);
        assert_eq!(result["metric_summaries"][0]["deltas"][1]["delta"], -0.6);
        assert_eq!(
            result["metric_summaries"][0]["deltas"][1]["treatment_status"],
            "failed"
        );
        evaluation["exclusions"] =
            json!([{"participant_id":"p2","task_id":"t1","reason":"precommitted task mismatch"}]);
        let case = new_case(evaluation)?;
        let result = evaluate(&case.root, case.input())?;
        assert_eq!(result["metric_summaries"][0]["paired_denominator"], 1);
        assert_eq!(result["observations"][3]["metrics"][0]["value"], 0.0);
        assert_eq!(result["observations"][3]["note"], "timeout before outcome");
        assert_eq!(
            result["exclusions"][0]["reason"],
            "precommitted task mismatch"
        );
        Ok(())
    }

    #[test]
    fn origin_mismatch_and_unrepresentable_arithmetic_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["data_origin"] = json!("observed");
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());
        let mut evaluation = base_evaluation();
        evaluation["metrics"][0]["minimum"] = Value::Null;
        evaluation["metrics"][0]["maximum"] = Value::Null;
        evaluation["observations"][0]["metrics"][0]["value"] = json!(-f64::MAX);
        evaluation["observations"][1]["metrics"][0]["value"] = json!(f64::MAX);
        let case = new_case(evaluation)?;
        assert!(evaluate(&case.root, case.input()).is_err());
        Ok(())
    }

    #[test]
    fn participant_task_expansion_is_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["participants"] = Value::Array(
            (0..65)
                .map(|n| json!({"id":format!("p{n}"),"label":"participant"}))
                .collect(),
        );
        evaluation["tasks"] = Value::Array(
            (0..65)
                .map(|n| json!({"id":format!("t{n}"),"label":"task"}))
                .collect(),
        );
        let case = new_case(evaluation)?;
        let result = evaluate(&case.root, case.input());
        assert!(result.is_err());
        let error = result
            .err()
            .ok_or_else(|| std::io::Error::other("matrix is too large"))?;
        assert!(error.to_string().contains("4096 pairs"));
        Ok(())
    }
}
