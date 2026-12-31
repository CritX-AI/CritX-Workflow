//! Publish the inventory referenced by each declaration, without a self-reference.

use super::{RECIPE, RepositoryRoot, Result, encoded, inspect, policy, read_regular, store};
use critx_protocol::verification::{
    MAX_BINDINGS_PER_STEP, MAX_VERIFICATION_RECIPE_BYTES, VerificationRecipe, VerifierDriver,
};
use critx_wire::{Bytes, INVENTORY_FORMAT, Key, Limits, RecordRef, inventory_bytes};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn report(root: &RepositoryRoot, file: &Path, mcp: bool) -> Result<PathBuf> {
    if !mcp && file.is_absolute() {
        let parent =
            RepositoryRoot::open_absolute(file.parent().ok_or("report requires a parent")?)?;
        return Ok(parent.require_file(Path::new(
            file.file_name().ok_or("report requires a filename")?,
        ))?);
    }
    Ok(root.require_file(file)?)
}

// Only absence falls through to the workspace's overlay/subject lookup.
// A link, directory, oversized file or stale pin must fail at its selected root.
fn input_root<'a>(
    root: &'a RepositoryRoot,
    source: &'a RepositoryRoot,
    path: &Path,
) -> Result<&'a RepositoryRoot> {
    if source.resolve(path)?.try_exists()? {
        Ok(source)
    } else {
        Ok(root)
    }
}

fn stage_file(stage: &RepositoryRoot, key: Key, source: &Path, left: &mut u64) -> Result<Bytes> {
    use std::io::Read as _;
    crate::lifecycle::input_key(key.as_str())?;
    let size = source.metadata()?.len();
    inspect::charge(left, size, Limits::default().artifacts.max_file_bytes)?;
    let mut body = Vec::new();
    fs::File::open(source)?.take(size).read_to_end(&mut body)?;
    if body.len() as u64 != size {
        return Err("original changed during staging".into());
    }
    write(stage, &key, &body)?;
    Ok(Bytes::of(key, &body))
}

fn write(stage: &RepositoryRoot, key: &Key, data: &[u8]) -> Result<()> {
    let path = stage.resolve(Path::new(key.as_str()))?;
    fs::create_dir_all(path.parent().ok_or("expected file parent")?)?;
    store::atomic(&path, data, false)
}

fn bind_inputs(
    root: &RepositoryRoot,
    source: &RepositoryRoot,
    stage: &RepositoryRoot,
    recipe: &mut VerificationRecipe,
    left: &mut u64,
) -> Result<Vec<Bytes>> {
    let mut defaults = BTreeSet::new();
    if recipe.steps.iter().any(|s| s.inputs.is_empty()) {
        let (layout, _) = inspect(root, false)?;
        for name in layout.inputs {
            defaults.insert(Key::parse(&name)?);
        }
    }
    let mut keys: BTreeSet<_> = recipe
        .steps
        .iter()
        .flat_map(|step| step.inputs.iter().map(|b| b.key.clone()))
        .collect();
    let mut bindings = BTreeMap::new();
    if recipe
        .steps
        .iter()
        .any(|s| s.inputs.is_empty() && s.tool.driver == VerifierDriver::CargoNextest)
    {
        let key = Key::parse(".config/nextest.toml")?;
        let relative = Path::new(key.as_str());
        // Explicit pins always require an original, including the nextest config.
        if !keys.contains(&key)
            && !input_root(root, source, relative)?
                .resolve(relative)?
                .try_exists()?
        {
            let config = critx_runners::catalog::NEXT;
            inspect::charge(
                left,
                config.len() as u64,
                Limits::default().artifacts.max_file_bytes,
            )?;
            write(stage, &key, config)?;
            bindings.insert(key.clone(), Bytes::of(key.clone(), config));
        }
        defaults.insert(key);
    }
    inspect::bound(
        "verification/max_bindings_per_step",
        defaults.len() as u64,
        MAX_BINDINGS_PER_STEP as u64,
    )?;
    keys.extend(defaults.iter().cloned());
    for key in keys {
        if bindings.contains_key(&key) {
            continue;
        }
        let relative = Path::new(key.as_str());
        let path = input_root(root, source, relative)?.require_file(relative)?;
        bindings.insert(key.clone(), stage_file(stage, key, &path, left)?);
    }
    let inputs = bindings
        .values()
        .filter(|pin| defaults.contains(&pin.key))
        .cloned()
        .collect::<Vec<_>>();
    // Each default input list replaces the two bytes of an empty array.
    // Charge the expanded recipe before cloning a shared list across steps.
    let extra = serde_json::to_vec(&inputs)?.len().saturating_sub(2);
    let copies = recipe.steps.iter().filter(|s| s.inputs.is_empty()).count();
    inspect::bound(
        "verification/max_recipe_bytes",
        serde_json::to_vec(&recipe)?
            .len()
            .saturating_add(extra.saturating_mul(copies)) as u64,
        MAX_VERIFICATION_RECIPE_BYTES as u64,
    )?;
    for step in &mut recipe.steps {
        if step.inputs.is_empty() {
            step.inputs.clone_from(&inputs);
        } else if step.inputs.iter().any(|b| bindings.get(&b.key) != Some(b)) {
            return Err(format!(
                "{} input binding changed; restore the selected original",
                step.id
            )
            .into());
        }
    }
    Ok(bindings.into_values().collect())
}

pub(super) fn bundle(
    root: &RepositoryRoot,
    source: &RepositoryRoot,
    dest: &Path,
    reports: &[String],
    mcp: bool,
) -> Result<Value> {
    if dest.try_exists()? {
        return Err("select a new recipe output directory".into());
    }
    let limits = Limits::default();
    inspect::bound(
        "verification/max_recipe_bytes",
        source.require_file(Path::new(RECIPE))?.metadata()?.len(),
        MAX_VERIFICATION_RECIPE_BYTES as u64,
    )?;
    let (_, bytes) = read_regular(source, Path::new(RECIPE), MAX_VERIFICATION_RECIPE_BYTES)?;
    let mut recipe = VerificationRecipe::decode(&bytes, &limits)?;
    inspect::bound(
        "verification/declared_outputs",
        reports.len() as u64,
        recipe.steps.iter().map(|s| s.outputs.len() as u64).sum(),
    )?;
    let lock = policy(input_root(root, source, Path::new(super::LOCK))?)?;
    if recipe.guidelines_policy_sha256.is_some() && recipe.guidelines_policy_sha256 != lock {
        return Err(
            "Guidelines policy changed; restore the selected lock or refresh the project recipe"
                .into(),
        );
    }
    recipe.guidelines_policy_sha256 = lock;
    let parent = dest.parent().ok_or("select an output directory")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::tempdir_in(parent)?;
    let stage = RepositoryRoot::open_absolute(tmp.path())?;
    let mut left = limits.artifacts.max_total_bytes;
    let mut entries = bind_inputs(root, source, &stage, &mut recipe, &mut left)?;
    record_reports(
        root,
        &stage,
        &mut recipe,
        &mut entries,
        &mut left,
        reports,
        mcp,
    )?;
    for pin in recipe
        .steps
        .iter()
        .flat_map(|s| &s.outputs)
        .filter_map(|o| o.recorded.as_ref())
    {
        if !entries.contains(pin) {
            let relative = Path::new(pin.key.as_str());
            let path = input_root(root, source, relative)?.require_file(relative)?;
            if stage_file(&stage, pin.key.clone(), &path, &mut left)? != *pin {
                return Err("recorded output differs from the declared binding".into());
            }
            entries.push(pin.clone());
        }
    }
    let inventory = inventory_bytes(&entries, &limits)?;
    recipe.inventory = store::bind(Key::parse("inventory.json")?, &inventory, INVENTORY_FORMAT);
    for step in &recipe.steps {
        let recorded = step.outputs.iter().filter(|o| o.recorded.is_some()).count();
        inspect::bound(
            "verification/max_bindings_per_step",
            (step.inputs.len() + recorded) as u64,
            MAX_BINDINGS_PER_STEP as u64,
        )?;
    }
    inspect::bound(
        "verification/max_recipe_bytes",
        serde_json::to_vec(&recipe)?.len() as u64,
        MAX_VERIFICATION_RECIPE_BYTES as u64,
    )?;
    let canonical = encoded(&recipe)?;
    write(&stage, &recipe.inventory.key, &inventory)?;
    write(&stage, &Key::parse(RECIPE)?, &canonical)?;
    fs::rename(tmp.path(), dest)?;
    Ok(
        json!({"output":dest,"recipe":RECIPE,"inventory":recipe.inventory,"entries":entries.len(),"reports":reports.len(),"authority":recipe.authority}),
    )
}

fn record_reports(
    root: &RepositoryRoot,
    stage: &RepositoryRoot,
    recipe: &mut VerificationRecipe,
    entries: &mut Vec<Bytes>,
    left: &mut u64,
    reports: &[String],
    mcp: bool,
) -> Result<()> {
    for selection in reports {
        let (selector, file) = selection
            .split_once('=')
            .ok_or("use --report STEP_ID[:ROLE]=PATH")?;
        let (id, role) = selector
            .split_once(':')
            .map_or((selector, None), |(id, role)| (id, Some(role)));
        let step = recipe
            .steps
            .iter_mut()
            .find(|step| step.id == id)
            .ok_or("unknown step in --report")?;
        // The protocol checks role uniqueness before resolving any reports.
        let sole = step.outputs.len() == 1;
        // Keep the earlier selector spelling at the CLI and MCP boundary.
        // An explicitly declared role always wins over a shorthand.
        let declares = |name| step.outputs.iter().any(|o| o.role == name);
        let role = match role {
            Some("proof_receipt") if !declares("proof_receipt") => Some("proof"),
            None if !sole && declares("proof") => Some("proof"),
            None if !sole => Some("proof_receipt"),
            selected => selected,
        };
        let output = step
            .outputs
            .iter_mut()
            .find(|o| role.is_none_or(|r| o.role == r))
            .ok_or("select a declared output with --report STEP_ID:ROLE=PATH")?;
        if output.recorded.is_some() {
            return Err(format!("duplicate recorded output for {id}:{}", output.role).into());
        }
        let source = report(root, Path::new(file), mcp)?;
        let key = Key::parse(&format!("supplier/{id}/{}", output.output_relpath.as_str()))?;
        let pin = stage_file(stage, key, &source, left)?;
        entries.push(pin.clone());
        output.recorded = Some(pin);
    }
    Ok(())
}

/// Keep the originals and both metadata files private until protocol validation succeeds.
pub(super) struct Originals<'a> {
    root: &'a RepositoryRoot,
    dest: PathBuf,
    tmp: tempfile::TempDir,
    stage: RepositoryRoot,
    entries: Vec<Bytes>,
    left: u64,
}

impl<'a> Originals<'a> {
    pub(super) fn new(root: &'a RepositoryRoot, output: &Path, mcp: bool) -> Result<Self> {
        let dest = super::destination(root, output, mcp)?;
        if dest.try_exists()? {
            return Err("select a new evidence output directory".into());
        }
        let parent = dest.parent().ok_or("select an output directory")?;
        fs::create_dir_all(parent)?;
        let tmp = tempfile::tempdir_in(parent)?;
        let stage = RepositoryRoot::open_absolute(tmp.path())?;
        Ok(Self {
            root,
            dest,
            tmp,
            stage,
            entries: Vec::new(),
            left: Limits::default().artifacts.max_total_bytes,
        })
    }

    pub(super) fn copy(&mut self, name: &str) -> Result<Bytes> {
        let key = crate::lifecycle::input_key(name)?;
        if let Some(pin) = self.entries.iter().find(|pin| pin.key == key) {
            return Ok(pin.clone());
        }
        let source = self.root.require_file(Path::new(name))?;
        let pin = stage_file(&self.stage, key, &source, &mut self.left)?;
        self.entries.push(pin.clone());
        Ok(pin)
    }

    pub(super) fn inventory(&self) -> Result<RecordRef> {
        let bytes = inventory_bytes(&self.entries, &Limits::default())?;
        let key = Key::parse("inventory.json")?;
        write(&self.stage, &key, &bytes)?;
        Ok(store::bind(key, &bytes, INVENTORY_FORMAT))
    }

    pub(super) fn publish(
        self,
        name: &str,
        bytes: &[u8],
        inventory: &RecordRef,
        authority: &impl serde::Serialize,
    ) -> Result<Value> {
        write(&self.stage, &Key::parse(name)?, bytes)?;
        fs::rename(self.tmp.path(), &self.dest)?;
        Ok(
            json!({"output":self.dest,"record":name,"inventory":inventory,
            "entries":self.entries.len(),"authority":authority}),
        )
    }
}
