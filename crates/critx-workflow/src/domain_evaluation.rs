//! Closed, descriptive domain evaluation with typed criterion/case cells.
//!
//! This format deliberately differs from the paired numeric study format.  It
//! records declared criterion contracts and local evidence bindings while
//! retaining missing, failed, absent, and excluded population.  It does not
//! infer acceptance, causality, or truth from a checked document.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use critx_wire::sha256_digest;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ToolingError;
use crate::workspace::{
    ByteSource, bounded_items, bounded_nonempty, identifier, reject, safe_relative, valid_digest,
};

pub(crate) const FORMAT: &str = "critx-domain-evaluation/hephaestus";
const RESULT_FORMAT: &str = "critx-domain-evaluation-result/hephaestus";
const MAX_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CELLS: usize = 4096;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_PATH_BYTES: usize = 512;
const MAX_EXTENSION_BYTES: usize = 16 * 1024;
const MAX_EXTENSION_DEPTH: usize = 5;
const MAX_EXTENSION_NODES: usize = 256;

/// Validate one pre-decoded domain evaluation and return its descriptive result.
///
/// `evaluation::evaluate` performs the bounded source read and unique-key JSON
/// parse once, then dispatches here with the already decoded value.  Keeping
/// this entry point crate-visible prevents a second read or parser with
/// different limits while leaving the public CLI API in `evaluation`.
pub(crate) fn evaluate_value(
    source: &dyn ByteSource,
    input_path: &Path,
    value: Value,
) -> Result<Value, ToolingError> {
    if !value.is_object() {
        return Err(reject(
            input_path.display().to_string(),
            "domain evaluation must be one JSON object",
        ));
    }
    let document: DomainEvaluation = serde_json::from_value(value).map_err(|_| {
        reject(
            input_path.display().to_string(),
            "domain evaluation does not match its closed format",
        )
    })?;
    validate_document(source, &document, input_path)?;
    Ok(render_result(document))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DomainEvaluation {
    format: String,
    evaluation_id: String,
    title: String,
    data_origin: DataOrigin,
    domain: DomainIdentity,
    profile: DomainIdentity,
    question: String,
    criteria: Vec<Criterion>,
    cases: Vec<Case>,
    records: Vec<Record>,
    exclusions: Vec<Exclusion>,
    evidence: Vec<Evidence>,
    #[serde(default)]
    extensions: Vec<Extension>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum DataOrigin {
    Synthetic,
    Observed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DomainIdentity {
    id: String,
    label: String,
    description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Criterion {
    id: String,
    label: String,
    kind: CriterionKind,
    unit: Option<String>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    #[serde(default)]
    categories: Vec<String>,
    max_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CriterionKind {
    Numeric,
    Boolean,
    Category,
    Text,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    label: String,
    description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    case_id: String,
    criterion_id: String,
    status: RecordStatus,
    #[serde(default)]
    value: Option<Value>,
    note: Option<String>,
    evidence_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RecordStatus {
    Complete,
    Failed,
    Missing,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Exclusion {
    case_id: String,
    criterion_id: Option<String>,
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
    record_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Extension {
    namespace: String,
    name: String,
    value: Value,
}

fn validate_document(
    source: &dyn ByteSource,
    document: &DomainEvaluation,
    input_path: &Path,
) -> Result<(), ToolingError> {
    if document.format != FORMAT {
        return Err(reject(
            input_path.display().to_string(),
            "unsupported domain evaluation format",
        ));
    }
    identifier(&document.evaluation_id, "domain.evaluation_id")?;
    bounded_nonempty(&document.title, "domain.title", MAX_TEXT_BYTES)?;
    bounded_nonempty(&document.question, "domain.question", MAX_TEXT_BYTES)?;
    validate_identity(&document.domain, "domain.domain")?;
    validate_identity(&document.profile, "domain.profile")?;

    bounded_items(document.criteria.len(), "domain.criteria")?;
    bounded_items(document.cases.len(), "domain.cases")?;
    bounded_items(document.records.len(), "domain.records")?;
    bounded_items(document.exclusions.len(), "domain.exclusions")?;
    bounded_items(document.evidence.len(), "domain.evidence")?;
    bounded_items(document.extensions.len(), "domain.extensions")?;
    if document.criteria.is_empty() || document.cases.is_empty() {
        return Err(reject(
            "domain",
            "at least one criterion and case is required",
        ));
    }
    let cell_count = document
        .criteria
        .len()
        .checked_mul(document.cases.len())
        .ok_or_else(|| reject("domain", "criterion/case matrix exceeds its finite bound"))?;
    if cell_count > MAX_CELLS {
        return Err(reject(
            "domain",
            "declared criterion/case matrix exceeds 4096 cells",
        ));
    }

    let mut criteria_by_id = HashMap::new();
    let mut criterion_ids = HashSet::new();
    for criterion in &document.criteria {
        identifier(&criterion.id, "domain.criterion.id")?;
        if !criterion_ids.insert(criterion.id.as_str()) {
            return Err(reject(
                "domain.criterion.id",
                "duplicate criterion identifier",
            ));
        }
        bounded_nonempty(&criterion.label, "domain.criterion.label", MAX_TEXT_BYTES)?;
        validate_criterion(criterion)?;
        criteria_by_id.insert(criterion.id.as_str(), criterion);
    }

    let mut case_ids = HashSet::new();
    for case in &document.cases {
        identifier(&case.id, "domain.case.id")?;
        if !case_ids.insert(case.id.as_str()) {
            return Err(reject("domain.case.id", "duplicate case identifier"));
        }
        bounded_nonempty(&case.label, "domain.case.label", MAX_TEXT_BYTES)?;
        bounded_nonempty(&case.description, "domain.case.description", MAX_TEXT_BYTES)?;
    }

    let mut records_by_cell = HashMap::new();
    let mut record_ids = HashSet::new();
    for record in &document.records {
        identifier(&record.id, "domain.record.id")?;
        if !record_ids.insert(record.id.as_str()) {
            return Err(reject("domain.record.id", "duplicate record identifier"));
        }
        if !case_ids.contains(record.case_id.as_str()) {
            return Err(reject(
                "domain.record.case_id",
                "record references an unknown case",
            ));
        }
        let Some(criterion) = criteria_by_id.get(record.criterion_id.as_str()) else {
            return Err(reject(
                "domain.record.criterion_id",
                "record references an unknown criterion",
            ));
        };
        if records_by_cell
            .insert(
                (record.case_id.as_str(), record.criterion_id.as_str()),
                record,
            )
            .is_some()
        {
            return Err(reject("domain.record", "duplicate case/criterion record"));
        }
        bounded_items(record.evidence_ids.len(), "domain.record.evidence_ids")?;
        if record.evidence_ids.is_empty() {
            return Err(reject(
                "domain.record.evidence_ids",
                "each record needs at least one evidence identifier",
            ));
        }
        let mut record_evidence_ids = HashSet::new();
        for evidence_id in &record.evidence_ids {
            identifier(evidence_id, "domain.record.evidence_ids")?;
            if !record_evidence_ids.insert(evidence_id.as_str()) {
                return Err(reject(
                    "domain.record.evidence_ids",
                    "duplicate evidence identifier in one record",
                ));
            }
        }
        validate_record(record, criterion)?;
    }

    let mut exclusion_keys = HashSet::new();
    for exclusion in &document.exclusions {
        if !case_ids.contains(exclusion.case_id.as_str()) {
            return Err(reject(
                "domain.exclusion.case_id",
                "exclusion references an unknown case",
            ));
        }
        if let Some(criterion_id) = &exclusion.criterion_id
            && !criteria_by_id.contains_key(criterion_id.as_str())
        {
            return Err(reject(
                "domain.exclusion.criterion_id",
                "exclusion references an unknown criterion",
            ));
        }
        if !exclusion_keys.insert((
            exclusion.case_id.as_str(),
            exclusion.criterion_id.as_deref(),
        )) {
            return Err(reject(
                "domain.exclusion",
                "duplicate case/criterion exclusion",
            ));
        }
        bounded_nonempty(&exclusion.reason, "domain.exclusion.reason", MAX_TEXT_BYTES)?;
    }

    if document.evidence.is_empty() {
        return Err(reject(
            "domain.evidence",
            "at least one digest-bound evidence row is required",
        ));
    }
    let mut evidence_ids = HashSet::new();
    let mut evidence_paths = HashSet::new();
    let mut evidence_digests = HashSet::new();
    let mut evidence_by_id = HashMap::new();
    let mut matching_record_refs = HashSet::new();
    for evidence in &document.evidence {
        identifier(&evidence.id, "domain.evidence.id")?;
        if !evidence_ids.insert(evidence.id.as_str()) {
            return Err(reject(
                "domain.evidence.id",
                "duplicate evidence identifier",
            ));
        }
        evidence_by_id.insert(evidence.id.as_str(), evidence);
        if evidence.subject != document.evaluation_id {
            return Err(reject(
                "domain.evidence.subject",
                "evidence subject must equal evaluation_id",
            ));
        }
        bounded_nonempty(
            &evidence.source_locator,
            "domain.evidence.source_locator",
            MAX_PATH_BYTES,
        )?;
        bounded_nonempty(
            &evidence.provenance,
            "domain.evidence.provenance",
            MAX_TEXT_BYTES,
        )?;
        if !valid_digest(&evidence.sha256) {
            return Err(reject(
                "domain.evidence.sha256",
                "expected sha256:<64 lowercase hexadecimal characters>",
            ));
        }
        let relative = safe_relative(&evidence.path, "domain.evidence.path")?;
        let (resource_path, bytes) = source.read(&relative, MAX_EVIDENCE_BYTES)?;
        if sha256_digest(&bytes).to_string() != evidence.sha256 {
            return Err(reject(
                resource_path.display().to_string(),
                "evidence digest does not match the bound local bytes",
            ));
        }
        if !evidence_paths.insert(evidence.path.as_str()) {
            return Err(reject(
                "domain.evidence.path",
                "byte resource path is repeated; de-duplicate evidence resources",
            ));
        }
        if !evidence_digests.insert(evidence.sha256.as_str()) {
            return Err(reject(
                "domain.evidence.sha256",
                "byte resource digest is repeated; de-duplicate evidence resources",
            ));
        }
        bounded_items(evidence.record_ids.len(), "domain.evidence.record_ids")?;
        if evidence.record_ids.is_empty() {
            return Err(reject(
                "domain.evidence.record_ids",
                "each evidence row needs at least one record identifier",
            ));
        }
        let mut local_record_ids = HashSet::new();
        for record_id in &evidence.record_ids {
            if !local_record_ids.insert(record_id.as_str()) {
                return Err(reject(
                    "domain.evidence.record_ids",
                    "duplicate record reference in evidence row",
                ));
            }
            if !record_ids.contains(record_id.as_str()) {
                return Err(reject(
                    "domain.evidence.record_ids",
                    "evidence references an unknown record",
                ));
            }
            if matches!(
                (document.data_origin, evidence.kind),
                (DataOrigin::Synthetic, EvidenceKind::Synthetic)
                    | (DataOrigin::Observed, EvidenceKind::Observed)
            ) {
                matching_record_refs.insert(record_id.as_str());
            }
        }
    }
    for record in &document.records {
        for evidence_id in &record.evidence_ids {
            let Some(evidence) = evidence_by_id.get(evidence_id.as_str()) else {
                return Err(reject(
                    "domain.record.evidence_ids",
                    "record references an unknown evidence identifier",
                ));
            };
            if !evidence
                .record_ids
                .iter()
                .any(|record_id| record_id == &record.id)
            {
                return Err(reject(
                    "domain.record.evidence_ids",
                    "record/evidence references must agree in both directions",
                ));
            }
        }
    }
    if matching_record_refs.len() != record_ids.len() {
        return Err(reject(
            "domain.evidence.record_ids",
            "every record needs digest-bound evidence matching its declared data origin",
        ));
    }

    let mut extension_keys = HashSet::new();
    for extension in &document.extensions {
        validate_namespace(&extension.namespace, "domain.extension.namespace")?;
        identifier(&extension.name, "domain.extension.name")?;
        if !extension_keys.insert((extension.namespace.as_str(), extension.name.as_str())) {
            return Err(reject(
                "domain.extension",
                "duplicate extension namespace/name",
            ));
        }
        validate_extension_value(&extension.value, "domain.extension.value")?;
    }
    Ok(())
}

fn validate_identity(identity: &DomainIdentity, field: &str) -> Result<(), ToolingError> {
    identifier(&identity.id, &format!("{field}.id"))?;
    bounded_nonempty(&identity.label, &format!("{field}.label"), MAX_TEXT_BYTES)?;
    bounded_nonempty(
        &identity.description,
        &format!("{field}.description"),
        MAX_TEXT_BYTES,
    )
}

fn validate_criterion(criterion: &Criterion) -> Result<(), ToolingError> {
    if let Some(unit) = &criterion.unit {
        bounded_nonempty(unit, "domain.criterion.unit", MAX_TEXT_BYTES)?;
    }
    if let Some(minimum) = criterion.minimum
        && !minimum.is_finite()
    {
        return Err(reject(
            "domain.criterion.minimum",
            "criterion bound must be finite",
        ));
    }
    if let Some(maximum) = criterion.maximum
        && !maximum.is_finite()
    {
        return Err(reject(
            "domain.criterion.maximum",
            "criterion bound must be finite",
        ));
    }
    if let (Some(minimum), Some(maximum)) = (criterion.minimum, criterion.maximum)
        && minimum > maximum
    {
        return Err(reject(
            "domain.criterion",
            "criterion minimum must not exceed maximum",
        ));
    }
    bounded_items(criterion.categories.len(), "domain.criterion.categories")?;
    let mut categories = HashSet::new();
    for category in &criterion.categories {
        bounded_nonempty(category, "domain.criterion.categories", MAX_TEXT_BYTES)?;
        if !categories.insert(category.as_str()) {
            return Err(reject(
                "domain.criterion.categories",
                "duplicate category value",
            ));
        }
    }
    if let Some(max_bytes) = criterion.max_bytes
        && (max_bytes == 0 || max_bytes > MAX_TEXT_BYTES)
    {
        return Err(reject(
            "domain.criterion.max_bytes",
            "text bound must be between 1 and 4096 bytes",
        ));
    }
    match criterion.kind {
        CriterionKind::Numeric => {
            if !criterion.categories.is_empty() || criterion.max_bytes.is_some() {
                return Err(reject(
                    "domain.criterion",
                    "numeric criteria cannot declare categories or max_bytes",
                ));
            }
        }
        CriterionKind::Boolean => {
            if criterion.unit.is_some()
                || criterion.minimum.is_some()
                || criterion.maximum.is_some()
                || !criterion.categories.is_empty()
                || criterion.max_bytes.is_some()
            {
                return Err(reject(
                    "domain.criterion",
                    "boolean criteria only declare id, label, and kind",
                ));
            }
        }
        CriterionKind::Category => {
            if criterion.categories.is_empty()
                || criterion.unit.is_some()
                || criterion.minimum.is_some()
                || criterion.maximum.is_some()
                || criterion.max_bytes.is_some()
            {
                return Err(reject(
                    "domain.criterion",
                    "category criteria require unique categories and no numeric/text bounds",
                ));
            }
        }
        CriterionKind::Text => {
            if criterion.unit.is_some()
                || criterion.minimum.is_some()
                || criterion.maximum.is_some()
                || !criterion.categories.is_empty()
            {
                return Err(reject(
                    "domain.criterion",
                    "text criteria only allow an optional max_bytes bound",
                ));
            }
        }
    }
    Ok(())
}

fn validate_record(record: &Record, criterion: &Criterion) -> Result<(), ToolingError> {
    match record.status {
        RecordStatus::Complete => {
            let Some(value) = &record.value else {
                return Err(reject(
                    "domain.record.value",
                    "complete records require a typed value",
                ));
            };
            validate_typed_value(value, criterion, "domain.record.value")?;
            if let Some(note) = &record.note {
                bounded_nonempty(note, "domain.record.note", MAX_TEXT_BYTES)?;
            }
        }
        RecordStatus::Failed => {
            let Some(note) = &record.note else {
                return Err(reject(
                    "domain.record.note",
                    "failed records require a visible note",
                ));
            };
            bounded_nonempty(note, "domain.record.note", MAX_TEXT_BYTES)?;
            if let Some(value) = &record.value {
                validate_typed_value(value, criterion, "domain.record.value")?;
            }
        }
        RecordStatus::Missing => {
            if record.value.is_some() {
                return Err(reject(
                    "domain.record.value",
                    "missing records cannot provide a criterion value",
                ));
            }
            let Some(note) = &record.note else {
                return Err(reject(
                    "domain.record.note",
                    "missing records require a visible note",
                ));
            };
            bounded_nonempty(note, "domain.record.note", MAX_TEXT_BYTES)?;
        }
    }
    Ok(())
}

fn validate_typed_value(
    value: &Value,
    criterion: &Criterion,
    field: &str,
) -> Result<(), ToolingError> {
    match criterion.kind {
        CriterionKind::Numeric => {
            let Some(number) = value.as_f64() else {
                return Err(reject(field, "numeric criterion requires a JSON number"));
            };
            if !number.is_finite() {
                return Err(reject(field, "numeric criterion value must be finite"));
            }
            if criterion.minimum.is_some_and(|minimum| number < minimum)
                || criterion.maximum.is_some_and(|maximum| number > maximum)
            {
                return Err(reject(
                    field,
                    "numeric criterion value is outside its declared bounds",
                ));
            }
        }
        CriterionKind::Boolean => {
            if !value.is_boolean() {
                return Err(reject(field, "boolean criterion requires a JSON boolean"));
            }
        }
        CriterionKind::Category => {
            let Some(category) = value.as_str() else {
                return Err(reject(field, "category criterion requires a JSON string"));
            };
            if !criterion
                .categories
                .iter()
                .any(|allowed| allowed == category)
            {
                return Err(reject(
                    field,
                    "category criterion value is not one of its declared categories",
                ));
            }
        }
        CriterionKind::Text => {
            let Some(text) = value.as_str() else {
                return Err(reject(field, "text criterion requires a JSON string"));
            };
            bounded_nonempty(text, field, criterion.max_bytes.unwrap_or(MAX_TEXT_BYTES))?;
        }
    }
    Ok(())
}

fn render_result(document: DomainEvaluation) -> Value {
    let records_by_cell: HashMap<(&str, &str), &Record> = document
        .records
        .iter()
        .map(|record| {
            (
                (record.case_id.as_str(), record.criterion_id.as_str()),
                record,
            )
        })
        .collect();
    let mut cells = Vec::with_capacity(document.criteria.len() * document.cases.len());
    let mut missing_cells = Vec::new();
    let mut failed_records = Vec::new();
    let mut explicit_status_counts = [0_usize; 3];
    let mut excluded_cells = 0_usize;
    for case in &document.cases {
        for criterion in &document.criteria {
            let record = records_by_cell
                .get(&(case.id.as_str(), criterion.id.as_str()))
                .copied();
            let exclusion_reasons: Vec<&str> = document
                .exclusions
                .iter()
                .filter(|exclusion| {
                    exclusion.case_id == case.id
                        && exclusion
                            .criterion_id
                            .as_deref()
                            .is_none_or(|criterion_id| criterion_id == criterion.id)
                })
                .map(|exclusion| exclusion.reason.as_str())
                .collect();
            let excluded = !exclusion_reasons.is_empty();
            excluded_cells += usize::from(excluded);
            let status = record
                .map(|record| record_status_name(record.status))
                .unwrap_or("absent");
            if let Some(record) = record {
                match record.status {
                    RecordStatus::Complete => explicit_status_counts[0] += 1,
                    RecordStatus::Failed => {
                        explicit_status_counts[1] += 1;
                        failed_records.push(record_value(record));
                    }
                    RecordStatus::Missing => {
                        explicit_status_counts[2] += 1;
                        missing_cells.push(cell_value(
                            case,
                            criterion,
                            Some(record),
                            status,
                            excluded,
                            &exclusion_reasons,
                        ));
                    }
                }
            } else {
                missing_cells.push(serde_json::json!({
                    "case_id": case.id,
                    "criterion_id": criterion.id,
                    "status": "absent",
                    "excluded": excluded,
                    "exclusion_reasons": exclusion_reasons,
                }));
            }
            cells.push(cell_value(
                case,
                criterion,
                record,
                status,
                excluded,
                &exclusion_reasons,
            ));
        }
    }

    let data_origin_limits = match document.data_origin {
        DataOrigin::Synthetic => {
            "synthetic values are illustrative and do not represent independently observed measurements"
        }
        DataOrigin::Observed => {
            "observed values are reported as supplied and are not independently verified; data origin does not establish causality"
        }
    };
    serde_json::json!({
        "format": RESULT_FORMAT,
        "status": "evaluated",
        "semantics": "declared domain criteria, typed cells, checked local evidence bindings, and descriptive population accounting only; no acceptance, causality, confidence, proof, or authority established",
        "evaluation_id": document.evaluation_id,
        "data_origin": document.data_origin,
        "data_origin_limits": data_origin_limits,
        "title": document.title,
        "domain": document.domain,
        "profile": document.profile,
        "question": document.question,
        "criteria": document.criteria,
        "cases": document.cases,
        "records": document.records,
        "exclusions": document.exclusions,
        "extensions": document.extensions,
        "cells": cells,
        "missing_cells": missing_cells,
        "failed_records": failed_records,
        "record_status_counts": {
            "complete": explicit_status_counts[0],
            "failed": explicit_status_counts[1],
            "missing": explicit_status_counts[2],
        },
        "cell_population": {
            "declared": document.criteria.len() * document.cases.len(),
            "records_checked": document.records.len(),
            "absent": missing_cells.iter().filter(|cell| cell["status"] == "absent").count(),
            "excluded_cells": excluded_cells,
        },
        "evidence_checked": document.evidence.len(),
        "evidence": document.evidence,
        "acceptance": Value::Null,
        "causal_or_confidence_claim": Value::Null,
    })
}

fn record_value(record: &Record) -> Value {
    serde_json::json!({
        "record_id": record.id,
        "case_id": record.case_id,
        "criterion_id": record.criterion_id,
        "status": record.status,
        "value": record.value,
        "note": record.note,
        "evidence_ids": record.evidence_ids,
    })
}

fn cell_value(
    case: &Case,
    criterion: &Criterion,
    record: Option<&Record>,
    status: &str,
    excluded: bool,
    exclusion_reasons: &[&str],
) -> Value {
    let mut cell = serde_json::json!({
        "case_id": case.id,
        "criterion_id": criterion.id,
        "status": status,
        "excluded": excluded,
        "exclusion_reasons": exclusion_reasons,
    });
    if let Some(record) = record {
        cell["record_id"] = Value::String(record.id.clone());
        cell["evidence_ids"] = serde_json::json!(record.evidence_ids);
        if let Some(value) = &record.value {
            cell["value"] = value.clone();
        }
        if let Some(note) = &record.note {
            cell["note"] = Value::String(note.clone());
        }
    }
    cell
}

fn record_status_name(status: RecordStatus) -> &'static str {
    match status {
        RecordStatus::Complete => "complete",
        RecordStatus::Failed => "failed",
        RecordStatus::Missing => "missing",
    }
}

fn validate_namespace(value: &str, field: &str) -> Result<(), ToolingError> {
    bounded_nonempty(value, field, MAX_TEXT_BYTES)?;
    let pieces: Vec<&str> = value.split('.').collect();
    if pieces.len() < 2 || pieces.iter().any(|piece| identifier(piece, field).is_err()) {
        return Err(reject(
            field,
            "namespace must contain at least two identifier components",
        ));
    }
    Ok(())
}

fn validate_extension_value(value: &Value, field: &str) -> Result<(), ToolingError> {
    let serialized = serde_json::to_vec(value)
        .map_err(|_| reject(field, "extension value is not serializable"))?;
    if serialized.len() > MAX_EXTENSION_BYTES {
        return Err(reject(field, "extension value exceeds its byte bound"));
    }
    let mut nodes = 0_usize;
    inspect_extension_value(value, field, 0, &mut nodes)
}

fn inspect_extension_value(
    value: &Value,
    field: &str,
    depth: usize,
    nodes: &mut usize,
) -> Result<(), ToolingError> {
    *nodes += 1;
    if *nodes > MAX_EXTENSION_NODES || depth > MAX_EXTENSION_DEPTH {
        return Err(reject(
            field,
            "extension value exceeds its finite depth or node bound",
        ));
    }
    match value {
        Value::Null | Value::Bool(_) => Ok(()),
        Value::Number(number) => {
            if number.as_f64().is_none_or(|number| !number.is_finite()) {
                Err(reject(field, "extension numbers must be finite"))
            } else {
                Ok(())
            }
        }
        Value::String(text) => bounded_nonempty(text, field, MAX_TEXT_BYTES),
        Value::Array(values) => {
            bounded_items(values.len(), field)?;
            for value in values {
                inspect_extension_value(value, field, depth + 1, nodes)?;
            }
            Ok(())
        }
        Value::Object(values) => {
            bounded_items(values.len(), field)?;
            for (key, value) in values {
                bounded_nonempty(key, field, MAX_TEXT_BYTES)?;
                inspect_extension_value(value, field, depth + 1, nodes)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RepositoryRoot;
    use critx_wire::ArtifactSet;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{fs, path::PathBuf};

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    struct Case {
        root: RepositoryRoot,
        directory: PathBuf,
    }

    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    fn new_case(mut evaluation: Value) -> Result<Case, Box<dyn std::error::Error>> {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = std::env::temp_dir().canonicalize()?.join(format!(
            "domain-evaluation-consumer-test-{}-{}-{}",
            std::process::id(),
            suffix,
            NEXT_CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory)?;
        let evidence = b"domain evaluation evidence bytes\n";
        fs::write(directory.join("evidence.txt"), evidence)?;
        evaluation["evidence"][0]["sha256"] = Value::String(sha256_digest(evidence).to_string());
        fs::write(
            directory.join("domain.json"),
            serde_json::to_vec(&evaluation)?,
        )?;
        let root = RepositoryRoot::open_absolute(&directory)?;
        Ok(Case { root, directory })
    }

    fn base_evaluation() -> Value {
        json!({
            "format": FORMAT,
            "evaluation_id": "domain-evaluation-test",
            "title": "Domain consumer test",
            "data_origin": "synthetic",
            "domain": {
                "id": "workflow-observation",
                "label": "Workflow observation",
                "description": "A bounded domain."
            },
            "profile": {
                "id": "starter",
                "label": "Starter profile",
                "description": "A bounded profile."
            },
            "question": "Which cells remain visible?",
            "criteria": [
                {"id":"number","label":"Number","kind":"numeric","unit":"count","minimum":0.0,"maximum":10.0,"categories":[],"max_bytes":null},
                {"id":"flag","label":"Flag","kind":"boolean","unit":null,"minimum":null,"maximum":null,"categories":[],"max_bytes":null},
                {"id":"kind","label":"Kind","kind":"category","unit":null,"minimum":null,"maximum":null,"categories":["direct","recovered"],"max_bytes":null},
                {"id":"note","label":"Note","kind":"text","unit":null,"minimum":null,"maximum":null,"categories":[],"max_bytes":64}
            ],
            "cases": [
                {"id":"case-a","label":"Case A","description":"First case."},
                {"id":"case-b","label":"Case B","description":"Second case."}
            ],
            "records": [
                {"id":"r-a-number","case_id":"case-a","criterion_id":"number","status":"complete","value":2.0,"note":null,"evidence_ids":["evidence-one"]},
                {"id":"r-a-flag","case_id":"case-a","criterion_id":"flag","status":"complete","value":true,"note":null,"evidence_ids":["evidence-one"]},
                {"id":"r-a-note","case_id":"case-a","criterion_id":"note","status":"failed","value":null,"note":"capture failed","evidence_ids":["evidence-one"]},
                {"id":"r-b-number","case_id":"case-b","criterion_id":"number","status":"missing","value":null,"note":"not recorded","evidence_ids":["evidence-one"]},
                {"id":"r-b-flag","case_id":"case-b","criterion_id":"flag","status":"complete","value":false,"note":null,"evidence_ids":["evidence-one"]}
            ],
            "exclusions": [
                {"case_id":"case-b","criterion_id":"kind","reason":"not requested"}
            ],
            "evidence": [{
                "id":"evidence-one",
                "path":"evidence.txt",
                "sha256":"sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "kind":"synthetic",
                "subject":"domain-evaluation-test",
                "source_locator":"fixture:domain-cells",
                "provenance":"test-owned bytes",
                "record_ids":["r-a-number","r-a-flag","r-a-note","r-b-number","r-b-flag"]
            }],
            "extensions": [{
                "namespace":"example.org",
                "name":"display_hint",
                "value":{"retain_statuses":true}
            }]
        })
    }

    #[test]
    fn dispatch_preserves_typed_domain_population() -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_evaluation())?;
        let result = crate::evaluation::evaluate(&case.root, Path::new("domain.json"))?;
        assert_eq!(result["format"], RESULT_FORMAT);
        assert_eq!(result["record_status_counts"]["failed"], 1);
        assert_eq!(result["record_status_counts"]["missing"], 1);
        let missing_cells = result["missing_cells"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("missing cells"))?;
        assert_eq!(missing_cells.len(), 4);
        assert_eq!(result["failed_records"][0]["record_id"], "r-a-note");
        assert_eq!(result["cell_population"]["excluded_cells"], 1);
        assert_eq!(result["extensions"][0]["namespace"], "example.org");
        assert_eq!(result["acceptance"], Value::Null);
        Ok(())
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
    fn supplied_closure_gets_the_checkout_result() -> Result<(), Box<dyn std::error::Error>> {
        let case = new_case(base_evaluation())?;
        let files = supplied(&case)?;
        let input = Path::new("domain.json");
        assert_eq!(
            with_set(&files, |set| crate::evaluation::evaluate_artifacts(
                set, input
            ))??,
            crate::evaluation::evaluate(&case.root, input)?
        );
        Ok(())
    }

    #[test]
    fn typed_mismatch_is_rejected_before_rendering() -> Result<(), Box<dyn std::error::Error>> {
        let mut evaluation = base_evaluation();
        evaluation["records"][0]["value"] = json!(true);
        let case = new_case(evaluation)?;
        assert!(crate::evaluation::evaluate(&case.root, Path::new("domain.json")).is_err());
        Ok(())
    }
}
