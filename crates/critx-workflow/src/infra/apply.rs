//! Offline bundle verification, wave-ordered provisioning (`--apply`), status, and teardown.

use super::{
    InfraError, PLAN_FORMAT, SETUP_FORMAT, STATE_FORMAT, SUBPROCESS_LIMIT, StatusArgs,
    TeardownArgs, VerifyArgs, absolute_executable_on_path, audit_command, parse_json_bytes,
    read_regular_bounded, resolve_existing_dir, run_scrubbed_command,
    setup::{WaveEntry, classify_targets, validate_and_extract_waves, write_setup_and_inventory},
    state_root_for_workspace, validate_cell_id, verify_bundle_inventory,
};
use crate::RepositoryRoot;
use critx_wire::sha256_hex;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(super) fn run_verify(
    args: &VerifyArgs,
    root: &RepositoryRoot,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    let bundle_dir = resolve_existing_dir(root, &args.bundle, from_mcp)?;
    let (inventory_sha256, files) = verify_bundle_inventory(&bundle_dir)?;

    if let Some(setup_bytes) = files.get("setup.json") {
        let setup_doc = parse_json_bytes(setup_bytes, "setup.json")?;
        validate_setup_bindings(&setup_doc, &files)?;
        let rollout_bytes = files.get("rollout.json").ok_or_else(|| {
            InfraError::unmet(
                "missing_rollout",
                "rollout.json",
                "staged setup bundle is missing rollout.json",
                "none",
                "restage the bundle with critx-workflow infra setup",
            )
        })?;
        let rollout_doc = parse_json_bytes(rollout_bytes, "rollout.json")?;
        let waves = validate_and_extract_waves(&rollout_doc)?;
        verify_dispositions(&setup_doc, &files, &waves)?;
        return Ok(json!({
            "bundle_kind": SETUP_FORMAT,
            "cell": setup_doc.get("cell").cloned().unwrap_or_else(|| json!("unknown")),
            "applied": setup_doc.get("applied").and_then(Value::as_bool).unwrap_or(false),
            "inventory_sha256": inventory_sha256,
            "verified_files": files.len(),
            "waves": waves,
            "targets": setup_doc.get("targets"),
            "review_only_targets": setup_doc.get("review_only_targets"),
            "all_targets_deployable": setup_doc.get("all_targets_deployable"),
            "rollout_status": rollout_doc.get("status").cloned().unwrap_or_else(|| json!("proposal")),
            "bundle": bundle_dir,
            "audit_command": audit_command(&bundle_dir.join("inventory.json")),
        }));
    }

    if let Some(plan_bytes) = files.get("infra-plan.json") {
        let plan_doc = parse_json_bytes(plan_bytes, "infra-plan.json")?;
        if plan_doc.get("format").and_then(Value::as_str) != Some(PLAN_FORMAT) {
            return Err(InfraError::unmet(
                "invalid_plan_format",
                "infra-plan.json",
                format!("infra-plan.json must carry format {PLAN_FORMAT}"),
                "none",
                "regenerate the scaffold with critx-workflow infra init",
            ));
        }
        verify_member_binding(&plan_doc, "/manifest", &files, "infra-plan.json")?;
        return Ok(json!({
            "bundle_kind": PLAN_FORMAT,
            "cell": plan_doc.get("cell").cloned().unwrap_or_else(|| json!("unknown")),
            "applied": false,
            "inventory_sha256": inventory_sha256,
            "verified_files": files.len(),
            "waves": plan_doc.get("waves").cloned().unwrap_or_else(|| json!([])),
            "bundle": bundle_dir,
            "audit_command": audit_command(&bundle_dir.join("inventory.json")),
        }));
    }

    Err(InfraError::unmet(
        "missing_setup_or_plan",
        bundle_dir.to_string_lossy(),
        "bundle contains neither setup.json (critx.infra-setup/1) nor infra-plan.json (critx.infra-plan/1)",
        "none",
        "pass --bundle pointing to a directory created by critx-workflow infra setup or init",
    ))
}

fn verify_dispositions(
    doc: &Value,
    files: &BTreeMap<String, Vec<u8>>,
    waves: &[WaveEntry],
) -> Result<(), InfraError> {
    let mut targets = doc
        .get("targets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let review_only = classify_targets(
        &mut targets,
        files,
        waves,
        doc.get("cell").and_then(Value::as_str).unwrap_or_default(),
    )?;
    if doc.get("waves") != Some(&json!(waves))
        || doc.get("targets").and_then(Value::as_array) != Some(&targets)
        || doc.get("review_only_targets") != Some(&json!(review_only))
        || doc.get("all_targets_deployable") != Some(&Value::Bool(review_only.is_empty()))
    {
        return Err(InfraError::refuse(
            "invalid_target_disposition",
            "setup.json",
            "target disposition or waves disagree with the staged evidence",
            "restage with infra setup",
        ));
    }
    Ok(())
}

pub(super) fn require_deployable(doc: &Value) -> Result<(), InfraError> {
    if doc.get("all_targets_deployable") != Some(&Value::Bool(true))
        || !doc
            .get("targets")
            .and_then(Value::as_array)
            .is_some_and(|targets| {
                !targets.is_empty()
                    && targets.iter().all(|t| {
                        t.get("deployable") == Some(&Value::Bool(true))
                            && t.get("review_only") == Some(&Value::Bool(false))
                    })
            })
    {
        return Err(InfraError::refuse(
            "target_review_only",
            "setup.json:/targets",
            "review-only targets cannot be applied",
            "inspect blocked_fields and stage deployable targets separately",
        ));
    }
    Ok(())
}

fn validate_setup_bindings(
    setup_doc: &Value,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), InfraError> {
    if setup_doc.get("format").and_then(Value::as_str) != Some(SETUP_FORMAT) {
        return Err(InfraError::unmet(
            "invalid_setup_format",
            "setup.json",
            format!("setup.json must carry format {SETUP_FORMAT}"),
            "none",
            "restage the bundle with critx-workflow infra setup",
        ));
    }
    let cell = setup_doc
        .get("cell")
        .and_then(Value::as_str)
        .unwrap_or_default();
    validate_cell_id(cell)?;
    verify_member_binding(setup_doc, "/source", files, "setup.json:/source")?;
    verify_member_binding(setup_doc, "/rollout", files, "setup.json:/rollout")?;

    let targets = setup_doc
        .get("targets")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            InfraError::unmet(
                "missing_targets",
                "setup.json",
                "setup.json has no targets list",
                "none",
                "restage the bundle with critx-workflow infra setup",
            )
        })?;
    if targets.is_empty() {
        return Err(InfraError::unmet(
            "empty_targets",
            "setup.json",
            "setup.json lists zero targets",
            "none",
            "restage the bundle with at least one target format",
        ));
    }
    for target in targets {
        if let Some(target_files) = target.get("files").and_then(Value::as_array) {
            for item in target_files {
                verify_binding_object(item, files, "setup.json:/targets/files")?;
            }
        }
        if let Some(trace) = target.get("trace")
            && !trace.is_null()
        {
            verify_binding_object(trace, files, "setup.json:/targets/trace")?;
        }
    }
    Ok(())
}

fn verify_member_binding(
    doc: &Value,
    pointer: &str,
    files: &BTreeMap<String, Vec<u8>>,
    label: &str,
) -> Result<(), InfraError> {
    let obj = doc.pointer(pointer).ok_or_else(|| {
        InfraError::unmet(
            "missing_binding_field",
            label,
            format!("missing binding object at {label}"),
            "none",
            "restage the bundle",
        )
    })?;
    verify_binding_object(obj, files, label)
}

fn verify_binding_object(
    obj: &Value,
    files: &BTreeMap<String, Vec<u8>>,
    label: &str,
) -> Result<(), InfraError> {
    let key = obj.get("key").and_then(Value::as_str).ok_or_else(|| {
        InfraError::unmet(
            "missing_binding_key",
            label,
            format!("missing key in binding at {label}"),
            "none",
            "restage the bundle",
        )
    })?;
    let expected_sha = obj.get("sha256").and_then(Value::as_str).ok_or_else(|| {
        InfraError::unmet(
            "missing_binding_sha256",
            key,
            format!("missing sha256 for {key}"),
            "none",
            "restage the bundle",
        )
    })?;
    let expected_len = obj.get("byte_len").and_then(Value::as_u64).ok_or_else(|| {
        InfraError::unmet(
            "missing_binding_len",
            key,
            format!("missing byte_len for {key}"),
            "none",
            "restage the bundle",
        )
    })?;
    let actual = files.get(key).ok_or_else(|| {
        InfraError::unmet(
            "missing_bound_file",
            key,
            format!("file {key} referenced by setup/plan record is missing from bundle"),
            "none",
            "restore the missing file or restage",
        )
    })?;
    let actual_sha = sha256_hex(actual);
    if actual.len() as u64 != expected_len || actual_sha.as_str() != expected_sha {
        return Err(InfraError::unmet(
            "record_binding_mismatch",
            key,
            format!("file {key} differs from the digest recorded in {label}"),
            "none",
            "restore the original bytes or restage",
        ));
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: resolves trusted driver, executes wave-ordered provisioning steps, updates setup.json + inventory.json, and writes cell state"
)]
pub(super) fn apply_staged_bundle(
    bundle_dir: &Path,
    root: &RepositoryRoot,
    setup_doc: &mut Value,
) -> Result<Value, InfraError> {
    require_deployable(setup_doc)?;
    let cell = setup_doc
        .get("cell")
        .and_then(Value::as_str)
        .unwrap_or("verify-cell")
        .to_owned();
    validate_cell_id(&cell)?;

    let waves: Vec<WaveEntry> = setup_doc
        .get("waves")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|err| {
            InfraError::refuse(
                "invalid_waves",
                "setup.json:/waves",
                format!("cannot decode startup waves: {err}"),
                "restage the bundle",
            )
        })?
        .unwrap_or_default();

    let primary_target = setup_doc
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|t| {
                t.get("format")
                    .and_then(Value::as_str)
                    .is_some_and(|f| !matches!(f, "json" | "yaml" | "toml"))
            })
        })
        .cloned()
        .ok_or_else(|| {
            InfraError::refuse(
                "no_apply_driver_target",
                "--apply",
                "bundle contains no executable deployment target for --apply",
                "include compose, quadlet, k8s, pod, ansible or terraform in --to",
            )
        })?;

    let target_fmt = primary_target
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let manifest_rel = primary_target
        .get("primary_manifest")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let (driver_bin, driver_kind) = resolve_apply_driver(&target_fmt)?;
    let mut wave_receipts = Vec::new();

    if waves.is_empty() {
        let argv = build_apply_argv(driver_kind, &cell, &manifest_rel, None, bundle_dir)?;
        execute_driver_step(&driver_bin, &argv, bundle_dir, "wave-0")?;
        wave_receipts.push(json!({
            "wave": 0,
            "services": [],
            "driver": driver_bin,
            "argv": argv,
            "status": "applied",
        }));
    } else {
        for wave in &waves {
            let argv = build_apply_argv(
                driver_kind,
                &cell,
                &manifest_rel,
                Some(&wave.services),
                bundle_dir,
            )?;
            let step_label = format!("wave-{}", wave.wave);
            execute_driver_step(&driver_bin, &argv, bundle_dir, &step_label)?;
            wave_receipts.push(json!({
                "wave": wave.wave,
                "services": wave.services,
                "driver": driver_bin,
                "argv": argv,
                "status": "applied",
            }));
        }
    }

    if let Some(obj) = setup_doc.as_object_mut() {
        obj.insert("applied".to_owned(), json!(true));
        obj.insert("applied_format".to_owned(), json!(target_fmt));
        obj.insert("applied_driver".to_owned(), json!(driver_bin));
        obj.insert("applied_waves".to_owned(), json!(wave_receipts));
    }

    let state_path = save_cell_state(
        root.canonical_path(),
        &cell,
        &json!({
            "format": STATE_FORMAT,
            "cell": cell,
            "status": "applied",
            "driver_format": target_fmt,
            "driver_binary": driver_bin,
            "bundle": bundle_dir,
            "manifest": manifest_rel,
            "waves": wave_receipts,
        }),
    )?;

    Ok(json!({
        "driver_format": target_fmt,
        "driver_binary": driver_bin,
        "waves_executed": wave_receipts.len(),
        "state_record": state_path,
    }))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DriverKind {
    PodmanCompose,
    StandalonePodmanCompose,
    PodmanKube,
    Kubectl,
    QuadletSystemd,
    Ansible,
    OpenTofu,
    Terraform,
}

fn resolve_apply_driver(target_fmt: &str) -> Result<(PathBuf, DriverKind), InfraError> {
    match target_fmt {
        "compose" => {
            if let Some(bin) = absolute_executable_on_path("podman") {
                return Ok((bin, DriverKind::PodmanCompose));
            }
            if let Some(bin) = absolute_executable_on_path("podman-compose") {
                return Ok((bin, DriverKind::StandalonePodmanCompose));
            }
            Err(InfraError::refuse(
                "driver_unavailable",
                "compose",
                "neither podman nor podman-compose was found on an absolute PATH directory",
                "install podman (or omit --apply to stage the verified bundle without mutating the host)",
            ))
        }
        "k8s" | "pod" => {
            if let Some(bin) = absolute_executable_on_path("kubectl") {
                return Ok((bin, DriverKind::Kubectl));
            }
            if let Some(bin) = absolute_executable_on_path("podman") {
                return Ok((bin, DriverKind::PodmanKube));
            }
            Err(InfraError::refuse(
                "driver_unavailable",
                target_fmt,
                "neither kubectl nor podman was found on an absolute PATH directory",
                "install kubectl or podman, or omit --apply for offline staging",
            ))
        }
        "quadlet" => {
            if !cfg!(target_os = "linux") {
                return Err(InfraError::refuse(
                    "quadlet_requires_linux",
                    "quadlet",
                    "Quadlet systemd user unit activation is supported on Linux hosts only",
                    "omit --apply on macOS/Windows to stage the verified Quadlet units for transfer to a Linux runner",
                ));
            }
            if let Some(bin) = absolute_executable_on_path("systemctl") {
                return Ok((bin, DriverKind::QuadletSystemd));
            }
            Err(InfraError::refuse(
                "driver_unavailable",
                "quadlet",
                "systemctl was not found on an absolute PATH directory",
                "run on a systemd-enabled Linux host or omit --apply",
            ))
        }
        "ansible" => {
            if let Some(bin) = absolute_executable_on_path("ansible-playbook") {
                return Ok((bin, DriverKind::Ansible));
            }
            Err(InfraError::refuse(
                "driver_unavailable",
                "ansible",
                "ansible-playbook was not found on an absolute PATH directory",
                "install ansible-core or omit --apply to stage the verified playbook",
            ))
        }
        "terraform" => {
            if let Some(bin) = absolute_executable_on_path("tofu") {
                return Ok((bin, DriverKind::OpenTofu));
            }
            if let Some(bin) = absolute_executable_on_path("terraform") {
                return Ok((bin, DriverKind::Terraform));
            }
            Err(InfraError::refuse(
                "driver_unavailable",
                "terraform",
                "neither tofu nor terraform was found on an absolute PATH directory",
                "install OpenTofu or Terraform, or omit --apply to stage the HCL file",
            ))
        }
        other => Err(InfraError::refuse(
            "apply_unsupported_for_format",
            other,
            format!(
                "local --apply orchestration is not enabled for {other}; stage without --apply and hand the verified bundle to your target configuration manager"
            ),
            "omit --apply or include compose, k8s, quadlet, ansible or terraform as the primary target in --to",
        )),
    }
}

fn build_apply_argv(
    driver: DriverKind,
    cell: &str,
    manifest_rel: &str,
    wave_services: Option<&[String]>,
    bundle_dir: &Path,
) -> Result<Vec<String>, InfraError> {
    match driver {
        DriverKind::PodmanCompose => {
            let mut argv = vec![
                "compose".to_owned(),
                "-p".to_owned(),
                cell.to_owned(),
                "-f".to_owned(),
                manifest_rel.to_owned(),
                "up".to_owned(),
                "-d".to_owned(),
            ];
            if let Some(services) = wave_services {
                argv.extend(services.iter().cloned());
            }
            Ok(argv)
        }
        DriverKind::StandalonePodmanCompose => {
            let mut argv = vec![
                "-p".to_owned(),
                cell.to_owned(),
                "-f".to_owned(),
                manifest_rel.to_owned(),
                "up".to_owned(),
                "-d".to_owned(),
            ];
            if let Some(services) = wave_services {
                argv.extend(services.iter().cloned());
            }
            Ok(argv)
        }
        DriverKind::Kubectl => Ok(vec![
            "apply".to_owned(),
            "-f".to_owned(),
            manifest_rel.to_owned(),
        ]),
        DriverKind::PodmanKube => Ok(vec![
            "kube".to_owned(),
            "play".to_owned(),
            manifest_rel.to_owned(),
        ]),
        DriverKind::QuadletSystemd => {
            stage_quadlet_user_unit(cell, bundle_dir, manifest_rel)?;
            Ok(vec!["--user".to_owned(), "daemon-reload".to_owned()])
        }
        DriverKind::Ansible => Ok(vec![
            "-i".to_owned(),
            "localhost,".to_owned(),
            "-c".to_owned(),
            "local".to_owned(),
            manifest_rel.to_owned(),
        ]),
        DriverKind::OpenTofu | DriverKind::Terraform => {
            let dir = Path::new(manifest_rel)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or(".");
            Ok(vec![
                format!("-chdir={dir}"),
                "apply".to_owned(),
                "-auto-approve".to_owned(),
            ])
        }
    }
}

fn build_teardown_argv(driver: DriverKind, cell: &str, manifest_rel: &str) -> Vec<String> {
    match driver {
        DriverKind::PodmanCompose => vec![
            "compose".to_owned(),
            "-p".to_owned(),
            cell.to_owned(),
            "-f".to_owned(),
            manifest_rel.to_owned(),
            "down".to_owned(),
        ],
        DriverKind::StandalonePodmanCompose => vec![
            "-p".to_owned(),
            cell.to_owned(),
            "-f".to_owned(),
            manifest_rel.to_owned(),
            "down".to_owned(),
        ],
        DriverKind::Kubectl => vec![
            "delete".to_owned(),
            "--ignore-not-found".to_owned(),
            "-f".to_owned(),
            manifest_rel.to_owned(),
        ],
        DriverKind::PodmanKube => vec![
            "kube".to_owned(),
            "down".to_owned(),
            manifest_rel.to_owned(),
        ],
        DriverKind::QuadletSystemd => vec![
            "--user".to_owned(),
            "stop".to_owned(),
            format!("critx-{cell}.service"),
        ],
        DriverKind::Ansible => vec![
            "-i".to_owned(),
            "localhost,".to_owned(),
            "-c".to_owned(),
            "local".to_owned(),
            "-e".to_owned(),
            "critx_state=absent".to_owned(),
            manifest_rel.to_owned(),
        ],
        DriverKind::OpenTofu | DriverKind::Terraform => {
            let dir = Path::new(manifest_rel)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or(".");
            vec![
                format!("-chdir={dir}"),
                "destroy".to_owned(),
                "-auto-approve".to_owned(),
            ]
        }
    }
}

fn stage_quadlet_user_unit(
    cell: &str,
    bundle_dir: &Path,
    manifest_rel: &str,
) -> Result<(), InfraError> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| {
            InfraError::refuse(
                "xdg_config_unavailable",
                "XDG_CONFIG_HOME",
                "cannot resolve user configuration directory for Quadlet unit",
                "set XDG_CONFIG_HOME or HOME",
            )
        })?;
    if !config_home.is_absolute() {
        return Err(InfraError::refuse(
            "relative_xdg_config",
            config_home.to_string_lossy(),
            "XDG_CONFIG_HOME must be an absolute path",
            "set XDG_CONFIG_HOME to an absolute directory",
        ));
    }
    let unit_dir = config_home.join("containers/systemd");
    fs::create_dir_all(&unit_dir).map_err(|err| {
        InfraError::refuse(
            "quadlet_dir_failed",
            unit_dir.to_string_lossy(),
            format!("cannot create Quadlet directory: {err}"),
            "check permissions on ~/.config/containers/systemd",
        )
    })?;
    let unit_bytes = read_regular_bounded(
        &bundle_dir.join(manifest_rel),
        super::MAX_INPUT_BYTES,
        manifest_rel,
    )?;
    let dest = unit_dir.join(format!("critx-{cell}.container"));
    fs::write(&dest, &unit_bytes).map_err(|err| {
        InfraError::refuse(
            "quadlet_write_failed",
            dest.to_string_lossy(),
            format!("cannot write Quadlet unit: {err}"),
            "check write permissions on ~/.config/containers/systemd",
        )
    })
}

fn execute_driver_step(
    driver_bin: &Path,
    argv: &[String],
    bundle_dir: &Path,
    step_label: &str,
) -> Result<(), InfraError> {
    let out = run_scrubbed_command(driver_bin, argv, bundle_dir, SUBPROCESS_LIMIT)?;
    if out.code == Some(0) {
        return Ok(());
    }
    let detail = out
        .stderr
        .trim()
        .lines()
        .next()
        .filter(|l| !l.is_empty())
        .map_or_else(
            || {
                String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or("non-zero exit")
                    .to_owned()
            },
            str::to_owned,
        );
    Err(InfraError::unmet(
        "provisioner_step_failed",
        step_label,
        format!(
            "provisioner {} failed during {step_label} (exit {:?}): {detail}",
            driver_bin.display(),
            out.code
        ),
        "partial",
        format!(
            "inspect running containers or services, then run critx-workflow infra teardown --bundle '{}' --apply before retrying",
            bundle_dir.display()
        ),
    ))
}

fn save_cell_state(workspace: &Path, cell: &str, record: &Value) -> Result<PathBuf, InfraError> {
    let dir = state_root_for_workspace(workspace)?.join(cell);
    fs::create_dir_all(&dir).map_err(|err| {
        InfraError::refuse(
            "state_mkdir_failed",
            dir.to_string_lossy(),
            format!("cannot create state directory: {err}"),
            "check write permissions on XDG_STATE_HOME",
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    let path = dir.join("state.json");
    let mut bytes = serde_json::to_vec_pretty(record).map_err(|err| {
        InfraError::refuse(
            "state_encode_failed",
            "state.json",
            err.to_string(),
            "retry",
        )
    })?;
    bytes.push(b'\n');
    fs::write(&path, &bytes).map_err(|err| {
        InfraError::refuse(
            "state_write_failed",
            path.to_string_lossy(),
            format!("cannot write state.json: {err}"),
            "check disk space and write permissions on XDG_STATE_HOME",
        )
    })?;
    Ok(path)
}

pub(super) fn run_status(
    args: &StatusArgs,
    root: &RepositoryRoot,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    let bundle_report = match &args.bundle {
        Some(bundle) => Some(run_verify(
            &VerifyArgs {
                bundle: bundle.clone(),
            },
            root,
            from_mcp,
        )?),
        None => None,
    };

    let state_base = state_root_for_workspace(root.canonical_path())?;
    let mut cells = Vec::new();
    if let Some(cell) = &args.cell {
        validate_cell_id(cell)?;
        let path = state_base.join(cell).join("state.json");
        if path.is_file() {
            let bytes = read_regular_bounded(&path, super::MAX_INPUT_BYTES, "state.json")?;
            let val = parse_json_bytes(&bytes, "state.json")?;
            cells.push(val);
        }
    } else if state_base.is_dir()
        && let Ok(entries) = fs::read_dir(&state_base)
    {
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let path = state_base.join(&name).join("state.json");
            if path.is_file()
                && let Ok(bytes) = read_regular_bounded(&path, super::MAX_INPUT_BYTES, "state.json")
                && let Ok(val) = parse_json_bytes(&bytes, "state.json")
            {
                cells.push(val);
            }
        }
    }

    Ok(json!({
        "bundle": bundle_report,
        "cells": cells,
        "state_root": state_base,
    }))
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: verifies bundle integrity before teardown, honors dry-run preview without --apply, and persists updated cell state"
)]
pub(super) fn run_teardown(
    args: &TeardownArgs,
    root: &RepositoryRoot,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    let bundle_dir = resolve_existing_dir(root, &args.bundle, from_mcp)?;
    let (_, files) = verify_bundle_inventory(&bundle_dir)?;
    let setup_bytes = files.get("setup.json").ok_or_else(|| {
        InfraError::refuse(
            "teardown_requires_setup_bundle",
            "setup.json",
            "teardown requires a bundle created by critx-workflow infra setup",
            "pass --bundle pointing to a staged setup directory",
        )
    })?;
    let mut setup_doc = parse_json_bytes(setup_bytes, "setup.json")?;
    validate_setup_bindings(&setup_doc, &files)?;

    let cell = setup_doc
        .get("cell")
        .and_then(Value::as_str)
        .unwrap_or("verify-cell")
        .to_owned();
    let mut reverse_waves: Vec<WaveEntry> = setup_doc
        .get("waves")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|err| {
            InfraError::refuse(
                "invalid_waves",
                "setup.json:/waves",
                err.to_string(),
                "restage",
            )
        })?
        .unwrap_or_default();
    let rollout = files.get("rollout.json").ok_or_else(|| {
        InfraError::refuse(
            "missing_rollout",
            "rollout.json",
            "missing rollout",
            "restage",
        )
    })?;
    verify_dispositions(
        &setup_doc,
        &files,
        &validate_and_extract_waves(&parse_json_bytes(rollout, "rollout.json")?)?,
    )?;
    if args.apply {
        require_deployable(&setup_doc)?;
    }
    reverse_waves.reverse();

    let primary_target = setup_doc
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|t| {
                t.get("format")
                    .and_then(Value::as_str)
                    .is_some_and(|f| !matches!(f, "json" | "yaml" | "toml"))
            })
        })
        .cloned()
        .ok_or_else(|| {
            InfraError::refuse(
                "no_teardown_target",
                "setup.json",
                "bundle has no deployment target to tear down",
                "inspect setup.json",
            )
        })?;
    let target_fmt = primary_target
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let manifest_rel = primary_target
        .get("primary_manifest")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let planned_cmd = primary_target
        .get("teardown_command")
        .cloned()
        .unwrap_or_else(|| json!([]));

    if !args.apply {
        return Ok(json!({
            "cell": cell,
            "applied": false,
            "target_format": target_fmt,
            "reverse_waves": reverse_waves,
            "planned_teardown_command": planned_cmd,
            "bundle": bundle_dir,
        }));
    }

    let (driver_bin, driver_kind) = resolve_apply_driver(&target_fmt)?;
    let command_tokens = build_teardown_argv(driver_kind, &cell, &manifest_rel);
    execute_driver_step(&driver_bin, &command_tokens, &bundle_dir, "teardown")?;

    if let Some(obj) = setup_doc.as_object_mut() {
        obj.insert("applied".to_owned(), json!(false));
        obj.insert("torn_down".to_owned(), json!(true));
    }
    let (inventory_sha256, _) = write_setup_and_inventory(&bundle_dir, &setup_doc)?;

    let state_path = save_cell_state(
        root.canonical_path(),
        &cell,
        &json!({
            "format": STATE_FORMAT,
            "cell": cell,
            "status": "torn_down",
            "driver_format": target_fmt,
            "driver_binary": driver_bin,
            "bundle": bundle_dir,
            "manifest": manifest_rel,
            "reverse_waves": reverse_waves,
        }),
    )?;

    Ok(json!({
        "cell": cell,
        "applied": true,
        "status": "torn_down",
        "driver_format": target_fmt,
        "driver_binary": driver_bin,
        "argv": command_tokens,
        "reverse_waves": reverse_waves,
        "inventory_sha256": inventory_sha256,
        "state_record": state_path,
        "bundle": bundle_dir,
    }))
}
