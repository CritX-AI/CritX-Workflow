//! Match a package against installed selections before offline dispatch.
mod replay;
use crate::{
    Report, Result,
    catalog::{self, HOST},
    check::worse,
    dispatch::{RunOptions, execute},
    files::{
        Files, binding, body, inventory, key, materialize, names, put, read, reference, set, stream,
    },
    invalid, json, needed,
};
use critx_protocol::{Record, Run};
use critx_wire::{Bytes, INVENTORY_FORMAT, Key, Limits, RecordRef, Sha256Hex};
pub(crate) use replay::Replay;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
const INVENTORY: &str = "source-inventory.json";
const MANIFEST: &str = "verification/manifest.json";
const FORMAT: &str = "critx.package-verification/1";
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    format: String,
    subjects: Vec<Key>,
    inputs: Vec<Key>,
    profile: Key,
    policy: Key,
    adapters: Vec<Key>,
    checks: Vec<Cell>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cell {
    cell_id: String,
    id: String,
    revision: String,
    target: String,
    features: Vec<String>,
    inputs: Vec<Key>,
    stages: Vec<Stage>,
    outputs: Vec<Output>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    stage_id: String,
    selection_run: Key,
    tool: String,
    version: String,
    tool_sha256: Sha256Hex,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    stage_id: String,
    role: String,
    format: String,
    #[serde(flatten)]
    rule: Comparison,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Comparison {
    Exact(Key),
    Evaluate(String),
}
#[derive(Debug, Default)]
pub struct VerifyOptions<'a> {
    pub expected_inventory_sha256: Option<&'a str>,
    pub preset: Option<&'a str>,
    pub plan: Option<&'a Path>,
    pub allow_package_code: bool,
    pub limits: Limits,
}
fn sender(f: &Files, k: &str, l: &Limits) -> Result<Box<Run>> {
    let Record::Run(r) = critx_protocol::decode(Run::FORMAT, body(f, k)?, l)? else {
        return Err(invalid(k));
    };
    Ok(r)
}
fn sender_profile(r: &Run, files: &Files, l: &Limits) -> Result<RecordRef> {
    if let Some(pin) = &r.plan {
        let bytes = body(files, pin.key.as_str())?;
        if reference(pin.key.as_str(), bytes, critx_protocol::Plan::FORMAT)? != *pin {
            return Err(invalid("sender plan binding mismatch"));
        }
        let Record::Plan(plan) = critx_protocol::decode(&pin.format, bytes, l)? else {
            return Err(invalid("sender plan required"));
        };
        return Ok(plan.context.profile);
    }
    Ok(r.context
        .as_ref()
        .ok_or_else(|| needed("sender context"))?
        .profile
        .clone())
}
fn adapter_keys(t: &catalog::Tool) -> Result<Vec<Key>> {
    std::iter::once(format!("tools/{}.toml", t.id))
        .chain(t.assets())
        .chain(t.mapping.iter().map(|k| format!("tools/{k}")))
        .map(|s| key(&s))
        .collect()
}
impl Manifest {
    /// Package every stage in the same actual cell attempt, never a proposed command.
    pub fn from_run(files: &BTreeMap<String, Vec<u8>>, run_key: &str, l: &Limits) -> Result<Self> {
        let r = sender(files, run_key, l)?;
        let sel = r.selection.as_ref().ok_or_else(|| needed("selection"))?;
        let s = catalog::suite(
            sel.parameters
                .get("suite")
                .and_then(|v| v.as_str())
                .ok_or_else(|| needed("suite"))?,
        )?;
        let last = r.stage_id.as_deref().ok_or_else(|| needed("stage_id"))?;
        let attempt =
            r.id.strip_suffix(&format!("-{last}"))
                .ok_or_else(|| invalid("stage run ID"))?;
        let mut stages = vec![];
        let mut outputs = vec![];
        let mut adapters = BTreeSet::new();
        let mut inputs = BTreeSet::new();
        let mut subjects = BTreeSet::new();
        for st in &s.stages {
            let k = format!("{attempt}-{st}.json");
            let run = sender(files, &k, l)?;
            if run.work_id != r.work_id || run.cell_id != r.cell_id {
                return Err(invalid("foreign stage run"));
            }
            let t = catalog::tool(st)?;
            let sel = run.selection.as_ref().ok_or_else(|| needed("selection"))?;
            let receipt = run
                .tool_receipt
                .as_ref()
                .ok_or_else(|| needed("tool_receipt"))?;
            adapters.extend(adapter_keys(&t)?);
            inputs.extend(sel.inputs.values().flatten().cloned());
            subjects.extend(sel.subjects.values().flatten().cloned());
            for role in &t.required_outputs {
                let ks = receipt.outputs.get(role).ok_or_else(|| needed(role))?;
                let [key] = ks.as_slice() else {
                    return Err(invalid("ambiguous output"));
                };
                outputs.push(Output {
                    stage_id: st.clone(),
                    role: role.clone(),
                    format: t.outputs[role].dialect.clone(),
                    rule: if t.data_only {
                        Comparison::Exact(key.clone())
                    } else {
                        Comparison::Evaluate(t.policy.clone())
                    },
                });
            }
            stages.push(Stage {
                stage_id: st.clone(),
                selection_run: key(&k)?,
                tool: receipt.tool.id.clone(),
                version: receipt.tool.version.clone(),
                tool_sha256: receipt.tool.sha256.clone(),
            });
        }
        let inputs: Vec<_> = inputs.into_iter().collect();
        Ok(Self {
            format: FORMAT.into(),
            subjects: subjects.into_iter().collect(),
            inputs: inputs.clone(),
            profile: sender_profile(&r, files, l)?.key,
            policy: sel.policy.clone(),
            adapters: adapters.into_iter().collect(),
            checks: vec![Cell {
                cell_id: r.cell_id.ok_or_else(|| needed("cell_id"))?,
                id: s.id,
                revision: s.revision,
                target: r.target,
                features: sel.features.clone(),
                inputs,
                stages,
                outputs,
            }],
        })
    }
}
fn portable_cargo_config(bytes: &[u8]) -> Result<()> {
    let config: toml::Table = toml::from_str(
        std::str::from_utf8(bytes).map_err(|_| invalid("Cargo configuration encoding"))?,
    )
    .map_err(|_| invalid("Cargo configuration TOML"))?;
    fn unsafe_value(value: &str) -> bool {
        value.starts_with(['/', '\\'])
            || value.split(['/', '\\']).any(|part| part == "..")
            || value.split_once(':').is_some_and(|(scheme, _)| {
                !scheme.is_empty()
                    && scheme
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
            })
    }
    fn unsafe_entry(value: &toml::Value) -> bool {
        match value {
            toml::Value::String(s) => unsafe_value(s),
            toml::Value::Array(values) => values.iter().any(unsafe_entry),
            toml::Value::Table(table) => table
                .iter()
                .any(|(k, v)| unsafe_value(k) || unsafe_entry(v)),
            _ => false,
        }
    }
    for table in ["paths", "source", "patch"] {
        if config.get(table).is_some_and(unsafe_entry) {
            return Err(invalid(format!("nonportable Cargo {table} in package")));
        }
    }
    Ok(())
}
#[test]
fn staged_cargo_sources_must_be_portable() {
    for bytes in [
        "paths=['/private/crate']",
        "[source.vendor]\ndirectory='C:\\private'",
        "[source.local]\nregistry='FILE:///private/registry'",
        "[patch.crates-io]\nx={path='../vendor'}",
        "[patch.'HTTPS://example.invalid']\nx={path='vendor/x'}",
        "[patch.crates-io]\nx={path='/private/x'}",
    ] {
        assert!(portable_cargo_config(bytes.as_bytes()).is_err());
    }
    portable_cargo_config(b"[source.vendor]\ndirectory='vendor'").unwrap();
}
/// Stage resolved originals (keys may come from different roots) into a new package.
pub fn write_package(
    dest: &Path,
    mut files: BTreeMap<String, Vec<u8>>,
    manifest: &Manifest,
    l: &Limits,
) -> Result<Bytes> {
    for (key, bytes) in &files {
        if replay::forbidden_path(key) {
            return Err(invalid("remove package Cargo or checkout configuration"));
        }
        if key.eq_ignore_ascii_case("effective-overlay.toml") {
            portable_cargo_config(bytes)?;
        }
    }
    if files.contains_key(INVENTORY)
        || files
            .insert(MANIFEST.into(), critx_wire::canonical_json_bytes(manifest)?)
            .is_some()
    {
        return Err(invalid("reserved package key"));
    }
    admit(manifest, &files, l)?;
    let inv = inventory(&files, l)?;
    let pin = binding(INVENTORY, &inv)?;
    files.insert(INVENTORY.into(), inv);
    set(&files, l)?;
    fs::create_dir(dest)?;
    materialize(dest, &files)?;
    Ok(pin)
}
pub fn package_run(run: &Path, dest: &Path, l: &Limits) -> Result<Bytes> {
    let root = run
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let k = crate::simple_key(run)?;
    let rr = reference(k, &read(root, k, l.json.max_bytes as u64)?, Run::FORMAT)?;
    let (mut f, _, defects) = crate::check::closure(root, &rr, l)?;
    if let Some((_, e)) = defects.into_iter().next() {
        return Err(e);
    }
    let run_record = sender(&f, k, l)?;
    let sel = run_record
        .selection
        .as_ref()
        .ok_or_else(|| needed("selection"))?;
    let suite = catalog::suite(
        sel.parameters
            .get("suite")
            .and_then(|s| s.as_str())
            .ok_or_else(|| needed("suite"))?,
    )?;
    let attempt = run_record
        .stage_id
        .as_ref()
        .and_then(|st| run_record.id.strip_suffix(&format!("-{st}")))
        .ok_or_else(|| invalid("stage ID"))?;
    for stage in suite.stages {
        let name = format!("{attempt}-{stage}.json");
        if name == k {
            continue;
        }
        let raw = read(root, &name, l.json.max_bytes as u64)?;
        let (stage, _, defects) =
            crate::check::closure(root, &reference(&name, &raw, Run::FORMAT)?, l)?;
        if let Some((_, e)) = defects.into_iter().next() {
            return Err(e);
        }
        f.extend(stage);
    }
    let m = Manifest::from_run(&f, crate::simple_key(run)?, l)?;
    write_package(dest, f, &m, l)
}
fn load(root: &Path, pin: Option<&str>, l: &Limits) -> Result<(Files, Manifest)> {
    let inv = read(root, INVENTORY, l.json.max_bytes as u64)?;
    let rr = reference(INVENTORY, &inv, INVENTORY_FORMAT)?;
    if pin.is_some_and(|p| p != rr.sha256.as_str()) {
        return Err(invalid("expected inventory sha256 mismatch"));
    }
    let invfile = Files::from([(INVENTORY.into(), inv)]);
    let set = set(&invfile, l)?;
    let entries = critx_wire::read_bound_inventory(&rr, &set, l)?;
    let allowed = entries
        .iter()
        .map(|b| b.key.as_str())
        .chain([INVENTORY])
        .collect::<BTreeSet<_>>();
    if let Some(k) = names(root, l, false)?
        .iter()
        .find(|k| !allowed.contains(k.as_str()))
    {
        return Err(invalid(format!("unlisted payload: {k}")));
    }
    let matches = critx_wire::verify_inventory(
        &rr,
        &set,
        entries
            .iter()
            .filter_map(|b| stream(root, &b.key).ok().map(|f| (b.key.clone(), f))),
        l,
    )?;
    for (b, status) in matches {
        let problem = match status {
            critx_wire::BodyStatus::Match => continue,
            critx_wire::BodyStatus::MissingBody => "missing package file",
            critx_wire::BodyStatus::BindingMismatch => "file differs from its inventory binding",
        };
        return Err(invalid(format!(
            "{}: {problem}; restore the inventoried bytes",
            b.key
        )));
    }
    // Read selected bodies again against their bindings; dispatch never reopens the package.
    let bindings = entries
        .iter()
        .map(|b| (b.key.as_str(), b))
        .collect::<BTreeMap<_, _>>();
    let fetch = |k: &str| -> Result<Vec<u8>> {
        let b = bindings.get(k).ok_or_else(|| needed(k))?;
        let bytes = read(root, k, b.byte_len)?;
        if binding(k, &bytes)? != **b {
            return Err(invalid(format!("binding mismatch: {k}")));
        }
        Ok(bytes)
    };
    let mut f = Files::from([(MANIFEST.to_owned(), fetch(MANIFEST)?)]);
    let m: Manifest = json(body(&f, MANIFEST)?, l)?;
    let mut keys: BTreeSet<&Key> = m
        .subjects
        .iter()
        .chain(&m.inputs)
        .chain(&m.adapters)
        .chain([&m.policy, &m.profile])
        .collect();
    for c in &m.checks {
        keys.extend(&c.inputs);
        for o in &c.outputs {
            if let Comparison::Exact(k) = &o.rule {
                keys.insert(k);
            }
        }
        for stage in &c.stages {
            let k = stage.selection_run.as_str();
            f.insert(k.into(), fetch(k)?);
            let r = sender(&f, k, l)?;
            if let Some(pin) = &r.plan
                && !f.contains_key(pin.key.as_str())
            {
                f.insert(pin.key.to_string(), fetch(pin.key.as_str())?);
            }
            if let Some(receipt) = &r.tool_receipt {
                for k in receipt.outputs.values().flatten() {
                    if !f.contains_key(k.as_str()) {
                        f.insert(k.to_string(), fetch(k.as_str())?);
                    }
                }
            }
            let inv = r.inputs.key.as_str();
            f.insert(inv.into(), fetch(inv)?);
            let data_only = catalog::tool(&stage.stage_id)?.data_only;
            for b in critx_wire::read_inventory(body(&f, inv)?, l)? {
                let k = b.key.as_str();
                if (k.starts_with("suites/")
                    || k == "nextest.toml"
                    || (!data_only && replay::cargo_input(k)))
                    && !f.contains_key(k)
                {
                    f.insert(k.into(), fetch(k)?);
                }
            }
            if let Some(selection) = &r.selection {
                for k in selection
                    .subjects
                    .values()
                    .flatten()
                    .chain(selection.inputs.values().flatten())
                    .chain(selection.expected_members.iter().flatten())
                    .chain(selection.scan_subjects.iter().flatten())
                    .chain(selection.mapping.iter())
                    .chain([&selection.catalog_entry, &selection.policy])
                {
                    if !f.contains_key(k.as_str()) {
                        f.insert(k.to_string(), fetch(k.as_str())?);
                    }
                }
            }
        }
    }
    for k in keys {
        if !f.contains_key(k.as_str()) {
            f.insert(k.to_string(), fetch(k.as_str())?);
        }
    }
    admit(&m, &f, l)?;
    Ok((f, m))
}
fn stage_definitions(f: &Files, suite: &catalog::Suite, target: &str) -> Result<[Bytes; 2]> {
    let suite_key = format!("suites/{}.toml", suite.id);
    let bytes = body(f, &suite_key)?;
    let bound = binding(&suite_key, bytes)?;
    if bytes != catalog::entry(&suite_key)? {
        // A sender may bind the exact pre-ARM expansion definition, but not for a
        // target it did not declare. Fresh replay always writes the installed definition.
        let prior = include_str!("../catalog/superseded/suite-targets.sha256")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .any(|(id, digest)| id == suite.id && digest == bound.sha256.as_str());
        if !prior
            || !toml::from_slice::<catalog::Suite>(bytes).is_ok_and(|mut s| {
                let targets = std::mem::replace(&mut s.targets, suite.targets.clone());
                &s == suite
                    && targets.iter().any(|t| t == target)
                    && targets.iter().all(|t| suite.targets.contains(t))
            })
        {
            return Err(invalid(format!(
                "installed definition mismatch: {suite_key}"
            )));
        }
    }
    let next = body(f, "nextest.toml")?;
    if next != catalog::NEXT {
        return Err(invalid("installed definition mismatch: nextest.toml"));
    }
    Ok([bound, binding("nextest.toml", next)?])
}
fn admit(m: &Manifest, f: &Files, l: &Limits) -> Result<()> {
    if m.format != FORMAT || m.checks.is_empty() {
        return Err(invalid("nonempty verification manifest required"));
    }
    if !critx_protocol::BUILTIN_PROFILES
        .iter()
        .any(|(k, b)| *k == m.profile.as_str() && f.get(*k).is_some_and(|v| v.as_slice() == *b))
    {
        return Err(invalid("installed profile mismatch"));
    }
    for k in m.inputs.iter().chain(&m.subjects) {
        body(f, k.as_str())?;
    }
    for k in m.adapters.iter().chain([&m.policy]) {
        if body(f, k.as_str())? != catalog::entry(k.as_str())? {
            return Err(invalid(format!("installed definition mismatch: {k}")));
        }
    }
    let mut seen = BTreeSet::new();
    let mut adapters = BTreeSet::new();
    let mut subjects = BTreeSet::new();
    let mut inputs = BTreeSet::new();
    let mut policies = BTreeSet::new();
    let view = set(f, l)?;
    for c in &m.checks {
        let s = catalog::suite(&c.id)?;
        if c.cell_id != catalog::cell_id(&s, &c.target)
            || !seen.insert(&c.cell_id)
            || c.revision != s.revision
            || c.features != s.features
            || !s.targets.contains(&c.target)
            || c.stages.iter().map(|s| &s.stage_id).ne(&s.stages)
        {
            return Err(invalid(format!(
                "cell or stage selection mismatch: {}",
                c.cell_id
            )));
        }
        let mut cell_inputs = BTreeSet::new();
        let mut roles = BTreeSet::new();
        let mut attempt = None;
        let suite_key = key(&format!("suites/{}.toml", s.id))?;
        let mut definitions = None;
        for st in &c.stages {
            let t = catalog::tool(&st.stage_id)?;
            let r = sender(f, st.selection_run.as_str(), l)?;
            let prefix =
                r.id.strip_suffix(&format!("-{}", t.id))
                    .ok_or_else(|| invalid("sender attempt ID"))?;
            let identity = (r.work_id.clone(), prefix.to_string());
            if attempt.as_ref().is_some_and(|a| a != &identity) {
                return Err(invalid("foreign cell attempt"));
            }
            attempt = Some(identity);
            let mut expected = catalog::selection(&s, &t, &c.target)?;
            if r.selection
                .as_ref()
                .is_some_and(|s| s.inputs.contains_key("environment"))
            {
                expected
                    .inputs
                    .insert("environment".into(), vec![key(catalog::ENVIRONMENT)?]);
            }
            // The sender's listed Cargo configuration is carried as descriptors in the package.
            if t.declares_listed_configuration()
                && let Some(listed) = r
                    .selection
                    .as_ref()
                    .and_then(|s| s.inputs.get(crate::cargo_config::ROLE))
            {
                expected
                    .inputs
                    .insert(crate::cargo_config::ROLE.into(), listed.clone());
            }
            if let Some(m) = &t.members {
                let attempt =
                    r.id.strip_suffix(&format!("-{}", t.id))
                        .ok_or_else(|| invalid("stage attempt"))?;
                expected.expected_members = Some(vec![key(&format!("{attempt}-{m}"))?]);
            }
            adapters.extend(adapter_keys(&t)?);
            subjects.extend(expected.subjects.values().flatten().cloned());
            cell_inputs.extend(expected.inputs.values().flatten().cloned());
            policies.insert(expected.policy.clone());
            if !r
                .selection
                .as_ref()
                .is_some_and(|sel| catalog::selection_matches(&expected, sel))
                || r.target != c.target
                || r.cell_id.as_ref() != Some(&c.cell_id)
                || r.stage_id.as_ref() != Some(&st.stage_id)
            {
                return Err(invalid(format!(
                    "sender selection mismatch: {}",
                    st.stage_id
                )));
            }
            if sender_profile(&r, f, l)?
                != reference(
                    m.profile.as_str(),
                    body(f, m.profile.as_str())?,
                    critx_protocol::Profile::FORMAT,
                )?
            {
                return Err(invalid("sender profile mismatch"));
            }
            let entries = critx_wire::read_bound_inventory(&r.inputs, &view, l)?;
            let by_key = entries
                .iter()
                .map(|b| (&b.key, b))
                .collect::<BTreeMap<_, _>>();
            if !t.data_only
                || by_key.contains_key(&suite_key)
                || by_key.contains_key(&key("nextest.toml")?)
            {
                let bound = match &definitions {
                    Some(bound) => bound,
                    None => definitions.insert(stage_definitions(f, &s, &c.target)?),
                };
                for definition in bound {
                    if by_key.get(&definition.key).copied() != Some(definition) {
                        return Err(invalid(format!(
                            "installed definition mismatch: {}",
                            definition.key
                        )));
                    }
                }
            }
            for k in expected
                .inputs
                .values()
                .flatten()
                .chain(expected.subjects.values().flatten())
                .chain([&expected.catalog_entry, &expected.policy])
                .chain(expected.mapping.iter())
                .chain(expected.expected_members.iter().flatten())
            {
                view.bind_bytes(by_key.get(k).ok_or_else(|| needed(k.as_str()))?)?;
            }
            for k in [&expected.catalog_entry, &expected.policy]
                .into_iter()
                .chain(expected.mapping.iter())
            {
                if body(f, k.as_str())? != catalog::entry(k.as_str())? {
                    return Err(invalid(format!("installed definition mismatch: {k}")));
                }
            }
            let receipt = r
                .tool_receipt
                .as_ref()
                .ok_or_else(|| needed("sender tool_receipt"))?;
            if t.data_only
                && (receipt.argv != t.argv
                    || !matches!(receipt.termination, critx_protocol::Termination::Code(0)))
            {
                return Err(invalid("sender command or termination mismatch"));
            }
            if receipt.inputs != expected.inputs
                || receipt.tool.id != st.tool
                || st.tool != t.id
                || receipt.tool.version != st.version
                || (t.identity.is_some() && st.version != t.tool)
                || receipt.tool.sha256 != st.tool_sha256
            {
                return Err(invalid("sender tool identity mismatch"));
            }
            if let Some(identity) = &t.identity {
                let installed = binding(identity, catalog::entry(identity)?)?;
                if st.tool_sha256 != installed.sha256
                    || by_key.get(&installed.key).copied() != Some(&installed)
                {
                    return Err(invalid("installed tool digest mismatch"));
                }
            }
            for role in &t.required_outputs {
                let outs = c
                    .outputs
                    .iter()
                    .filter(|o| o.stage_id == st.stage_id && o.role == *role)
                    .collect::<Vec<_>>();
                let [o] = outs.as_slice() else {
                    return Err(invalid(format!("missing or ambiguous output: {role}")));
                };
                roles.insert((&o.stage_id, &o.role));
                if o.format != t.outputs[role].dialect {
                    return Err(invalid("output dialect mismatch"));
                }
                if !t.data_only {
                    if !matches!(&o.rule,Comparison::Evaluate(p) if p==&t.policy) {
                        return Err(invalid("stage evaluation policy mismatch"));
                    }
                    let ks = receipt.outputs.get(role).ok_or_else(|| needed(role))?;
                    if let [k] = ks.as_slice()
                        && r.outputs
                            .contains(&binding(k.as_str(), body(f, k.as_str())?)?)
                    {
                        continue;
                    }
                    return Err(invalid("evaluated output not bound to its stage and role"));
                }
                let Comparison::Exact(k) = &o.rule else {
                    return Err(invalid("local preset requires exact comparison"));
                };
                if receipt.outputs.get(role).map(Vec::as_slice) != Some(std::slice::from_ref(k))
                    || !r
                        .outputs
                        .contains(&binding(k.as_str(), body(f, k.as_str())?)?)
                {
                    return Err(invalid(format!(
                        "baseline not bound to stage {} role {role}: {k}",
                        st.stage_id
                    )));
                }
            }
        }
        if cell_inputs.iter().ne(&c.inputs) {
            return Err(invalid("cell input selection mismatch"));
        }
        inputs.extend(cell_inputs);
        if roles.len() != c.outputs.len() {
            return Err(invalid("surplus output rule"));
        }
    }
    if adapters.len() != m.adapters.len()
        || inputs.len() != m.inputs.len()
        || subjects.len() != m.subjects.len()
        || !policies.contains(&m.policy)
        || adapters != m.adapters.iter().cloned().collect()
        || subjects != m.subjects.iter().cloned().collect()
        || inputs != m.inputs.iter().cloned().collect()
    {
        return Err(invalid("manifest definition or input selection mismatch"));
    }
    Ok(())
}
pub(crate) fn inspect_manifest(path: &Path, l: &Limits) -> Result<Report> {
    let root = path
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| invalid(MANIFEST))?;
    if root.join(MANIFEST) != path {
        return Err(invalid(MANIFEST));
    }
    let (_, m) = load(root, None, l)?;
    Ok(Report {
        exit: 0,
        detail: json!({"inventory":"self_consistency","manifest":m,"dispatched":false}),
    })
}
/// Resolve plan bindings from the same workspace root as `check`.
fn frozen_cells(path: &Path, limits: &Limits) -> Result<(RecordRef, BTreeSet<String>)> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let root = dir
        .ancestors()
        .find(|p| p.join(".critx").is_dir())
        .unwrap_or(&dir);
    let file = dir.join(crate::simple_key(path)?);
    let key = file
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("plan key"))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let pin = reference(
        &key,
        &read(root, &key, limits.json.max_bytes as u64)?,
        critx_protocol::Plan::FORMAT,
    )?;
    let mut options = RunOptions::new(root, root);
    options.basis = crate::Basis::Plan(&pin);
    options.limits = *limits;
    let plan = crate::basis::PlanBasis::load(&options)?.ok_or_else(|| needed("plan"))?;
    let mut expected = BTreeSet::new();
    for c in plan.plan.cells.iter().flatten() {
        let s = catalog::suite(&c.suite)?;
        if !s.targets.contains(&c.target)
            || c.features != s.features
            || c.id != catalog::cell_id(&s, &c.target)
            || !expected.insert(c.id.clone())
        {
            return Err(invalid("plan cell differs from installed selection"));
        }
    }
    if expected.is_empty() {
        return Err(invalid("plan has no frozen verification cells"));
    }
    Ok((pin, expected))
}
/// Re-run the installed preset in new scratch. The package never supplies a command.
pub fn verify(root: &Path, output: &Path, o: &VerifyOptions<'_>) -> Result<Report> {
    let (f, m) = load(root, o.expected_inventory_sha256, &o.limits)?;
    if o.plan.is_none() && m.profile.as_str() != critx_protocol::BUILTIN_PROFILES[0].0 {
        return Err(invalid(
            "selected verification profile differs from sender profile",
        ));
    }
    let presets = catalog::preset_cells()?;
    let observed = o.preset.is_none() && o.plan.is_none();
    let scope = o
        .preset
        .unwrap_or(if observed { "observed" } else { "plan" });
    let (plan, mut expected) = match (o.preset, o.plan) {
        (Some(_), Some(_)) => return Err(invalid("select one of --preset and --plan")),
        (Some(name), None) => (
            None,
            presets
                .get(name)
                .cloned()
                .ok_or_else(|| invalid(format!("unknown verification preset: {name}")))?,
        ),
        (None, Some(path)) => {
            let (pin, cells) = frozen_cells(path, &o.limits)?;
            (Some(pin), cells)
        }
        (None, None) => (None, BTreeSet::new()),
    };
    let completeness = if observed {
        let supplied: BTreeSet<_> = m.checks.iter().map(|c| c.cell_id.clone()).collect();
        presets
            .iter()
            .filter(|(_, matrix)| matrix.is_superset(&supplied))
            .min_by_key(|(_, matrix)| matrix.len())
            .map_or_else(
                || "observed checks only; completeness requires --plan".to_owned(),
                |(name, _)| format!("observed checks only; completeness requires --preset {name}"),
            )
    } else {
        format!("selected matrix: {scope}")
    };
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    if parent.starts_with(root.canonicalize()?) {
        return Err(invalid("evidence must be outside the package"));
    }
    fs::create_dir(output)?;
    let tmp = tempfile::tempdir_in(output)?;
    let mut rows = Vec::new();
    let mut exit = 0;
    for c in &m.checks {
        let required = expected.remove(&c.cell_id);
        let mut row = json!({"cell_id":c.cell_id});
        if let Some(pin) = &plan {
            let mut matches = true;
            for stage in &c.stages {
                let recorded = sender(&f, stage.selection_run.as_str(), &o.limits)?.plan;
                matches &= recorded.as_ref().is_some_and(|r| {
                    r.sha256 == pin.sha256 && r.byte_len == pin.byte_len && r.format == pin.format
                });
                if recorded.as_ref().is_some_and(|r| r.key != pin.key) {
                    row["selected_plan_key"] = json!(pin.key);
                }
                row["recorded_plans"][stage.stage_id.as_str()] = json!(recorded);
            }
            if required && !matches {
                exit = worse(exit, 2);
                row["blocked"] = json!("recorded under another plan or none");
                rows.push(row);
                continue;
            }
        }
        let data_only = c
            .stages
            .iter()
            .map(|st| catalog::tool(&st.stage_id).map(|t| t.data_only))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .all(|b| b);
        if !required && (!observed || (!data_only && !o.allow_package_code)) {
            row["required"] = json!(false);
            row["reason"] = json!(if observed {
                exit = worse(exit, 2);
                "observed default checks are data-only; --allow-package-code required for code stages"
            } else {
                "outside selected matrix"
            });
            rows.push(row);
            continue;
        }
        if (!data_only && !o.allow_package_code) || c.target != HOST {
            let reason = if c.target == HOST {
                "stage may execute subject code; --allow-package-code required"
            } else {
                "matching native runner required"
            };
            exit = worse(exit, 2);
            row["blocked"] = json!(reason);
            rows.push(row);
            continue;
        }
        let replay = match Replay::new(&f, c, &o.limits) {
            Ok(replay) => replay,
            Err(error) => {
                exit = worse(exit, 2);
                row.as_object_mut()
                    .ok_or_else(|| invalid("cell row"))?
                    .insert("blocked".into(), json!(error.to_string()));
                rows.push(row);
                continue;
            }
        };
        let w = tmp.path().join(&c.cell_id);
        fs::create_dir(&w)?;
        for input in &c.inputs {
            put(&w, input.as_str(), body(&f, input.as_str())?)?;
        }
        let evidence = output.join(&c.cell_id);
        let mut opts = RunOptions::new(&w, &evidence);
        opts.limits = o.limits;
        opts.scratch = Some(tmp.path());
        opts.replay = Some(&replay);
        let rr = match execute(&c.id, &opts, Some(body(&f, MANIFEST)?)) {
            Ok(report) => report,
            Err(error) => {
                exit = worse(exit, 2);
                row.as_object_mut()
                    .ok_or_else(|| invalid("cell row"))?
                    .insert("blocked".into(), json!(error.to_string()));
                rows.push(row);
                continue;
            }
        };
        let mut sender_runs = Vec::new();
        for st in &c.stages {
            let original = sender(&f, st.selection_run.as_str(), &o.limits)?;
            sender_runs
                .push(json!({"stage":st.stage_id,"work_id":original.work_id,"run_id":original.id}));
        }
        row.as_object_mut()
            .ok_or_else(|| invalid("cell row"))?
            .insert("sender_runs".into(), json!(sender_runs));
        exit = worse(exit, rr.exit);
        let mut reproduction = Vec::new();
        for o in &c.outputs {
            let Comparison::Exact(k) = &o.rule else {
                // Evaluation uses the fresh stage's installed reader and policy, not byte equality.
                continue;
            };
            let row = rr.detail["attempted_stages"]
                .as_array()
                .and_then(|v| v.iter().rev().find(|r| r["stage"] == o.stage_id))
                .and_then(|v| v["run"].as_str())
                .ok_or_else(|| needed("fresh run"))?;
            let raw = read(&evidence, row, opts.limits.json.max_bytes as u64)?;
            // The fresh record is the one dispatch wrote, by the binding it reported.
            let written = rr
                .detail
                .get("attempted_stages")
                .and_then(serde_json::Value::as_array)
                .and_then(|v| {
                    v.iter()
                        .rev()
                        .find(|r| r.get("run").and_then(serde_json::Value::as_str) == Some(row))
                })
                .and_then(|r| r.get("run_binding").cloned())
                .and_then(|b| serde_json::from_value::<Bytes>(b).ok());
            if written != Some(binding(row, &raw)?) {
                return Err(invalid("fresh run differs from the record dispatch wrote"));
            }
            let Record::Run(r) = critx_protocol::decode(Run::FORMAT, &raw, &opts.limits)? else {
                return Err(invalid("fresh run"));
            };
            let actual = r
                .tool_receipt
                .as_ref()
                .and_then(|t| t.outputs.get(&o.role))
                .and_then(|ks| ks.first())
                .and_then(|k| r.outputs.iter().find(|b| &b.key == k));
            let baseline = binding(k.as_str(), body(&f, k.as_str())?)?;
            let identical =
                actual.map(|b| b.sha256 == baseline.sha256 && b.byte_len == baseline.byte_len);
            if identical != Some(true) {
                exit = worse(exit, if identical.is_some() { 1 } else { 2 })
            }
            reproduction.push(json!({"stage":o.stage_id,"role":o.role,"exact":identical}));
        }
        row["reproduction"] = json!(reproduction);
        row["fresh"] = json!(rr);
        rows.push(row);
    }
    for missing in expected {
        exit = worse(exit, 2);
        rows.push(json!({"cell_id":missing,"blocked":format!("required cell not in package (matrix: {scope})")}));
    }
    Ok(Report {
        exit,
        detail: json!({"inventory":if o.expected_inventory_sha256.is_some(){"sender_inventory_correspondence"}else{"self_consistency"},"scope":scope,"completeness":completeness,"cells":rows}),
    })
}
