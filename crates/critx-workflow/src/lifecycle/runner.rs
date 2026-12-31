//! The installed runner owns admission, launch, retry and evidence collection.
use super::{
    Bodies, RepositoryRoot, Result, Selection, Store, WorkHandle, bind, fresh, git, input_key,
    journal, located, open, parse, plan, same_lock_policy, selected, store,
};
#[cfg(test)]
use super::{Work, prepare_checkouts};
use critx_protocol as protocol;
use critx_runners::{Basis, RunOptions};
use critx_wire::{Bytes, Key, Limits, RecordRef, canonical_json_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
#[cfg(test)]
mod tests;

struct Publisher<'a, 'w> {
    work: &'a WorkHandle<'w>,
    heads: BTreeMap<String, String>,
    appended: RefCell<Vec<RecordRef>>,
}
impl std::fmt::Debug for Publisher<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Publisher").field(&self.work.0.work).finish()
    }
}
impl critx_runners::StageSink for Publisher<'_, '_> {
    fn stage(
        &self,
        dir: &Path,
        name: &str,
        run: &protocol::Run,
        checked: &critx_runners::Report,
    ) -> critx_runners::Result<()> {
        self.publish(dir, name, run, checked)
            .map_err(|e| critx_runners::Error::Input(format!("{} at {name}: {e}", run.activity)))
    }
}
impl Publisher<'_, '_> {
    fn publish(
        &self,
        dir: &Path,
        name: &str,
        run: &protocol::Run,
        checked: &critx_runners::Report,
    ) -> Result<()> {
        let evidence = RepositoryRoot::open_absolute(dir)?;
        let get = |k: &Key| store::regular(&evidence, k);
        let manifest = get(&run.inputs.key)?;
        if bind(
            run.inputs.key.clone(),
            &manifest,
            critx_wire::INVENTORY_FORMAT,
        ) != run.inputs
        {
            return Err("attempt inventory differs".into());
        }
        let read_bound = |b: &Bytes| -> Result<_> {
            let data = get(&b.key)?;
            if Bytes::of(b.key.clone(), &data) != *b {
                return Err(located(b.key.as_str(), "", "stage binding differs"));
            }
            Ok((b.key.clone(), data))
        };
        let inputs = critx_wire::read_inventory(&manifest, &Limits::default())?
            .iter()
            .map(read_bound)
            .collect::<Result<Bodies>>()?;
        let mut attempt = run
            .outputs
            .iter()
            .map(read_bound)
            .collect::<Result<Bodies>>()?;
        let source = get(&input_key(name)?)?;
        if source != protocol::encode(&protocol::Record::Run(Box::new(run.clone())))? {
            return Err("runner stage changed".into());
        }
        let key = self.work.0.key(&format!("runner/{name}"))?;
        let mut local = run.clone();
        let native = local.native.get_or_insert_with(Vec::new);
        retain_producers(&evidence, native, &mut attempt)?;
        native.push(bind(key.clone(), &source, protocol::Run::FORMAT));
        if let Some(value) = checked.detail.get("examination") {
            let exam: critx_cert::Examination = serde_json::from_value(value.clone())?;
            if !exam
                .subjects
                .contains(&Bytes::of(input_key(name)?, &source))
            {
                return Err("stage examination does not cite the original run".into());
            }
            let bytes = exam.canonical_bytes()?;
            let exam_key = self
                .work
                .0
                .key(&format!("runner/{}-examination.json", run.id))?;
            native.push(bind(exam_key.clone(), &bytes, critx_cert::FORMAT));
            attempt.insert(exam_key, bytes);
        }
        local.inputs = self.work.0.view(&inputs)?;
        if run.observed_commits.as_ref() != Some(&self.heads) {
            return Err("stage checkout observation differs".into());
        }
        attempt.insert(key, source);
        let rr = self.work.append_run(local, attempt, inputs)?;
        if checked.exit == 0 && checked.detail.get("examination").is_some() {
            let name = format!("examined-stages/{}.json", rr.sha256);
            let data = canonical_json_bytes(&rr)?;
            self.work
                .1
                .ok_or("runner journal missing")?
                .put_immutable(&name, &data)?;
            journal::local(&self.work.0)?.put_immutable(&name, &data)?;
        }
        let journal = self.work.1.ok_or("runner journal missing")?;
        journal.put_immutable(
            &format!("runner-stages/{}.json", rr.sha256),
            &canonical_json_bytes(&rr)?,
        )?;
        journal::local(&self.work.0)?.put_immutable(
            &format!("runner-stages/{}.json", rr.sha256),
            &canonical_json_bytes(&rr)?,
        )?;
        self.appended.borrow_mut().push(rr);
        Ok(())
    }
}
fn retain_producers(
    dir: &RepositoryRoot,
    native: &[RecordRef],
    attempt: &mut Bodies,
) -> Result<()> {
    for producer in native {
        let bytes = store::regular(dir, &producer.key)?;
        if bind(producer.key.clone(), &bytes, protocol::Run::FORMAT) != *producer {
            return Err("discovery run binding differs".into());
        }
        let protocol::Record::Run(source) =
            protocol::decode(protocol::Run::FORMAT, &bytes, &Limits::default())?
        else {
            return Err("expected discovery run".into());
        };
        let inventory = store::regular(dir, &source.inputs.key)?;
        if bind(
            source.inputs.key.clone(),
            &inventory,
            critx_wire::INVENTORY_FORMAT,
        ) != source.inputs
        {
            return Err("discovery inventory differs".into());
        }
        attempt.insert(source.inputs.key.clone(), inventory);
        attempt.insert(producer.key.clone(), bytes);
    }
    Ok(())
}
fn runtime_directory(runtime: &Path, workspace: &Path) -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    let guidance = r#"set $env:XDG_RUNTIME_DIR = Join-Path $env:LOCALAPPDATA 'runner-temp' to an existing private directory outside the workspace"#;
    #[cfg(not(windows))]
    let guidance = "set XDG_RUNTIME_DIR to a directory outside the home and workspace, e.g. /tmp";
    let runtime = runtime.canonicalize().map_err(|e| {
        format!(
            "runtime directory {}: {e}; {guidance}",
            git::display_path(runtime)
        )
    })?;
    if !runtime.is_dir() {
        return Err(format!(
            "{} is not a directory; {guidance}",
            git::display_path(&runtime)
        )
        .into());
    }
    if runtime.starts_with(workspace) {
        return Err(format!("temporary directory lies inside the workspace: select a narrower workspace or {guidance}").into());
    }
    #[cfg(not(windows))]
    if std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .and_then(|p| std::fs::canonicalize(p).ok())
        .is_some_and(|home| runtime.starts_with(home))
    {
        return Err(guidance.into());
    }
    Ok(runtime)
}

#[cfg(windows)]
#[test]
fn runtime_refusal_names_the_path_or_workspace_and_powershell_remedy() {
    let d = tempfile::tempdir().unwrap();
    let workspace = d.path().canonicalize().unwrap();
    let missing = runtime_directory(&workspace.join("missing-scratch"), &workspace)
        .unwrap_err()
        .to_string();
    assert!(
        missing.contains("missing-scratch") && missing.contains("$env:XDG_RUNTIME_DIR ="),
        "{missing}"
    );
    let inside = runtime_directory(&workspace, &workspace)
        .unwrap_err()
        .to_string();
    assert!(
        inside.contains("inside the workspace") && inside.contains("select a narrower workspace"),
        "{inside}"
    );
}

fn dispatch(options: &RunOptions<'_>) -> Result<critx_runners::Report> {
    // A private launch directory, never the evidence tree or the shared temp root itself.
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let scratch = tempfile::Builder::new()
        .prefix("critx-workflow-")
        .tempdir_in(runtime_directory(&runtime, options.workspace)?)?;
    let mut options = options.clone();
    options.scratch = Some(scratch.path());
    // Workflow chooses this directory itself; a remedy names no option it does not offer.
    options.scratch_option = None;
    #[cfg(test)]
    {
        options.launch = tests::launcher();
    }
    Ok(critx_runners::run_selected(&options)?)
}

fn write_basis_file(dir: &Path, key: &Key, bytes: &[u8]) -> Result<()> {
    key.check_destination()?;
    let path = dir.join(key.as_str());
    std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

fn materialize(dir: &Path, bodies: Bodies) -> Result<()> {
    for (key, bytes) in bodies {
        write_basis_file(dir, &key, &bytes)?;
    }
    Ok(())
}

// A bare run has no frozen input view. Resolve each key through the overlay and
// give the runner one context root while it still executes against the subject.
fn bare_overlay_basis(root: &RepositoryRoot, dir: &Path) -> Result<tempfile::TempDir> {
    const CONFIG: &str = ".critx/workflow.json";
    let snapshot = tempfile::tempdir_in(dir)?;
    let limits = Limits::default();
    let mut left = limits.artifacts.max_total_bytes;
    let mut files_left = limits.artifacts.max_files;
    let mut stage = |name: &str, max: u64| -> Result<Option<Vec<u8>>> {
        let key = input_key(name)?;
        files_left = files_left
            .checked_sub(1)
            .ok_or_else(|| located(name, "", "max_files exceeded"))?;
        let bound = usize::try_from(max.min(left).min(limits.artifacts.max_file_bytes))?;
        let bytes = match crate::workspace::read_regular(root, Path::new(name), bound) {
            Ok((_, bytes)) => bytes,
            Err(e) if e.is_missing_artifact() => return Ok(None),
            Err(e) => return Err(located(name, "", e)),
        };
        left = left
            .checked_sub(u64::try_from(bytes.len())?)
            .ok_or("max_total_bytes exceeded")?;
        write_basis_file(snapshot.path(), &key, &bytes)?;
        Ok(Some(bytes))
    };
    stage("critx-guidelines.lock", limits.artifacts.max_file_bytes)?;
    let json_limit = u64::try_from(limits.json.max_bytes)?;
    let Some(bytes) = stage(CONFIG, json_limit)? else {
        return Ok(snapshot);
    };
    // The runner owns configuration validation, defaults and built-in profiles.
    let config = parse(&bytes).map_err(|e| located(CONFIG, "", e))?;
    let Some((name, version)) = config
        .get("profile")
        .and_then(Value::as_str)
        .and_then(|s| s.split_once('@'))
    else {
        return Ok(snapshot);
    };
    let builtin = |key: &str| protocol::BUILTIN_PROFILES.iter().any(|(k, _)| *k == key);
    if builtin(&format!(".critx/installed/profiles/{name}/{version}.json")) {
        return Ok(snapshot);
    }
    let mut key = input_key(&format!(".critx/profiles/{name}/{version}.json"))?;
    let mut seen = BTreeSet::new();
    let mut owners = BTreeSet::new();
    while !builtin(key.as_str()) {
        // Match the work selector's 64-profile bound without walking unrelated files.
        if seen.len() >= 64 || !seen.insert(key.clone()) {
            return Err(located(
                key.as_str(),
                "/extends",
                "profile chain too deep or cyclic",
            ));
        }
        if !key.as_str().starts_with(".critx/profiles/") {
            return Err(located(
                key.as_str(),
                "/extends",
                "select a profile under .critx/profiles",
            ));
        }
        let bytes = stage(key.as_str(), json_limit)?
            .ok_or_else(|| crate::ToolingError::missing_artifact(Path::new(key.as_str())))?;
        let protocol::Record::Profile(profile) =
            protocol::decode(protocol::Profile::FORMAT, &bytes, &limits)
                .map_err(|e| located(key.as_str(), "", e))?
        else {
            return Err(located(key.as_str(), "", "expected profile"));
        };
        // The runner validates these citations as original bytes alongside the profile chain.
        for owner in profile
            .tailorings
            .iter()
            .flatten()
            .map(|t| &t.owner_ref)
            .chain(profile.deferrals.iter().flatten().map(|d| &d.owner_ref))
        {
            if !builtin(owner.key.as_str()) && owners.insert(owner.key.clone()) {
                stage(owner.key.as_str(), owner.byte_len)?.ok_or_else(|| {
                    crate::ToolingError::missing_artifact(Path::new(owner.key.as_str()))
                })?;
            }
        }
        let Some(parent) = profile.extends else { break };
        key = parent.key;
    }
    Ok(snapshot)
}

fn selected_checks(selection: &Selection, work: &Store<'_>) -> Result<BTreeSet<String>> {
    #[derive(Deserialize)]
    struct Activity {
        id: String,
        catalog_checks: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Table {
        format: String,
        activities_by_release_type: Vec<Activity>,
    }
    let mut checks = BTreeSet::new();
    let mut remaining = selection.activities.clone();
    if let Some(table) = selection
        .context
        .rules
        .iter()
        .find(|b| b.key.as_str() == ".critx/verification.json")
    {
        let bytes = work.read(&work.key(&format!("blobs/{}", table.sha256))?)?;
        if Bytes::of(table.key.clone(), &bytes) != *table {
            return Err("restore the bound verification table".into());
        }
        let table: Table = serde_json::from_value(parse(&bytes)?)?;
        if table.format != "critx.guideline-verification/2" {
            return Err("select a critx.guideline-verification/2 activity table".into());
        }
        for activity in table.activities_by_release_type {
            if selection.activities.contains(&activity.id) {
                if !remaining.remove(&activity.id) || activity.catalog_checks.is_empty() {
                    return Err(
                        format!("expected one nonempty check list for {}", activity.id).into(),
                    );
                }
                checks.extend(activity.catalog_checks);
            }
        }
    }
    for activity in remaining {
        checks.insert(match activity.as_str() {
            "documentation" => "regen-docs".into(),
            "native-portable" => "portable".into(),
            _ => activity,
        });
    }
    Ok(checks)
}

// Only a presentation-only lock edit may differ from the context given to the runner.
fn presentation_basis(
    work: &Store<'_>,
    selection: &Selection,
    dir: &Path,
) -> Result<Option<tempfile::TempDir>> {
    let Some(inputs) = &selection.inputs else {
        return Ok(None);
    };
    let lock = &selection.context.guidelines;
    // Overlay selections can span two roots. Give the runner one verified
    // snapshot for its context while it still observes the subject workspace.
    if !work.root.is_overlay() && Bytes::of(lock.key.clone(), &work.read(&lock.key)?) == *lock {
        return Ok(None);
    }
    let bodies = work.load_view(inputs)?;
    for (key, original) in &bodies {
        if protocol::BUILTIN_PROFILES
            .iter()
            .any(|(k, bytes)| *k == key.as_str() && *bytes == original)
        {
            continue;
        }
        let current = work.read(key)?;
        if &current != original
            && !(key == &lock.key && same_lock_policy(Some(original), Some(&current)))
        {
            return Err(
                format!("planless binding differs: {key}; select the changed work again").into(),
            );
        }
    }
    let frozen = tempfile::tempdir_in(dir)?;
    materialize(frozen.path(), bodies)?;
    Ok(Some(frozen))
}

fn run_planless(work: &Store<'_>, options: &RunOptions<'_>, dir: &Path) -> Result<Value> {
    let selected = selected(work)?;
    let mut checks = selected_checks(&selected, work)?;
    let portable = checks.remove("portable");
    let mut cells = BTreeMap::new();
    let mut unavailable = Vec::new();
    for check in checks {
        match critx_runners::catalog::suite(&check) {
            Ok(suite) if suite.targets.iter().any(|t| t == critx_runners::HOST) => {
                cells.insert(
                    check,
                    critx_runners::catalog::cell_id(&suite, critx_runners::HOST),
                );
            }
            Ok(_)
            | Err(critx_runners::Error::Refused {
                code: "missing_body",
                ..
            }) => unavailable.push(check),
            Err(e) => return Err(e.into()),
        }
    }
    let mut rows = Vec::new();
    let mut exit = 0;
    if portable || !cells.is_empty() {
        let frozen = presentation_basis(work, &selected, dir)?;
        let changed = selected
            .changed
            .iter()
            .filter(|key| !selected.documentation_changes.contains(*key))
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let mut options = options.clone();
        options.planless = Some(critx_runners::PlanlessWork {
            id: &work.work,
            requirements: &selected.requirements,
            subjects: &selected.subjects,
        });
        options.basis = Basis::Context(&selected.context);
        options.changed = Some(&changed);
        if let Some(snapshot) = &frozen {
            options.plan_root = Some(snapshot.path());
        }
        let collect = |mut report: critx_runners::Report,
                       cells: &mut BTreeMap<String, String>,
                       rows: &mut Vec<Value>|
         -> Result<u8> {
            let batch = report
                .detail
                .get_mut("cells")
                .and_then(Value::as_array_mut)
                .ok_or("missing selected cells")?;
            for row in batch.iter() {
                cells.remove(
                    row.get("suite")
                        .and_then(Value::as_str)
                        .ok_or("missing selected suite")?,
                );
            }
            rows.append(batch);
            Ok(report.exit)
        };
        if portable {
            exit = collect(dispatch(&options)?, &mut cells, &mut rows)?;
        }
        if !cells.is_empty() {
            let ids = cells.values().cloned().collect::<Vec<_>>();
            let out = dir.join(fresh()?);
            options.cells = Some(&ids);
            options.output = &out;
            let report = dispatch(&options)?;
            exit = exit.max(collect(report, &mut cells, &mut rows)?);
        }
    }
    let scope = if rows.is_empty() && unavailable.is_empty() {
        "not_required"
    } else {
        "selected"
    };
    let detail = if unavailable.is_empty() {
        json!({"scope":scope,"cells":rows})
    } else {
        exit = 2;
        json!({"scope":scope,"cells":rows,"unavailable_checks":unavailable,"next":"Run the listed checks separately; no installed suite covers them on this target."})
    };
    Ok(json!({"exit":exit,"detail":detail}))
}

pub(super) fn run(
    root: &RepositoryRoot,
    id: Option<&str>,
    journal: Option<&critx_state::store::FileStore>,
) -> Result<Value> {
    let workspace = root.canonical_path();
    let dir = if root.is_overlay() {
        root.state().resolve(Path::new(".critx/runs"))?
    } else {
        crate::user_state::directory(workspace, false)?.join("runs")
    };
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(fresh()?);
    let mut options = RunOptions::new(workspace, &out);
    let Some(id) = id else {
        let snapshot = root
            .is_overlay()
            .then(|| bare_overlay_basis(root, &dir))
            .transpose()?;
        options.plan_root = snapshot.as_ref().map(tempfile::TempDir::path);
        return Ok(json!(dispatch(&options)?));
    };
    if root.is_overlay() {
        options.plan_root = Some(root.state().canonical_path());
    }
    let mut handle = open(root, id).map_err(|e| located(id, "/work", e))?;
    if handle.0.list("plan")?.is_empty() {
        return run_planless(&handle.0, &options, &dir);
    }
    let local;
    let journal = if let Some(j) = journal {
        j
    } else {
        let originating = journal::local(&handle.0)?;
        let host = RepositoryRoot::open_absolute(originating.root())?;
        let k = input_key(&format!("runner-missions/{}.json", handle.plan()?.0.sha256))?;
        local = if host.resolve(Path::new(k.as_str()))?.try_exists()? {
            let path: std::path::PathBuf =
                serde_json::from_value(parse(&store::regular(&host, &k)?)?)?;
            if !path.is_absolute() || !path.is_dir() || path.canonicalize()?.starts_with(workspace)
            {
                return Err("admitting mission unavailable".into());
            }
            critx_state::store::FileStore::open_objects(
                path,
                id,
                critx_state::store::StoreKind::Mission,
            )?
        } else {
            originating
        };
        &local
    };
    handle.attach_journal(journal)?;
    let verdict = handle.dispatch_basis()?;
    let (reference, plan) = handle.plan()?;
    let baseline = handle.baseline()?;
    let heads = plan::observe_frozen(root, &plan, &baseline)?;
    // Validation reads the frozen plan and critic closure; the launched stage reads the delivery.
    let frozen = tempfile::tempdir_in(&dir)?;
    let mut bodies = baseline;
    if let Some(r) = &verdict {
        let bytes = handle.0.read(&r.key)?;
        let rec = protocol::decode(protocol::CriticVerdict::FORMAT, &bytes, &Limits::default())?;
        for set in handle.record_views(&rec, &r.key, &bytes)?.into_values() {
            bodies.extend(set);
        }
    }
    let mut prev = plan.predecessor.clone();
    let mut visited = BTreeSet::new();
    while let Some(record) = prev {
        if !visited.insert(record.key.clone()) {
            return Err("cycle in frozen plan predecessors".into());
        }
        let bytes = handle.0.read(&record.key)?;
        if bind(record.key.clone(), &bytes, protocol::Plan::FORMAT) != record {
            return Err("predecessor binding differs".into());
        }
        let protocol::Record::Plan(earlier) =
            protocol::decode(protocol::Plan::FORMAT, &bytes, &Limits::default())?
        else {
            return Err("invalid predecessor".into());
        };
        prev = earlier.predecessor;
        bodies.insert(record.key, bytes);
    }
    materialize(frozen.path(), bodies)?;
    let sink = Publisher {
        work: &handle,
        heads,
        appended: RefCell::default(),
    };
    options.sink = Some(&sink);
    options.observed_commits = Some(&sink.heads);
    options.plan_root = Some(frozen.path());
    options.basis = Basis::Plan(&reference);
    options.dispatch_basis = verdict.as_ref();
    let report = dispatch(&options)?;
    Ok(
        json!({"exit":report.exit,"detail":report.detail,"runs":sink.appended.into_inner(),"evidence":out}),
    )
}
