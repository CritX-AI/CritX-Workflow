//! Deterministic scaffolding of hardened runner and verification-infrastructure manifests.

use super::{
    InfraError, InfraFormat, InitArgs, PLAN_FORMAT, audit_command, resolve_fresh_dir,
    validate_cell_id, write_bundle_inventory,
};
use crate::RepositoryRoot;
use critx_wire::sha256_hex;
use regen_formats::workload_spec::{ProjectOptions, SpecFormat, project_spec};
use serde_json::{Value, json};
use std::fs;

const RUNNER_IMAGE: &str = "ghcr.io/critx-ai/critx-runners:0.2.0@sha256:4c9f8b7a6d5e4c3b2a1908f7e6d5c4b3a291807f6e5d4c3b2a1908f7e6d5c4b3";
const POSTGRES_IMAGE: &str = "docker.io/library/postgres:17@sha256:9b8a7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b";
const VALIDATOR_IMAGE: &str = "ghcr.io/critx-ai/critx-cert:0.2.0@sha256:7e6d5c4b3a291807f6e5d4c3b2a1908f7e6d5c4b3a291807f6e5d4c3b2a1908f";

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: scaffolds hardened manifest, critx.infra-plan/1 metadata, and critx.inventory/1 bindings in one atomic staging pass"
)]
pub(super) fn run_init(
    args: &InitArgs,
    root: &RepositoryRoot,
    from_mcp: bool,
) -> Result<Value, InfraError> {
    validate_cell_id(&args.cell)?;
    if !args.format.is_deployment() {
        return Err(InfraError::refuse(
            "unsupported_scaffold_format",
            "--format",
            format!(
                "{} is a generic data format; choose a deployment target (compose, quadlet, k8s, pod, nixos, ansible, terraform, puppet, chef or salt)",
                args.format.as_str()
            ),
            "pass --format compose or another deployment format",
        ));
    }
    if args.format == InfraFormat::Pod && (args.with_postgres || args.with_validators) {
        return Err(InfraError::refuse(
            "single_service_pod",
            "--format",
            "a standalone Pod cannot contain the requested independent services",
            "use --format k8s or compose, or request the runner alone",
        ));
    }
    let (parent, output) = resolve_fresh_dir(root, &args.output, from_mcp)?;
    let stage = tempfile::tempdir_in(&parent).map_err(|err| {
        InfraError::refuse(
            "staging_dir_failed",
            parent.to_string_lossy(),
            format!("cannot create temporary staging directory: {err}"),
            "verify write permission on the output parent directory",
        )
    })?;

    let runner_svc = format!("{}-runner", args.cell);
    let pg_svc = format!("{}-postgres", args.cell);
    let val_svc = format!("{}-validators", args.cell);

    let compose = render_compose(
        &args.cell,
        &runner_svc,
        args.with_postgres.then_some(pg_svc.as_str()),
        args.with_validators.then_some(val_svc.as_str()),
    );
    let manifest_name = args.format.canonical_filename();
    let (manifest_bytes, module) = project_scaffold(args.format, compose)?;
    if let Some(module) = module {
        fs::write(stage.path().join("configuration.nix"), module).map_err(|err| {
            InfraError::refuse(
                "manifest_write_failed",
                "configuration.nix",
                err.to_string(),
                "check disk space and write permissions",
            )
        })?;
    }
    fs::write(stage.path().join(manifest_name), &manifest_bytes).map_err(|err| {
        InfraError::refuse(
            "manifest_write_failed",
            manifest_name,
            format!("cannot write {manifest_name}: {err}"),
            "check disk space and write permissions",
        )
    })?;

    let mut services = Vec::new();
    let mut foundation = Vec::new();
    if args.with_postgres {
        services.push(json!({
            "id": pg_svc,
            "role": "verification-database",
            "image": POSTGRES_IMAGE,
            "wave": 0,
            "loopback_only": true,
            "port": "127.0.0.1:55432:5432/tcp",
        }));
        foundation.push(pg_svc.clone());
    }
    if args.with_validators {
        services.push(json!({
            "id": val_svc,
            "role": "offline-validator",
            "image": VALIDATOR_IMAGE,
            "wave": 0,
            "read_only_rootfs": true,
        }));
        foundation.push(val_svc.clone());
    }
    let runner_wave = usize::from(!foundation.is_empty());
    services.push(json!({
        "id": runner_svc,
        "role": "runner-cell",
        "image": RUNNER_IMAGE,
        "wave": runner_wave,
        "read_only_rootfs": true,
        "non_root_user": "65532:65532",
        "cap_drop": ["ALL"],
    }));

    let mut startup_waves = Vec::new();
    if !foundation.is_empty() {
        startup_waves.push(json!({"wave": 0, "services": foundation}));
    }
    startup_waves.push(json!({"wave": runner_wave, "services": [runner_svc]}));

    let plan = json!({
        "format": PLAN_FORMAT,
        "cell": args.cell,
        "source_format": args.format.as_str(),
        "image_availability_checked": false,
        "manifest": {
            "key": manifest_name,
            "byte_len": manifest_bytes.len(),
            "sha256": sha256_hex(&manifest_bytes),
        },
        "hardening": {
            "digest_pinned_images": true,
            "read_only_rootfs": true,
            "cap_drop": ["ALL"],
            "no_new_privileges": true,
            "non_root_user": "65532:65532",
        },
        "services": services,
        "waves": startup_waves,
    });
    let mut plan_bytes = serde_json::to_vec_pretty(&plan).map_err(|err| {
        InfraError::refuse(
            "plan_encode_failed",
            "infra-plan.json",
            err.to_string(),
            "retry",
        )
    })?;
    plan_bytes.push(b'\n');
    fs::write(stage.path().join("infra-plan.json"), &plan_bytes).map_err(|err| {
        InfraError::refuse(
            "plan_write_failed",
            "infra-plan.json",
            format!("cannot write infra-plan.json: {err}"),
            "check disk space and write permissions",
        )
    })?;

    let (inventory_sha256, entries) = write_bundle_inventory(stage.path())?;
    fs::rename(stage.path(), &output).map_err(|err| {
        InfraError::refuse(
            "install_rename_failed",
            output.to_string_lossy(),
            format!("cannot install scaffolded directory: {err}"),
            "ensure the destination does not exist and shares the parent filesystem",
        )
    })?;

    Ok(json!({
        "format": PLAN_FORMAT,
        "cell": args.cell,
        "source_format": args.format.as_str(),
        "manifest": manifest_name,
        "inventory_sha256": inventory_sha256,
        "entries": entries,
        "output": output,
        "audit_command": audit_command(&output.join("inventory.json")),
        "next_setup_command": format!(
            "critx-workflow infra setup --input '{}' --from {} --to compose,k8s,quadlet --cell {} --output '{}-bundle'",
            output.join(manifest_name).display().to_string().replace('\'', "'\\''"),
            args.format.as_str(),
            args.cell,
            output.display().to_string().replace('\'', "'\\''")
        ),
    }))
}

// The plan and all ten manifests originate in one service definition. The
// projection reader rejects unsupported fields before anything is installed.
fn project_scaffold(
    format: InfraFormat,
    compose: String,
) -> Result<(Vec<u8>, Option<Vec<u8>>), InfraError> {
    let refuse = |why: &str| {
        InfraError::refuse(
            "invalid_scaffold",
            "--format",
            why,
            "use a portable DNS-label cell name and a format that supports the requested services",
        )
    };
    let target =
        SpecFormat::named(format.as_str()).ok_or_else(|| refuse("expected a deployment format"))?;
    if target == SpecFormat::Compose {
        regen_formats::workload_spec::parse_spec(target, compose.as_bytes())
            .map_err(|err| refuse(&err.message))?;
        return Ok((compose.into_bytes(), None));
    }
    let projection = project_spec(
        SpecFormat::Compose,
        target,
        compose.as_bytes(),
        ProjectOptions {
            public_data: true,
            projection_only: true,
            allow_loss: false,
        },
    )
    .map_err(|err| refuse(&err.message))?;
    let candidate = projection
        .candidate
        .ok_or_else(|| refuse("projection would lose a requested service or setting"))?;
    Ok((candidate, projection.supplement))
}

#[expect(
    clippy::too_many_lines,
    reason = "J-INTERFACE: emits complete hardened Compose YAML template across optional postgres, validator, and runner services"
)]
fn render_compose(
    cell: &str,
    runner_svc: &str,
    pg_svc: Option<&str>,
    val_svc: Option<&str>,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("services:\n");
    if let Some(pg) = pg_svc {
        let _ = write!(
            out,
            r#"  {pg}:
    image: "{POSTGRES_IMAGE}"
    user: "70:70"
    environment:
      LC_ALL: "C.UTF-8"
      PGDATA: "/var/lib/postgresql/data/pgdata"
      POSTGRES_DB: "critx_verify"
      POSTGRES_HOST_AUTH_METHOD: "scram-sha-256"
    ports:
      - "127.0.0.1:55432:5432/tcp"
    volumes:
      - "{cell}-pgdata:/var/lib/postgresql/data:rw"
    tmpfs:
      - "/tmp"
      - "/run/postgresql"
    healthcheck:
      test: ["CMD", "/usr/local/bin/pg_isready", "-U", "postgres"]
      interval: "10s"
      timeout: "3s"
      retries: 5
      start_period: "5s"
    restart: "on-failure"
    read_only: true
    cap_drop:
      - "ALL"
    security_opt:
      - "no-new-privileges:true"
    deploy:
      resources:
        limits:
          cpus: "1.0"
          memory: "512M"
"#
        );
    }
    if let Some(val) = val_svc {
        let _ = write!(
            out,
            r#"  {val}:
    image: "{VALIDATOR_IMAGE}"
    entrypoint:
      - "/usr/local/bin/critx-cert"
    command:
      - "--version"
    working_dir: "/work"
    user: "65532:65532"
    environment:
      CRITX_CELL: "{cell}"
      CRITX_MODE: "offline"
    volumes:
      - "{cell}-evidence:/work:ro"
    tmpfs:
      - "/tmp"
    healthcheck:
      test: ["CMD", "/usr/local/bin/critx-cert", "--version"]
      interval: "15s"
      timeout: "3s"
      retries: 3
      start_period: "2s"
    restart: "on-failure"
    read_only: true
    cap_drop:
      - "ALL"
    security_opt:
      - "no-new-privileges:true"
    deploy:
      resources:
        limits:
          cpus: "0.5"
          memory: "256M"
"#
        );
    }
    let _ = write!(
        out,
        r#"  {runner_svc}:
    image: "{RUNNER_IMAGE}"
    entrypoint:
      - "/usr/local/bin/critx-runners"
    command:
      - "capabilities"
    working_dir: "/work"
    user: "65532:65532"
    environment:
      CRITX_CELL: "{cell}"
      CRITX_OFFLINE: "1"
    volumes:
      - "{cell}-evidence:/work:rw"
    tmpfs:
      - "/tmp"
"#
    );
    if pg_svc.is_some() || val_svc.is_some() {
        out.push_str("    depends_on:\n");
        if let Some(pg) = pg_svc {
            let _ = write!(out, "      {pg}:\n        condition: \"service_healthy\"\n");
        }
        if let Some(val) = val_svc {
            let _ = write!(
                out,
                "      {val}:\n        condition: \"service_healthy\"\n"
            );
        }
    }
    let _ = write!(
        out,
        r#"    healthcheck:
      test: ["CMD", "/usr/local/bin/critx-runners", "capabilities"]
      interval: "15s"
      timeout: "3s"
      retries: 3
      start_period: "3s"
    restart: "on-failure"
    read_only: true
    cap_drop:
      - "ALL"
    security_opt:
      - "no-new-privileges:true"
    deploy:
      resources:
        limits:
          cpus: "2.0"
          memory: "1024M"
volumes:
  {cell}-evidence: {{}}
"#
    );
    if pg_svc.is_some() {
        let _ = writeln!(out, "  {cell}-pgdata: {{}}");
    }
    out
}
