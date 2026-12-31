//! Materialize one frozen inventory without consulting live subject files.
use super::{
    Bytes, Key, Limits, Path, RecordRef, RepositoryRoot, Result, Serialize, Store, Value, bind,
    input_key, journal, json, located, parse, plan, protocol, selected, store,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
};

#[derive(Debug, Clone, Copy, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum View {
    Baseline,
    Selection,
    Attempt,
    Delivery,
}

#[derive(Debug, clap::Args)]
pub struct Handoff {
    /// Work ID whose frozen files to stage.
    work: String,
    /// Defaults to the current plan's latest delivery, its baseline, or the planless selection.
    #[arg(long, value_enum)]
    view: Option<View>,
    /// Run ID for the attempt view. Implies `--view attempt`.
    #[arg(long, value_name = "ATTEMPT_ID")]
    attempt: Option<String>,
    /// New directory outside `.critx`, absolute or relative to `--root`.
    #[arg(long, value_name = "NEW_DIR")]
    output: PathBuf,
}

// Each decision on a plan gets a new ordinal. An owner answer revises
// that decision, so neither lexical file order nor revision alone suffices.
fn delivery(work: &Store<'_>, plan: &Key, revision: u64) -> Result<Option<RecordRef>> {
    let current = work.saved(plan, protocol::Plan::FORMAT)?;
    let prefix = format!("decision-{revision}-");
    let mut latest = None;
    for key in work.list("decision")? {
        let bytes = work.read(&key)?;
        let format = protocol::Decision::FORMAT;
        let protocol::Record::Decision(d) = protocol::decode(format, &bytes, &Limits::default())?
        else {
            return Err("expected a decision".into());
        };
        if d.plan != current {
            continue;
        }
        if d.work_id != work.work
            || work.stage("decision", &d.id, d.revision.get())? != key
            || !journal::published(work, &bind(key, &bytes, format))?
        {
            return Err("unconfirmed delivery decision".into());
        }
        let number =
            d.id.strip_prefix(&prefix)
                .ok_or("unexpected decision ID")?
                .parse::<u64>()?;
        let order = (number, d.revision);
        if latest.as_ref().is_none_or(|(prior, _)| order > *prior) {
            latest = Some((order, d.snapshot));
        }
    }
    Ok(latest.map(|(_, snapshot)| snapshot))
}

impl Handoff {
    fn inventory(&self, work: &Store<'_>) -> Result<(View, RecordRef)> {
        if let Some(id) = &self.attempt {
            if !matches!(self.view, None | Some(View::Attempt)) {
                return Err("use --attempt only with the attempt view".into());
            }
            let key = work.key(&format!("attempts/{}.json", store::id(id)?))?;
            return Ok((
                View::Attempt,
                serde_json::from_value(parse(&work.read(&key)?)?)?,
            ));
        }
        if matches!(self.view, Some(View::Attempt)) {
            return Err("supply a run ID with --attempt".into());
        }
        if matches!(self.view, Some(View::Selection))
            || (self.view.is_none() && work.list("plan")?.is_empty())
        {
            return Ok((
                View::Selection,
                selected(work)?.inputs.ok_or("no selection inventory")?,
            ));
        }
        let (key, p) = work.latest_plan()?;
        if !matches!(self.view, Some(View::Baseline)) {
            if let Some(snapshot) = delivery(work, &key, p.revision.get())? {
                return Ok((View::Delivery, snapshot));
            }
            if self.view.is_some() {
                return Err("no delivery for the current plan".into());
            }
        }
        let index = plan::index(work, &key)?;
        Ok((
            View::Baseline,
            serde_json::from_value(parse(&work.read(&index)?)?)?,
        ))
    }

    pub(super) fn stage(&self, root: &RepositoryRoot) -> Result<Value> {
        let output = if root.is_overlay() {
            root.output(&self.output)?
        } else {
            root.canonical_path().join(&self.output)
        };
        let parent = output
            .parent()
            .ok_or("missing output parent")?
            .canonicalize()?;
        let output = parent.join(output.file_name().ok_or("missing directory name")?);
        if output.components().any(|c| {
            c.as_os_str()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(".critx"))
        }) {
            return Err("choose an output directory outside .critx".into());
        }
        match fs::symlink_metadata(&output) {
            Ok(_) => return Err("choose a new output directory".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let command = audit_command(&output.join("inventory.json"))?;
        let work = Store::open(root, &self.work, false)?;
        let (view, reference) = self.inventory(&work)?;
        if reference.key != work.key(&format!("manifests/{}.json", reference.sha256))? {
            return Err("expected a frozen inventory for this work".into());
        }
        let inventory = work.manifest_bytes(&reference)?;
        let limits = Limits::default();
        let entries = critx_wire::read_inventory(&inventory, &limits)?;
        let stage = tempfile::tempdir_in(&parent)?;
        let staged = RepositoryRoot::open_absolute(stage.path())?;
        let manifest = stage.path().join("inventory.json");
        File::create_new(&manifest)?.write_all(&inventory)?;
        let mut left = limits.artifacts.max_total_bytes;
        for entry in &entries {
            let key = entry.key.as_str();
            input_key(key)?;
            if key
                .split('/')
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case("inventory.json"))
            {
                return Err("inventory.json is reserved for the frozen inventory".into());
            }
            if entry.byte_len > left.min(limits.artifacts.max_file_bytes) {
                return Err("handoff exceeds artifact limits".into());
            }
            left -= entry.byte_len;
            let source = work.key(&format!("blobs/{}", entry.sha256))?;
            let file = store::open_regular(root, &source)?;
            let dest = stage.path().join(key);
            fs::create_dir_all(dest.parent().ok_or("missing entry parent")?)?;
            let size = io::copy(
                &mut file.take(entry.byte_len + 1),
                &mut File::create_new(dest)?,
            )?;
            if size != entry.byte_len
                || Bytes::of(entry.key.clone(), &store::regular(&staged, &entry.key)?) != *entry
            {
                return Err(located(key, "", "staged original differs from inventory"));
            }
        }
        if store::regular(&staged, &Key::parse("inventory.json")?)? != inventory {
            return Err("staged inventory differs".into());
        }
        fs::rename(stage.path(), &output)?;
        Ok(json!({
            "view":view, "inventory_sha256":reference.sha256, "entries":entries.len(),
            "output":output, "audit_command":command
        }))
    }
}

fn audit_command(path: &Path) -> Result<String> {
    let path = path.to_str().ok_or("use a UTF-8 output path")?;
    #[cfg(windows)]
    let quoted = path.replace('\'', "''");
    #[cfg(not(windows))]
    let quoted = path.replace('\'', "'\\''");
    Ok(format!("critx-cert audit '{quoted}'"))
}
