//! Inspect supplied transformation documents and their local originals without running `ReGen`.
use super::{
    AddGateRow, AddGateStatus, Bytes, Path, Reader, RecordRef, Result, Value, binding, files, gate,
    input_key, present, record,
};
use crate::assurance_case;
use std::collections::BTreeSet;

const PROJECTS: [&str; 3] = [
    "regen.project.json",
    "docs/regen.project.json",
    "guide/regen.project.json",
];

fn relative(owner: &str, path: &str) -> Result<String> {
    input_key(path)?;
    Ok(owner
        .rsplit_once('/')
        .map_or_else(|| path.to_owned(), |(dir, _)| format!("{dir}/{path}")))
}

fn file(reader: &Reader<'_>, name: &str, evidence: &mut Vec<Bytes>) -> Result<bool> {
    if !present(reader.root, name)? {
        return Ok(false);
    }
    let key = input_key(name)?;
    files::bound(
        name,
        "artifacts/max_files",
        evidence.len() as u64 + 1,
        critx_wire::Limits::default().artifacts.max_files as u64,
    )?;
    let content = reader.regular(&key)?;
    evidence.push(Bytes::of(key, &content));
    Ok(!content.is_empty())
}

fn directory(reader: &Reader<'_>, name: String, evidence: &mut Vec<Bytes>) -> Result<bool> {
    let count = evidence.len();
    let mut pending = vec![name];
    let mut valid = true;
    while let Some(dir) = pending.pop() {
        for entry in reader.root.resolve(Path::new(&dir))?.read_dir()? {
            reader.entry(&dir)?;
            let item = entry?;
            let component = item
                .file_name()
                .into_string()
                .map_err(|_name| "non-UTF-8 output key")?;
            let key = format!("{dir}/{component}");
            input_key(&key)?;
            if item.file_type()?.is_dir() {
                pending.push(key);
            } else {
                valid &= file(reader, &key, evidence)?;
            }
        }
    }
    Ok(valid && evidence.len() > count)
}

fn project(
    reader: &Reader<'_>,
    name: &str,
    doc: &Value,
    evidence: &mut Vec<Bytes>,
    pending_graph: Option<&str>,
) -> Result<bool> {
    let path = |field| {
        doc.get(field)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    if !path("output") || !(path("config") || path("input")) {
        return Ok(false);
    }
    let mut valid = true;
    let before = evidence.len();
    let mut paths = Vec::new();
    for field in [
        "config",
        "input",
        "template",
        "resources",
        "libraries",
        "output",
    ] {
        if let Some(value) = doc.get(field).filter(|v| !v.is_null()) {
            paths.push(value);
        }
    }
    while let Some(value) = paths.pop() {
        match value {
            Value::Object(map) => paths.extend(map.values()),
            Value::Array(items) => paths.extend(items),
            Value::String(path) => {
                let key = relative(name, path)?;
                valid &= if reader.root.resolve(Path::new(&key))?.is_dir() {
                    if pending_graph.is_some_and(|graph| {
                        Path::new(crate::lifecycle::folded(graph).as_ref())
                            .starts_with(crate::lifecycle::folded(&key).as_ref())
                    }) {
                        return Err(
                            "keep the generated graph outside transformation directories".into(),
                        );
                    }
                    directory(reader, key, evidence)?
                } else {
                    file(reader, &key, evidence)?
                };
            }
            _ => return Err("expected ReGen project file paths".into()),
        }
    }
    Ok(valid && evidence.len() > before)
}

fn receipt(reader: &Reader<'_>, doc: &Value, evidence: &mut Vec<Bytes>) -> Result<bool> {
    let inputs = doc
        .get("inputs")
        .and_then(Value::as_array)
        .ok_or("missing transformation inputs")?;
    let outputs = doc
        .get("outputs")
        .and_then(Value::as_array)
        .ok_or("missing transformation outputs")?;
    let mut valid = !inputs.is_empty() && !outputs.is_empty();
    for item in inputs.iter().chain(outputs) {
        let expected: Bytes = serde_json::from_value(item.clone())?;
        valid &=
            file(reader, expected.key.as_str(), evidence)? && evidence.last() == Some(&expected);
    }
    Ok(valid)
}

// A metrics port ID identifies an occurrence, not an arbitrary filesystem path.
// Accept only a local file at that ID with the reported length and digest.
fn metrics(
    reader: &Reader<'_>,
    name: &str,
    doc: &Value,
    evidence: &mut Vec<Bytes>,
) -> Result<bool> {
    let inputs = doc
        .get("inputs")
        .and_then(Value::as_array)
        .ok_or("missing metrics inputs")?;
    let output = doc.get("output").ok_or("missing metrics output")?;
    let artifacts = doc
        .get("evidence")
        .and_then(Value::as_array)
        .ok_or("missing metrics evidence")?;
    let mut valid =
        !inputs.is_empty() && doc.get("disposition").and_then(Value::as_str) == Some("completed");
    for port in inputs.iter().chain([output]).chain(artifacts) {
        let id = port
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing metrics port ID")?;
        let key = relative(name, id)?;
        let len = port
            .get("bytes")
            .and_then(Value::as_u64)
            .ok_or("missing metrics byte count")?;
        let sha = port
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or("missing metrics digest")?;
        valid &= file(reader, &key, evidence)?
            && evidence
                .last()
                .is_some_and(|b| b.byte_len == len && b.sha256.as_str() == sha);
    }
    Ok(valid)
}

pub(super) fn assess(
    reader: &Reader<'_>,
    case: Option<&RecordRef>,
    infra: &files::Infra,
    defer: Option<&str>,
    pending_graph: Option<&str>,
) -> Result<(Vec<RecordRef>, AddGateRow)> {
    let mut keys: BTreeSet<_> = files::json_files(reader, ".critx/transformations")?
        .into_iter()
        .collect();
    for key in PROJECTS.into_iter().chain([
        "regen-metrics.json",
        "docs/regen-metrics.json",
        "guide/regen-metrics.json",
        ".critx/gsn.json",
        ".critx/assurance-case-project.json",
        "assurance-case-project.json",
        "projection.json",
        ".critx/transformation.json",
    ]) {
        if present(reader.root, key)? {
            keys.insert(key.to_owned());
        }
    }
    selected(reader, case, infra, defer, keys, pending_graph)
}

// A frozen directory only supplies the explicitly declared records. Discovery
// belongs to the workspace and must not silently add an undeclared transform.
pub(super) fn selected(
    reader: &Reader<'_>,
    case: Option<&RecordRef>,
    infra: &files::Infra,
    defer: Option<&str>,
    keys: BTreeSet<String>,
    pending_graph: Option<&str>,
) -> Result<(Vec<RecordRef>, AddGateRow)> {
    if let Some(note) = defer {
        files::bound(
            "defer_transform",
            "add/max_note_bytes",
            note.len() as u64,
            4096,
        )?;
        if note.trim() != note
            || note.chars().any(char::is_control)
            || note
                .strip_prefix("J-DEFERRED: ")
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err("use J-DEFERRED: followed by a specific rationale".into());
        }
    }
    let mut records = Vec::new();
    let mut evidence: Vec<_> = infra.record.iter().map(binding).collect();
    let mut valid = infra.valid && infra.evidence.iter().all(|b| b.byte_len > 0);
    for key in keys {
        let (reference, body) = record(reader, &key)?;
        let mut doc = reader.json(&body)?;
        valid &= match reference.format.as_str() {
            "regen.project/1" | "regen.project/2" if PROJECTS.contains(&key.as_str()) => {
                project(reader, &key, &doc, &mut evidence, pending_graph)?
            }
            "critx.assurance-case-projection/1" | "regen.diagram/1" => {
                if let Some(case) = case.filter(|r| r.format == assurance_case::FORMAT) {
                    // The CLI wraps the exact library projection with these two fields.
                    if doc.get("ok").and_then(Value::as_bool) == Some(true)
                        && doc.get("command").and_then(Value::as_str)
                            == Some("assurance-case-project")
                        && let Some(map) = doc.as_object_mut()
                    {
                        map.remove("command");
                        map.remove("ok");
                    }
                    match assurance_case::project_from(reader, Path::new(case.key.as_str())) {
                        Ok(projection) => projection == doc || projection.get("book") == Some(&doc),
                        Err(error @ crate::ToolingError::LimitExceeded { .. }) => {
                            return Err(error.into());
                        }
                        Err(_) => false,
                    }
                } else {
                    false
                }
            }
            "regen.transformation-metrics/1" | "regen.transformation-metrics/2" => {
                metrics(reader, &key, &doc, &mut evidence)?
            }
            "regen.transformation/1"
            | "regen.transformation-receipt/1"
            | "critx.transformation-receipt/1" => receipt(reader, &doc, &mut evidence)?,
            _ => return Err(format!("unsupported transformation record at {key}").into()),
        };
        evidence.push(binding(&reference));
        records.push(reference);
    }
    let absent = records.is_empty() && infra.record.is_none();
    let mut row = gate(
        "TRANSFORM",
        valid && !absent,
        evidence,
        "Bind a ReGen project, receipt, checked GSN projection or infrastructure inventory.",
    );
    if absent
        && valid
        && let Some(note) = defer
    {
        row.status = AddGateStatus::Deferred;
        row.note = Some(note.to_owned());
    }
    Ok((records, row))
}
