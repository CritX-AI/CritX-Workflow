//! An attempt is dispatched once. Inspection always starts from the retained role originals.
use super::{
    LIMIT, MEMORY, Path, RepositoryRoot, Result, SECONDS, STATE, Set, Value, bootstrap, catalog,
    digest, guard, invalid, json, prior, read, save, scan, sha256_hex, snapshot,
};
use crate::decisions::{Settlement, outcome};
use critx_runners::engine::{StageAttemptId, StageExecutor, StageReconciliation};
#[cfg(all(feature = "durable-release", unix))]
use critx_wire::canonical_json_bytes;
use critx_wire::{Bytes, Key, Limits};
use std::{
    fs,
    process::{Command, Stdio},
};

pub(super) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| invalid(format!("missing {k}")))
}
pub(super) fn current(root: &RepositoryRoot, plan: &Value) -> Result<()> {
    let overlay = root
        .state()
        .resolve(Path::new(crate::repo_graph::DEFAULT_OVERLAY_REL))
        .map_err(invalid)?;
    let pin = if overlay.try_exists().map_err(invalid)? {
        let raw =
            scan::read_bounded_regular(&overlay, crate::repo_graph::MAX_OVERLAY_BYTES, "overlay")?;
        Some(digest(
            &crate::repo_graph::GraphOverlay::decode(&raw, &Limits::default()).map_err(invalid)?,
        )?)
    } else {
        None
    };
    if plan["overlay_sha256"] != json!(pin)
        || plan
            .get("providers_sha256")
            .is_some_and(|pin| *pin != json!(super::providers(root.canonical_path())))
        || snapshot::working(root, &[])?.digest()?.as_str() != field(plan, "snapshot")?
    {
        return Err(invalid("campaign snapshot drift"));
    }
    Ok(())
}
fn local(cell: &Value, plan: &Value) -> bool {
    cell["target"] == catalog::HOST
        && cell["workspace"] == plan["workspace"]
        && cell["stage"]
            .as_str()
            .is_some_and(|s| !s.starts_with("container-"))
}
pub(super) fn private(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir).map_err(invalid)
}
fn report(folder: &Path, receipt: &critx_runners::engine::StageReceipt) -> Result<Vec<u8>> {
    let run = read(&folder.join(receipt.run.key.as_str()))?;
    let key = Key::parse(&format!("{}/report", field(&run, "id")?)).map_err(invalid)?;
    let bytes = scan::read_bounded_regular(&folder.join(key.as_str()), 64 << 20, "stage report")?;
    let pin = Bytes::of(key, &bytes);
    let outputs: Vec<Bytes> = serde_json::from_value(
        run.get("outputs")
            .cloned()
            .ok_or_else(|| invalid("missing role outputs"))?,
    )
    .map_err(invalid)?;
    if !outputs.iter().filter(|v| v.key == pin.key).eq([&pin]) {
        return Err(invalid("output pin mismatch"));
    }
    Ok(bytes)
}
fn population(discovery: &[u8], junit: &[u8], exit: u8) -> Result<(Set, Value)> {
    let exam =
        critx_runners::examine_nextest(discovery, junit, &Limits::default()).map_err(invalid)?;
    let list =
        critx_wire::parse_bounded_json(discovery, Limits::default().json).map_err(invalid)?;
    let mut ignored = Set::new();
    let mut observed = false;
    let mut seen = Set::new();
    for row in exam.obligations.iter().filter(|row| row.required) {
        if row.criterion == "test-member" && !seen.insert(row.target.clone()) {
            return Err(invalid("duplicate test member"));
        }
        match (row.criterion.as_str(), row.outcome, row.reason.as_str()) {
            ("test-member", critx_cert::Outcome::Pass, "observed_pass") => observed = true,
            (_, critx_cert::Outcome::Pass, _) => {}
            ("test-member", critx_cert::Outcome::Unknown, "ignored") => {
                let [suite, case]: [String; 2] =
                    serde_json::from_str(&row.target).map_err(invalid)?;
                let flag = list
                    .get("rust-suites")
                    .and_then(|s| s.get(&suite))
                    .and_then(|s| s.get("testcases"))
                    .and_then(|t| t.get(&case))
                    .and_then(|c| c.get("ignored"))
                    .and_then(Value::as_bool);
                if flag != Some(true) {
                    return Err(invalid("ignored result lacks discovery flag"));
                }
                ignored.insert(row.target.clone());
            }
            _ => return Err(invalid("unsettled CERT test population")),
        }
    }
    if !observed
        || !matches!(
            (exit, exam.complete(), ignored.is_empty()),
            (0, true, true) | (2, false, false)
        )
    {
        return Err(invalid("empty population or runner/CERT disagreement"));
    }
    Ok((ignored, serde_json::to_value(exam).map_err(invalid)?))
}
fn roles(
    root: &RepositoryRoot,
    plan: &Value,
    cell: &Value,
    job: &Path,
    scratch: Option<&Path>,
) -> Result<Value> {
    let suite = catalog::suite(field(cell, "suite")?).map_err(invalid)?;
    if !local(cell, plan)
        || cell["cell_id"] != catalog::cell_id(&suite, catalog::HOST)
        || cell["roles"] != json!(suite.stages)
        || plan["catalog"] != catalog::capabilities()
    {
        return Err(invalid(
            "installed runner or selection differs from campaign",
        ));
    }
    let intent = digest(&(field(plan, "run_id")?, cell))?;
    let out = job.join("attempts");
    let config = root.canonical_path().join("ci/cargo-siblings.toml");
    let mut options = critx_runners::RunOptions::new(root.canonical_path(), &out);
    if config.is_file() {
        options.cargo_config = Some(&config);
    }
    options.memory_bytes = Some(MEMORY << 20);
    options.deadline = std::time::Duration::from_secs(SECONDS);
    options.scratch = scratch;
    let executor = StageExecutor::new(options);
    let mut receipts = vec![];
    let mut discovery = None;
    let mut test = None;
    let mut order = suite.stages.clone();
    order.sort_by_key(|s| s == "test");
    for stage in order {
        let id = StageAttemptId {
            intent_sha256: intent.clone(),
            suite: suite.id.clone(),
            stage: stage.clone(),
            attempt: 1,
        };
        let receipt = match executor.reconcile_stage(&id).map_err(invalid)? {
            StageReconciliation::Recorded(receipt) => *receipt,
            StageReconciliation::NotStarted if scratch.is_some() => {
                executor.execute_once(&id).map_err(invalid)?
            }
            StageReconciliation::NotStarted => return Err(invalid("missing role")),
            StageReconciliation::HeldUnknown => return Err(invalid("held_unknown")),
        };
        if receipt.outcome != critx_protocol::Outcome::Completed
            || receipt.exit != 0 && !(stage == "test" && receipt.exit == 2)
        {
            return Err(invalid(format!("unmet role {stage}")));
        }
        let folder = executor.evidence_root(&id).map_err(invalid)?;
        match stage.as_str() {
            "discover" => discovery = Some(report(&folder, &receipt)?),
            "test" => {
                let check = read(&folder.join(receipt.examination.key.as_str()))?;
                let detail = check
                    .get("detail")
                    .ok_or_else(|| invalid("missing check detail"))?;
                if !detail["limitation"].is_null()
                    || !detail["error"].is_null()
                    || ["recorded_failing_tests", "unlisted_suites"]
                        .iter()
                        .any(|k| detail[k] != json!([]))
                    || detail["refusals"].as_array().is_some_and(|r| !r.is_empty())
                {
                    return Err(invalid("runner reported a failure, limitation or refusal"));
                }
                test = Some((report(&folder, &receipt)?, receipt.exit));
            }
            _ => {}
        }
        receipts.push(receipt);
    }
    let (ignored, exam) = match (discovery, test) {
        (Some(d), Some((t, exit))) => population(&d, &t, exit)?,
        (None, None) if !receipts.is_empty() => (Set::new(), Value::Null),
        _ => return Err(invalid("incomplete test pair")),
    };
    if scratch.is_some() {
        save(&job.join("examination.json"), &exam)?;
    } else if read(&job.join("examination.json"))? != exam {
        return Err(invalid("CERT examination changed"));
    }
    Ok(
        json!({"receipts":receipts,"examination_sha256":digest(&exam)?,"ignored_tests":ignored,"ignored_count":ignored.len()}),
    )
}

#[cfg(feature = "cli")]
pub(super) fn worker(root: &RepositoryRoot, run: &str, unit: &str) -> Result<()> {
    critx_wire::Sha256Hex::parse(unit).map_err(invalid)?;
    let state = root.state().canonical_path().join(STATE);
    let (dir, plan) = prior(&state, run)?;
    let cell = plan
        .get("cells")
        .and_then(Value::as_array)
        .and_then(|v| v.iter().find(|c| c["input_sha256"] == unit))
        .ok_or_else(|| invalid("unknown cell"))?;
    let job = dir.join(unit);
    if read(&job.join("dispatch.json"))? != *cell
        || job.join("exit.json").exists()
        || cfg!(target_os = "linux")
            && (!job.join("admission.json").is_file()
                || job.join("admission.json.completion.json").exists())
        || !local(cell, &plan)
    {
        return Err(invalid("missing active dispatch"));
    }
    current(root, &plan)?;
    if plan.get("force_runner_bootstrap") == Some(&Value::Bool(true)) {
        bootstrap::check(&job, &plan, cell)?;
        if super::planner_pin()? != field(&plan, "planner_sha256")? {
            return Err(invalid("worker does not match bootstrap"));
        }
    }
    let scratch = tempfile::tempdir().map_err(invalid)?;
    if plan.pointer("/selection/keep_build_cache") == Some(&Value::Bool(true)) {
        let build = state
            .join("build-cache")
            .join(field(cell, "stage")?)
            .join(field(&plan, "planner_sha256")?)
            .join("build-dir");
        private(&build)?;
        private(&scratch.path().join(".cargo"))?;
        fs::write(
            scratch.path().join(".cargo/config.toml"),
            format!("[build]\nbuild-dir = {}\n", json!(build)),
        )
        .map_err(invalid)?;
    }
    let result = roles(root, &plan, cell, &job, Some(scratch.path()))?;
    save(&job.join("receipts.json"), &result)
}

pub(super) fn guarded(root: &RepositoryRoot, job: &Path, program: &Path) -> Result<Command> {
    Ok(if cfg!(target_os = "linux") {
        let path = super::guard_path(root);
        if sha256_hex(&scan::read_bounded_regular(&path, 1 << 20, "guard")?).as_str()
            != super::GUARD
        {
            return Err(invalid("guard implementation differs"));
        }
        let mut cmd = Command::new("python3");
        cmd.arg(path)
            .args([
                "--memory-mib",
                &MEMORY.to_string(),
                "--seconds",
                &SECONDS.to_string(),
                "--wait-seconds",
                "1800",
                "--admission-receipt",
            ])
            .arg(job.join("admission.json"))
            .arg("--")
            .arg(program);
        cmd
    } else {
        Command::new(program)
    })
}

fn dispatch(root: &RepositoryRoot, dir: &Path, plan: &Value, cell: &Value) -> Result<()> {
    let unit = field(cell, "input_sha256")?;
    let job = dir.join(unit);
    if job.try_exists().map_err(invalid)? {
        return Err(invalid("held_unknown"));
    }
    let host = std::env::current_exe().map_err(invalid)?;
    let cli = host.with_file_name(if cfg!(windows) {
        "critx-workflow.exe"
    } else {
        "critx-workflow"
    });
    if !cli.is_file() {
        return Err(invalid("installed Workflow worker unavailable"));
    }
    let mut command = guarded(root, &job, &cli)?;
    current(root, plan)?;
    private(&job)?;
    save(&job.join("dispatch.json"), cell)?;
    if plan["force_runner_bootstrap"] == true {
        bootstrap::record(&job, plan, cell)?;
    }
    let log = fs::File::create(job.join("worker.log")).map_err(invalid)?;
    command.env_remove("CRITX_OVERLAY_DIR");
    if root.is_overlay() {
        command.arg("--overlay").arg(root.state().canonical_path());
    }
    let status = command
        .current_dir(root.canonical_path())
        .args(["verify", "worker", field(plan, "run_id")?, unit])
        .env("CARGO_NET_OFFLINE", "true")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().map_err(invalid)?))
        .stderr(Stdio::from(log))
        .status()
        .map_err(invalid)?;
    let code = status.code().ok_or_else(|| invalid("held_unknown"))?;
    save(&job.join("exit.json"), &code)
}

fn reconcile(root: &RepositoryRoot, dir: &Path, plan: &Value, cell: &Value) -> Result<Value> {
    let job = dir.join(field(cell, "input_sha256")?);
    if read(&job.join("dispatch.json"))? != *cell {
        return Err(invalid("cell dispatch binding changed"));
    }
    let exit = read(&job.join("exit.json"))?;
    if exit != 0 {
        return Err(invalid("worker failed"));
    }
    if cfg!(target_os = "linux") {
        guard::pair(&job, 0)?;
    }
    if plan["force_runner_bootstrap"] == true {
        bootstrap::check(&job, plan, cell)?;
    }
    let result = roles(root, plan, cell, &job, None)?;
    let recorded = read(&job.join("receipts.json"))?;
    if !(Settlement {
        same_inputs: result == recorded,
        guarded: true,
        roles_passed: true,
        observed_pass: true,
        all_accounted: true,
    })
    .reusable()
    {
        return Err(invalid("receipt changed"));
    }
    Ok(result)
}

fn inventory(dir: &Path) -> Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let mut entries = vec![];
    let mut paths = vec![dir.to_owned()];
    let mut total = 0;
    while let Some(folder) = paths.pop() {
        for entry in fs::read_dir(folder).map_err(invalid)? {
            let entry = entry.map_err(invalid)?;
            let path = entry.path();
            let kind = entry.file_type().map_err(invalid)?;
            let relative = path
                .strip_prefix(dir)
                .map_err(invalid)?
                .to_str()
                .ok_or_else(|| invalid("non-UTF8 receipt"))?
                .replace('\\', "/");
            if matches!(relative.as_str(), "sealed" | "summary.json") {
                continue;
            }
            if kind.is_dir() {
                paths.push(path);
                continue;
            }
            let key = Key::parse(&relative).map_err(invalid)?;
            if !kind.is_file() || entries.len() >= 100_000 {
                return Err(invalid("unexpected receipt entry"));
            }
            let len = entry.metadata().map_err(invalid)?.len();
            if len > 256 << 20 || total + len > 4_u64 << 30 {
                return Err(invalid("campaign exceeds inventory limits"));
            }
            total += len;
            let mut h = Sha256::new();
            if std::io::copy(&mut fs::File::open(&path).map_err(invalid)?, &mut h)
                .map_err(invalid)?
                != len
            {
                return Err(invalid("receipt length changed"));
            }
            entries.push(Bytes {
                key,
                sha256: critx_wire::Sha256Hex::parse(&format!("{:x}", h.finalize()))
                    .map_err(invalid)?,
                byte_len: len,
            });
        }
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    critx_wire::inventory_bytes(&entries, &Limits::default()).map_err(invalid)
}

pub(super) fn check_inventory(dir: &Path, summary: &Value) -> Result<()> {
    let raw = scan::read_bounded_regular(&dir.join("sealed/inventory.json"), LIMIT, "inventory")?;
    if summary["inventory_sha256"] != json!(sha256_hex(&raw)) || inventory(dir)? != raw {
        return Err(invalid("campaign inventory changed"));
    }
    let mut outcome = summary.clone();
    outcome
        .as_object_mut()
        .ok_or_else(|| invalid("invalid summary"))?
        .remove("inventory_sha256");
    if outcome != read(&dir.join("outcome.json"))? {
        return Err(invalid("summary differs from sealed outcome"));
    }
    Ok(())
}

#[cfg(all(feature = "durable-release", unix))]
fn mission(cell: &Value, plan: &Value) -> Result<Value> {
    use critx_duroxide::engineering::{MissionIntent, MissionStep, Stage};
    use critx_wire::Digest;
    let suite = catalog::suite(field(cell, "suite")?).map_err(invalid)?;
    let pin = plan
        .get("providers_sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("mission requires a complete Cargo provider inventory"))?;
    let providers = critx_wire::Sha256Hex::parse(pin).map_err(invalid)?;
    let source = super::mission_source(field(plan, "snapshot")?, &providers);
    let mut stages = std::collections::BTreeMap::new();
    for role in &suite.stages {
        let mut needs = if role == "test" {
            suite
                .stages
                .iter()
                .filter(|s| *s != role)
                .cloned()
                .collect()
        } else {
            Set::new()
        };
        if let Some(members) = catalog::tool(role).map_err(invalid)?.members {
            let (producer, _) = members
                .split_once('/')
                .ok_or_else(|| invalid("missing producer"))?;
            if !suite.stages.iter().any(|r| r == producer) {
                return Err(invalid("unknown mission producer"));
            }
            needs.insert(producer.to_owned());
        }
        stages.insert(
            role.clone(),
            Stage {
                suite: suite.id.clone(),
                target: field(cell, "target")?.into(),
                source: source.clone(),
                needs,
            },
        );
    }
    let intent = MissionIntent {
        capture: Digest::from_bytes(field(plan, "run_id")?.as_bytes()),
        projection: Digest::from_bytes(&canonical_json_bytes(cell).map_err(invalid)?),
        worktree: source,
        steps: vec![MissionStep::VerifyCampaign(stages)],
        parent_checkpoint: None,
    };
    if canonical_json_bytes(&intent).map_err(invalid)?.len() > 256 << 10 {
        return Err(invalid("durable mission too large"));
    }
    serde_json::to_value(intent).map_err(invalid)
}

pub(super) fn recover(
    root: &RepositoryRoot,
    source: &Path,
    parent: &Value,
    cell: &Value,
    summary: &Value,
) -> Result<Option<Value>> {
    let Some(old) = parent["cells"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["key"] == cell["key"]))
    else {
        return Ok(None);
    };
    let unit = field(old, "input_sha256")?;
    critx_wire::Sha256Hex::parse(unit).map_err(invalid)?;
    let job = source.join(unit);
    if job.is_dir() {
        let exit = read(&job.join("exit.json"))
            .ok()
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok());
        if exit.is_none_or(|code| cfg!(target_os = "linux") && guard::pair(&job, code).is_err()) {
            return Err(invalid("held_unknown"));
        }
    }
    if cell.get("providers_sha256").is_none_or(Value::is_null) {
        return Ok(None);
    }
    if old == cell && !job.is_dir() {
        // Reuse rows always name the producing run. Reopen that run directly,
        // never follow a chain of claims from intermediate summaries.
        let Some(row) = summary["reused"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["key"] == cell["key"]))
        else {
            return Ok(None);
        };
        let original = field(row, "source_run")?;
        critx_wire::Sha256Hex::parse(original).map_err(invalid)?;
        let journal = source.parent().ok_or_else(|| invalid("missing journal"))?;
        let (dir, plan) = prior(journal, original)?;
        let outcome = read(&dir.join("summary.json"))?;
        check_inventory(&dir, &outcome)?;
        let result = reconcile(root, &dir, &plan, cell)?;
        if field(&outcome, "run_id")? != original
            || plan.get("incremental") != Some(&Value::Bool(true))
            || plan
                .get("cells")
                .and_then(Value::as_array)
                .is_none_or(|cells| !cells.contains(cell))
            || row["input_sha256"] != cell["input_sha256"]
            || row.get("inventory_sha256") != outcome.get("inventory_sha256")
            || row["receipt_sha256"] != json!(digest(&result)?)
            || row.get("ignored_tests") != result.get("ignored_tests")
        {
            return Err(invalid("original reuse binding changed"));
        }
        return Ok(Some(row.clone()));
    }
    if old != cell || !job.is_dir() {
        return Ok(None);
    }
    let result = reconcile(root, source, parent, cell)?;
    Ok(Some(
        json!({"key":cell["key"],"source_run":parent["run_id"],"inventory_sha256":summary["inventory_sha256"],
        "input_sha256":cell["input_sha256"],"receipt_sha256":digest(&result)?,"ignored_tests":result.get("ignored_tests")}),
    ))
}

fn predecessor(dir: &Path, plan: &Value) -> Result<Value> {
    let path = dir.join("summary.json");
    // Without a published summary only the producing attempts are candidates.
    // Never use a broken seal as evidence of an interrupted run.
    if !path.try_exists().map_err(invalid)? && !dir.join("sealed").try_exists().map_err(invalid)? {
        return Ok(Value::Null);
    }
    let summary = read(&path)?;
    if field(&summary, "run_id")? != field(plan, "run_id")? {
        return Err(invalid("predecessor summary binding mismatch"));
    }
    check_inventory(dir, &summary)?;
    Ok(summary)
}

fn report_ignored(rows: &mut Vec<Value>, key: &str, result: &Value) {
    if let Some(ids) = result["ignored_tests"].as_array().filter(|v| !v.is_empty()) {
        rows.push(json!({"key":key,"ids":ids,"count":ids.len()}));
    }
}

pub(super) fn run(root: &RepositoryRoot, journal: &Path, plan: &Value) -> Result<(Value, u8)> {
    run_with(root, journal, plan, recover, dispatch)
}

fn run_with(
    root: &RepositoryRoot,
    journal: &Path,
    plan: &Value,
    reuse: impl Fn(&RepositoryRoot, &Path, &Value, &Value, &Value) -> Result<Option<Value>>,
    mut launch: impl FnMut(&RepositoryRoot, &Path, &Value, &Value) -> Result<()>,
) -> Result<(Value, u8)> {
    let mut pending = vec![];
    let mut executed = vec![];
    let mut reused = vec![];
    let mut diagnostics = vec![];
    let mut ignored = vec![];
    let mut stages = serde_json::Map::new();
    let parent = if let Some(source) = plan.pointer("/predecessor/id").and_then(Value::as_str) {
        let (p, v) = prior(journal, source)?;
        if field(&v, "mode")? != field(plan, "mode")?
            || v.get("incremental") != Some(&Value::Bool(true))
            || plan.get("incremental") != Some(&Value::Bool(true))
        {
            return Err(invalid("resume requires the same incremental mode"));
        }
        let summary = predecessor(&p, &v)?;
        Some((p, v, summary))
    } else {
        None
    };
    let (campaign, id, dir) = publish_plan(journal, plan)?;
    let plan = &campaign;
    for cell in plan["cells"]
        .as_array()
        .ok_or_else(|| invalid("missing cells"))?
    {
        let key = field(cell, "key")?;
        let stage = field(cell, "stage")?;
        let unit = field(cell, "input_sha256")?;
        let mut reason = None;
        if let Some((source, v, summary)) = &parent {
            match reuse(root, source, v, cell, summary) {
                Ok(Some(row)) => {
                    report_ignored(&mut ignored, key, &row);
                    reused.push(row);
                    stages.entry(stage).or_insert(json!("reused"));
                    continue;
                }
                Err(e) if e.message == "held_unknown" => reason = Some(e.message),
                Err(e) => diagnostics.push(json!({"key":key,"reason":e.message})),
                _ => {}
            }
        }
        if !local(cell, plan) {
            reason = Some("platform or workspace transport unavailable".to_owned());
        }
        if plan.pointer("/selection/durable") == Some(&Value::Bool(true)) {
            #[cfg(all(feature = "durable-release", unix))]
            save(
                &dir.join(format!("{unit}-mission.json")),
                &mission(cell, plan)?,
            )?;
            reason = Some("durable registry not enrolled".into());
        }
        if reason.is_none() {
            match launch(root, &dir, plan, cell).and_then(|()| reconcile(root, &dir, plan, cell)) {
                Ok(result) => {
                    report_ignored(&mut ignored, key, &result);
                    executed.push(
                        json!({"key":key,"input_sha256":unit,"receipt_sha256":digest(&result)?}),
                    );
                    stages.entry(stage).or_insert(json!("executed"));
                    continue;
                }
                Err(e) => reason = Some(e.message),
            }
        }
        stages.insert(stage.into(), json!("pending"));
        pending.push(json!({"key":key,"reason":reason}));
    }
    let gates = &plan["gates"];
    let stable = current(root, plan).is_ok();
    if !stable {
        diagnostics.push(json!("snapshot drift at publication"));
    }
    let empty = plan["no_changes"] == true;
    let complete = stable
        && pending.is_empty()
        && gates == &json!([])
        && (!executed.is_empty() || !reused.is_empty());
    let (result, release_authorized, domain_acceptance) =
        outcome(plan["incremental"] == true, complete);
    let mut summary = json!({"run_id":id,"snapshot":plan["snapshot"],"mode":plan["mode"],"incremental":plan["incremental"],"result":result,
        "predecessor":plan["predecessor"],"release_authorized":release_authorized,"domain_acceptance":domain_acceptance,
        "executed":executed,"reused":reused,"pending":pending,"pending_gates":gates,"omitted":plan["omitted"],"omitted_gates":plan["omitted_gates"],
        "diagnostics":diagnostics,"ignored_tests":ignored,"stages":stages,
        "force_runner_bootstrap":plan["force_runner_bootstrap"]});
    if empty && stable {
        crate::repo_graph::put(&mut summary, "result", json!("no_changes"))?;
    }
    seal(journal, &dir, &mut summary)?;
    Ok((summary, u8::from(!(complete || empty && stable))))
}

fn publish_plan(
    journal: &Path,
    plan: &Value,
) -> Result<(Value, critx_wire::Sha256Hex, std::path::PathBuf)> {
    private(journal)?;
    let mut campaign = plan.clone();
    let scratch = tempfile::tempdir_in(journal).map_err(invalid)?;
    campaign
        .as_object_mut()
        .ok_or_else(|| invalid("invalid campaign"))?
        .remove("run_id");
    crate::repo_graph::put(
        &mut campaign,
        "attempt",
        json!(sha256_hex(scratch.path().as_os_str().as_encoded_bytes())),
    )?;
    let id = digest(&campaign)?;
    crate::repo_graph::put(&mut campaign, "run_id", json!(id))?;
    let plan = &campaign;
    let dir = journal.join(id.as_str());
    save(&scratch.path().join("campaign.json"), plan)?;
    fs::rename(scratch.path(), &dir).map_err(invalid)?;
    save(&journal.join("latest.json"), &id)?;
    Ok((campaign, id, dir))
}

fn seal(journal: &Path, dir: &Path, summary: &mut Value) -> Result<()> {
    save(&dir.join("outcome.json"), summary)?;
    let inventory = inventory(dir)?;
    let staging = tempfile::tempdir_in(journal).map_err(invalid)?;
    fs::write(staging.path().join("inventory.json"), &inventory).map_err(invalid)?;
    fs::rename(staging.path(), dir.join("sealed")).map_err(invalid)?;
    crate::repo_graph::put(summary, "inventory_sha256", json!(sha256_hex(&inventory)))?;
    save(&dir.join("summary.json"), summary)
}

#[cfg(test)]
mod tests {
    use super::{check_inventory, population, seal};
    use serde_json::json;
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_observed_pass_and_discovered_ignore_can_explain_exit_two() -> TestResult {
        let xml=br#"<testsuites tests="1" failures="0"><testsuite name="A" tests="1" failures="0"><testcase classname="A" name="t"></testcase></testsuite></testsuites>"#;
        let member = json!({"ignored":false,"kind":"test","filter-match":{"status":"matches"}});
        let discovery = |cases| {
            serde_json::to_vec(
                &json!({"rust-suites":{"A":{"status":"listed","binary-id":"A","testcases":cases}}}),
            )
        };
        let list = discovery(json!({"t":member}))?;
        assert!(population(&list, xml, 0)?.0.is_empty());
        assert!(population(&list, xml, 2).is_err());
        let missing = discovery(json!({"t":member,"absent":member}))?;
        assert!(population(&missing, xml, 2).is_err());
        for flag in [true, false] {
            let list = discovery(
                json!({"t":member,"ignored":{"ignored":flag,"kind":"test","filter-match":{"status":"mismatch","reason":"ignored"}}}),
            )?;
            assert!(population(&list, xml, 0).is_err());
            if flag {
                assert!(population(&list, xml, 2)?.0.contains(r#"["A","ignored"]"#));
            } else {
                assert!(population(&list, xml, 2).is_err());
            }
        }
        let list = discovery(json!({"ignored":{"ignored":true}}))?;
        assert!(population(&list, br#"<testsuites tests="0"></testsuites>"#, 2).is_err());
        Ok(())
    }

    #[test]
    fn modified_summary_and_extra_original_withhold_reuse() -> TestResult {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("attempt");
        std::fs::create_dir(&dir)?;
        let mut summary = json!({"result":"incomplete"});
        seal(temp.path(), &dir, &mut summary)?;
        check_inventory(&dir, &summary)?;
        let mut altered = summary.clone();
        crate::repo_graph::put(&mut altered, "result", json!("release_passed"))?;
        assert!(check_inventory(&dir, &altered).is_err());
        std::fs::write(dir.join("unexpected"), "")?;
        assert!(check_inventory(&dir, &summary).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::{
        Path, RepositoryRoot, Result, Value, catalog, field, guard, json, private, publish_plan,
        roles, run_with, save, sha256_hex, snapshot,
    };
    type Test = std::result::Result<(), Box<dyn std::error::Error>>;

    fn attempt(root: &RepositoryRoot, dir: &Path, plan: &Value, cell: &Value) -> Result<()> {
        let job = dir.join(field(cell, "input_sha256")?);
        private(&job)?;
        save(&job.join("dispatch.json"), cell)?;
        let tmp = tempfile::tempdir().map_err(super::invalid)?;
        let result = roles(root, plan, cell, &job, Some(tmp.path()))?;
        save(&job.join("receipts.json"), &result)?;
        guard::fixture(&job, 0, "inactive").map_err(super::invalid)?;
        save(&job.join("exit.json"), &0)
    }

    #[test]
    fn interrupted_run_reuses_only_completed_attempts() -> Test {
        let tmp = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(tmp.path())?;
        std::fs::write(tmp.path().join("subject.json"), b"{}")?;
        // Keep the canonical Windows prefix through the nested attempt IDs.
        let journal = root.state().resolve(Path::new(super::STATE))?;
        let cell = |name: &str| -> Result<_> {
            let suite = catalog::suite(name).map_err(super::invalid)?;
            super::super::Identity {
                providers: super::super::providers(root.canonical_path()).as_ref(),
                release: false,
                bootstrap: false,
                planner: "fixture",
                catalog: &catalog::capabilities(),
                overlay: None,
            }
            .cell(
                &suite,
                "local",
                catalog::HOST,
                &snapshot::working(&root, &[])?.digest()?,
                1,
            )
        };
        let finished = cell("json-keys")?;
        let unstarted = cell("json-syntax")?;
        let mut plan = json!({"mode":"incremental","incremental":true,"workspace":".","catalog":catalog::capabilities(),
            "snapshot":snapshot::working(&root,&[])?.digest()?,"gates":[],"cells":[finished,unstarted]});
        let (old, id, dir) = publish_plan(&journal, &plan)?;
        attempt(&root, &dir, &old, &finished)?;
        crate::repo_graph::put(&mut plan, "predecessor", json!({"id":id}))?;
        let mut launched = vec![];
        let (result, code) = run_with(
            &root,
            &journal,
            &plan,
            super::recover,
            |root, dir, plan, cell| {
                launched.push(cell.clone());
                attempt(root, dir, plan, cell)
            },
        )?;
        assert_eq!(code, 0, "{result}");
        assert_eq!(launched, [unstarted]);
        assert_eq!(
            result.pointer("/reused/0/key"),
            Some(&json!("local/json-keys"))
        );
        assert_eq!(
            result.pointer("/executed/0/key"),
            Some(&json!("local/json-syntax"))
        );
        assert!(!dir.join("summary.json").exists());
        let job = dir.join(field(&finished, "input_sha256")?);
        std::fs::remove_file(job.join("exit.json"))?;
        let (held, code) = run_with(&root, &journal, &plan, super::recover, attempt)?;
        assert_eq!(code, 1);
        assert_eq!(
            held.pointer("/pending/0/reason"),
            Some(&json!("held_unknown"))
        );
        Ok(())
    }

    #[test]
    fn changed_external_provider_withholds_reuse_for_the_same_workspace() -> Test {
        use std::fs;
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("consumer");
        let provider = temp.path().join("provider");
        fs::create_dir_all(dir.join("ci"))?;
        fs::create_dir_all(provider.join("src"))?;
        fs::write(dir.join("subject.json"), "{}")?;
        fs::write(dir.join("Cargo.lock"), "version = 4\n")?;
        fs::write(
            dir.join("ci/cargo-siblings.toml"),
            "[patch.crates-io]\nprovider = { path = '../provider' }\n",
        )?;
        fs::write(
            provider.join("Cargo.toml"),
            "[package]\nname='provider'\nversion='1.0.0'\n",
        )?;
        let source = provider.join("src/lib.rs");
        fs::write(&source, "pub fn first() {}")?;
        let root = RepositoryRoot::open_absolute(&dir)?;
        let journal = root.state().resolve(Path::new(super::STATE))?;
        let snapshot = snapshot::working(&root, &[])?.digest()?;
        let cell = || -> Result<_> {
            let suite = catalog::suite("json-keys").map_err(super::invalid)?;
            super::super::Identity {
                providers: super::super::providers(root.canonical_path()).as_ref(),
                release: false,
                bootstrap: false,
                planner: "fixture",
                catalog: &catalog::capabilities(),
                overlay: None,
            }
            .cell(&suite, "local", catalog::HOST, &snapshot, 1)
        };
        let original = cell()?;
        let plan = json!({"mode":"incremental","incremental":true,"workspace":".","catalog":catalog::capabilities(),
            "snapshot":snapshot,"gates":[],"cells":[original]});
        let (old, _, campaign) = publish_plan(&journal, &plan)?;
        attempt(&root, &campaign, &old, &original)?;
        let reuse = || super::recover(&root, &campaign, &old, &cell()?, &Value::Null);
        assert!(reuse()?.is_some());
        fs::write(&source, "pub fn second() {}")?;
        assert_eq!(snapshot::working(&root, &[])?.digest()?, snapshot);
        assert_ne!(cell()?.get("input_sha256"), original.get("input_sha256"));
        assert!(reuse()?.is_none());
        Ok(())
    }

    #[test]
    fn reused_row_reports_ignored_test_ids_and_count() -> Test {
        let tmp = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(tmp.path())?;
        let journal = root.state().resolve(Path::new(super::STATE))?;
        let mut plan = json!({"mode":"incremental","incremental":true,"gates":[],
            "snapshot":snapshot::working(&root,&[])?.digest()?,
            "cells":[{"key":"stage/suite","stage":"stage","input_sha256":sha256_hex(b"suite")}]});
        let (_, id, _) = publish_plan(&journal, &plan)?;
        crate::repo_graph::put(&mut plan, "predecessor", json!({"id":id}))?;
        let ids = json!([r#"["A","ignored"]"#]);
        let row = json!({"key":"stage/suite","ignored_tests":ids});
        let (summary, code) = run_with(
            &root,
            &journal,
            &plan,
            |_, _, _, _, _| Ok(Some(row.clone())),
            attempt,
        )?;
        assert_eq!(code, 0);
        assert_eq!(summary.pointer("/reused/0"), Some(&row));
        assert_eq!(
            summary.get("ignored_tests"),
            Some(&json!([{"key":"stage/suite","ids":ids,"count":1}]))
        );
        Ok(())
    }
}
