//! Summarize `critx.test-discovery/1` and `critx.examination/1` artifacts alongside requirement traces.
use crate::{
    RepositoryRoot,
    add_loop::{Reader, input_key, present},
    lifecycle::Result,
    repo_graph::{EdgeKind, NodeKind, RepoGraph},
};
use critx_cert::{Examination, Outcome};
use critx_wire::{Bytes, Limits, sha256_hex};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Portable test-discovery manifest format consumed by `critx-cert`.
pub const DISCOVERY_FORMAT: &str = "critx.test-discovery/1";
/// Canonical examination record format emitted by `critx-cert`.
pub const EXAMINATION_FORMAT: &str = critx_cert::FORMAT;
/// Default workspace-relative test-discovery path probed during overview/status checks.
pub const DEFAULT_DISCOVERY_REL: &str = ".critx/test-discovery.json";
/// Default workspace-relative examination path probed during overview/status checks.
pub const DEFAULT_EXAMINATION_REL: &str = ".critx/examination.json";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryManifest {
    format: String,
    producer: String,
    suites: Vec<DiscoveredSuite>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveredSuite {
    suite: String,
    status: String,
    cases: Vec<DiscoveredCase>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveredCase {
    classname: String,
    name: String,
    ignored: bool,
}

/// Validate and summarize a `critx.test-discovery/1` JSON payload.
///
/// # Errors
/// Returns an error if the JSON exceeds Wire bounds, contains duplicate keys, or violates
/// the `critx.test-discovery/1` suite/case population rules.
pub fn summarize_discovery_bytes(path: &str, bytes: &[u8]) -> Result<Value> {
    let limits = Limits::default();
    let parsed = critx_wire::parse_bounded_json(bytes, limits.json)?;
    let manifest: DiscoveryManifest = serde_json::from_value(parsed)
        .map_err(|err| format!("invalid {DISCOVERY_FORMAT} at {path}: {err}"))?;
    if manifest.format != DISCOVERY_FORMAT {
        return Err(format!(
            "expected {DISCOVERY_FORMAT} at {path}, found {}",
            manifest.format
        )
        .into());
    }
    let producer = manifest.producer.trim();
    if producer.is_empty() || producer.chars().count() > 256 {
        return Err(format!("invalid discovery producer at {path}").into());
    }
    if manifest.suites.is_empty() {
        return Err(format!("discovery manifest at {path} must list at least one suite").into());
    }

    let mut seen_suites = BTreeSet::new();
    let mut listed_suites = 0_u64;
    let mut skipped_suites = 0_u64;
    let mut unavailable_suites = 0_u64;
    let mut unlisted_suites = Vec::new();
    let mut cases_total = 0_u64;
    let mut required_cases = 0_u64;
    let mut ignored_cases = 0_u64;

    for suite_row in manifest.suites {
        if suite_row.suite.trim().is_empty() || !seen_suites.insert(suite_row.suite.clone()) {
            return Err(format!("duplicate or blank suite {:?} in {path}", suite_row.suite).into());
        }
        match suite_row.status.as_str() {
            "listed" => listed_suites += 1,
            "skipped" => {
                skipped_suites += 1;
                unlisted_suites.push(json!({"suite": suite_row.suite, "status": "skipped"}));
            }
            "unavailable" => {
                unavailable_suites += 1;
                unlisted_suites.push(json!({"suite": suite_row.suite, "status": "unavailable"}));
            }
            other => {
                return Err(
                    format!("unsupported suite status {other:?} in {path}; expected listed, skipped, or unavailable")
                        .into(),
                );
            }
        }
        let mut seen_cases = BTreeSet::new();
        for case in suite_row.cases {
            if case.name.trim().is_empty() || !seen_cases.insert((case.classname, case.name)) {
                return Err(format!(
                    "duplicate or blank test case in suite {} at {path}",
                    suite_row.suite
                )
                .into());
            }
            cases_total += 1;
            if suite_row.status == "listed" {
                if case.ignored {
                    ignored_cases += 1;
                } else {
                    required_cases += 1;
                }
            }
        }
    }

    Ok(json!({
        "format": DISCOVERY_FORMAT,
        "path": path,
        "sha256": sha256_hex(bytes),
        "producer": manifest.producer,
        "suites_total": seen_suites.len() as u64,
        "listed_suites": listed_suites,
        "skipped_suites": skipped_suites,
        "unavailable_suites": unavailable_suites,
        "unlisted_suites": unlisted_suites,
        "cases_total": cases_total,
        "required_cases": required_cases,
        "ignored_cases": ignored_cases,
    }))
}

/// Validate and summarize a `critx.examination/1` JSON payload using `critx_cert::Examination`.
///
/// # Errors
/// Returns an error if `critx_cert::Examination::decode` rejects the payload.
pub fn summarize_examination_bytes(path: &str, bytes: &[u8]) -> Result<Value> {
    let exam = Examination::decode(bytes, &Limits::default())
        .map_err(|refusal| format!("invalid {EXAMINATION_FORMAT} at {path}: {refusal:?}"))?;
    let mut passed = 0_u64;
    let mut unknown = 0_u64;
    let mut failed = 0_u64;
    let mut not_checked = 0_u64;
    let mut required_total = 0_u64;
    let mut non_passing = Vec::new();

    for row in &exam.obligations {
        if row.required {
            required_total += 1;
        }
        match row.outcome {
            Outcome::Pass => passed += 1,
            Outcome::Unknown => {
                unknown += 1;
                non_passing.push(json!({
                    "criterion": row.criterion,
                    "target": row.target,
                    "outcome": "unknown",
                    "required": row.required,
                    "reason": row.reason,
                }));
            }
            Outcome::Fail => {
                failed += 1;
                non_passing.push(json!({
                    "criterion": row.criterion,
                    "target": row.target,
                    "outcome": "fail",
                    "required": row.required,
                    "reason": row.reason,
                }));
            }
            Outcome::NotChecked => not_checked += 1,
        }
    }

    Ok(json!({
        "format": EXAMINATION_FORMAT,
        "path": path,
        "sha256": sha256_hex(bytes),
        "purpose": exam.purpose,
        "complete": exam.complete(),
        "obligations_total": exam.obligations.len() as u64,
        "required_total": required_total,
        "passed": passed,
        "unknown": unknown,
        "failed": failed,
        "not_checked": not_checked,
        "non_passing": non_passing,
    }))
}

/// Build a requirement-to-implementation-and-test trace summary from a `RepoGraph`.
#[must_use]
pub fn summarize_requirement_trace(graph: &RepoGraph) -> Value {
    let mut node_by_id = BTreeMap::new();
    let mut req_ids = Vec::new();
    for node in &graph.nodes {
        node_by_id.insert(node.id.as_str(), node);
        if node.kind == NodeKind::Requirement {
            req_ids.push((node.id.as_str(), node.label.as_str()));
        }
    }
    req_ids.sort_unstable();

    let mut impl_by_req: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut ver_by_req: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for edge in &graph.edges {
        let Some(from_node) = node_by_id.get(edge.from.as_str()) else {
            continue;
        };
        let Some(to_node) = node_by_id.get(edge.to.as_str()) else {
            continue;
        };
        if to_node.kind != NodeKind::Requirement {
            continue;
        }
        let source_label = from_node
            .source
            .as_ref()
            .map_or_else(|| from_node.id.clone(), |b| b.key.to_string());
        match edge.kind {
            EdgeKind::ImplementsRequirement if from_node.kind == NodeKind::Module => {
                impl_by_req
                    .entry(to_node.id.as_str())
                    .or_default()
                    .insert(source_label);
            }
            EdgeKind::VerifiesRequirement
                if matches!(from_node.kind, NodeKind::Module | NodeKind::Test) =>
            {
                ver_by_req
                    .entry(to_node.id.as_str())
                    .or_default()
                    .insert(source_label);
            }
            _ => {}
        }
    }

    let mut implemented_count = 0_u64;
    let mut verified_count = 0_u64;
    let mut unimplemented = Vec::new();
    let mut unverified = Vec::new();
    let mut rows = Vec::with_capacity(req_ids.len());

    for (req_id, label) in &req_ids {
        let impls: Vec<String> = impl_by_req
            .remove(req_id)
            .map_or_else(Vec::new, |s| s.into_iter().collect());
        let vers: Vec<String> = ver_by_req
            .remove(req_id)
            .map_or_else(Vec::new, |s| s.into_iter().collect());
        if impls.is_empty() {
            unimplemented.push((*label).to_owned());
        } else {
            implemented_count += 1;
        }
        if vers.is_empty() {
            unverified.push((*label).to_owned());
        } else {
            verified_count += 1;
        }
        rows.push(json!({
            "id": req_id,
            "label": label,
            "implemented_by": impls,
            "verified_by": vers,
        }));
    }

    json!({
        "requirements_total": req_ids.len() as u64,
        "implemented_count": implemented_count,
        "verified_count": verified_count,
        "unimplemented_requirements": unimplemented,
        "unverified_requirements": unverified,
        "requirements": rows,
    })
}

pub(super) fn attach_selected_or_default(
    reader: &Reader<'_>,
    explicit_discovery: Option<&str>,
    explicit_examination: Option<&str>,
    probe_defaults: bool,
    target: &mut Value,
) -> Result<()> {
    if let Some(disc_rel) = explicit_discovery {
        let key = input_key(disc_rel)?;
        let bytes = reader.regular(&key)?;
        target["test_discovery"] = summarize_discovery_bytes(key.as_str(), &bytes)?;
    } else if probe_defaults && present(reader.root, DEFAULT_DISCOVERY_REL)? {
        let path = reader.root.resolve(Path::new(DEFAULT_DISCOVERY_REL))?;
        if path.is_file() {
            let key = input_key(DEFAULT_DISCOVERY_REL)?;
            let bytes = reader.regular(&key)?;
            target["test_discovery"] = summarize_discovery_bytes(key.as_str(), &bytes)?;
        }
    }

    if let Some(exam_rel) = explicit_examination {
        let key = input_key(exam_rel)?;
        let bytes = reader.regular(&key)?;
        target["examination"] = summarize_examination_bytes(key.as_str(), &bytes)?;
    } else if probe_defaults && present(reader.root, DEFAULT_EXAMINATION_REL)? {
        let path = reader.root.resolve(Path::new(DEFAULT_EXAMINATION_REL))?;
        if path.is_file() {
            let key = input_key(DEFAULT_EXAMINATION_REL)?;
            let bytes = reader.regular(&key)?;
            target["examination"] = summarize_examination_bytes(key.as_str(), &bytes)?;
        }
    }
    Ok(())
}

pub(super) fn attach_from_bundle_entries(
    reader: &Reader<'_>,
    entries: &[Bytes],
    explicit_discovery: Option<&str>,
    explicit_examination: Option<&str>,
    caller_reader: &Reader<'_>,
    target: &mut Value,
) -> Result<()> {
    if let Some(disc_rel) = explicit_discovery {
        let key = input_key(disc_rel)?;
        let bytes = if present(reader.root, key.as_str())? {
            reader.regular(&key)?
        } else {
            caller_reader.regular(&key)?
        };
        target["test_discovery"] = summarize_discovery_bytes(key.as_str(), &bytes)?;
    }
    if let Some(exam_rel) = explicit_examination {
        let key = input_key(exam_rel)?;
        let bytes = if present(reader.root, key.as_str())? {
            reader.regular(&key)?
        } else {
            caller_reader.regular(&key)?
        };
        target["examination"] = summarize_examination_bytes(key.as_str(), &bytes)?;
    }

    let need_disc = target.get("test_discovery").is_none();
    let need_exam = target.get("examination").is_none();
    if !need_disc && !need_exam {
        return Ok(());
    }

    let mut discovered = Vec::new();
    let mut examinations = Vec::new();
    for entry in entries {
        let name = entry.key.as_str();
        if !Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            || matches!(
                name,
                "add-bundle.json"
                    | "inventory.json"
                    | ".critx/repo-graph.json"
                    | ".critx/repo-graph.overlay.json"
                    | "critx-guidelines.lock"
            )
        {
            continue;
        }
        let bytes = reader.regular(&entry.key)?;
        let Ok(doc) = reader.json(&bytes) else {
            continue;
        };
        match doc.get("format").and_then(Value::as_str) {
            Some(DISCOVERY_FORMAT) if need_disc => {
                discovered.push(summarize_discovery_bytes(name, &bytes)?);
            }
            Some(EXAMINATION_FORMAT) if need_exam => {
                examinations.push(summarize_examination_bytes(name, &bytes)?);
            }
            _ => {}
        }
    }
    if let [single] = discovered.as_slice() {
        target["test_discovery"] = single.clone();
    } else if !discovered.is_empty() {
        target["test_discovery"] = json!(discovered);
    }
    if let [single] = examinations.as_slice() {
        target["examination"] = single.clone();
    } else if !examinations.is_empty() {
        target["examination"] = json!(examinations);
    }
    Ok(())
}

/// Load and summarize optional discovery/examination artifacts for `repo-graph`.
pub(crate) fn load_for_repo_graph(
    root: &RepositoryRoot,
    explicit_discovery: Option<&str>,
    explicit_examination: Option<&str>,
) -> Result<(Option<Value>, Option<Value>), crate::repo_graph::GraphError> {
    use crate::repo_graph::{GraphError, resolve_workspace_read_path, scan};

    let read_one = |explicit: Option<&str>,
                    default_rel: &str,
                    kind_name: &'static str,
                    summarize: fn(&str, &[u8]) -> Result<Value>|
     -> Result<Option<Value>, GraphError> {
        let (rel, required) = match explicit {
            Some(p) => (p, true),
            None => (default_rel, false),
        };
        let full = resolve_workspace_read_path(root, rel)?;
        if !full.exists() {
            if required {
                return Err(GraphError::refuse(
                    "missing_evidence_artifact",
                    rel,
                    format!("{kind_name} file {rel} does not exist"),
                    format!("supply an existing workspace-relative {kind_name} JSON file"),
                ));
            }
            return Ok(None);
        }
        let bytes = scan::read_bounded_regular(&full, 16 * 1024 * 1024, rel)?;
        summarize(rel, &bytes).map(Some).map_err(|err| {
            GraphError::refuse(
                "invalid_evidence_artifact",
                rel,
                err.to_string(),
                format!("supply a schema-valid {kind_name} JSON artifact"),
            )
        })
    };

    let disc = read_one(
        explicit_discovery,
        DEFAULT_DISCOVERY_REL,
        DISCOVERY_FORMAT,
        summarize_discovery_bytes,
    )?;
    let exam = read_one(
        explicit_examination,
        DEFAULT_EXAMINATION_REL,
        EXAMINATION_FORMAT,
        summarize_examination_bytes,
    )?;
    Ok((disc, exam))
}

pub(super) fn attach_trace(result: &mut Value, trace: Value) -> Result<()> {
    result
        .as_object_mut()
        .ok_or("expected evidence report object")?
        .insert("requirement_trace".into(), trace);
    Ok(())
}
