//! Replan the same input snapshot in the newly built Workflow process.
//! The installed catalog decides whether to bootstrap, never the private cell identities.
use super::{
    Path, RepositoryRoot, Result, Sha256Hex, Value,
    execution::{current, field, guarded, private},
    guard, invalid, json, prior, read, save, scan, sha256_hex,
};
use std::process::{Command, Stdio};

fn probe(binary: &Path) -> Result<Value> {
    let child = Command::new(binary)
        .arg("capabilities")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(invalid)?;
    let (status, bytes) =
        crate::lifecycle::git::bounded_child(child, 1 << 20, std::time::Duration::from_secs(30))
            .map_err(invalid)?;
    if !status.success() {
        return Err(invalid("runner probe failed"));
    }
    let probe = critx_wire::parse_unique_json(&bytes).map_err(invalid)?;
    if probe.get("exit").and_then(Value::as_u64) != Some(0) {
        return Err(invalid("runner capabilities unavailable"));
    }
    Ok(probe)
}

pub(super) fn mismatch(catalog: &Value) -> Result<bool> {
    let runner = std::env::current_exe()
        .map_err(invalid)?
        .with_file_name(format!("critx-runners{}", std::env::consts::EXE_SUFFIX));
    // A standalone Workflow installation uses its linked runner.
    Ok(runner.try_exists().map_err(invalid)? && probe(&runner)?.get("detail") != Some(catalog))
}

pub(super) fn agree(record: &Value, basis: &Value, catalog: &Value, planner: &str) -> Result<()> {
    let pair = &record["bootstrap"];
    if record.get("basis") != Some(basis)
        || pair.pointer("/probe/detail") != Some(catalog)
        || pair.pointer("/probe/exit").and_then(Value::as_u64) != Some(0)
        || field(pair, "worker_sha256")? != planner
    {
        return Err(invalid("private planner, snapshot or runner probe differs"));
    }
    Sha256Hex::parse(field(pair, "runner_sha256")?).map_err(invalid)?;
    Sha256Hex::parse(field(catalog, "catalog_sha256")?).map_err(invalid)?;
    Ok(())
}

pub(super) fn record(job: &Path, plan: &Value, cell: &Value) -> Result<()> {
    let mut record = plan["bootstrap"].clone();
    crate::repo_graph::put(&mut record, "run_id", plan["run_id"].clone())?;
    crate::repo_graph::put(&mut record, "input_sha256", cell["input_sha256"].clone())?;
    save(&job.join("bootstrap.json"), &record)?;
    check(job, plan, cell)
}

pub(super) fn check(job: &Path, plan: &Value, cell: &Value) -> Result<()> {
    let record = read(&job.join("bootstrap.json"))?;
    if field(&record, "run_id")? != field(plan, "run_id")?
        || field(&record, "input_sha256")? != field(cell, "input_sha256")?
        || record.pointer("/probe/detail") != plan.get("catalog")
        || record.pointer("/probe/exit").and_then(Value::as_u64) != Some(0)
        || record.get("probe") != plan.pointer("/bootstrap/probe")
        || record.get("runner_sha256") != plan.pointer("/bootstrap/runner_sha256")
        || field(&record, "worker_sha256")? != field(plan, "planner_sha256")?
    {
        return Err(invalid("runner bootstrap differs from frozen cell"));
    }
    for id in ["worker_sha256", "runner_sha256"] {
        Sha256Hex::parse(field(&record, id)?).map_err(invalid)?;
    }
    Ok(())
}

fn binary_pin(path: &Path) -> Result<Sha256Hex> {
    Ok(sha256_hex(&scan::read_bounded_regular(
        path,
        256 << 20,
        "private executable",
    )?))
}

pub(super) fn delegate(root: &RepositoryRoot, state: &Path, basis: &Value) -> Result<(Value, u8)> {
    if basis["workspace"] != "critx-workflow" {
        return Err(invalid(
            "runner bootstrap needs the captured Workflow workspace",
        ));
    }
    private(state)?;
    let scratch = tempfile::tempdir_in(state).map_err(invalid)?;
    let dir = scratch.path();
    let target = if basis.pointer("/selection/keep_build_cache") == Some(&json!(true)) {
        state
            .join("build-cache/bootstrap")
            .join(field(basis, "snapshot")?)
    } else {
        dir.join("bootstrap")
    };
    private(&target)?;
    current(root, basis)?;
    build(root, dir, &target)?;
    current(root, basis)?;
    let binary = |s: &str| {
        target
            .join("release")
            .join(format!("{s}{}", std::env::consts::EXE_SUFFIX))
    };
    let runner = binary("critx-runners");
    let worker = binary("critx-workflow");
    let pair = json!({"probe":probe(&runner)?,"runner_sha256":binary_pin(&runner)?,"worker_sha256":binary_pin(&worker)?});
    let input = dir.join("request.json");
    let output = dir.join("result.json");
    save(&input, &json!({"basis":basis,"bootstrap":pair}))?;
    let mut child = Command::new(worker);
    child.env_remove("CRITX_OVERLAY_DIR");
    if root.is_overlay() {
        child.arg("--overlay").arg(root.state().canonical_path());
    }
    let status = child
        .current_dir(root.canonical_path())
        .args(["verify", "bootstrap"])
        .stdin(std::fs::File::open(input).map_err(invalid)?)
        .stdout(std::fs::File::create(&output).map_err(invalid)?)
        .status()
        .map_err(invalid)?;
    let result = read(&output)?;
    let code = match status.code() {
        Some(2)
            if result.get("ok") == Some(&Value::Bool(false))
                && result.get("command").and_then(Value::as_str) == Some("verify") =>
        {
            return Ok((result, 2));
        }
        Some(n @ (0 | 1)) => u8::try_from(n).map_err(invalid)?,
        _ => return Err(invalid("private planner failed")),
    };
    let (campaign, plan) = prior(state, field(&result, "run_id")?)?;
    if plan.get("snapshot") != basis.get("snapshot")
        || plan.get("overlay_sha256") != basis.get("overlay_sha256")
        || plan.get("predecessor") != basis.get("predecessor")
        || plan.get("base") != basis.get("base")
        || plan.get("bootstrap") != Some(&pair)
        || plan.get("catalog") != pair.pointer("/probe/detail")
        || plan.get("planner_sha256") != pair.get("worker_sha256")
        || plan.get("force_runner_bootstrap") != Some(&Value::Bool(true))
        || plan.get("selection") != basis.get("selection")
        || result != read(&campaign.join("summary.json"))?
    {
        return Err(invalid("private campaign binding mismatch"));
    }
    super::execution::check_inventory(&campaign, &result)?;
    Ok((result, code))
}

#[cfg(feature = "cli")]
pub(super) fn resume(root: &RepositoryRoot) -> Result<(Value, u8)> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(super::LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)?;
    if bytes.len() as u64 > super::LIMIT {
        return Err(invalid("oversized bootstrap handoff"));
    }
    let record = critx_wire::parse_unique_json(&bytes).map_err(invalid)?;
    let basis = record
        .get("basis")
        .ok_or_else(|| invalid("missing bootstrap basis"))?;
    let request: super::VerifyRequest =
        serde_json::from_value(basis["selection"].clone()).map_err(invalid)?;
    let release = basis["release"]
        .as_bool()
        .ok_or_else(|| invalid("missing mode"))?;
    request.validate(release)?;
    if request.action != super::Action::Run {
        return Err(invalid("expected a campaign run"));
    }
    let state = root
        .state()
        .resolve(Path::new(super::STATE))
        .map_err(invalid)?;
    super::plan(root, &request, release, &state, Some(&record))
}

fn build_command(root: &RepositoryRoot, cmd: &mut Command) {
    cmd.current_dir(root.canonical_path())
        .args(["build", "--release", "--locked", "--offline"]);
    let config = "ci/cargo-siblings.toml";
    if root.canonical_path().join(config).is_file() {
        cmd.args(["--config", config]);
    }
    cmd.args([
        "-p",
        "critx-runners",
        "--bin",
        "critx-runners",
        "-p",
        "critx-workflow",
        "--bin",
        "critx-workflow",
        "--no-default-features",
        "--features",
        if cfg!(feature = "durable-release") {
            "critx-workflow/durable-release"
        } else {
            "critx-workflow/cli"
        },
    ]);
}

fn build(root: &RepositoryRoot, dir: &Path, target: &Path) -> Result<()> {
    let mut cmd = guarded(root, dir, Path::new("cargo"))?;
    build_command(root, &mut cmd);
    let status = cmd
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_BUILD_BUILD_DIR", target.join("build-dir"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(invalid)?;
    if !status.success() {
        return Err(invalid("private runner build failed"));
    }
    if cfg!(target_os = "linux") {
        guard::pair(dir, 0)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn bootstrap_uses_optional_sibling_config() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    let state = temp.path().join(super::STATE);
    let basis = json!({"workspace":"critx-workflow","snapshot":"stale"});
    let err = delegate(&root, &state, &basis)
        .err()
        .ok_or("accepted stale snapshot")?;
    assert!(err.to_string().contains("campaign snapshot drift"));
    let args = || {
        let mut cmd = Command::new("cargo");
        build_command(&root, &mut cmd);
        cmd.get_args()
            .map(std::ffi::OsStr::to_owned)
            .collect::<Vec<_>>()
    };
    let standalone = args();
    assert!(standalone.iter().any(|arg| arg == "--locked"));
    assert!(standalone.iter().any(|arg| arg == "--offline"));
    assert!(!standalone.iter().any(|arg| arg == "--config"));
    std::fs::create_dir(temp.path().join("ci"))?;
    std::fs::write(
        temp.path().join("ci/cargo-siblings.toml"),
        "[patch.crates-io]",
    )?;
    assert!(
        args()
            .windows(2)
            .any(|pair| pair == ["--config", "ci/cargo-siblings.toml"])
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn forced_bootstrap_replans_with_the_private_catalog()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use super::{STATE, VerifyRequest, catalog, plan, planner_pin};
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    let state = temp.path().join(STATE);
    let r = VerifyRequest::decode(
        br#"{"action":"run","suites":["workflow-cli"],"stages":["container-x64"]}"#,
    )?;
    let snapshot = super::snapshot::working(&root, &[])?.digest()?;
    let basis = json!({"snapshot":snapshot,"overlay_sha256":null,"base":null,"predecessor":null,
        "workspace":"workspace","selection":r,"release":false});
    let catalog = catalog::capabilities();
    let mut installed = catalog.clone();
    crate::repo_graph::put(
        &mut installed,
        "catalog_sha256",
        json!(sha256_hex(b"superseded catalog")),
    )?;
    let worker = planner_pin()?;
    let handoff = json!({"basis":basis,"bootstrap":{"probe":{"exit":0,"detail":catalog},
        "runner_sha256":sha256_hex(b"private runner"),"worker_sha256":worker}});
    assert!(agree(&handoff, &basis, &installed, &worker).is_err());
    let (result, code) = plan(&root, &r, false, &state, Some(&handoff))?;
    assert_eq!(code, 1, "container transport is unavailable");
    let (dir, campaign) = prior(&state, field(&result, "run_id")?)?;
    assert_eq!(
        campaign.get("force_runner_bootstrap"),
        Some(&Value::Bool(true))
    );
    assert_ne!(campaign.get("catalog"), Some(&installed));
    assert_eq!(campaign.get("catalog"), Some(&catalog));
    let cell = campaign.pointer("/cells/0").ok_or("missing private cell")?;
    let suite = catalog::suite("workflow-cli")?;
    assert_eq!(cell["roles"], json!(suite.stages));
    assert_eq!(
        cell["cell_id"],
        catalog::cell_id(&suite, field(cell, "target")?)
    );
    let job = dir.join("fixture");
    private(&job)?;
    record(&job, &campaign, cell)?;
    let mut mismatched = campaign;
    crate::repo_graph::put(&mut mismatched, "catalog", installed)?;
    assert!(
        check(
            &job,
            &mismatched,
            mismatched.pointer("/cells/0").ok_or("cell")?
        )
        .is_err()
    );
    Ok(())
}
