//! Deterministic `critx-cert-policy/1` and `critx.inventory/1` generation from requirements,
//! plans, deployment manifests (`ReGen` `critx.workload-spec/2`), and GSN `/2` assurance cases.
use super::{
    INVENTORY, PolicyInputs, Reader, RepositoryRoot, Result, Value, files, input_key, present,
    store,
};
use crate::assurance_case;
use critx_cert::{BindingViews, Purpose, SealedArtifact, Selection, ViewId, examine};
use critx_wire::{
    ArtifactSet, Bytes, INVENTORY_FORMAT, Key, Limits, RecordRef, inventory_bytes, sha256_hex,
};
use serde_json::{Map, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const POLICY_KEY: &str = "policy.json";
const POLICY_FORMAT: &str = "critx-cert-policy/1";
const WORKFLOW_RELEASE: &str = "Hephaestus";
const WORKLOAD_KEY: &str = "workload.json";
const WORKLOAD_SPEC_FORMAT: &str = "critx.workload-spec/2";
const REQUIREMENT_SET_FORMAT: &str = "regen.requirement-set/1";
const REQUIREMENT_VIEW_KEY: &str = "requirements.json";
const REQUIREMENT_VIEW_ALT_KEY: &str = "requirements-view.json";
const MAX_CRITERIA: usize = 256;
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(120);

const DEPLOYMENT_FORMATS: &[&str] = &[
    "compose",
    "k8s",
    "pod",
    "nixos",
    "quadlet",
    "ansible",
    "terraform",
    "puppet",
    "chef",
    "salt",
];

const REQUIREMENT_FORMATS: &[&str] = &["rst-needs", "reqif", "needs-json", "sysml", "sysml-json"];

struct PolicyBuilder {
    staged: BTreeMap<String, Vec<u8>>,
    criteria: Vec<Value>,
    seen_ids: BTreeSet<String>,
    native_subjects: Vec<(String, String)>,
}

impl PolicyBuilder {
    fn new() -> Self {
        Self {
            staged: BTreeMap::new(),
            criteria: Vec::new(),
            seen_ids: BTreeSet::new(),
            native_subjects: Vec::new(),
        }
    }

    fn stage(&mut self, key: &str, bytes: Vec<u8>) -> Result<()> {
        input_key(key)?;
        if key.eq_ignore_ascii_case(POLICY_KEY) || key.eq_ignore_ascii_case(INVENTORY) {
            return Err(format!("input key {key} conflicts with reserved output name").into());
        }
        if let Some(existing) = self.staged.get(key) {
            if existing != &bytes {
                return Err(format!("conflicting bytes staged under key {key}").into());
            }
            return Ok(());
        }
        self.staged.insert(key.to_owned(), bytes);
        Ok(())
    }

    fn stage_from_workspace(&mut self, reader: &Reader<'_>, rel: &str) -> Result<String> {
        let key = input_key(rel)?;
        let bytes = reader.regular(&key)?;
        let name = key.to_string();
        self.stage(&name, bytes)?;
        Ok(name)
    }

    fn fresh_id(&mut self, prefix: &str, detail: &str) -> String {
        let raw = if detail.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}-{detail}")
        };
        let mut clean = String::with_capacity(raw.len().min(112));
        for ch in raw.chars() {
            if clean.len() >= 112 {
                break;
            }
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-') {
                if clean.is_empty() && !ch.is_ascii_alphanumeric() {
                    clean.push('c');
                }
                clean.push(ch);
            } else if !clean.ends_with('-') && !clean.is_empty() {
                clean.push('-');
            }
        }
        let base = clean.trim_end_matches('-');
        let base = if base.is_empty() { "criterion" } else { base };
        if self.seen_ids.insert(base.to_owned()) {
            return base.to_owned();
        }
        let mut suffix = 2_u32;
        loop {
            let candidate = format!("{base}-{suffix}");
            if self.seen_ids.insert(candidate.clone()) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    fn push_artifact_valid(&mut self, id_prefix: &str, artifact_id: &str) {
        let id = self.fresh_id(id_prefix, "valid");
        self.criteria.push(json!({
            "id": id,
            "check": "artifact_valid",
            "artifact_id": artifact_id,
        }));
    }

    fn push_binding_matches(&mut self, id_prefix: &str, detail: &str, path: &str) {
        let id = self.fresh_id(id_prefix, detail);
        self.criteria.push(json!({
            "id": id,
            "check": "binding_matches",
            "path": path,
        }));
    }

    fn push_binding_field_equals(
        &mut self,
        id_prefix: &str,
        detail: &str,
        path: &str,
        pointer: &str,
        expected: Value,
    ) {
        let id = self.fresh_id(id_prefix, detail);
        self.criteria.push(Value::Object(Map::from_iter([
            ("id".into(), id.into()),
            ("check".into(), "binding_field_equals".into()),
            ("path".into(), path.into()),
            ("pointer".into(), pointer.into()),
            ("expected".into(), expected),
        ])));
    }

    fn push_case_aspect(&mut self, id: &str, check: &str, artifact_id: &str) {
        let cid = self.fresh_id(id, "");
        self.criteria.push(json!({
            "id": cid,
            "check": check,
            "artifact_id": artifact_id,
        }));
    }
}

fn escape_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn validate_inputs(inputs: &PolicyInputs, mcp: bool) -> Result<()> {
    if inputs.requirements.is_none() && inputs.deployment.is_none() && inputs.case.is_none() {
        return Err(
            "select at least one policy input via --requirements, --deployment, or --case".into(),
        );
    }
    if mcp && inputs.regen.is_some() {
        return Err(
            "MCP callers cannot override --regen; configure tools.regen in critx-host.json or PATH"
                .into(),
        );
    }
    if inputs.from.is_some() && inputs.requirements.is_some() && inputs.deployment.is_some() {
        return Err(
            "--from is ambiguous when both --requirements and --deployment are supplied; generate policies separately or use auto-detected deployment filenames"
                .into(),
        );
    }

    Ok(())
}

fn encode_policy(builder: &mut PolicyBuilder, reader: &Reader<'_>) -> Result<Vec<u8>> {
    if builder.criteria.is_empty() {
        return Err("zero verifiable policy criteria derived from supplied inputs".into());
    }
    if builder.criteria.len() > MAX_CRITERIA {
        return Err(format!(
            "derived {} criteria, exceeding CERT ordinary policy admission limit of {MAX_CRITERIA}",
            builder.criteria.len()
        )
        .into());
    }

    builder.criteria.sort_by(|a, b| {
        let aid = a.get("id").and_then(Value::as_str).unwrap_or_default();
        let bid = b.get("id").and_then(Value::as_str).unwrap_or_default();
        aid.cmp(bid)
    });

    let policy_doc = json!({
        "format": POLICY_FORMAT,
        "release": WORKFLOW_RELEASE,
        "criteria": builder.criteria,
    });
    let mut policy_bytes = serde_json::to_vec_pretty(&policy_doc)?;
    policy_bytes.push(b'\n');
    reader.json(&policy_bytes)?;

    Ok(policy_bytes)
}

pub(super) fn generate(
    inputs: &PolicyInputs,
    reader: &Reader<'_>,
    destination: &Path,
    mcp: bool,
) -> Result<Value> {
    validate_inputs(inputs, mcp)?;
    let mut builder = PolicyBuilder::new();
    let mut sources_summary = Map::new();

    if let Some(req_file) = inputs.requirements.as_deref() {
        let req_from = inputs
            .from
            .as_deref()
            .filter(|_| inputs.deployment.is_none());
        let summary = add_requirements_criteria(
            &mut builder,
            reader,
            req_file,
            req_from,
            inputs.needs_config.as_deref(),
            inputs.mapping.as_deref(),
            inputs.regen.as_deref(),
        )?;
        sources_summary.insert("requirements".to_owned(), summary);
    }

    if let Some(dep_file) = inputs.deployment.as_deref() {
        let dep_from = inputs
            .from
            .as_deref()
            .filter(|_| inputs.requirements.is_none());
        let summary = add_deployment_criteria(
            &mut builder,
            reader,
            dep_file,
            dep_from,
            inputs.regen.as_deref(),
        )?;
        sources_summary.insert("deployment".to_owned(), summary);
    }

    if let Some(case_file) = inputs.case.as_deref() {
        let summary = add_case_criteria(&mut builder, reader, case_file)?;
        sources_summary.insert("case".to_owned(), summary);
    }

    let policy_bytes = encode_policy(&mut builder, reader)?;
    let mut entries = Vec::with_capacity(builder.staged.len() + 1);
    for (key_str, bytes) in &builder.staged {
        entries.push(Bytes::of(Key::parse(key_str)?, bytes));
    }
    entries.push(Bytes::of(Key::parse(POLICY_KEY)?, &policy_bytes));
    entries.sort_by(|a, b| a.key.cmp(&b.key));

    let limits = Limits::default();
    let inventory = inventory_bytes(&entries, &limits)?;
    reader.json(&inventory)?;

    // Preflight offline examination against critx-cert before touching the destination directory.
    let preflight = preflight_cert_assess(
        &builder.staged,
        &policy_bytes,
        &inventory,
        &builder.native_subjects,
    )?;

    commit_policy_bundle(destination, &builder.staged, &policy_bytes, &inventory)?;

    let assess_cmd = build_assess_command(destination, &builder.native_subjects);
    let mut result = json!({
        "ok": true,
        "policy_format": POLICY_FORMAT,
        "release": WORKFLOW_RELEASE,
        "criteria_count": builder.criteria.len(),
        "entries_count": entries.len(),
        "policy_path": destination.join(POLICY_KEY),
        "inventory_path": destination.join(INVENTORY),
        "policy_sha256": sha256_hex(&policy_bytes),
        "inventory_sha256": sha256_hex(&inventory),
        "sources": Value::Object(sources_summary),
        "preflight_examination": {
            "complete": preflight.complete(),
            "obligations_total": preflight.obligations.len(),
        },
        "assess_command": assess_cmd,
    });
    if builder.staged.contains_key(WORKLOAD_KEY) {
        result
            .as_object_mut()
            .ok_or("expected policy report object")?
            .insert(
                "workload_path".into(),
                json!(destination.join(WORKLOAD_KEY)),
            );
    }
    Ok(result)
}

fn preflight_cert_assess(
    staged: &BTreeMap<String, Vec<u8>>,
    policy_bytes: &[u8],
    inventory_bytes_raw: &[u8],
    native_subjects: &[(String, String)],
) -> Result<critx_cert::Examination> {
    let limits = Limits::default();
    let mut sealed = Vec::with_capacity(staged.len() + critx_protocol::BUILTIN_PROFILES.len() + 2);
    for (k, b) in staged {
        sealed.push(SealedArtifact {
            key: k.as_str(),
            bytes: b.as_slice(),
        });
    }
    sealed.push(SealedArtifact {
        key: POLICY_KEY,
        bytes: policy_bytes,
    });
    sealed.push(SealedArtifact {
        key: INVENTORY,
        bytes: inventory_bytes_raw,
    });
    for &(k, b) in critx_protocol::BUILTIN_PROFILES {
        if !staged.contains_key(k) {
            sealed.push(SealedArtifact { key: k, bytes: b });
        }
    }
    let set = ArtifactSet::new(&sealed, limits.artifacts)?;
    let mut views = BindingViews::default();
    views.sets.insert(ViewId::Delivery, set);

    let inv_ref = RecordRef {
        key: Key::parse(INVENTORY)?,
        byte_len: inventory_bytes_raw.len() as u64,
        sha256: sha256_hex(inventory_bytes_raw),
        format: INVENTORY_FORMAT.to_owned(),
    };
    let pol_ref = RecordRef {
        key: Key::parse(POLICY_KEY)?,
        byte_len: policy_bytes.len() as u64,
        sha256: sha256_hex(policy_bytes),
        format: POLICY_FORMAT.to_owned(),
    };
    let mut subjects = Vec::with_capacity(native_subjects.len());
    for (subj_key, subj_fmt) in native_subjects {
        let bytes = staged
            .get(subj_key)
            .ok_or_else(|| format!("missing staged native subject {subj_key}"))?;
        subjects.push(RecordRef {
            key: Key::parse(subj_key)?,
            byte_len: bytes.len() as u64,
            sha256: sha256_hex(bytes),
            format: subj_fmt.clone(),
        });
    }

    let selection = Selection {
        inventory: Some(inv_ref),
        policy: Some(pol_ref),
        subjects,
        ..Selection::default()
    };
    let outcome = critx_cert::on_examination_stack(move || {
        examine(Purpose::Assess, &selection, views, &limits)
    })?;
    outcome.map_err(|refusal| {
        format!("CERT policy preflight refused generated bundle: {refusal:?}").into()
    })
}

fn build_assess_command(destination: &Path, native_subjects: &[(String, String)]) -> String {
    let inv = destination.join(INVENTORY);
    if let [(subj_key, subj_fmt)] = native_subjects {
        format!(
            "critx-cert assess {subj_key} --reader {subj_fmt} --input '{}' --policy {POLICY_KEY}",
            inv.display()
        )
    } else {
        format!(
            "critx-cert assess --input '{}' --policy {POLICY_KEY}",
            inv.display()
        )
    }
}

fn commit_policy_bundle(
    destination: &Path,
    staged: &BTreeMap<String, Vec<u8>>,
    policy_bytes: &[u8],
    inventory: &[u8],
) -> Result<()> {
    let parent = destination.parent().ok_or("expected output parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let staging = RepositoryRoot::open_absolute(stage.path())?;
    for (key_str, bytes) in staged {
        let out_path = staging.resolve(Path::new(key_str))?;
        fs::create_dir_all(out_path.parent().ok_or("missing staged file parent")?)?;
        store::atomic(&out_path, bytes, false)?;
    }
    store::atomic(&stage.path().join(POLICY_KEY), policy_bytes, false)?;
    store::atomic(&stage.path().join(INVENTORY), inventory, false)?;
    files::require_empty(destination)?;
    #[cfg(windows)]
    let existed = destination.exists();
    #[cfg(windows)]
    if existed {
        fs::remove_dir(destination)?;
    }
    fs::rename(stage.path(), destination)?;
    Ok(())
}

// --- 1. Requirements and Plans ---

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: dispatches ReGen requirement conversion, regen.requirement-set/1, and critx-plan/1 while refusing unstructured prose fail-closed"
)]
fn add_requirements_criteria(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    req_file: &str,
    from: Option<&str>,
    needs_config: Option<&str>,
    mapping: Option<&str>,
    regen_override: Option<&str>,
) -> Result<Value> {
    let req_key = input_key(req_file)?;
    let req_bytes = reader.regular(&req_key)?;
    let req_key_str = req_key.to_string();

    if let Some(fmt) = from {
        if !REQUIREMENT_FORMATS.contains(&fmt) {
            return Err(format!(
                "unsupported requirements --from {fmt:?}; expected one of: {}",
                REQUIREMENT_FORMATS.join(", ")
            )
            .into());
        }
        builder.stage(&req_key_str, req_bytes.clone())?;
        let cfg_pair = if let Some(cfg_rel) = needs_config {
            let ck = input_key(cfg_rel)?;
            let cb = reader.regular(&ck)?;
            builder.stage(ck.as_str(), cb.clone())?;
            Some((ck.to_string(), cb))
        } else {
            None
        };
        let map_pair = if let Some(map_rel) = mapping {
            let mk = input_key(map_rel)?;
            let mb = reader.regular(&mk)?;
            let mdoc = reader.json(&mb)?;
            builder.stage(mk.as_str(), mb)?;
            Some((mk.to_string(), mdoc))
        } else {
            None
        };

        let regen_bin = resolve_regen_binary(regen_override, reader.root)?;
        let converted_bytes = convert_requirements_via_regen(
            reader.root,
            &regen_bin,
            fmt,
            &req_key_str,
            &req_bytes,
            cfg_pair.as_ref(),
        )?;
        let view_doc = reader.json(&converted_bytes)?;
        let view_key = if req_key_str == REQUIREMENT_VIEW_KEY
            || builder.staged.contains_key(REQUIREMENT_VIEW_KEY)
        {
            REQUIREMENT_VIEW_ALT_KEY
        } else {
            REQUIREMENT_VIEW_KEY
        };
        let mut pretty_view = serde_json::to_vec_pretty(&view_doc)?;
        pretty_view.push(b'\n');
        builder.stage(view_key, pretty_view)?;

        builder.push_binding_matches("req-source", &req_key_str, &req_key_str);
        if let Some((ck, _)) = &cfg_pair {
            builder.push_binding_matches("req-needs-config", ck, ck);
        }
        builder.push_binding_matches("req-view", "json", view_key);

        let verifiable_count = extract_regen_view_criteria(
            builder,
            view_key,
            &view_doc,
            map_pair.as_ref().map(|(k, v)| (k.as_str(), v)),
        );
        if verifiable_count == 0 {
            return Err(format!(
                "requirements input {req_key_str} ({fmt}) contains zero explicit verification links or acceptance/strength bindings; refusing to guess criteria"
            )
            .into());
        }
        return Ok(json!({
            "kind": "regen_requirements_view",
            "source_format": fmt,
            "source_key": req_key_str,
            "normalized_key": view_key,
            "verifiable_bindings": verifiable_count,
        }));
    }

    if needs_config.is_some() || mapping.is_some() {
        return Err(
            "pass --from rst-needs|reqif|needs-json|sysml|sysml-json when supplying --needs-config or --mapping"
                .into(),
        );
    }

    let doc = reader.json(&req_bytes).map_err(|_err| {
        format!(
            "cannot parse {req_key_str} as JSON; pass --from rst-needs|reqif|needs-json|sysml|sysml-json for non-JSON requirement formats"
        )
    })?;
    builder.stage(&req_key_str, req_bytes)?;

    match doc.get("format").and_then(Value::as_str) {
        Some(REQUIREMENT_SET_FORMAT) => {
            let count = extract_requirement_set_criteria(builder, reader, &req_key_str, &doc)?;
            if count == 0 {
                return Err(format!(
                    "{REQUIREMENT_SET_FORMAT} at {req_key_str} contains only unstructured text without explicit acceptance, strength, or property bindings; refusing to guess criteria"
                )
                .into());
            }
            Ok(json!({
                "kind": REQUIREMENT_SET_FORMAT,
                "key": req_key_str,
                "verifiable_requirements": count,
            }))
        }
        Some(critx_protocol::Plan::FORMAT) => {
            let count = extract_plan_criteria(builder, reader, &req_key_str, &doc, true)?;
            if count == 0 {
                return Err(format!(
                    "plan {req_key_str} contains zero evidence-backed or check-bound criteria; refusing to guess criteria"
                )
                .into());
            }
            Ok(json!({
                "kind": critx_protocol::Plan::FORMAT,
                "key": req_key_str,
                "verifiable_criteria": count,
            }))
        }
        None if doc.get("criteria").and_then(Value::as_array).is_some()
            && doc.get("scope").and_then(Value::as_object).is_some() =>
        {
            let count = extract_plan_criteria(builder, reader, &req_key_str, &doc, false)?;
            if count == 0 {
                return Err(format!(
                    "plan {req_key_str} contains zero evidence-backed or check-bound criteria; refusing to guess criteria"
                )
                .into());
            }
            Ok(json!({
                "kind": "plan_template",
                "key": req_key_str,
                "verifiable_criteria": count,
            }))
        }
        _ => Err(format!(
            "unsupported requirements input at {req_key_str}; expected critx-plan/1, regen.requirement-set/1, or --from rst-needs|reqif|needs-json|sysml|sysml-json"
        )
        .into()),
    }
}

fn extract_verification_links(
    builder: &mut PolicyBuilder,
    view_key: &str,
    view_doc: &Value,
) -> usize {
    let mut count = 0;
    if let Some(links) = view_doc.get("links").and_then(Value::as_object) {
        for (link_kind, sources) in links {
            let lower = link_kind.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "verifies" | "verified_by" | "tests" | "checks" | "satisfies"
            ) {
                continue;
            }
            let Some(src_map) = sources.as_object() else {
                continue;
            };
            let esc_kind = escape_pointer(link_kind);
            for (src_id, targets) in src_map {
                let Some(dst_map) = targets.as_object() else {
                    continue;
                };
                let esc_src = escape_pointer(src_id);
                for (dst_id, link_meta) in dst_map {
                    let esc_dst = escape_pointer(dst_id);
                    builder.push_binding_field_equals(
                        "req-link",
                        &format!("{link_kind}-{src_id}-{dst_id}"),
                        view_key,
                        &format!("/links/{esc_kind}/{esc_src}/{esc_dst}"),
                        link_meta.clone(),
                    );
                    count += 1;
                }
            }
        }
    }

    count
}

fn extract_regen_view_criteria(
    builder: &mut PolicyBuilder,
    view_key: &str,
    view_doc: &Value,
    mapping: Option<(&str, &Value)>,
) -> usize {
    let mut count = 0_usize;

    if let Some(items) = view_doc.get("items").and_then(Value::as_object) {
        for (item_id, item_val) in items {
            let esc_id = escape_pointer(item_id);
            let item_type = item_val.get("type").and_then(Value::as_str);
            if matches!(item_type, Some("test" | "verification" | "check")) {
                builder.push_binding_field_equals(
                    "req-item",
                    &format!("{item_id}-type"),
                    view_key,
                    &format!("/items/{esc_id}/type"),
                    json!(item_type),
                );
                count += 1;
            }
            if let Some(attrs) = item_val.get("attributes").and_then(Value::as_object) {
                for (attr_name, attr_val) in attrs {
                    let lower = attr_name.to_ascii_lowercase();
                    if matches!(
                        lower.as_str(),
                        "acceptance"
                            | "strength"
                            | "verifies"
                            | "verified_by"
                            | "verification"
                            | "targets"
                            | "domain"
                    ) {
                        let esc_attr = escape_pointer(attr_name);
                        builder.push_binding_field_equals(
                            "req-attr",
                            &format!("{item_id}-{attr_name}"),
                            view_key,
                            &format!("/items/{esc_id}/attributes/{esc_attr}"),
                            attr_val.clone(),
                        );
                        count += 1;
                    }
                }
            }
        }
    }

    count += extract_verification_links(builder, view_key, view_doc);
    if let Some((map_key, map_doc)) = mapping {
        builder.push_binding_matches("req-mapping", map_key, map_key);
        if let Some(map_obj) = map_doc.as_object() {
            let items = view_doc.get("items").and_then(Value::as_object);
            for (raw_id, meta) in map_obj {
                if items.is_some_and(|m| !m.contains_key(raw_id)) {
                    continue;
                }
                let Some(meta_obj) = meta.as_object() else {
                    continue;
                };
                let esc_raw = escape_pointer(raw_id);
                for field in ["id", "acceptance", "strength"] {
                    if let Some(val) = meta_obj.get(field)
                        && val.as_str().is_some_and(|s| !s.trim().is_empty())
                    {
                        builder.push_binding_field_equals(
                            "req-mapped",
                            &format!("{raw_id}-{field}"),
                            map_key,
                            &format!("/{esc_raw}/{field}"),
                            val.clone(),
                        );
                        if field != "id" {
                            count += 1;
                        }
                    }
                }
            }
        }
    }

    count
}

fn stage_requirement_sources(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    doc: &Value,
    reqs: &[Value],
) -> Result<()> {
    // Stage any local sources/mapping/property records referenced by the requirement set.
    let mut extra_keys = BTreeSet::new();
    for src in doc
        .get("sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(k) = src.get("key").and_then(Value::as_str) {
            extra_keys.insert(k.to_owned());
        }
    }
    if let Some(k) = doc.pointer("/source/key").and_then(Value::as_str) {
        extra_keys.insert(k.to_owned());
    }
    if let Some(k) = doc.pointer("/mapping/key").and_then(Value::as_str) {
        extra_keys.insert(k.to_owned());
    }
    for r in reqs {
        if let Some(k) = r.pointer("/property/record/key").and_then(Value::as_str) {
            extra_keys.insert(k.to_owned());
        }
    }
    for k in extra_keys {
        if present(reader.root, &k)? && reader.root.resolve(Path::new(&k))?.is_file() {
            let staged = builder.stage_from_workspace(reader, &k)?;
            builder.push_binding_matches("req-origin", &staged, &staged);
        }
    }

    Ok(())
}

fn extract_requirement_set_criteria(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    req_key: &str,
    doc: &Value,
) -> Result<usize> {
    let reqs = doc
        .get("requirements")
        .and_then(Value::as_array)
        .ok_or("regen.requirement-set/1 is missing requirements array")?;
    if reqs.is_empty() {
        return Ok(0);
    }

    stage_requirement_sources(builder, reader, doc, reqs)?;
    builder.push_binding_matches("req-set", req_key, req_key);
    builder.push_binding_field_equals(
        "req-set",
        "format",
        req_key,
        "/format",
        json!(REQUIREMENT_SET_FORMAT),
    );

    let mut verifiable = 0_usize;
    for (idx, req) in reqs.iter().enumerate() {
        let Some(req_id) = req.get("id").and_then(Value::as_str) else {
            return Err(format!("requirement at index {idx} is missing id").into());
        };
        if req_id.trim().is_empty() {
            return Err(format!("requirement at index {idx} has blank id").into());
        }
        let has_acceptance = req
            .get("acceptance")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_strength = req
            .get("strength")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "V1" | "V2" | "V3" | "V4" | "V5"));
        let has_property = req.get("property").and_then(Value::as_object).is_some();

        if !(has_acceptance || has_strength || has_property) {
            continue;
        }
        verifiable += 1;
        builder.push_binding_field_equals(
            "req",
            &format!("{req_id}-id"),
            req_key,
            &format!("/requirements/{idx}/id"),
            json!(req_id),
        );
        for field in ["acceptance", "strength", "domain", "targets"] {
            if let Some(val) = req.get(field)
                && !val.is_null()
            {
                builder.push_binding_field_equals(
                    "req",
                    &format!("{req_id}-{field}"),
                    req_key,
                    &format!("/requirements/{idx}/{field}"),
                    val.clone(),
                );
            }
        }
        if let Some(prop) = req.get("property") {
            if let Some(elem) = prop.get("element_id") {
                builder.push_binding_field_equals(
                    "req",
                    &format!("{req_id}-property-element"),
                    req_key,
                    &format!("/requirements/{idx}/property/element_id"),
                    elem.clone(),
                );
            }
            if let Some(sha) = prop.pointer("/record/sha256") {
                builder.push_binding_field_equals(
                    "req",
                    &format!("{req_id}-property-sha256"),
                    req_key,
                    &format!("/requirements/{idx}/property/record/sha256"),
                    sha.clone(),
                );
            }
        }
    }
    Ok(verifiable)
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: binds explicit plan criteria, checks, subjects, and optional native critx-plan/1 closure"
)]
fn extract_plan_criteria(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    plan_key: &str,
    doc: &Value,
    is_frozen_plan: bool,
) -> Result<usize> {
    let criteria = doc
        .get("criteria")
        .and_then(Value::as_array)
        .ok_or("plan is missing criteria array")?;

    let mut referenced_keys = BTreeSet::new();
    for subj in doc
        .pointer("/scope/subjects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(k) = subj.get("key").and_then(Value::as_str) {
            referenced_keys.insert(k.to_owned());
        }
    }
    if let Some(k) = doc.pointer("/context/profile/key").and_then(Value::as_str) {
        referenced_keys.insert(k.to_owned());
    }
    for arr_ptr in [
        "/context/rules",
        "/context/catalog",
        "/context/requirements",
    ] {
        for item in doc
            .pointer(arr_ptr)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(k) = item.get("key").and_then(Value::as_str) {
                referenced_keys.insert(k.to_owned());
            }
        }
    }
    for row in doc
        .get("tailorings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(k) = row.pointer("/owner_ref/key").and_then(Value::as_str) {
            referenced_keys.insert(k.to_owned());
        }
    }

    let mut bound_check_keys = BTreeSet::new();
    let mut verifiable_criteria = 0_usize;

    for (c_idx, crit) in criteria.iter().enumerate() {
        let Some(cid) = crit.get("id").and_then(Value::as_str) else {
            return Err(format!("plan criterion at index {c_idx} is missing id").into());
        };
        let basis = crit
            .get("basis")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let checks = crit
            .get("checks")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let structured_claim = crit.get("claim").and_then(Value::as_object);

        if basis != "evidence" && checks.is_empty() && structured_claim.is_none() {
            continue;
        }
        verifiable_criteria += 1;

        builder.push_binding_field_equals(
            "plan-crit",
            &format!("{cid}-id"),
            plan_key,
            &format!("/criteria/{c_idx}/id"),
            json!(cid),
        );
        if !basis.is_empty() {
            builder.push_binding_field_equals(
                "plan-crit",
                &format!("{cid}-basis"),
                plan_key,
                &format!("/criteria/{c_idx}/basis"),
                json!(basis),
            );
        }
        if let Some(subj) = crit.get("subject").and_then(Value::as_str)
            && !subj.trim().is_empty()
        {
            builder.push_binding_field_equals(
                "plan-crit",
                &format!("{cid}-subject"),
                plan_key,
                &format!("/criteria/{c_idx}/subject"),
                json!(subj),
            );
            referenced_keys.insert(subj.to_owned());
            bound_check_keys.insert(subj.to_owned());
        }
        if let Some(claim_obj) = structured_claim {
            for field in ["property", "domain", "strength", "targets"] {
                if let Some(val) = claim_obj.get(field)
                    && !val.is_null()
                {
                    builder.push_binding_field_equals(
                        "plan-claim",
                        &format!("{cid}-{field}"),
                        plan_key,
                        &format!("/criteria/{c_idx}/claim/{field}"),
                        val.clone(),
                    );
                }
            }
        }
        for (k_idx, chk) in checks.iter().enumerate() {
            let chk_id = chk.get("id").and_then(Value::as_str).unwrap_or("check");
            if let Some(pred) = chk.get("predicate").and_then(Value::as_str) {
                builder.push_binding_field_equals(
                    "plan-check",
                    &format!("{cid}-{chk_id}-predicate"),
                    plan_key,
                    &format!("/criteria/{c_idx}/checks/{k_idx}/predicate"),
                    json!(pred),
                );
            }
            for sub_ptr in ["definition", "policy"] {
                if let Some(k) = chk
                    .get(sub_ptr)
                    .and_then(|v| v.get("key"))
                    .and_then(Value::as_str)
                {
                    builder.push_binding_field_equals(
                        "plan-check",
                        &format!("{cid}-{chk_id}-{sub_ptr}"),
                        plan_key,
                        &format!("/criteria/{c_idx}/checks/{k_idx}/{sub_ptr}/key"),
                        json!(k),
                    );
                    referenced_keys.insert(k.to_owned());
                    bound_check_keys.insert(k.to_owned());
                }
            }
        }
    }

    if verifiable_criteria == 0 {
        return Ok(0);
    }

    for k in &referenced_keys {
        if k.eq_ignore_ascii_case(POLICY_KEY) || k.eq_ignore_ascii_case(INVENTORY) {
            continue;
        }
        if present(reader.root, k)? && reader.root.resolve(Path::new(k))?.is_file() {
            builder.stage_from_workspace(reader, k)?;
            if bound_check_keys.contains(k) {
                builder.push_binding_matches("plan-bound", k, k);
            }
        }
    }

    builder.push_binding_matches("plan", "file", plan_key);
    if is_frozen_plan {
        builder.push_binding_field_equals(
            "plan",
            "format",
            plan_key,
            "/format",
            json!(critx_protocol::Plan::FORMAT),
        );
        if frozen_plan_validates_natively(&builder.staged, plan_key) {
            builder.push_artifact_valid("plan", plan_key);
            builder
                .native_subjects
                .push((plan_key.to_owned(), critx_protocol::Plan::FORMAT.to_owned()));
        }
    }
    Ok(verifiable_criteria)
}

fn frozen_plan_validates_natively(staged: &BTreeMap<String, Vec<u8>>, plan_key: &str) -> bool {
    let Ok(key) = Key::parse(plan_key) else {
        return false;
    };
    let limits = Limits::default();
    let mut sealed: Vec<SealedArtifact<'_>> = staged
        .iter()
        .map(|(k, b)| SealedArtifact {
            key: k.as_str(),
            bytes: b.as_slice(),
        })
        .collect();
    for &(k, b) in critx_protocol::BUILTIN_PROFILES {
        if !staged.contains_key(k) {
            sealed.push(SealedArtifact { key: k, bytes: b });
        }
    }
    let Ok(set) = ArtifactSet::new(&sealed, limits.artifacts) else {
        return false;
    };
    let mut views = BindingViews::default();
    views.sets.insert(ViewId::Delivery, set);
    critx_protocol::validate(
        critx_protocol::Plan::FORMAT,
        (ViewId::Delivery, &key),
        &views,
        &limits,
    )
    .is_ok()
}

// --- 2. Deployment Manifests via ReGen (`critx.workload-spec/2`) ---

fn add_deployment_criteria(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    dep_file: &str,
    from: Option<&str>,
    regen_override: Option<&str>,
) -> Result<Value> {
    let dep_key = input_key(dep_file)?;
    let dep_bytes = reader.regular(&dep_key)?;
    let dep_key_str = dep_key.to_string();

    let fmt = match from {
        Some(explicit) => {
            if !DEPLOYMENT_FORMATS.contains(&explicit) {
                return Err(format!(
                    "unsupported deployment --from {explicit:?}; expected one of: {}",
                    DEPLOYMENT_FORMATS.join(", ")
                )
                .into());
            }
            explicit
        }
        None => infer_deployment_format(&dep_key_str)?,
    };

    let regen_bin = resolve_regen_binary(regen_override, reader.root)?;
    let workload_raw =
        convert_deployment_via_regen(reader.root, &regen_bin, fmt, &dep_key_str, &dep_bytes)?;
    let workload_doc = reader.json(&workload_raw)?;

    if workload_doc.get("format").and_then(Value::as_str) != Some(WORKLOAD_SPEC_FORMAT) {
        return Err(format!(
            "expected ReGen deployment projection format {WORKLOAD_SPEC_FORMAT}, found {:?}",
            workload_doc.get("format")
        )
        .into());
    }
    let services = workload_doc
        .get("services")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or("normalized workload.json has no services")?;

    let mut pretty_workload = serde_json::to_vec_pretty(&workload_doc)?;
    pretty_workload.push(b'\n');
    builder.stage(&dep_key_str, dep_bytes)?;
    builder.stage(WORKLOAD_KEY, pretty_workload)?;

    builder.push_binding_matches("deployment-source", &dep_key_str, &dep_key_str);
    builder.push_binding_matches("workload", "binding", WORKLOAD_KEY);
    builder.push_binding_field_equals(
        "workload",
        "format",
        WORKLOAD_KEY,
        "/format",
        json!(WORKLOAD_SPEC_FORMAT),
    );

    let mut pinned_services = Vec::with_capacity(services.len());
    for (svc_name, svc_val) in services {
        let svc_obj = svc_val
            .as_object()
            .ok_or_else(|| format!("service {svc_name} in workload.json must be an object"))?;
        let image = svc_obj
            .get("image")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("service {svc_name} is missing an image declaration"))?;
        validate_pinned_image(svc_name, image)?;

        let esc_svc = escape_pointer(svc_name);
        builder.push_binding_field_equals(
            "svc",
            &format!("{svc_name}-image"),
            WORKLOAD_KEY,
            &format!("/services/{esc_svc}/image"),
            json!(image),
        );

        if let Some(ro) = svc_obj.get("read_only_rootfs") {
            builder.push_binding_field_equals(
                "svc",
                &format!("{svc_name}-read-only"),
                WORKLOAD_KEY,
                &format!("/services/{esc_svc}/read_only_rootfs"),
                ro.clone(),
            );
        } else if let Some(ro) = svc_obj.get("read_only") {
            builder.push_binding_field_equals(
                "svc",
                &format!("{svc_name}-read-only"),
                WORKLOAD_KEY,
                &format!("/services/{esc_svc}/read_only"),
                ro.clone(),
            );
        }

        if let Some(ports) = svc_obj.get("ports").and_then(Value::as_array) {
            for (p_idx, port_obj) in ports.iter().enumerate() {
                builder.push_binding_field_equals(
                    "svc",
                    &format!("{svc_name}-port-{p_idx}"),
                    WORKLOAD_KEY,
                    &format!("/services/{esc_svc}/ports/{p_idx}"),
                    port_obj.clone(),
                );
            }
        }
        pinned_services.push(svc_name.clone());
    }

    Ok(json!({
        "source_format": fmt,
        "source_key": dep_key_str,
        "workload_key": WORKLOAD_KEY,
        "workload_format": WORKLOAD_SPEC_FORMAT,
        "services": pinned_services,
    }))
}

fn infer_deployment_format(path: &str) -> Result<&'static str> {
    let lower = path.to_ascii_lowercase();
    let file_name = Path::new(&lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    if matches!(
        file_name,
        "compose.yaml" | "compose.yml" | "docker-compose.yaml" | "docker-compose.yml"
    ) {
        return Ok("compose");
    }
    if matches!(file_name, "k8s.yaml" | "k8s.yml") {
        return Ok("k8s");
    }
    if matches!(file_name, "pod.yaml" | "pod.yml") {
        return Ok("pod");
    }
    if matches!(file_name, "playbook.yaml" | "playbook.yml") {
        return Ok("ansible");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("container"))
    {
        return Ok("quadlet");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("nix"))
    {
        return Ok("nixos");
    }
    if file_name.ends_with(".tf.json")
        || Path::new(file_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tf"))
    {
        return Ok("terraform");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pp"))
    {
        return Ok("puppet");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rb"))
    {
        return Ok("chef");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sls"))
    {
        return Ok("salt");
    }
    Err(format!(
        "cannot infer deployment format from filename {path:?}; pass --from compose|k8s|pod|nixos|quadlet|ansible|terraform|puppet|chef|salt"
    )
    .into())
}

fn validate_pinned_image(service: &str, image: &str) -> Result<()> {
    let trimmed = image.trim();
    if trimmed.is_empty() || trimmed != image {
        return Err(format!("service {service} has an empty or whitespace-padded image").into());
    }
    let Some((reference, digest)) = trimmed.split_once("@sha256:") else {
        return Err(format!(
            "service {service} image {image:?} is unpinned; pin an explicit @sha256:<64-hex> digest"
        )
        .into());
    };
    if reference.is_empty() {
        return Err(
            format!("service {service} image {image:?} is missing a repository name").into(),
        );
    }
    let last_segment = reference.rsplit('/').next().unwrap_or(reference);
    if let Some((_, tag)) = last_segment.rsplit_once(':')
        && tag.eq_ignore_ascii_case("latest")
    {
        return Err(format!(
            "service {service} image {image:?} uses mutable :latest tag; pin a release tag and @sha256:<64-hex> digest"
        )
        .into());
    }
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "service {service} image {image:?} has an invalid SHA-256 digest; expected 64 hex characters after @sha256:"
        )
        .into());
    }
    Ok(())
}

// --- 3. Assurance Cases (`critx.assurance-case/2`) ---

fn add_case_criteria(
    builder: &mut PolicyBuilder,
    reader: &Reader<'_>,
    case_file: &str,
) -> Result<Value> {
    let case_key = input_key(case_file)?;
    let case_bytes = reader.bounded(&case_key, assurance_case::set::add::MAX_BYTES)?;
    let doc = reader.json(&case_bytes)?;
    if doc.get("format").and_then(Value::as_str) != Some(assurance_case::FORMAT) {
        return Err(format!(
            "expected {} at {}, found {:?}",
            assurance_case::FORMAT,
            case_key,
            doc.get("format")
        )
        .into());
    }

    let assurance_case::PolicyBindings {
        complete,
        solutions,
        citations,
    } = assurance_case::policy_bindings(reader, Path::new(case_key.as_str()))?;
    let case_key_str = case_key.to_string();
    builder.stage(&case_key_str, case_bytes)?;

    builder.push_artifact_valid("case", &case_key_str);
    builder.push_case_aspect(
        "assurance-case-structure",
        "assurance_case_structure",
        &case_key_str,
    );
    builder.push_case_aspect(
        "assurance-case-evidence-binding",
        "assurance_case_evidence_binding",
        &case_key_str,
    );
    builder.push_case_aspect(
        "assurance-case-completeness",
        "assurance_case_completeness",
        &case_key_str,
    );

    let mut bound_solutions = Vec::with_capacity(solutions.len());
    let mut emitted_paths = BTreeSet::new();
    for (node_id, sol_key) in &solutions {
        builder.stage_from_workspace(reader, sol_key)?;
        builder.push_binding_matches("solution", &format!("{node_id}-binding"), sol_key);
        emitted_paths.insert(sol_key.clone());
        bound_solutions.push(json!({
            "node": node_id,
            "path": sol_key,
        }));
    }
    for cite_key in &citations {
        if !emitted_paths.contains(cite_key) {
            builder.stage_from_workspace(reader, cite_key)?;
        }
    }

    builder
        .native_subjects
        .push((case_key_str.clone(), assurance_case::FORMAT.to_owned()));

    Ok(json!({
        "key": case_key_str,
        "format": assurance_case::FORMAT,
        "complete": complete,
        "bound_solutions": bound_solutions,
    }))
}

// --- ReGen Binary Resolution & Scrubbed Subprocess Execution ---

fn resolve_regen_binary(explicit: Option<&str>, root: &RepositoryRoot) -> Result<PathBuf> {
    if let Some(raw) = explicit {
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err("--regen must be an absolute executable path".into());
        }
        let resolved = path.canonicalize()?;
        if !is_regular_executable(&resolved) {
            return Err(format!(
                "--regen path {} is not a regular executable",
                resolved.display()
            )
            .into());
        }
        return Ok(resolved);
    }

    // Only the operator's state directory can select an executable.
    let state = root.state();
    if present(state, "critx-host.json")? {
        let (_, bytes) =
            crate::workspace::read_regular(state, Path::new("critx-host.json"), 256 * 1024)?;
        let doc = critx_wire::parse_unique_json(&bytes)?;
        if doc.get("format").and_then(Value::as_str) == Some("critx-host/1")
            && let Some(tool_str) = doc.pointer("/tools/regen").and_then(Value::as_str)
        {
            let candidate = Path::new(tool_str);
            if candidate.is_absolute()
                && let Ok(resolved) = candidate.canonicalize()
                && is_regular_executable(&resolved)
            {
                return Ok(resolved);
            }
        }
    }

    if let Some(path_os) = std::env::var_os("PATH") {
        let bin_name = if cfg!(windows) { "regen.exe" } else { "regen" };
        for dir in std::env::split_paths(&path_os) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join(bin_name);
            if is_regular_executable(&candidate)
                && let Ok(resolved) = candidate.canonicalize()
            {
                return Ok(resolved);
            }
        }
    }

    Err(
        "cannot locate regen executable via --regen, critx-host.json, or absolute PATH entries"
            .into(),
    )
}

fn is_regular_executable(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let Ok(target_meta) = fs::metadata(path) else {
            return false;
        };
        if !target_meta.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            return target_meta.permissions().mode() & 0o111 != 0;
        }
        #[cfg(not(unix))]
        {
            return true;
        }
    }
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn convert_deployment_via_regen(
    root: &RepositoryRoot,
    regen_bin: &Path,
    from: &str,
    source_key: &str,
    source_bytes: &[u8],
) -> Result<Vec<u8>> {
    let tmp = if root.is_overlay() {
        tempfile::tempdir_in(root.state().canonical_path())?
    } else {
        tempfile::tempdir()?
    };
    let file_name = Path::new(source_key)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("source.manifest");
    let src_dir = tmp.path().join("in");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir)?;
    let in_path = src_dir.join(file_name);
    fs::write(&in_path, source_bytes)?;

    let args = vec![
        "convert".to_owned(),
        "--from".to_owned(),
        from.to_owned(),
        "--to".to_owned(),
        "json".to_owned(),
        "--input".to_owned(),
        format!("in/{file_name}"),
        "--output".to_owned(),
        "out".to_owned(),
    ];
    run_scrubbed_regen(regen_bin, tmp.path(), &args)?;
    read_single_converted_json(&out_dir)
}

fn convert_requirements_via_regen(
    root: &RepositoryRoot,
    regen_bin: &Path,
    from: &str,
    source_key: &str,
    source_bytes: &[u8],
    needs_config: Option<&(String, Vec<u8>)>,
) -> Result<Vec<u8>> {
    let tmp = if root.is_overlay() {
        tempfile::tempdir_in(root.state().canonical_path())?
    } else {
        tempfile::tempdir()?
    };
    let file_name = Path::new(source_key)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("requirements.src");
    let src_dir = tmp.path().join("in");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir)?;
    let in_path = src_dir.join(file_name);
    fs::write(&in_path, source_bytes)?;

    let mut args = vec![
        "convert".to_owned(),
        "--from".to_owned(),
        from.to_owned(),
        "--to".to_owned(),
        "json".to_owned(),
        "--input".to_owned(),
        format!("in/{file_name}"),
        "--output".to_owned(),
        "out".to_owned(),
    ];
    if let Some((_, cfg_bytes)) = needs_config {
        let cfg_path = src_dir.join("ubproject.toml");
        fs::write(&cfg_path, cfg_bytes)?;
        args.push("--needs-config".to_owned());
        args.push("in/ubproject.toml".to_owned());
    }
    run_scrubbed_regen(regen_bin, tmp.path(), &args)?;
    read_single_converted_json(&out_dir)
}

fn read_single_converted_json(out_dir: &Path) -> Result<Vec<u8>> {
    let mut candidates = Vec::new();
    for entry in fs::read_dir(out_dir)? {
        let item = entry?;
        if !item.file_type()?.is_file() {
            continue;
        }
        let name = item.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if matches!(
            name_str,
            "receipt.json" | "regen-summary.json" | "trace.json"
        ) {
            continue;
        }
        if Path::new(name_str)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            candidates.push(item.path());
        }
    }
    candidates.sort();
    let target = candidates
        .first()
        .ok_or("regen convert completed without producing a JSON output file")?;
    Ok(fs::read(target)?)
}

fn run_scrubbed_regen(regen_bin: &Path, cwd: &Path, args: &[String]) -> Result<()> {
    let mut cmd = Command::new(regen_bin);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in ["PATH", "HOME", "TMPDIR", "TEMP", "TMP", "SystemRoot"] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(done) = child.try_wait()? {
            break done;
        }
        if start.elapsed() > SUBPROCESS_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("regen convert timed out after 120 seconds".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let output = child.wait_with_output()?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(format!("regen convert failed: {detail}").into());
    }
    Ok(())
}
