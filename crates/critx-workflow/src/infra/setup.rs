//! Transform runner and verification-infrastructure specs with `ReGen` and stage verified bundles.

use super::{
    InfraError, InfraFormat, MAX_INPUT_BYTES, ROLLOUT_FORMAT, SETUP_FORMAT, SUBPROCESS_LIMIT,
    SetupArgs, absolute_executable_on_path, apply, audit_command, collect_bundle_files,
    is_regular_executable, parse_json_bytes, read_regular_bounded, resolve_fresh_dir,
    resolve_input_file, run_scrubbed_command, validate_cell_id, write_bundle_inventory,
};
use crate::RepositoryRoot;
use critx_wire::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read as _,
    path::{Path, PathBuf},
};

const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct WaveEntry {
    pub wave: u64,
    pub services: Vec<String>,
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: end-to-end staging pipeline resolves regen, transforms targets, validates rollout waves, writes inventory, and optionally delegates --apply"
)]
pub(super) fn run_setup(
    args: &SetupArgs,
    root: &RepositoryRoot,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    validate_cell_id(&args.cell)?;
    let mut targets = Vec::new();
    for fmt in &args.to {
        if !targets.contains(fmt) {
            targets.push(*fmt);
        }
    }
    if targets.is_empty() {
        return Err(InfraError::refuse(
            "empty_targets",
            "--to",
            "at least one target format is required",
            "pass --to compose,k8s or another target format",
        ));
    }
    if !args.from.is_deployment() && !targets.iter().any(|t| t.is_deployment()) {
        return Err(InfraError::refuse(
            "no_deployment_format",
            "--to",
            "infrastructure setup requires at least one deployment format in --from or --to",
            "include compose, quadlet, k8s, pod, nixos, ansible, terraform, puppet, chef or salt",
        ));
    }

    let input_path = resolve_input_file(root, &args.input, from_mcp)?;
    let source_bytes =
        read_regular_bounded(&input_path, MAX_INPUT_BYTES, &args.input.to_string_lossy())?;
    let source_filename = args
        .input
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| {
            !n.is_empty()
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
        .unwrap_or_else(|| args.from.canonical_filename());

    let (regen_bin, regen_sha256, regen_source) =
        resolve_regen_binary(args.regen.as_deref(), root)?;
    let (parent, output) = resolve_fresh_dir(root, &args.output, from_mcp)?;
    let stage = tempfile::tempdir_in(&parent).map_err(|err| {
        InfraError::refuse(
            "staging_dir_failed",
            parent.to_string_lossy(),
            format!("cannot create temporary staging workspace: {err}"),
            "verify write permission on the output parent directory",
        )
    })?;

    for sub in ["source", "targets", "traces"] {
        fs::create_dir_all(stage.path().join(sub)).map_err(|err| {
            InfraError::refuse(
                "staging_mkdir_failed",
                sub,
                format!("cannot create staging subdirectory {sub}: {err}"),
                "check disk space and write permissions",
            )
        })?;
    }
    if args.diagram_depth.is_some() {
        fs::create_dir_all(stage.path().join("diagrams")).map_err(|err| {
            InfraError::refuse(
                "staging_mkdir_failed",
                "diagrams",
                format!("cannot create diagrams subdirectory: {err}"),
                "check disk space and write permissions",
            )
        })?;
    }

    let source_rel = format!("source/{source_filename}");
    fs::write(stage.path().join(&source_rel), &source_bytes).map_err(|err| {
        InfraError::refuse(
            "source_copy_failed",
            &source_rel,
            format!("cannot stage source manifest: {err}"),
            "check disk space and write permissions",
        )
    })?;

    let mut target_records = Vec::new();
    let mut first_deployment_manifest: Option<(InfraFormat, String)> = args
        .from
        .is_deployment()
        .then(|| (args.from, source_rel.clone()));

    for target_fmt in &targets {
        let target_dir_rel = format!("targets/{}", target_fmt.as_str());
        let trace_rel = format!("traces/{}.trace.json", target_fmt.as_str());
        let diag_rel = args
            .diagram_depth
            .map(|_| format!("diagrams/{}", target_fmt.as_str()));

        transform_one(
            &regen_bin,
            stage.path(),
            args.from,
            *target_fmt,
            &source_rel,
            &source_bytes,
            &target_dir_rel,
            &trace_rel,
            diag_rel.as_deref(),
            args.diagram_depth.map(super::DiagramDepth::as_str),
        )?;

        let produced = collect_bundle_files(&stage.path().join(&target_dir_rel))?;
        let primary_rel = select_primary_manifest(*target_fmt, &target_dir_rel, &produced)?;
        if first_deployment_manifest.is_none() && target_fmt.is_deployment() {
            first_deployment_manifest = Some((*target_fmt, primary_rel.clone()));
        }

        let mut files_json = Vec::new();
        for (name, bytes) in &produced {
            let rel_key = format!("{target_dir_rel}/{name}");
            files_json.push(json!({
                "key": rel_key,
                "byte_len": bytes.len(),
                "sha256": sha256_hex(bytes),
            }));
        }
        let trace_binding = stage
            .path()
            .join(&trace_rel)
            .is_file()
            .then(|| {
                read_regular_bounded(&stage.path().join(&trace_rel), MAX_INPUT_BYTES, &trace_rel)
                    .map(|tb| {
                        json!({
                            "key": trace_rel,
                            "byte_len": tb.len(),
                            "sha256": sha256_hex(&tb),
                        })
                    })
            })
            .transpose()?;

        target_records.push(json!({
            "format": target_fmt.as_str(),
            "primary_manifest": primary_rel,
            "files": files_json,
            "trace": trace_binding,
        }));
    }

    // Remove empty traces/ or diagrams/ directories before inventory capture if unused.
    prune_if_empty(&stage.path().join("traces"));

    let (rollout_fmt, rollout_input_rel) = first_deployment_manifest.ok_or_else(|| {
        InfraError::refuse(
            "missing_rollout_manifest",
            "--from",
            "no deployment manifest available for startup-wave rollout analysis",
            "include at least one deployment format in --from or --to",
        )
    })?;
    let rollout_json = run_rollout_analysis(
        &regen_bin,
        stage.path(),
        rollout_fmt,
        &rollout_input_rel,
        args.diagram_depth.map(super::DiagramDepth::as_str),
    )?;
    let waves = validate_and_extract_waves(&rollout_json)?;

    prune_if_empty(&stage.path().join("diagrams"));

    let mut rollout_bytes = serde_json::to_vec_pretty(&rollout_json).map_err(|err| {
        InfraError::refuse(
            "rollout_encode_failed",
            "rollout.json",
            err.to_string(),
            "retry",
        )
    })?;
    rollout_bytes.push(b'\n');
    fs::write(stage.path().join("rollout.json"), &rollout_bytes).map_err(|err| {
        InfraError::refuse(
            "rollout_write_failed",
            "rollout.json",
            format!("cannot write rollout.json: {err}"),
            "check disk space and write permissions",
        )
    })?;

    let review_only = classify_targets(
        &mut target_records,
        &collect_bundle_files(stage.path())?,
        &waves,
        &args.cell,
    )?;
    let mut setup_doc = json!({
        "format": SETUP_FORMAT,
        "cell": args.cell,
        "applied": false,
        "regen": {
            "source": regen_source,
            "path": regen_bin,
            "sha256": regen_sha256,
        },
        "source": {
            "format": args.from.as_str(),
            "key": source_rel,
            "byte_len": source_bytes.len(),
            "sha256": sha256_hex(&source_bytes),
        },
        "rollout": {
            "key": "rollout.json",
            "byte_len": rollout_bytes.len(),
            "sha256": sha256_hex(&rollout_bytes),
            "status": rollout_json.get("status").cloned().unwrap_or_else(|| json!("proposal")),
        },
        "waves": waves,
        "targets": target_records,
        "review_only_targets":review_only,
        "all_targets_deployable":review_only.is_empty(),
    });
    if args.apply {
        apply::require_deployable(&setup_doc)?;
    }
    write_setup_and_inventory(stage.path(), &setup_doc)?;

    fs::rename(stage.path(), &output).map_err(|err| {
        InfraError::refuse(
            "bundle_install_failed",
            output.to_string_lossy(),
            format!("cannot install infrastructure bundle: {err}"),
            "verify the destination does not exist and shares the parent filesystem",
        )
    })?;

    let mut apply_summary = Value::Null;
    if args.apply {
        apply_summary = apply::apply_staged_bundle(&output, root, &mut setup_doc)?;
        write_setup_and_inventory(&output, &setup_doc)?;
    }

    let (inventory_sha256, files_map) = super::verify_bundle_inventory(&output)?;
    Ok(json!({
        "format": SETUP_FORMAT,
        "cell": args.cell,
        "applied": setup_doc.get("applied").and_then(Value::as_bool).unwrap_or(false),
        "regen_sha256": regen_sha256,
        "inventory_sha256": inventory_sha256,
        "entries": files_map.len(),
        "waves": setup_doc.get("waves").cloned().unwrap_or_else(|| json!([])),
        "targets": setup_doc.get("targets").cloned().unwrap_or_else(|| json!([])),
        "apply_receipt": apply_summary,
        "review_only_targets":review_only,
        "all_targets_deployable":review_only.is_empty(),
        "output": output,
        "audit_command": audit_command(&output.join("inventory.json")),
    }))
}

pub(super) fn write_setup_and_inventory(
    bundle_dir: &Path,
    setup_doc: &Value,
) -> Result<(String, usize), InfraError> {
    let mut setup_bytes = serde_json::to_vec_pretty(setup_doc).map_err(|err| {
        InfraError::refuse(
            "setup_encode_failed",
            "setup.json",
            err.to_string(),
            "retry",
        )
    })?;
    setup_bytes.push(b'\n');
    fs::write(bundle_dir.join("setup.json"), &setup_bytes).map_err(|err| {
        InfraError::refuse(
            "setup_write_failed",
            "setup.json",
            format!("cannot write setup.json: {err}"),
            "check write permissions on the bundle directory",
        )
    })?;
    write_bundle_inventory(bundle_dir)
}

fn prune_if_empty(dir: &Path) {
    if let Ok(mut rd) = fs::read_dir(dir)
        && rd.next().is_none()
    {
        let _ = fs::remove_dir(dir);
    }
}

fn resolve_regen_binary(
    explicit: Option<&Path>,
    root: &RepositoryRoot,
) -> Result<(PathBuf, String, &'static str), InfraError> {
    if let Some(path) = explicit {
        if !path.is_absolute() {
            return Err(InfraError::refuse(
                "relative_regen_path",
                path.to_string_lossy(),
                "--regen must be an absolute filesystem path",
                "pass an absolute path such as --regen /usr/local/bin/regen",
            ));
        }
        let resolved = path.canonicalize().map_err(|err| {
            InfraError::refuse(
                "regen_not_found",
                path.to_string_lossy(),
                format!("cannot resolve --regen executable: {err}"),
                "verify the --regen path points to an installed regen binary",
            )
        })?;
        if !is_regular_executable(&resolved) {
            return Err(InfraError::refuse(
                "regen_not_executable",
                resolved.to_string_lossy(),
                "--regen path is not a regular executable file",
                "chmod +x the regen binary or pass a valid executable path",
            ));
        }
        let digest = hash_binary(&resolved)?;
        return Ok((resolved, digest, "cli"));
    }

    let host_json_path = root
        .resolve(Path::new("critx-host.json"))
        .unwrap_or_else(|_| root.canonical_path().join("critx-host.json"));
    if let Ok(meta) = fs::symlink_metadata(&host_json_path)
        && meta.is_file()
        && !meta.file_type().is_symlink()
        && let Ok(bytes) = read_regular_bounded(&host_json_path, MAX_INPUT_BYTES, "critx-host.json")
        && let Ok(doc) = parse_json_bytes(&bytes, "critx-host.json")
        && doc.get("format").and_then(Value::as_str) == Some("critx-host/1")
        && let Some(tool_str) = doc.pointer("/tools/regen").and_then(Value::as_str)
    {
        let candidate = PathBuf::from(tool_str);
        if candidate.is_absolute()
            && let Ok(resolved) = candidate.canonicalize()
            && is_regular_executable(&resolved)
        {
            let digest = hash_binary(&resolved)?;
            return Ok((resolved, digest, "critx-host.json"));
        }
    }

    if let Some(found) = absolute_executable_on_path("regen")
        && let Ok(resolved) = found.canonicalize()
    {
        let digest = hash_binary(&resolved)?;
        return Ok((resolved, digest, "PATH"));
    }

    Err(InfraError::refuse(
        "regen_unavailable",
        "regen",
        "cannot locate the regen executable via --regen, critx-host.json, or absolute PATH entries",
        "pass --regen /abs/path/to/regen, run critx-workflow host install, or place regen on an absolute PATH directory",
    ))
}

fn hash_binary(path: &Path) -> Result<String, InfraError> {
    let meta = fs::metadata(path).map_err(|err| {
        InfraError::refuse(
            "regen_stat_failed",
            path.to_string_lossy(),
            format!("cannot inspect regen executable: {err}"),
            "verify read permissions on the regen binary",
        )
    })?;
    if !meta.is_file() || meta.len() > MAX_BINARY_BYTES {
        return Err(InfraError::refuse(
            "regen_size_invalid",
            path.to_string_lossy(),
            "regen binary is irregular or exceeds 256 MiB",
            "point --regen at a valid compiled regen executable",
        ));
    }
    let mut file = File::open(path).map_err(|err| {
        InfraError::refuse(
            "regen_open_failed",
            path.to_string_lossy(),
            format!("cannot read regen executable for hashing: {err}"),
            "verify read permissions on the regen binary",
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 8 * 1024];
    loop {
        let count = file.read(&mut buf).map_err(|err| {
            InfraError::refuse(
                "regen_read_failed",
                path.to_string_lossy(),
                format!("error hashing regen executable: {err}"),
                "retry from stable local storage",
            )
        })?;
        if count == 0 {
            break;
        }
        if let Some(slice) = buf.get(..count) {
            hasher.update(slice);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[expect(
    clippy::too_many_arguments,
    reason = "J-INTERFACE: transformation dispatch shares staged input, target, trace and diagram paths"
)]
fn transform_one(
    regen_bin: &Path,
    stage_root: &Path,
    from: InfraFormat,
    to: InfraFormat,
    source_rel: &str,
    source_bytes: &[u8],
    target_dir_rel: &str,
    trace_rel: &str,
    diag_rel: Option<&str>,
    diag_depth: Option<&str>,
) -> Result<(), InfraError> {
    let stage_str = stage_root.to_str().ok_or_else(|| {
        InfraError::refuse(
            "non_utf8_stage",
            stage_root.to_string_lossy(),
            "staging directory path must be valid UTF-8",
            "use a UTF-8 output path",
        )
    })?;

    let target_dir = stage_root.join(target_dir_rel);
    let workload = from.is_deployment() && to.is_deployment();
    if workload && from == to {
        fs::create_dir_all(&target_dir).map_err(|err| {
            InfraError::refuse(
                "target_mkdir_failed",
                target_dir_rel,
                format!("cannot create {target_dir_rel}: {err}"),
                "check write permissions",
            )
        })?;
        let dest = target_dir.join(to.canonical_filename());
        fs::write(&dest, source_bytes).map_err(|err| {
            InfraError::refuse(
                "target_copy_failed",
                target_dir_rel,
                format!("cannot stage {target_dir_rel}: {err}"),
                "check disk space",
            )
        })?;
        return Ok(());
    }

    // One invocation emits both the candidate and the evidence used to classify it.
    let command = if workload { "workload" } else { "convert" };
    let mut args = vec![
        command.to_owned(),
        "--root".to_owned(),
        stage_str.to_owned(),
        "--from".to_owned(),
        from.as_str().to_owned(),
        "--to".to_owned(),
        to.as_str().to_owned(),
        "--input".to_owned(),
        source_rel.to_owned(),
        "--output".to_owned(),
        target_dir_rel.to_owned(),
    ];
    if workload {
        args.extend(
            [
                "--public-data",
                "--ack-projection-only",
                "--allow-loss",
                "--trace",
                trace_rel,
            ]
            .map(str::to_owned),
        );
        if let (Some(dir), Some(depth)) = (diag_rel, diag_depth) {
            args.extend(["--diagram", dir, "--diagram-depth", depth].map(str::to_owned));
        }
    } else {
        args.extend(["--evidence", "none"].map(str::to_owned));
    }
    args.push("--json".to_owned());
    let out = run_scrubbed_command(regen_bin, &args, stage_root, SUBPROCESS_LIMIT)?;
    if out.code == Some(0) && target_dir.is_dir() {
        if workload {
            retain_receipt(stage_root, target_dir_rel, &out.stdout)?;
        }
        return Ok(());
    }
    let reason = summarize_regen_failure(&out.stdout, &out.stderr);
    Err(InfraError::refuse(
        if workload {
            "regen_workload_failed"
        } else {
            "regen_convert_failed"
        },
        format!("{} -> {}", from.as_str(), to.as_str()),
        format!(
            "ReGen {command} from {} to {} failed: {reason}",
            from.as_str(),
            to.as_str()
        ),
        "verify that your regen binary supports this format pair and --input conforms to the schema",
    ))
}

fn retain_receipt(
    stage_root: &Path,
    target_dir_rel: &str,
    stdout: &[u8],
) -> Result<(), InfraError> {
    let receipt = stage_root.join(target_dir_rel).join("receipt.json");
    if !receipt.exists() {
        parse_json_bytes(stdout, "receipt.json")?;
        fs::write(receipt, stdout).map_err(|err| {
            InfraError::refuse(
                "receipt_write_failed",
                target_dir_rel,
                err.to_string(),
                "check output storage",
            )
        })?;
    }
    Ok(())
}

fn run_rollout_analysis(
    regen_bin: &Path,
    stage_root: &Path,
    format: InfraFormat,
    manifest_rel: &str,
    diag_depth: Option<&str>,
) -> Result<Value, InfraError> {
    let stage_str = stage_root.to_str().ok_or_else(|| {
        InfraError::refuse(
            "non_utf8_stage",
            stage_root.to_string_lossy(),
            "staging directory path must be valid UTF-8",
            "use a UTF-8 output path",
        )
    })?;
    let mut args = vec![
        "workload".to_owned(),
        "--root".to_owned(),
        stage_str.to_owned(),
        "--rollout".to_owned(),
        manifest_rel.to_owned(),
        "--from".to_owned(),
        format.as_str().to_owned(),
        "--public-data".to_owned(),
        "--ack-projection-only".to_owned(),
    ];
    if let Some(depth) = diag_depth {
        args.push("--diagram".to_owned());
        args.push("diagrams/rollout".to_owned());
        args.push("--diagram-depth".to_owned());
        args.push(depth.to_owned());
    }
    args.push("--json".to_owned());

    let out = run_scrubbed_command(regen_bin, &args, stage_root, SUBPROCESS_LIMIT)?;
    if let Ok(doc) = parse_json_bytes(&out.stdout, "rollout.json")
        && doc.get("format").and_then(Value::as_str) == Some(ROLLOUT_FORMAT)
    {
        return Ok(doc);
    }
    let reason = summarize_regen_failure(&out.stdout, &out.stderr);
    Err(InfraError::unmet(
        "rollout_analysis_failed",
        manifest_rel,
        format!("ReGen startup-wave rollout analysis rejected {manifest_rel}: {reason}"),
        "none",
        "break dependency cycles, resolve port or mount collisions, and rerun critx-workflow infra setup",
    ))
}

pub(super) fn validate_and_extract_waves(rollout: &Value) -> Result<Vec<WaveEntry>, InfraError> {
    if rollout.get("format").and_then(Value::as_str) != Some(ROLLOUT_FORMAT) {
        return Err(InfraError::unmet(
            "invalid_rollout_format",
            "rollout.json",
            format!("rollout.json must carry format {ROLLOUT_FORMAT}"),
            "none",
            "regenerate rollout.json with critx-workflow infra setup",
        ));
    }
    let port_conflicts = rollout
        .get("port_conflicts")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let mount_conflicts = rollout
        .get("mount_conflicts")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let deadlocked: Vec<&str> = rollout
        .get("rollout_availability")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.get("deadlocked").and_then(Value::as_bool) == Some(true))
        .filter_map(|row| row.get("service").and_then(Value::as_str))
        .collect();
    let status = rollout
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unsupported");

    if port_conflicts > 0
        || mount_conflicts > 0
        || !deadlocked.is_empty()
        || status == "unsupported"
    {
        return Err(InfraError::unmet(
            "rollout_conflicts_detected",
            "rollout.json",
            format!(
                "rollout analysis reported status={status} (port_conflicts={port_conflicts}, mount_conflicts={mount_conflicts}, deadlocked={deadlocked:?})"
            ),
            "none",
            "remove colliding host ports or exclusive rw volume mounts, fix maxUnavailable/maxSurge deadlocks, and restage",
        ));
    }

    let invalid = || {
        InfraError::refuse(
            "unknown_rollout_slot_key",
            "rollout.json",
            "each slot needs a unique dictionary key, service and numeric wave, covering the whole dictionary",
            "regenerate the rollout with ReGen",
        )
    };
    let dict = rollout
        .get("key_dictionary")
        .and_then(Value::as_object)
        .filter(|d| !d.is_empty())
        .ok_or_else(invalid)?;
    let slots = rollout
        .get("slots")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let mut grouped: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut names = BTreeSet::new();
    for slot in slots {
        let wave = slot
            .get("wave")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)?;
        let key = slot.get("key").and_then(slot_key).ok_or_else(invalid)?;
        let name = dict
            .get(&key)
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty() && !n.starts_with('-'))
            .ok_or_else(invalid)?;
        if !keys.insert(key) || !names.insert(name) {
            return Err(invalid());
        }
        grouped.entry(wave).or_default().push(name.to_owned());
    }
    if keys.len() != dict.len() {
        return Err(invalid());
    }
    let mut waves = Vec::with_capacity(grouped.len());
    for (wave, mut services) in grouped {
        services.sort();
        waves.push(WaveEntry { wave, services });
    }
    Ok(waves)
}

fn slot_key(key: &Value) -> Option<String> {
    if let Some(text) = key.as_str() {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let [backend, realm, kind, name] = key.as_array()?.as_slice() else {
        return None;
    };
    let backend = backend
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('/'))?;
    Some(format!(
        "{backend}/{}/{}/{}",
        realm.as_u64()?,
        kind.as_u64()?,
        name.as_u64()?
    ))
}

fn invalid_target() -> InfraError {
    InfraError::refuse(
        "invalid_target_evidence",
        "setup.json:/targets",
        "missing or inconsistent target manifest, receipt or trace",
        "restage with infra setup",
    )
}

fn candidate_name(receipt: &Value, fmt: InfraFormat) -> Result<&str, InfraError> {
    if receipt.pointer("/candidate/format").and_then(Value::as_str) != Some(fmt.as_str()) {
        return Err(invalid_target());
    }
    receipt
        .pointer("/candidate/name")
        .and_then(Value::as_str)
        .filter(|s| {
            !matches!(*s, "" | "." | ".." | "receipt.json" | "element-trace.json")
                && !s.contains(['/', '\\'])
        })
        .ok_or_else(invalid_target)
}

fn matches_artifact(binding: &Value, bytes: &[u8]) -> bool {
    binding.get("bytes").and_then(Value::as_u64) == Some(bytes.len() as u64)
        && binding.get("sha256").and_then(Value::as_str) == Some(sha256_hex(bytes).as_str())
}

fn carries_services<'a>(
    mut labels: impl Iterator<Item = &'a Value>,
    expected: &BTreeSet<&str>,
) -> bool {
    let mut seen = BTreeSet::new();
    labels.all(|label| {
        label
            .as_str()
            .is_some_and(|id| expected.contains(id) && seen.insert(id))
    }) && seen.len() == expected.len()
}

fn disposition(
    files: &BTreeMap<String, Vec<u8>>,
    fmt: InfraFormat,
    manifest: &str,
    expected: &BTreeSet<&str>,
) -> Result<(String, BTreeSet<String>), InfraError> {
    let service_count = expected.len();
    let mut blocked = BTreeSet::new();
    let path = format!("targets/{}/receipt.json", fmt.as_str());
    let decision;
    let bytes = files.get(manifest).ok_or_else(invalid_target)?;
    if !manifest.starts_with(&format!("targets/{}/", fmt.as_str())) {
        return Err(invalid_target());
    }
    if let Some(receipt) = files.get(&path) {
        let doc = parse_json_bytes(receipt, &path)?;
        decision = doc
            .get("decision")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "projection-only-review" | "partial-review-with-loss"))
            .ok_or_else(invalid_target)?
            .to_owned();
        let name = candidate_name(&doc, fmt)?;
        let binding = doc.get("candidate").ok_or_else(invalid_target)?;
        if manifest != format!("targets/{}/{name}", fmt.as_str())
            || !matches_artifact(binding, bytes)
        {
            return Err(invalid_target());
        }
        if fmt == InfraFormat::Nixos {
            let module = files
                .get("targets/nixos/candidate.nix")
                .ok_or_else(invalid_target)?;
            let supplemental = doc.get("supplement").ok_or_else(invalid_target)?;
            if name == "candidate.nix"
                || supplemental.get("name").and_then(Value::as_str) != Some("candidate.nix")
                || supplemental.get("evaluated") != Some(&Value::Bool(false))
                || !matches_artifact(supplemental, module)
            {
                return Err(invalid_target());
            }
        }
        match (
            doc.get("format").and_then(Value::as_str),
            doc.get("profile").and_then(Value::as_str),
        ) {
            (None, Some("critx.public-workload/1"))
                if doc.get("format").is_none()
                    && service_count == 1
                    && decision == "projection-only-review"
                    && doc.pointer("/checks/equal_projection") == Some(&Value::Bool(true))
                    && doc.get("dispositions").is_none() => {}
            (Some("critx.workload-review/2"), Some("critx.workload-spec/2")) => {
                for item in doc
                    .pointer("/dispositions/blocked")
                    .and_then(Value::as_array)
                    .ok_or_else(invalid_target)?
                {
                    blocked.insert(
                        item.get("field")
                            .and_then(Value::as_str)
                            .ok_or_else(invalid_target)?
                            .to_owned(),
                    );
                }
            }
            _ => return Err(invalid_target()),
        }
        if let Some(services) = doc.get("services") {
            let rows = services.as_array().ok_or_else(invalid_target)?;
            if !carries_services(rows.iter().filter_map(|s| s.get("id")), expected)
                || rows.len() != service_count
            {
                blocked.insert("services".to_owned());
            }
        }
        let trace = format!("traces/{}.trace.json", fmt.as_str());
        let trace_doc = parse_json_bytes(files.get(&trace).ok_or_else(invalid_target)?, &trace)?;
        check_trace(&trace_doc, expected, binding, &mut blocked)?;
    } else {
        if manifest.contains("/candidate.")
            || files.contains_key(&format!("traces/{}.trace.json", fmt.as_str()))
        {
            return Err(invalid_target());
        }
        decision = "converted".to_owned();
    }
    // A standalone Pod represents one service even if the receipt enumerates all source services.
    if fmt == InfraFormat::Pod && service_count > 1 {
        blocked.insert("services".to_owned());
    }
    Ok((decision, blocked))
}

fn check_trace(
    trace: &Value,
    expected: &BTreeSet<&str>,
    candidate: &Value,
    blocked: &mut BTreeSet<String>,
) -> Result<(), InfraError> {
    let last = trace
        .get("layers")
        .and_then(Value::as_array)
        .and_then(|layers| layers.last())
        .ok_or_else(invalid_target)?;
    // The receipt already checked this binding against the manifest.
    let artifact = last.get("artifact").ok_or_else(invalid_target)?;
    if trace.get("format").and_then(Value::as_str) != Some("regen.element-trace/1")
        || artifact.get("bytes") != candidate.get("bytes")
        || artifact.get("sha256") != candidate.get("sha256")
    {
        return Err(invalid_target());
    }
    let groups = last
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(invalid_target)?;
    let labels = groups
        .iter()
        .filter(|g| g.get("kind").and_then(Value::as_str) == Some("service"))
        .map(|g| g.get("label").unwrap_or(&Value::Null));
    if !carries_services(labels, expected) {
        blocked.insert("services".to_owned());
    }
    Ok(())
}

pub(super) fn classify_targets(
    targets: &mut [Value],
    files: &BTreeMap<String, Vec<u8>>,
    waves: &[WaveEntry],
    cell: &str,
) -> Result<Vec<String>, InfraError> {
    let services: BTreeSet<_> = waves
        .iter()
        .flat_map(|w| w.services.iter().map(String::as_str))
        .collect();
    let mut review_only = Vec::new();
    let mut seen = BTreeSet::new();
    for target in targets {
        let fields = target.as_object_mut().ok_or_else(invalid_target)?;
        let fmt = InfraFormat::deserialize(fields.get("format").ok_or_else(invalid_target)?)
            .map_err(|_invalid_format| invalid_target())?;
        if !seen.insert(fmt) {
            return Err(invalid_target());
        }
        let manifest = fields
            .get("primary_manifest")
            .and_then(Value::as_str)
            .ok_or_else(invalid_target)?;
        let (decision, mut blocked) = disposition(files, fmt, manifest, &services)?;
        // A whole-manifest driver cannot enforce ordered subsets. Running it
        // repeatedly would report fictitious wave-by-wave progress.
        if blocked.is_empty() && fmt != InfraFormat::Compose && waves.len() > 1 {
            blocked.insert("startup_waves".to_owned());
        }
        if fmt == InfraFormat::Quadlet && services.len() > 1 {
            blocked.insert("multiple_units".to_owned());
        }
        let commands = if blocked.is_empty()
            && matches!(decision.as_str(), "converted" | "projection-only-review")
        {
            provisioning_commands(fmt, cell, manifest)
        } else {
            None
        };
        let deployable = commands.is_some();
        if let Some((provision, teardown)) = commands {
            fields.insert("provision_command".to_owned(), json!(provision));
            fields.insert("teardown_command".to_owned(), json!(teardown));
        } else {
            if blocked.is_empty() {
                blocked.insert("local_driver".to_owned());
            }
            review_only.push(fmt.as_str().to_owned());
            fields.remove("provision_command");
            fields.remove("teardown_command");
        }
        fields.insert("deployable".to_owned(), Value::Bool(deployable));
        fields.insert("review_only".to_owned(), Value::Bool(!deployable));
        fields.insert("disposition".to_owned(), Value::String(decision));
        fields.insert("blocked_fields".to_owned(), json!(blocked));
    }
    Ok(review_only)
}

fn select_primary_manifest(
    format: InfraFormat,
    target_dir_rel: &str,
    produced: &BTreeMap<String, Vec<u8>>,
) -> Result<String, InfraError> {
    if let Some(bytes) = produced.get("receipt.json") {
        let receipt = parse_json_bytes(bytes, "receipt.json")?;
        let key = candidate_name(&receipt, format)?;
        if !produced.contains_key(key) {
            return Err(invalid_target());
        }
        return Ok(format!("{target_dir_rel}/{key}"));
    }
    // Same-format copies and plain data conversions have a single product.
    if produced.len() == 1
        && let Some(key) = produced.keys().next()
    {
        return Ok(format!("{target_dir_rel}/{key}"));
    }
    Err(InfraError::refuse(
        "empty_target_output",
        target_dir_rel,
        format!(
            "ReGen emitted no manifest file in {target_dir_rel} for {}",
            format.as_str()
        ),
        "inspect the input specification and retry",
    ))
}

fn provisioning_commands(
    format: InfraFormat,
    cell: &str,
    manifest_rel: &str,
) -> Option<(Vec<String>, Vec<String>)> {
    Some(match format {
        InfraFormat::Compose => (
            vec![
                "podman".into(),
                "compose".into(),
                "-p".into(),
                cell.into(),
                "-f".into(),
                manifest_rel.into(),
                "up".into(),
                "-d".into(),
            ],
            vec![
                "podman".into(),
                "compose".into(),
                "-p".into(),
                cell.into(),
                "-f".into(),
                manifest_rel.into(),
                "down".into(),
            ],
        ),
        InfraFormat::K8s | InfraFormat::Pod => (
            vec![
                "kubectl".into(),
                "apply".into(),
                "-f".into(),
                manifest_rel.into(),
            ],
            vec![
                "kubectl".into(),
                "delete".into(),
                "--ignore-not-found".into(),
                "-f".into(),
                manifest_rel.into(),
            ],
        ),
        InfraFormat::Quadlet => (
            vec!["systemctl".into(), "--user".into(), "daemon-reload".into()],
            vec![
                "systemctl".into(),
                "--user".into(),
                "stop".into(),
                format!("{cell}-runner.service"),
            ],
        ),
        InfraFormat::Ansible => (
            vec![
                "ansible-playbook".into(),
                "-i".into(),
                "localhost,".into(),
                "-c".into(),
                "local".into(),
                manifest_rel.into(),
            ],
            vec![
                "ansible-playbook".into(),
                "-i".into(),
                "localhost,".into(),
                "-c".into(),
                "local".into(),
                "-e".into(),
                "critx_state=absent".into(),
                manifest_rel.into(),
            ],
        ),
        InfraFormat::Terraform => {
            let (dir, _) = manifest_rel.rsplit_once('/')?;
            let command = |action: &str| {
                vec![
                    "tofu".into(),
                    format!("-chdir={dir}"),
                    action.into(),
                    "-auto-approve".into(),
                ]
            };
            (command("apply"), command("destroy"))
        }
        InfraFormat::Nixos
        | InfraFormat::Puppet
        | InfraFormat::Chef
        | InfraFormat::Salt
        | InfraFormat::Json
        | InfraFormat::Yaml
        | InfraFormat::Toml => return None,
    })
}

fn summarize_regen_failure(stdout: &[u8], stderr: &str) -> String {
    if let Ok(val) = parse_json_bytes(stdout, "regen") {
        if let Some(msg) = val.pointer("/error/message").and_then(Value::as_str) {
            let code = val
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("regen_error");
            return format!("{code}: {msg}");
        }
        if let Some(msg) = val.get("message").and_then(Value::as_str) {
            let code = val
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("regen_error");
            return format!("{code}: {msg}");
        }
    }
    let trimmed = stderr.trim();
    if !trimmed.is_empty() {
        return trimmed.lines().next().unwrap_or("regen failed").to_owned();
    }
    let out_str = String::from_utf8_lossy(stdout);
    let line = out_str
        .trim()
        .lines()
        .next()
        .unwrap_or("regen exited non-zero");
    line.to_owned()
}

#[test]
fn nixos_selects_the_bound_json_not_the_first_filename() -> Result<(), Box<dyn std::error::Error>> {
    use regen_formats::workload_spec::{
        ProjectOptions, SpecFormat, project_spec, trace_spec_projection,
    };
    let input = br#"services:
  db:
    image: "registry.example.invalid/db@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    ports: ["127.0.0.1:55432:5432/tcp"]
"#;
    let result = project_spec(
        SpecFormat::Compose,
        SpecFormat::Nixos,
        input,
        ProjectOptions {
            public_data: true,
            projection_only: true,
            allow_loss: false,
        },
    )?;
    let output = result.candidate.ok_or("missing candidate")?;
    let trace = trace_spec_projection(
        SpecFormat::Compose,
        SpecFormat::Nixos,
        input,
        &output,
        &result.receipt,
    )?;
    let produced = BTreeMap::from([
        (
            "candidate.nix".to_owned(),
            result.supplement.ok_or("missing Nix module")?,
        ),
        (result.candidate_name.to_owned(), output),
        (
            "receipt.json".to_owned(),
            serde_json::to_vec(&result.receipt)?,
        ),
    ]);
    let fmt = InfraFormat::Nixos;
    let path = select_primary_manifest(fmt, "targets/nixos", &produced).map_err(|e| e.message)?;
    assert_eq!(path, "targets/nixos/candidate.nixos.json");
    let mut files: BTreeMap<_, _> = produced
        .into_iter()
        .map(|(key, data)| (format!("targets/nixos/{key}"), data))
        .collect();
    files.insert("traces/nixos.trace.json".to_owned(), trace.to_bytes()?);
    let expected = BTreeSet::from(["db"]);
    let (decision, missing) = disposition(&files, fmt, &path, &expected).map_err(|e| e.message)?;
    assert_eq!(decision, "projection-only-review");
    assert!(missing.is_empty());
    let (_, missing) =
        disposition(&files, fmt, &path, &BTreeSet::from(["different"])).map_err(|e| e.message)?;
    assert!(missing.contains("services"));
    files
        .get_mut("targets/nixos/candidate.nix")
        .ok_or("supplement")?
        .push(b'\n');
    assert_eq!(
        disposition(&files, fmt, &path, &expected)
            .err()
            .map(|e| e.code),
        Some("invalid_target_evidence")
    );
    Ok(())
}

#[test]
fn rollout_requires_a_bijection_between_keys_and_services() -> Result<(), Box<dyn std::error::Error>>
{
    let mut doc = json!({"format":ROLLOUT_FORMAT,"status":"proposal","slots":[{"key":["compose",0,1,1],"wave":0},{"key":"second","wave":1}]});
    assert!(validate_and_extract_waves(&doc).is_err());
    doc.as_object_mut().ok_or("rollout")?.insert(
        "key_dictionary".into(),
        json!({"compose/0/1/1":"db","second":"app"}),
    );
    assert!(validate_and_extract_waves(&doc).is_ok());
    for key in [
        json!("unknown"),
        json!("compose/0/1/1"),
        json!(["compose", 0, 1]),
        Value::Null,
    ] {
        *doc.pointer_mut("/slots/1/key").ok_or("second slot key")? = key;
        assert!(validate_and_extract_waves(&doc).is_err());
    }
    Ok(())
}
