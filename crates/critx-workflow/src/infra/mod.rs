//! Provision and verify runner and verification infrastructure through `ReGen` transformations.

mod apply;
mod scaffold;
mod setup;

use crate::{RepositoryRoot, terminal};
use critx_wire::{
    ArtifactSet, BodyStatus, Bytes, INVENTORY_FORMAT, Key, Limits, RecordRef, SealedArtifact,
    inventory_bytes, parse_unique_json, sha256_hex, verify_inventory,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read as _,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const PLAN_FORMAT: &str = "critx.infra-plan/1";
pub(crate) const SETUP_FORMAT: &str = "critx.infra-setup/1";
pub(crate) const STATE_FORMAT: &str = "critx.infra-state/1";
pub(crate) const ROLLOUT_FORMAT: &str = "critx.rollout-review/1";
const MAX_INPUT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_FILES: usize = 256;
const SUBPROCESS_LIMIT: Duration = Duration::from_secs(120);

/// Supported runner and verification-infrastructure deployment and data formats.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars"))]
pub enum InfraFormat {
    Compose,
    Quadlet,
    K8s,
    Pod,
    Nixos,
    Ansible,
    Terraform,
    Puppet,
    Chef,
    Salt,
    Json,
    Yaml,
    Toml,
}

impl InfraFormat {
    /// Lowercase format identifier accepted by `ReGen`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compose => "compose",
            Self::Quadlet => "quadlet",
            Self::K8s => "k8s",
            Self::Pod => "pod",
            Self::Nixos => "nixos",
            Self::Ansible => "ansible",
            Self::Terraform => "terraform",
            Self::Puppet => "puppet",
            Self::Chef => "chef",
            Self::Salt => "salt",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
        }
    }

    /// Whether the format names a runnable deployment/orchestration target rather than raw data.
    #[must_use]
    pub const fn is_deployment(self) -> bool {
        !matches!(self, Self::Json | Self::Yaml | Self::Toml)
    }

    /// Canonical filename staged inside a bundle for this format.
    #[must_use]
    pub const fn canonical_filename(self) -> &'static str {
        match self {
            Self::Compose => "compose.yaml",
            Self::Quadlet => "runner.container",
            Self::K8s => "k8s.yaml",
            Self::Pod => "pod.yaml",
            Self::Nixos => "nixos.json",
            Self::Ansible => "playbook.yaml",
            Self::Terraform => "main.tf",
            Self::Puppet => "init.pp",
            Self::Chef => "default.rb",
            Self::Salt => "init.sls",
            Self::Json => "workload-spec.json",
            Self::Yaml => "workload-spec.yaml",
            Self::Toml => "workload-spec.toml",
        }
    }
}

/// Optional `ReGen` transformation and rollout diagram depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(feature = "mcp", schemars(crate = "rmcp::schemars"))]
pub enum DiagramDepth {
    Summary,
    Steps,
    Structure,
    Full,
}

impl DiagramDepth {
    /// Lowercase depth identifier accepted by `ReGen`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Steps => "steps",
            Self::Structure => "structure",
            Self::Full => "full",
        }
    }
}

const fn default_compose_format() -> InfraFormat {
    InfraFormat::Compose
}

fn default_cell_id() -> String {
    "verify-cell".to_owned()
}

/// Unified infrastructure provisioning request accepted by `critx-workflow infra` and `critx_workflow_infra`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema))]
#[cfg_attr(
    feature = "mcp",
    schemars(crate = "rmcp::schemars", extend("type" = "object"))
)]
pub enum InfraRequest {
    /// Scaffold a hardened runner and verification-infrastructure manifest and `critx.infra-plan/1` bundle.
    Init {
        /// Fresh directory outside `.critx` for the scaffolded manifest and plan.
        output: String,
        /// Deployment manifest format to scaffold (defaults to `compose`).
        #[serde(default = "default_compose_format")]
        format: InfraFormat,
        /// Logical runner cell identifier (defaults to `verify-cell`).
        #[serde(default = "default_cell_id")]
        cell: String,
        /// Include a loopback-bound verification `PostgreSQL` service.
        #[serde(default)]
        with_postgres: bool,
        /// Include the offline CERT service. Use a multi-service format, not a standalone Pod.
        #[serde(default)]
        with_validators: bool,
    },
    /// Transform infrastructure manifests via `ReGen`, check startup-wave rollouts, and stage an inventory-bound bundle.
    Setup {
        /// Source runner or verification-infrastructure specification path.
        input: String,
        /// Source format of `input`.
        from: InfraFormat,
        /// Target deployment formats to emit (`1..=13`).
        to: Vec<InfraFormat>,
        /// Fresh output directory outside `.critx` for the inventory-bound bundle.
        output: String,
        /// Explicit absolute path to the `regen` executable (CLI only; refused over MCP).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(skip))]
        regen: Option<String>,
        /// Logical runner cell identifier (defaults to `verify-cell`).
        #[serde(default = "default_cell_id")]
        cell: String,
        /// Optional multi-depth `ReGen` transformation and rollout diagram generation.
        #[serde(default)]
        diagram_depth: Option<DiagramDepth>,
        /// Execute the target provisioner in startup-wave order (CLI only; refused over MCP).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(extend("const" = false)))]
        apply: bool,
    },
    /// Verify a staged infrastructure bundle offline against its `critx.inventory/1` manifest.
    Verify {
        /// Staged infrastructure bundle directory containing `inventory.json` and `setup.json` or `infra-plan.json`.
        bundle: String,
    },
    /// Report staged bundle bindings and local runner-infrastructure cell state.
    Status {
        /// Optional staged infrastructure bundle directory to inspect.
        #[serde(default)]
        bundle: Option<String>,
        /// Optional runner cell identifier to inspect in user state.
        #[serde(default)]
        cell: Option<String>,
    },
    /// Inspect or execute reverse-wave teardown for a staged infrastructure bundle.
    Teardown {
        /// Staged infrastructure bundle directory created by `infra setup`.
        bundle: String,
        /// Execute teardown commands (CLI only; omit over MCP to inspect the reverse-wave plan dry-run).
        #[serde(default)]
        #[cfg_attr(feature = "mcp", schemars(extend("const" = false)))]
        apply: bool,
    },
}

impl InfraRequest {
    /// Stable command label for structured responses.
    #[must_use]
    pub const fn command_name(&self) -> &'static str {
        match self {
            Self::Init { .. } => "infra-init",
            Self::Setup { .. } => "infra-setup",
            Self::Verify { .. } => "infra-verify",
            Self::Status { .. } => "infra-status",
            Self::Teardown { .. } => "infra-teardown",
        }
    }
}

/// Completed outcome envelope for CLI and MCP infrastructure callers.
#[derive(Clone, Debug)]
pub struct InfraOutcome {
    pub command: &'static str,
    pub record: Value,
    pub exit_code: u8,
    pub diagnostic_line: Option<String>,
}

#[derive(Debug)]
pub(crate) struct InitArgs {
    pub output: PathBuf,
    pub format: InfraFormat,
    pub cell: String,
    pub with_postgres: bool,
    pub with_validators: bool,
}

#[derive(Debug)]
pub(crate) struct SetupArgs {
    pub input: PathBuf,
    pub from: InfraFormat,
    pub to: Vec<InfraFormat>,
    pub output: PathBuf,
    pub regen: Option<PathBuf>,
    pub cell: String,
    pub diagram_depth: Option<DiagramDepth>,
    pub apply: bool,
}

#[derive(Debug)]
pub(crate) struct VerifyArgs {
    pub bundle: PathBuf,
}

#[derive(Debug)]
pub(crate) struct StatusArgs {
    pub bundle: Option<PathBuf>,
    pub cell: Option<String>,
}

#[derive(Debug)]
pub(crate) struct TeardownArgs {
    pub bundle: PathBuf,
    pub apply: bool,
}

#[derive(Debug)]
pub(crate) struct InfraError {
    pub code: &'static str,
    pub location: String,
    pub message: String,
    pub effects: &'static str,
    pub next: String,
    pub exit_code: u8,
}

impl InfraError {
    pub(crate) fn refuse(
        code: &'static str,
        location: impl Into<String>,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Self {
        Self {
            code,
            location: location.into(),
            message: message.into(),
            effects: "none",
            next: next.into(),
            exit_code: 2,
        }
    }

    pub(crate) fn unmet(
        code: &'static str,
        location: impl Into<String>,
        message: impl Into<String>,
        effects: &'static str,
        next: impl Into<String>,
    ) -> Self {
        Self {
            code,
            location: location.into(),
            message: message.into(),
            effects,
            next: next.into(),
            exit_code: 1,
        }
    }
}

/// Execute an infrastructure request against `root`.
///
/// When `from_mcp` is `true`, `--apply` live host mutations, untrusted `--regen` executable
/// overrides, and paths escaping `root` are refused fail-closed (`AoU-6`).
#[must_use]
pub fn execute(root: &RepositoryRoot, request: &InfraRequest, from_mcp: bool) -> InfraOutcome {
    let command = request.command_name();
    let outcome = dispatch(root, request, from_mcp);
    match outcome {
        Ok(result) => InfraOutcome {
            command,
            record: json!({
                "ok": true,
                "command": command,
                "result": result,
            }),
            exit_code: 0,
            diagnostic_line: None,
        },
        Err(err) => {
            let where_line = terminal::line(&err.location);
            let msg_line = terminal::line(&err.message);
            let next_line = terminal::line(&err.next);
            let diag = format!(
                "critx-workflow {command}: {} ({where_line}): {msg_line}; effects={}; next={next_line}",
                err.code, err.effects
            );
            InfraOutcome {
                command,
                record: json!({
                    "ok": false,
                    "command": command,
                    "error": {
                        "code": err.code,
                        "where": where_line,
                        "message": msg_line,
                        "effects": err.effects,
                        "next": next_line,
                    }
                }),
                exit_code: err.exit_code,
                diagnostic_line: Some(diag),
            }
        }
    }
}

fn validate_mcp_setup(
    input: &str,
    output: &str,
    apply: bool,
    regen: Option<&str>,
) -> Result<(), InfraError> {
    if apply {
        return Err(InfraError::refuse(
            "mcp_apply_refused",
            "apply",
            "MCP callers cannot execute live host provisioners; stage dry-run over MCP and run critx-workflow infra setup --apply on the CLI",
            "omit apply or set apply to false",
        ));
    }
    if regen.is_some() {
        return Err(InfraError::refuse(
            "mcp_regen_override_refused",
            "regen",
            "MCP callers cannot select an executable path; configure tools.regen in critx-host.json or PATH",
            "omit regen from critx_workflow_infra arguments",
        ));
    }
    validate_mcp_rel_path(input, "input")?;
    validate_mcp_rel_path(output, "output")
}

fn dispatch(
    root: &RepositoryRoot,
    request: &InfraRequest,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    match request {
        InfraRequest::Init {
            output,
            format,
            cell,
            with_postgres,
            with_validators,
        } => {
            if from_mcp {
                validate_mcp_rel_path(output, "output")?;
            }
            scaffold::run_init(
                &InitArgs {
                    output: PathBuf::from(output),
                    format: *format,
                    cell: cell.clone(),
                    with_postgres: *with_postgres,
                    with_validators: *with_validators,
                },
                root,
                from_mcp,
            )
        }
        InfraRequest::Setup {
            input,
            from,
            to,
            output,
            regen,
            cell,
            diagram_depth,
            apply,
        } => {
            if from_mcp {
                validate_mcp_setup(input, output, *apply, regen.as_deref())?;
            }
            setup::run_setup(
                &SetupArgs {
                    input: PathBuf::from(input),
                    from: *from,
                    to: to.clone(),
                    output: PathBuf::from(output),
                    regen: regen.as_deref().map(PathBuf::from),
                    cell: cell.clone(),
                    diagram_depth: *diagram_depth,
                    apply: *apply,
                },
                root,
                from_mcp,
            )
        }
        InfraRequest::Verify { bundle } => {
            if from_mcp {
                validate_mcp_rel_path(bundle, "bundle")?;
            }
            apply::run_verify(
                &VerifyArgs {
                    bundle: PathBuf::from(bundle),
                },
                root,
                from_mcp,
            )
        }
        InfraRequest::Status { bundle, cell } => {
            if from_mcp && let Some(bundle_str) = bundle {
                validate_mcp_rel_path(bundle_str, "bundle")?;
            }
            apply::run_status(
                &StatusArgs {
                    bundle: bundle.as_deref().map(PathBuf::from),
                    cell: cell.clone(),
                },
                root,
                from_mcp,
            )
        }
        InfraRequest::Teardown { bundle, apply } => {
            if from_mcp {
                if *apply {
                    return Err(InfraError::refuse(
                        "mcp_apply_refused",
                        "apply",
                        "MCP callers cannot execute live host teardown; inspect the reverse-wave plan over MCP and run critx-workflow infra teardown --apply on the CLI",
                        "omit apply or set apply to false",
                    ));
                }
                validate_mcp_rel_path(bundle, "bundle")?;
            }
            apply::run_teardown(
                &TeardownArgs {
                    bundle: PathBuf::from(bundle),
                    apply: *apply,
                },
                root,
                from_mcp,
            )
        }
    }
}

fn validate_mcp_rel_path(rel: &str, field: &'static str) -> Result<(), InfraError> {
    let path = Path::new(rel);
    if rel.is_empty()
        || path.is_absolute()
        || rel.contains('\\')
        || path.components().any(|c| {
            !matches!(c, Component::Normal(_))
                || c.as_os_str()
                    .eq_ignore_ascii_case(std::ffi::OsStr::new(".git"))
                || c.as_os_str()
                    .eq_ignore_ascii_case(std::ffi::OsStr::new(".critx"))
        })
    {
        return Err(InfraError::refuse(
            "mcp_path_must_be_relative",
            field,
            format!(
                "MCP {field} must be a workspace-relative path outside .critx and .git without '..' traversal"
            ),
            format!("pass a clean relative path for {field}"),
        ));
    }
    Ok(())
}

pub(crate) fn validate_cell_id(cell: &str) -> Result<(), InfraError> {
    let valid = !cell.is_empty()
        && cell.len() <= 63
        && cell
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && cell
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !valid {
        return Err(InfraError::refuse(
            "invalid_cell_id",
            "--cell",
            "cell identifier must be 1..=63 lowercase ASCII letters, digits, '-' or '_', starting with a letter or digit",
            "pass a portable --cell identifier such as verify-cell",
        ));
    }
    Ok(())
}

pub(crate) fn resolve_fresh_dir(
    root: &RepositoryRoot,
    requested: &Path,
    from_mcp: bool,
) -> Result<(PathBuf, PathBuf), InfraError> {
    if from_mcp && requested.is_absolute() {
        return Err(InfraError::refuse(
            "mcp_path_must_be_relative",
            requested.to_string_lossy(),
            "MCP output directory must be a relative path inside the attached workspace",
            "choose a clean relative path outside .critx",
        ));
    }
    let candidate = if root.is_overlay() {
        root.output(requested).map_err(|err| {
            InfraError::refuse(
                "invalid_output_path",
                requested.to_string_lossy(),
                err.to_string(),
                "choose a fresh directory inside the external overlay",
            )
        })?
    } else if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.canonical_path().join(requested)
    };
    if candidate.components().any(|c| {
        matches!(c, Component::ParentDir) && requested.is_absolute()
            || c.as_os_str()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(".critx"))
    }) {
        return Err(InfraError::refuse(
            "invalid_output_path",
            requested.to_string_lossy(),
            "output directory must lie outside .critx and contain no parent traversal on absolute paths",
            "choose a new directory outside .critx",
        ));
    }
    let parent_raw = candidate.parent().ok_or_else(|| {
        InfraError::refuse(
            "invalid_output_path",
            requested.to_string_lossy(),
            "output directory has no parent",
            "pass a fresh directory path inside an existing parent directory",
        )
    })?;
    let parent = parent_raw.canonicalize().map_err(|err| {
        InfraError::refuse(
            "missing_output_parent",
            parent_raw.to_string_lossy(),
            format!("output parent directory cannot be resolved: {err}"),
            "create the parent directory first, then rerun with a fresh child directory name",
        )
    })?;
    let leaf = candidate.file_name().ok_or_else(|| {
        InfraError::refuse(
            "invalid_output_path",
            requested.to_string_lossy(),
            "output directory must name a new leaf directory",
            "choose a non-existing directory path",
        )
    })?;
    let output = parent.join(leaf);
    if output.components().any(|c| {
        c.as_os_str()
            .eq_ignore_ascii_case(std::ffi::OsStr::new(".critx"))
    }) {
        return Err(InfraError::refuse(
            "invalid_output_path",
            output.to_string_lossy(),
            "output directory must lie outside .critx",
            "choose a new directory outside .critx",
        ));
    }
    if (from_mcp || root.is_overlay()) && !output.starts_with(root.state().canonical_path()) {
        return Err(InfraError::refuse(
            "output_escapes_root",
            requested.to_string_lossy(),
            "output directory must remain inside the attached workspace or overlay",
            "choose a relative directory inside the attached root",
        ));
    }
    match fs::symlink_metadata(&output) {
        Ok(_) => Err(InfraError::refuse(
            "output_exists",
            output.to_string_lossy(),
            "destination already exists; infrastructure staging never overwrites an existing directory",
            "choose a fresh --output directory path",
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((parent, output)),
        Err(err) => Err(InfraError::refuse(
            "output_inspect_failed",
            output.to_string_lossy(),
            format!("cannot inspect output destination: {err}"),
            "check directory permissions on the parent path",
        )),
    }
}

pub(crate) fn resolve_existing_dir(
    root: &RepositoryRoot,
    requested: &Path,
    from_mcp: bool,
) -> Result<PathBuf, InfraError> {
    if from_mcp && requested.is_absolute() {
        return Err(InfraError::refuse(
            "mcp_path_must_be_relative",
            requested.to_string_lossy(),
            "MCP bundle directory must be a relative path inside the attached workspace",
            "pass a workspace-relative bundle path",
        ));
    }
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else if root.is_overlay() || from_mcp {
        root.resolve(requested).map_err(|err| {
            InfraError::refuse(
                "invalid_bundle_directory",
                requested.to_string_lossy(),
                err.to_string(),
                "pass a clean workspace-relative bundle path without links",
            )
        })?
    } else {
        root.canonical_path().join(requested)
    };
    let meta = fs::symlink_metadata(&candidate).map_err(|err| {
        InfraError::refuse(
            "missing_bundle",
            requested.to_string_lossy(),
            format!("cannot inspect bundle directory: {err}"),
            "pass --bundle pointing to a directory created by critx-workflow infra setup or init",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(InfraError::refuse(
            "invalid_bundle_directory",
            requested.to_string_lossy(),
            "bundle path must be a regular directory, not a file or symbolic link",
            "pass the real directory created by critx-workflow infra setup",
        ));
    }
    let resolved = candidate.canonicalize().map_err(|err| {
        InfraError::refuse(
            "bundle_resolve_failed",
            requested.to_string_lossy(),
            format!("cannot canonicalize bundle directory: {err}"),
            "check directory permissions and rerun",
        )
    })?;
    if from_mcp
        && !resolved.starts_with(root.canonical_path())
        && !resolved.starts_with(root.state().canonical_path())
    {
        return Err(InfraError::refuse(
            "bundle_escapes_root",
            requested.to_string_lossy(),
            "MCP bundle path must remain inside the attached workspace or overlay",
            "pass a relative bundle directory inside the workspace",
        ));
    }
    Ok(resolved)
}

pub(crate) fn resolve_input_file(
    root: &RepositoryRoot,
    requested: &Path,
    from_mcp: bool,
) -> Result<PathBuf, InfraError> {
    if from_mcp && requested.is_absolute() {
        return Err(InfraError::refuse(
            "mcp_path_must_be_relative",
            requested.to_string_lossy(),
            "MCP input file must be a relative path inside the attached workspace",
            "pass a workspace-relative input path",
        ));
    }
    if requested.is_absolute() {
        Ok(requested.to_path_buf())
    } else if root.is_overlay() || from_mcp {
        root.resolve(requested).map_err(|err| {
            InfraError::refuse(
                "invalid_input_path",
                requested.to_string_lossy(),
                err.to_string(),
                "pass a regular workspace-relative file without symbolic links",
            )
        })
    } else {
        Ok(root.canonical_path().join(requested))
    }
}

pub(crate) fn read_regular_bounded(
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, InfraError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        InfraError::refuse(
            "input_unreadable",
            label,
            format!("cannot inspect {label}: {err}"),
            "verify that the file exists and is readable",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(InfraError::refuse(
            "irregular_input",
            label,
            format!("{label} must be a regular file (symbolic links are refused)"),
            "supply a regular file inside the workspace or bundle",
        ));
    }
    if meta.len() > max_bytes {
        return Err(InfraError::refuse(
            "input_limit_exceeded",
            label,
            format!(
                "{label} is {} bytes, exceeding the fixed {max_bytes} byte ceiling",
                meta.len()
            ),
            "split or trim the manifest below 4 MiB before staging",
        ));
    }
    let mut bytes = Vec::new();
    let file = File::open(path).map_err(|err| {
        InfraError::refuse(
            "input_open_failed",
            label,
            format!("cannot open {label}: {err}"),
            "check file read permissions",
        )
    })?;
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| {
            InfraError::refuse(
                "input_read_failed",
                label,
                format!("cannot read {label}: {err}"),
                "retry with a stable local file",
            )
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(InfraError::refuse(
            "input_limit_exceeded",
            label,
            format!("{label} grew past the fixed {max_bytes} byte ceiling while reading"),
            "supply an immutable file below 4 MiB",
        ));
    }
    Ok(bytes)
}

pub(crate) fn collect_bundle_files(
    bundle_dir: &Path,
) -> Result<BTreeMap<String, Vec<u8>>, InfraError> {
    let mut out = BTreeMap::new();
    let mut pending = vec![bundle_dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let entries = fs::read_dir(&current).map_err(|err| {
            InfraError::refuse(
                "bundle_read_failed",
                bundle_dir.to_string_lossy(),
                format!("cannot list bundle directory: {err}"),
                "check directory permissions on the staged bundle",
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|err| {
                InfraError::refuse(
                    "bundle_entry_failed",
                    bundle_dir.to_string_lossy(),
                    format!("cannot inspect bundle entry: {err}"),
                    "check directory permissions on the staged bundle",
                )
            })?;
            let path = entry.path();
            let rel = path
                .strip_prefix(bundle_dir)
                .map_err(|err| {
                    InfraError::refuse(
                        "bundle_prefix_failed",
                        bundle_dir.to_string_lossy(),
                        format!("bundle entry escaped root: {err}"),
                        "recreate the bundle in a clean directory",
                    )
                })?
                .to_str()
                .ok_or_else(|| {
                    InfraError::refuse(
                        "non_utf8_bundle_entry",
                        bundle_dir.to_string_lossy(),
                        "bundle entry filename is not valid UTF-8",
                        "remove non-UTF-8 files from the bundle",
                    )
                })?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                InfraError::refuse(
                    "bundle_stat_failed",
                    &rel,
                    format!("cannot inspect bundle entry: {err}"),
                    "restore the staged bundle from source",
                )
            })?;
            if meta.file_type().is_symlink() {
                return Err(InfraError::refuse(
                    "bundle_symlink_refused",
                    &rel,
                    "symbolic links are refused inside infrastructure bundles",
                    "remove the symbolic link or restage the bundle",
                ));
            }
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() {
                if out.len() >= MAX_BUNDLE_FILES {
                    return Err(InfraError::refuse(
                        "bundle_file_limit",
                        &rel,
                        format!("bundle exceeds {MAX_BUNDLE_FILES} files"),
                        "reduce target count or restage into separate bundles",
                    ));
                }
                let key = Key::parse(&rel).map_err(|err| {
                    InfraError::refuse(
                        "invalid_bundle_key",
                        &rel,
                        format!("invalid portable inventory key: {err}"),
                        "use portable ASCII relative paths inside the bundle",
                    )
                })?;
                key.check_destination().map_err(|err| {
                    InfraError::refuse(
                        "reserved_bundle_key",
                        &rel,
                        format!("disallowed bundle path: {err}"),
                        "remove reserved dotfiles from the bundle",
                    )
                })?;
                let bytes = read_regular_bounded(&path, MAX_INPUT_BYTES, &rel)?;
                out.insert(rel, bytes);
            } else {
                return Err(InfraError::refuse(
                    "unsupported_bundle_entry",
                    &rel,
                    "bundle contains a non-regular filesystem object",
                    "remove sockets, FIFOs or devices from the bundle",
                ));
            }
        }
    }
    Ok(out)
}

pub(crate) fn write_bundle_inventory(bundle_dir: &Path) -> Result<(String, usize), InfraError> {
    let mut files = collect_bundle_files(bundle_dir)?;
    files.remove("inventory.json");
    let limits = Limits::default();
    let mut entries = Vec::with_capacity(files.len());
    for (rel, bytes) in &files {
        let key = Key::parse(rel).map_err(|err| {
            InfraError::refuse(
                "invalid_inventory_key",
                rel,
                format!("invalid inventory key: {err}"),
                "use portable file names",
            )
        })?;
        entries.push(Bytes::of(key, bytes));
    }
    let inv_bytes = inventory_bytes(&entries, &limits).map_err(|err| {
        InfraError::refuse(
            "inventory_encode_failed",
            "inventory.json",
            format!("cannot encode critx.inventory/1: {err}"),
            "verify bundle size stays within wire limits",
        )
    })?;
    let digest = sha256_hex(&inv_bytes).to_string();
    fs::write(bundle_dir.join("inventory.json"), &inv_bytes).map_err(|err| {
        InfraError::refuse(
            "inventory_write_failed",
            "inventory.json",
            format!("cannot write inventory.json: {err}"),
            "check write permissions on the staging directory",
        )
    })?;
    Ok((digest, entries.len()))
}

pub(crate) fn verify_bundle_inventory(
    bundle_dir: &Path,
) -> Result<(String, BTreeMap<String, Vec<u8>>), InfraError> {
    let mut files = collect_bundle_files(bundle_dir)?;
    let inv_bytes = files.remove("inventory.json").ok_or_else(|| {
        InfraError::unmet(
            "missing_inventory",
            "inventory.json",
            "bundle is missing inventory.json",
            "none",
            "restage the bundle with critx-workflow infra setup",
        )
    })?;
    let limits = Limits::default();
    let inv_key = Key::parse("inventory.json").map_err(|err| {
        InfraError::refuse("invalid_key", "inventory.json", err.to_string(), "restage")
    })?;
    let inv_digest = sha256_hex(&inv_bytes);
    let rr = RecordRef {
        key: inv_key,
        format: INVENTORY_FORMAT.to_owned(),
        byte_len: inv_bytes.len() as u64,
        sha256: inv_digest.clone(),
    };
    let sealed = [SealedArtifact {
        key: "inventory.json",
        bytes: &inv_bytes,
    }];
    let set = ArtifactSet::new(&sealed, limits.artifacts).map_err(|err| {
        InfraError::unmet(
            "invalid_inventory_artifact",
            "inventory.json",
            format!("inventory artifact admission failed: {err}"),
            "none",
            "restore the original inventory.json",
        )
    })?;
    let listed = critx_wire::read_bound_inventory(&rr, &set, &limits).map_err(|err| {
        InfraError::unmet(
            "invalid_inventory_json",
            "inventory.json",
            format!("invalid critx.inventory/1 manifest: {err}"),
            "none",
            "restore the original inventory.json",
        )
    })?;
    let expected_keys: BTreeSet<&str> = listed.iter().map(|b| b.key.as_str()).collect();
    if let Some(unlisted) = files.keys().find(|k| !expected_keys.contains(k.as_str())) {
        return Err(InfraError::unmet(
            "unlisted_bundle_file",
            unlisted,
            format!("unlisted extra file present in bundle: {unlisted}"),
            "none",
            "remove the unlisted file or restage a fresh bundle",
        ));
    }
    let streams = listed.iter().filter_map(|entry| {
        files
            .get(entry.key.as_str())
            .map(|bytes| (entry.key.clone(), std::io::Cursor::new(bytes.as_slice())))
    });
    let statuses = verify_inventory(&rr, &set, streams, &limits).map_err(|err| {
        InfraError::unmet(
            "inventory_verification_error",
            "inventory.json",
            format!("inventory verification failed: {err}"),
            "none",
            "restore the inventoried files or restage",
        )
    })?;
    for (entry, status) in statuses {
        match status {
            BodyStatus::Match => {}
            BodyStatus::MissingBody => {
                return Err(InfraError::unmet(
                    "missing_bundle_file",
                    entry.key.as_str(),
                    format!(
                        "inventoried file is missing from bundle: {}",
                        entry.key.as_str()
                    ),
                    "none",
                    "restore the missing file or restage the bundle",
                ));
            }
            BodyStatus::BindingMismatch => {
                return Err(InfraError::unmet(
                    "binding_mismatch",
                    entry.key.as_str(),
                    format!(
                        "file bytes differ from inventory SHA-256 binding: {}",
                        entry.key.as_str()
                    ),
                    "none",
                    "restore the original bytes or rerun critx-workflow infra setup into a new directory",
                ));
            }
        }
    }
    Ok((inv_digest.to_string(), files))
}

pub(crate) fn absolute_executable_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if !dir.is_absolute() {
            continue;
        }
        let suffix = std::env::consts::EXE_SUFFIX;
        if !suffix.is_empty() {
            let candidate = dir.join(format!("{name}{suffix}"));
            if is_regular_executable(&candidate) {
                return Some(candidate);
            }
        }
        let bare = dir.join(name);
        if is_regular_executable(&bare) {
            return Some(bare);
        }
    }
    None
}

pub(crate) fn is_regular_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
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

#[derive(Debug)]
pub(crate) struct SubprocessOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

fn scrubbed_command(program: &Path, args: &[String], cwd: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for allowed in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "TMPDIR",
        "TEMP",
        "TMP",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "SYSTEMROOT",
        "USERPROFILE",
    ] {
        if let Some(val) = std::env::var_os(allowed) {
            cmd.env(allowed, val);
        }
    }
    cmd.env("LANG", "C.UTF-8");
    cmd
}

pub(crate) fn run_scrubbed_command(
    program: &Path,
    args: &[String],
    cwd: &Path,
    limit: Duration,
) -> Result<SubprocessOutput, InfraError> {
    let mut cmd = scrubbed_command(program, args, cwd);
    let mut child = cmd.spawn().map_err(|err| {
        InfraError::refuse(
            "subprocess_spawn_failed",
            program.to_string_lossy(),
            format!("cannot start {}: {err}", program.display()),
            "verify the executable exists and has execute permission",
        )
    })?;
    let mut stdout_pipe = child.stdout.take().ok_or_else(|| {
        InfraError::refuse(
            "subprocess_pipe_failed",
            program.to_string_lossy(),
            "missing child stdout pipe",
            "retry with normal file descriptors",
        )
    })?;
    let mut stderr_pipe = child.stderr.take().ok_or_else(|| {
        InfraError::refuse(
            "subprocess_pipe_failed",
            program.to_string_lossy(),
            "missing child stderr pipe",
            "retry with normal file descriptors",
        )
    })?;
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout_pipe)
            .take(MAX_INPUT_BYTES)
            .read_to_end(&mut buf);
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr_pipe).take(64 * 1024).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(InfraError::unmet(
                    "subprocess_timeout",
                    program.to_string_lossy(),
                    format!(
                        "{} exceeded the {}s execution bound and was terminated",
                        program.display(),
                        limit.as_secs()
                    ),
                    "partial",
                    "inspect container or service state before retrying",
                ));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(InfraError::unmet(
                    "subprocess_wait_failed",
                    program.to_string_lossy(),
                    format!("error waiting for {}: {err}", program.display()),
                    "partial",
                    "inspect container or service state before retrying",
                ));
            }
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(SubprocessOutput {
        code: status.code(),
        stdout,
        stderr,
    })
}

pub(crate) fn state_root_for_workspace(workspace: &Path) -> Result<PathBuf, InfraError> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .ok_or_else(|| {
            InfraError::refuse(
                "state_dir_unavailable",
                "XDG_STATE_HOME",
                "cannot resolve user state directory (XDG_STATE_HOME and HOME are unset)",
                "set XDG_STATE_HOME to an absolute directory outside the workspace",
            )
        })?
        .join("critx-workflow")
        .join("infra");
    if !base.is_absolute() {
        return Err(InfraError::refuse(
            "relative_state_dir",
            base.to_string_lossy(),
            "XDG_STATE_HOME must resolve to an absolute directory",
            "set XDG_STATE_HOME to an absolute path outside the workspace",
        ));
    }
    let ancestor = base.ancestors().find(|p| p.exists()).ok_or_else(|| {
        InfraError::refuse(
            "missing_state_ancestor",
            base.to_string_lossy(),
            "user state directory has no existing ancestor",
            "create the XDG_STATE_HOME parent directory first",
        )
    })?;
    let resolved_ancestor = ancestor.canonicalize().map_err(|err| {
        InfraError::refuse(
            "state_canonicalize_failed",
            ancestor.to_string_lossy(),
            err.to_string(),
            "check permissions on XDG_STATE_HOME",
        )
    })?;
    let suffix = base.strip_prefix(ancestor).map_err(|err| {
        InfraError::refuse(
            "state_prefix_failed",
            base.to_string_lossy(),
            err.to_string(),
            "set XDG_STATE_HOME to a clean absolute path",
        )
    })?;
    let resolved = resolved_ancestor.join(suffix);
    if resolved.starts_with(workspace)
        || resolved
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(InfraError::refuse(
            "state_inside_workspace",
            resolved.to_string_lossy(),
            "infrastructure state directory must lie outside the reviewed workspace",
            "set XDG_STATE_HOME to an absolute directory outside --root",
        ));
    }
    Ok(resolved)
}

pub(crate) fn audit_command(inventory_path: &Path) -> String {
    let text = inventory_path.to_string_lossy();
    #[cfg(windows)]
    let quoted = text.replace('\'', "''");
    #[cfg(not(windows))]
    let quoted = text.replace('\'', "'\\''");
    format!("critx-cert audit '{quoted}'")
}

pub(crate) fn parse_json_bytes(bytes: &[u8], label: &str) -> Result<Value, InfraError> {
    parse_unique_json(bytes).map_err(|err| {
        InfraError::refuse(
            "invalid_json",
            label,
            format!("{label} is not valid unique-key JSON: {err}"),
            "restore valid unique-key UTF-8 JSON",
        )
    })
}
