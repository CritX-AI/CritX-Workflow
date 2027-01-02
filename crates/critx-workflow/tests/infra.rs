#![cfg(feature = "cli")]

#[cfg(unix)]
use critx_wire::{Limits, read_inventory};
use serde_json::Value;
use std::{error::Error, fs, path::Path, process::Command};

type TestResult = Result<(), Box<dyn Error>>;

#[cfg(unix)]
fn write_executable(path: &Path, script: &str) -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn run_infra(
    workspace: &Path,
    state_home: &Path,
    path_env: &str,
    args: &[&str],
) -> Result<(Value, Option<i32>), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
        .current_dir(workspace)
        .args(args)
        .env("XDG_STATE_HOME", state_home)
        .env("XDG_CONFIG_HOME", state_home.join("config"))
        .env("PATH", path_env)
        .env("SECRET_API_TOKEN", "MUST-NOT-LEAK-INTO-PROVISIONER")
        .output()?;
    let json_out: Value = serde_json::from_slice(&output.stdout).map_err(|err| {
        format!(
            "stdout parse error ({err}); status={:?}; stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        )
    })?;
    Ok((json_out, output.status.code()))
}

#[cfg(unix)]
const MOCK_CONVERT: &str = r#"SUBCMD="$1"
shift

ROOT="."
FROM=""
TO=""
INPUT=""
OUTPUT=""
TRACE=""
ROLLOUT=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --root) ROOT="$2"; shift 2 ;;
    --from) FROM="$2"; shift 2 ;;
    --to) TO="$2"; shift 2 ;;
    --input) INPUT="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --trace) TRACE="$2"; shift 2 ;;
    --rollout) ROLLOUT="$2"; shift 2 ;;
    --evidence|--diagram|--diagram-depth) shift 2 ;;
    --json|--public-data|--ack-projection-only|--allow-loss) shift 1 ;;
    *) shift 1 ;;
  esac
done

if [ "${SECRET_API_TOKEN:-}" != "" ]; then
  echo '{"error":{"code":"env_leak","message":"unscrubbed secret env leaked"}}'
  exit 2
fi

if [ "$SUBCMD" = "convert" ]; then
  mkdir -p "$ROOT/$OUTPUT"
  case "$TO" in
    compose) FNAME="compose.yaml" ;;
    k8s) FNAME="k8s.yaml" ;;
    pod) FNAME="pod.yaml" ;;
    quadlet) FNAME="runner.container" ;;
    nixos) FNAME="configuration.nix" ;;
    ansible) FNAME="playbook.yaml" ;;
    terraform) FNAME="main.tf.json" ;;
    puppet) FNAME="init.pp" ;;
    chef) FNAME="default.rb" ;;
    salt) FNAME="init.sls" ;;
    *) FNAME="out.$TO" ;;
  esac
  printf '# transformed %s -> %s\n' "$FROM" "$TO" > "$ROOT/$OUTPUT/$FNAME"
  cat "$ROOT/$INPUT" >> "$ROOT/$OUTPUT/$FNAME"
  echo '{"disposition":"completed","transformation":"completed"}'
  exit 0
fi

"#;

#[cfg(unix)]
fn build_mock_regen(bin_dir: &Path, mode: &str) -> Result<std::path::PathBuf, Box<dyn Error>> {
    let regen_path = bin_dir.join("regen");
    let candidate = serde_json::json!({
        "name": "'$FNAME'", "format": "'$TO'",
        "bytes": b"# workload candidate\n".len(),
        "sha256": critx_wire::sha256_hex(b"# workload candidate\n"),
    });
    let script = format!(
        r#"#!/bin/sh
set -eu
MODE="{mode}"
{MOCK_CONVERT}
if [ "$SUBCMD" = "workload" ]; then
  if [ "$ROLLOUT" != "" ]; then
    if [ "$MODE" = "legacy" ] || [ "$MODE" = "unequal" ] || [ "$MODE" = "null-format" ]; then
      echo '{{"format":"critx.rollout-review/1","status":"proposal","key_dictionary":{{"1":"runner"}},"slots":[{{"key":"1","wave":0}}]}}'
      exit 0
    fi
    if [ "$MODE" = "rollout-conflict" ]; then
      cat <<'EOF'
{{"format":"critx.rollout-review/1","generation":1,"source_format":"compose","status":"unsupported","applied":false,"port_conflicts":[{{"port":55432}}],"mount_conflicts":[],"rollout_availability":[],"slots":[]}}
EOF
      exit 4
    fi
    cat <<'EOF'
{{"format":"critx.rollout-review/1","generation":1,"source_format":"compose","status":"proposal","applied":false,"key_dictionary":{{"compose/0/1/1":"verify-cell-postgres","2":"verify-cell-validators","3":"verify-cell-runner"}},"slots":[{{"key":["compose",0,1,1],"wave":0}},{{"key":"2","wave":0}},{{"key":"3","wave":1}}],"port_conflicts":[],"mount_conflicts":[],"rollout_availability":[{{"service":"verify-cell-runner","deadlocked":false}}]}}
EOF
    exit 0
  fi

  if [ "$OUTPUT" != "" ]; then
    mkdir -p "$ROOT/$OUTPUT"
    case "$TO" in
      compose) FNAME="compose.yaml" ;;
      k8s) FNAME="k8s.yaml" ;;
      quadlet) FNAME="runner.container" ;;
      terraform) FNAME="main.tf.json" ;;
      ansible) FNAME="playbook.yaml" ;;
      *) FNAME="candidate.$TO" ;;
    esac
    printf '# workload candidate\n' > "$ROOT/$OUTPUT/$FNAME"
    if [ "$MODE" = "mismatch" ]; then
      printf '# workload different\n' > "$ROOT/$OUTPUT/$FNAME"
    fi
  fi
  if [ "$TRACE" != "" ]; then
    mkdir -p "$(dirname "$ROOT/$TRACE")"
    groups='{{"label":"verify-cell-postgres","kind":"service"}},{{"label":"verify-cell-validators","kind":"service"}},{{"label":"verify-cell-runner","kind":"service"}}'
    if [ "$MODE" = "legacy" ]; then groups='{{"label":"runner","kind":"service"}}'; fi
    printf '{{"format":"regen.element-trace/1","layers":[{{"artifact":{candidate},"groups":[%s]}}],"from":"%s","to":"%s"}}\n' "$groups" "$FROM" "$TO" > "$ROOT/$TRACE"
  fi
  if [ "$MODE" = "legacy" ]; then
    echo '{{"profile":"critx.public-workload/1","candidate":{candidate},"decision":"projection-only-review","checks":{{"equal_projection":true}}}}'
  elif [ "$MODE" = "unequal" ]; then
    echo '{{"profile":"critx.public-workload/1","candidate":{candidate},"decision":"projection-only-review","checks":{{"equal_projection":false}}}}'
  elif [ "$MODE" = "null-format" ]; then
    echo '{{"format":null,"profile":"critx.public-workload/1","candidate":{candidate},"decision":"projection-only-review","checks":{{"equal_projection":true}}}}'
  elif [ "$MODE" = "missing-format" ]; then
    echo '{{"profile":"critx.workload-spec/2","candidate":{candidate},"decision":"projection-only-review","dispositions":{{"blocked":[]}}}}'
  elif [ "$MODE" = "unknown" ]; then
    echo '{{"format":"critx.workload-review/2","profile":"unknown","candidate":{candidate},"decision":"projection-only-review","dispositions":{{"blocked":[]}}}}'
  elif [ "$MODE" = "missing-blocked" ]; then
    echo '{{"format":"critx.workload-review/2","profile":"critx.workload-spec/2","candidate":{candidate},"decision":"projection-only-review"}}'
  elif [ "$TO" = "pod" ]; then
    echo '{{"format":"critx.workload-review/2","profile":"critx.workload-spec/2","candidate":{candidate},"decision":"partial-review-with-loss","dispositions":{{"blocked":[{{"field":"services"}},{{"field":"depends_on"}}]}}}}'
  else
    echo '{{"format":"critx.workload-review/2","profile":"critx.workload-spec/2","candidate":{candidate},"decision":"projection-only-review","dispositions":{{"blocked":[]}}}}'
  fi
  exit 0
fi

exit 2
"#
    );
    write_executable(&regen_path, &script)?;
    Ok(regen_path)
}

fn check_scaffold_services(fmt: &str, bytes: &[u8]) -> TestResult {
    use regen_formats::workload_spec::{SpecFormat, parse_spec};
    let spec = parse_spec(SpecFormat::named(fmt).ok_or("format")?, bytes)?;
    let names = spec
        .services
        .iter()
        .map(|s| s.id.as_str())
        .collect::<Vec<_>>();
    if fmt == "pod" {
        assert_eq!(names, ["cell-a-runner"]);
    } else {
        assert_eq!(
            names,
            ["cell-a-postgres", "cell-a-runner", "cell-a-validators"],
            "{fmt}"
        );
        let port = spec
            .services
            .first()
            .and_then(|db| db.ports.first())
            .ok_or("PostgreSQL port")?;
        assert_eq!(port.host_ip.as_deref(), Some("127.0.0.1"), "{fmt}");
        assert_eq!((port.published, port.target), (Some(55432), 5432));
    }
    for service in &spec.services {
        assert!(
            service.read_only_rootfs && service.no_new_privileges,
            "{fmt}: {}",
            service.id
        );
        assert!(
            service.cap_drop.iter().any(|c| c == "ALL"),
            "{fmt}: {}",
            service.id
        );
    }
    Ok(())
}

#[test]
fn capabilities_advertises_infra_and_init_scaffolds_all_formats() -> TestResult {
    let temp = tempfile::tempdir()?;
    let ws = temp.path().join("ws");
    let state = temp.path().join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;
    let sys_path = std::env::var("PATH").unwrap_or_default();

    let (caps, code) = run_infra(&ws, &state, &sys_path, &["capabilities"])?;
    assert_eq!(code, Some(0));
    let has_infra = caps
        .pointer("/result/operations")
        .and_then(Value::as_array)
        .is_some_and(|ops| ops.iter().any(|v| v.as_str() == Some("infra")));
    assert!(has_infra, "{caps}");

    for fmt in [
        "compose",
        "k8s",
        "pod",
        "quadlet",
        "nixos",
        "terraform",
        "ansible",
        "puppet",
        "chef",
        "salt",
    ] {
        let out_dir = format!("scaffold-{fmt}");
        let base = [
            "infra", "init", "--output", &out_dir, "--format", fmt, "--cell", "cell-a",
        ];
        let mut args = base.to_vec();
        args.extend(["--with-postgres", "--with-validators"]);
        if fmt == "pod" {
            let (refusal, status) = run_infra(&ws, &state, &sys_path, &args)?;
            assert_eq!(status, Some(2));
            assert_eq!(
                refusal.pointer("/error/code").and_then(Value::as_str),
                Some("single_service_pod")
            );
            assert!(!ws.join(&out_dir).exists());
            args.truncate(base.len());
        }
        let (init_res, init_code) = run_infra(&ws, &state, &sys_path, &args)?;
        assert_eq!(init_code, Some(0), "{fmt}: {init_res}");
        assert_eq!(
            init_res.get("ok").and_then(Value::as_bool),
            Some(true),
            "{init_res}"
        );

        let primary = init_res
            .pointer("/result/manifest")
            .and_then(Value::as_str)
            .ok_or("manifest")?;
        let bytes = fs::read(ws.join(&out_dir).join(primary))?;
        check_scaffold_services(fmt, &bytes)?;
        let (ver_res, ver_code) = run_infra(
            &ws,
            &state,
            &sys_path,
            &["infra", "verify", "--bundle", &out_dir],
        )?;
        assert_eq!(ver_code, Some(0), "{fmt}: {ver_res}");
        assert_eq!(
            ver_res
                .pointer("/result/bundle_kind")
                .and_then(Value::as_str),
            Some("critx.infra-plan/1")
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: end-to-end staging test verifies multi-target ReGen output, inventory closure, tamper refusal, and rollout conflict refusal"
)]
fn setup_stages_multi_target_inventory_detects_tampering_and_refuses_conflicts() -> TestResult {
    let temp = tempfile::tempdir()?;
    let ws = temp.path().join("ws");
    let state = temp.path().join("state");
    let bin = temp.path().join("bin");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&bin)?;
    let sys_path = std::env::var("PATH").unwrap_or_default();

    let (_, init_code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &[
            "infra",
            "init",
            "--output",
            "src-cell",
            "--format",
            "compose",
            "--with-postgres",
            "--with-validators",
        ],
    )?;
    assert_eq!(init_code, Some(0));

    // Relative --regen path is refused fail-closed.
    let (rel_res, rel_code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &[
            "infra",
            "setup",
            "--input",
            "src-cell/compose.yaml",
            "--from",
            "compose",
            "--to",
            "compose,k8s,quadlet,terraform,ansible",
            "--regen",
            "relative/regen",
            "--output",
            "bad-bundle",
        ],
    )?;
    assert_eq!(rel_code, Some(2), "{rel_res}");
    assert_eq!(
        rel_res.pointer("/error/code").and_then(Value::as_str),
        Some("relative_regen_path")
    );
    assert!(!ws.join("bad-bundle").exists());

    // Rollout port conflict refuses fail-closed without installing --output.
    let conflict_regen = build_mock_regen(&bin, "rollout-conflict")?;
    let (conf_res, conf_code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &[
            "infra",
            "setup",
            "--input",
            "src-cell/compose.yaml",
            "--from",
            "compose",
            "--to",
            "k8s",
            "--regen",
            conflict_regen.to_str().ok_or("utf8")?,
            "--output",
            "conflict-bundle",
        ],
    )?;
    assert_eq!(conf_code, Some(1), "{conf_res}");
    assert_eq!(
        conf_res.pointer("/error/code").and_then(Value::as_str),
        Some("rollout_conflicts_detected")
    );
    assert!(!ws.join("conflict-bundle").exists());

    let regen = build_mock_regen(&bin, "convert")?;
    let (_, code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &[
            "infra",
            "setup",
            "--input",
            "src-cell/compose.yaml",
            "--from",
            "compose",
            "--to",
            "pod",
            "--regen",
            regen.to_str().ok_or("utf8")?,
            "--output",
            "partial",
        ],
    )?;
    assert_eq!(code, Some(0));
    assert!(ws.join("partial/targets/pod/receipt.json").is_file());
    let (review, code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &["infra", "verify", "--bundle", "partial"],
    )?;
    assert_eq!(code, Some(0), "{review}");
    assert_eq!(
        review.pointer("/result/targets/0/blocked_fields"),
        Some(&serde_json::json!(["depends_on", "services"]))
    );
    assert_eq!(
        review.pointer("/result/all_targets_deployable"),
        Some(&Value::Bool(false))
    );
    assert!(
        review
            .pointer("/result/targets/0/provision_command")
            .is_none()
    );
    assert!(
        review
            .pointer("/result/targets/0/teardown_command")
            .is_none()
    );
    let (error, code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &[
            "infra",
            "setup",
            "--input",
            "src-cell/compose.yaml",
            "--from",
            "compose",
            "--to",
            "pod",
            "--regen",
            regen.to_str().ok_or("utf8")?,
            "--output",
            "blocked",
            "--apply",
        ],
    )?;
    assert_eq!(code, Some(2), "{error}");
    assert_eq!(
        error.pointer("/error/code").and_then(Value::as_str),
        Some("target_review_only")
    );

    assert!(!ws.join("blocked").exists());

    for mode in [
        "unequal",
        "mismatch",
        "missing-blocked",
        "null-format",
        "missing-format",
        "unknown",
    ] {
        let regen = build_mock_regen(&bin, mode)?;
        let (error, code) = run_infra(
            &ws,
            &state,
            &sys_path,
            &[
                "infra",
                "setup",
                "--input",
                "src-cell/compose.yaml",
                "--from",
                "compose",
                "--to",
                "k8s",
                "--regen",
                regen.to_str().ok_or("utf8")?,
                "--output",
                mode,
            ],
        )?;
        assert_eq!(code, Some(2), "{error}");
        assert_eq!(
            error.pointer("/error/code").and_then(Value::as_str),
            Some("invalid_target_evidence")
        );
        assert!(!ws.join(mode).exists());
    }

    for mode in ["extended", "legacy"] {
        let regen_bin = build_mock_regen(&bin, mode)?;
        let bundle_name = format!("bundle-{mode}");
        let (setup_res, setup_code) = run_infra(
            &ws,
            &state,
            &sys_path,
            &[
                "infra",
                "setup",
                "--input",
                "src-cell/compose.yaml",
                "--from",
                "compose",
                "--to",
                "compose,k8s,quadlet,terraform,ansible",
                "--regen",
                regen_bin.to_str().ok_or("utf8")?,
                "--output",
                &bundle_name,
            ],
        )?;
        assert_eq!(setup_code, Some(0), "{mode}: {setup_res}");
        let legacy = mode == "legacy";
        if !legacy {
            assert_eq!(
                setup_res.pointer("/result/waves/0/services"),
                Some(&serde_json::json!([
                    "verify-cell-postgres",
                    "verify-cell-validators"
                ]))
            );
        }
        assert_eq!(
            setup_res.pointer("/result/applied"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            setup_res.pointer("/result/all_targets_deployable"),
            Some(&Value::Bool(legacy))
        );
        if !legacy {
            assert_eq!(
                setup_res.pointer("/result/review_only_targets"),
                Some(&serde_json::json!([
                    "k8s",
                    "quadlet",
                    "terraform",
                    "ansible"
                ]))
            );
            assert!(
                setup_res
                    .pointer("/result/targets/1/provision_command")
                    .is_none()
            );
        }
        assert_eq!(
            setup_res
                .pointer("/result/waves")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(if legacy { 1 } else { 2 })
        );
        let target = ws.join(&bundle_name).join("targets/k8s");
        let bytes = fs::read(target.join("k8s.yaml"))?;
        let receipt: Value = serde_json::from_slice(&fs::read(target.join("receipt.json"))?)?;
        assert_eq!(
            receipt.get("candidate"),
            Some(&serde_json::json!({
                "name":"k8s.yaml","format":"k8s","bytes":bytes.len(),"sha256":critx_wire::sha256_hex(&bytes)
            }))
        );

        let inv_bytes = fs::read(ws.join(&bundle_name).join("inventory.json"))?;
        let entries = read_inventory(&inv_bytes, &Limits::default())?;
        assert!(entries.len() >= 7);

        let (ver_res, ver_code) = run_infra(
            &ws,
            &state,
            &sys_path,
            &["infra", "verify", "--bundle", &bundle_name],
        )?;
        assert_eq!(ver_code, Some(0), "{ver_res}");
    }

    // Tamper detection: modifying a bound target manifest fails closed.
    let k8s_file = ws.join("bundle-extended/targets/k8s/k8s.yaml");
    let orig = fs::read(&k8s_file)?;
    fs::write(&k8s_file, b"tampered: true\n")?;
    let (tamper_res, tamper_code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &["infra", "verify", "--bundle", "bundle-extended"],
    )?;
    assert_eq!(tamper_code, Some(1), "{tamper_res}");
    assert_eq!(
        tamper_res.pointer("/error/code").and_then(Value::as_str),
        Some("binding_mismatch")
    );
    fs::write(&k8s_file, &orig)?;

    // Unlisted extra file fails closed.
    let extra = ws.join("bundle-extended/unlisted.txt");
    fs::write(&extra, b"extra")?;
    let (extra_res, extra_code) = run_infra(
        &ws,
        &state,
        &sys_path,
        &["infra", "verify", "--bundle", "bundle-extended"],
    )?;
    assert_eq!(extra_code, Some(1), "{extra_res}");
    assert_eq!(
        extra_res.pointer("/error/code").and_then(Value::as_str),
        Some("unlisted_bundle_file")
    );
    fs::remove_file(&extra)?;
    Ok(())
}

#[cfg(unix)]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "J-TEST: end-to-end execution test verifies wave-ordered provisioning, env scrubbing, failure diagnostics, status persistence, and reverse teardown"
)]
fn apply_executes_waves_in_order_persists_state_and_teardown_reverses() -> TestResult {
    let temp = tempfile::tempdir()?;
    let ws = temp.path().join("ws");
    let state = temp.path().join("state");
    let bin = temp.path().join("bin");
    let log_file = temp.path().join("podman.log");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&bin)?;

    let sys_path = std::env::var("PATH").unwrap_or_default();
    let combined_path = format!("{}:{sys_path}", bin.display());

    build_mock_regen(&bin, "convert")?;
    let podman_script = format!(
        r#"#!/bin/sh
set -eu
if [ "${{SECRET_API_TOKEN:-}}" != "" ]; then
  echo "secret leaked" >&2
  exit 9
fi
printf '%s\n' "$*" >> '{}'
exit 0
"#,
        log_file.display()
    );
    write_executable(&bin.join("podman"), &podman_script)?;

    let (_, init_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &[
            "infra",
            "init",
            "--output",
            "src-cell",
            "--format",
            "compose",
            "--cell",
            "alpha",
            "--with-postgres",
            "--with-validators",
        ],
    )?;
    assert_eq!(init_code, Some(0));

    let apply = |formats: &str, output: &str| {
        run_infra(
            &ws,
            &state,
            &combined_path,
            &[
                "infra",
                "setup",
                "--input",
                "src-cell/compose.yaml",
                "--from",
                "compose",
                "--to",
                formats,
                "--cell",
                "alpha",
                "--output",
                output,
                "--apply",
            ],
        )
    };
    let (mixed, code) = apply("compose,k8s", "mixed")?;
    assert_eq!(code, Some(2));
    assert_eq!(
        mixed.pointer("/error/code").and_then(Value::as_str),
        Some("target_review_only")
    );
    assert!(!ws.join("mixed").exists() && !log_file.exists());
    let (apply_res, apply_code) = apply("compose", "live-bundle")?;
    assert_eq!(apply_code, Some(0), "{apply_res}");
    assert_eq!(
        apply_res
            .pointer("/result/applied")
            .and_then(Value::as_bool),
        Some(true)
    );

    // Post-apply bundle still passes strict offline inventory verification!
    let (ver_res, ver_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &["infra", "verify", "--bundle", "live-bundle"],
    )?;
    assert_eq!(ver_code, Some(0), "{ver_res}");

    let log_lines: Vec<String> = fs::read_to_string(&log_file)?
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(log_lines.len(), 2, "{log_lines:?}");
    assert!(log_lines.first().is_some_and(
        |l| l.contains("verify-cell-postgres") && l.contains("verify-cell-validators")
    ));
    assert!(
        log_lines
            .get(1)
            .is_some_and(|l| l.contains("verify-cell-runner"))
    );

    // Status reports applied cell state.
    let (status_res, status_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &[
            "infra",
            "status",
            "--bundle",
            "live-bundle",
            "--cell",
            "alpha",
            "--json",
        ],
    )?;
    assert_eq!(status_code, Some(0), "{status_res}");
    assert_eq!(
        status_res
            .pointer("/result/cells/0/status")
            .and_then(Value::as_str),
        Some("applied")
    );

    // Dry-run teardown does not invoke podman.
    let (dry_td, dry_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &["infra", "teardown", "--bundle", "live-bundle"],
    )?;
    assert_eq!(dry_code, Some(0), "{dry_td}");
    assert_eq!(
        dry_td.pointer("/result/applied").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(fs::read_to_string(&log_file)?.lines().count(), 2);

    // Live teardown invokes podman compose down and updates state to torn_down.
    let (live_td, live_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &["infra", "teardown", "--bundle", "live-bundle", "--apply"],
    )?;
    assert_eq!(live_code, Some(0), "{live_td}");
    assert_eq!(
        live_td.pointer("/result/status").and_then(Value::as_str),
        Some("torn_down")
    );
    assert_eq!(fs::read_to_string(&log_file)?.lines().count(), 3);

    // Driver failure during wave-1 refuses fail-closed with actionable remediation.
    let failing_podman = r#"#!/bin/sh
case "$*" in
  *runner*) echo "runner image pull denied" >&2; exit 1 ;;
  *) exit 0 ;;
esac
"#;
    write_executable(&bin.join("podman"), failing_podman)?;
    let (fail_res, fail_code) = run_infra(
        &ws,
        &state,
        &combined_path,
        &[
            "infra",
            "setup",
            "--input",
            "src-cell/compose.yaml",
            "--from",
            "compose",
            "--to",
            "compose",
            "--cell",
            "beta",
            "--output",
            "failed-apply-bundle",
            "--apply",
        ],
    )?;
    assert_eq!(fail_code, Some(1), "{fail_res}");
    assert_eq!(
        fail_res.pointer("/error/code").and_then(Value::as_str),
        Some("provisioner_step_failed")
    );
    assert_eq!(
        fail_res.pointer("/error/effects").and_then(Value::as_str),
        Some("partial")
    );
    Ok(())
}

#[cfg(feature = "mcp")]
fn refused_infra_requests() -> [(Value, &'static str); 4] {
    use serde_json::json;
    [
        (
            json!({
                "action": "setup",
                "input": "verify-cell/compose.yaml",
                "from": "compose",
                "to": ["compose"],
                "output": "live-bundle",
                "apply": true
            }),
            "mcp_apply_refused",
        ),
        (
            json!({
                "action": "teardown",
                "bundle": "verify-bundle",
                "apply": true
            }),
            "mcp_apply_refused",
        ),
        (
            json!({
                "action": "setup",
                "input": "verify-cell/compose.yaml",
                "from": "compose",
                "to": ["compose"],
                "output": "override-bundle",
                "regen": "/bin/sh"
            }),
            "mcp_regen_override_refused",
        ),
        (
            json!({
                "action": "init",
                "output": "/tmp/escape-cell"
            }),
            "mcp_path_must_be_relative",
        ),
    ]
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn mcp_infra_stages_dry_run_in_overlay_and_refuses_live_apply_or_regen_override() -> TestResult
{
    use rmcp::{
        ServiceExt as _, model::CallToolRequestParams, transport::async_rw::AsyncRwTransport,
    };
    use serde_json::json;
    use std::process::Stdio;

    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let ws = base.join("subject");
    let overlay = base.join("overlay");
    let state = base.join("state");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&overlay)?;
    fs::create_dir_all(&state)?;

    // The shell fixture is Unix-only. Windows uses the workload-enabled
    // regen.exe installed on PATH by the conversion build.
    #[cfg(unix)]
    {
        let bin = base.join("bin");
        fs::create_dir_all(&bin)?;
        let regen_bin = build_mock_regen(&bin, "normal")?;
        let host_json = json!({
            "format": "critx-host/1",
            "tools": { "regen": regen_bin }
        });
        fs::write(
            ws.join("critx-host.json"),
            serde_json::to_vec_pretty(&host_json)?,
        )?;
    }

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_critx-workflow-mcp"))
        .arg("--root")
        .arg(&ws)
        .arg("--overlay")
        .arg(&overlay)
        .env("XDG_STATE_HOME", &state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let client = ()
        .serve(AsyncRwTransport::new_client(
            child.stdout.take().ok_or("stdout")?,
            child.stdin.take().ok_or("stdin")?,
        ))
        .await?;

    let call = |args: Value| {
        let map = args.as_object().cloned().unwrap_or_default();
        CallToolRequestParams::new("critx_workflow_infra").with_arguments(map)
    };

    // 1. Dry-run init scaffolds inside the external overlay without mutating subject.
    let init_res = client
        .call_tool(call(json!({
            "action": "init",
            "output": "verify-cell",
            "format": "compose",
            "with_validators": true
        })))
        .await?;
    assert_eq!(init_res.is_error, Some(false), "{init_res:?}");
    assert!(overlay.join("verify-cell/compose.yaml").is_file());
    assert!(!ws.join("verify-cell").exists());

    // 2. Dry-run setup transforms via ReGen and verifies inventory closure in the overlay.
    let setup_res = client
        .call_tool(call(json!({
            "action": "setup",
            "input": "verify-cell/compose.yaml",
            "from": "compose",
            "to": ["compose", "k8s", "quadlet"],
            "output": "verify-bundle"
        })))
        .await?;
    assert_eq!(setup_res.is_error, Some(false), "{setup_res:?}");
    assert!(overlay.join("verify-bundle/inventory.json").is_file());

    let verify_res = client
        .call_tool(call(json!({
            "action": "verify",
            "bundle": "verify-bundle"
        })))
        .await?;
    assert_eq!(verify_res.is_error, Some(false), "{verify_res:?}");

    for (bad_payload, expected_code) in refused_infra_requests() {
        let refused = client.call_tool(call(bad_payload)).await?;
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        let doc = refused
            .structured_content
            .ok_or("missing structured error")?;
        assert_eq!(
            doc.pointer("/error/code").and_then(Value::as_str),
            Some(expected_code),
            "{doc}"
        );
    }

    client.cancel().await?;
    let _ = child.wait().await?;
    Ok(())
}
