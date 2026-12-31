//! Project bounded policy and host data without executing commands from the workspace.
use super::{
    BTreeMap, BTreeSet, GraphError, Limits, Path, RepositoryRoot, Value, invalid, json, sha256_hex,
    snapshot,
};
use crate::{
    guidelines, lifecycle,
    repo_graph::{put, scan},
    verify,
};
use critx_protocol::RiskClass;
use critx_wire::parse_bounded_json;

const TEMPLATE: &str = "crates/critx-workflow/assets/hosts/critx-host.json";
const LOCK: &str = "critx-guidelines.lock";

fn read(root: &RepositoryRoot, key: &str) -> Result<Vec<u8>, GraphError> {
    let path = root.require_file(Path::new(key)).map_err(invalid)?;
    scan::read_bounded_regular(&path, scan::MAX_SOURCE_BYTES, key)
}

fn parse(bytes: &[u8]) -> Result<Value, GraphError> {
    parse_bounded_json(bytes, Limits::default().json).map_err(invalid)
}

fn rules(
    root: &RepositoryRoot,
    policy: &lifecycle::BriefPolicy,
    missing: &mut BTreeSet<&str>,
) -> Result<BTreeSet<String>, GraphError> {
    let mut ids = BTreeSet::new();
    if root.canonical_path().join(LOCK).is_file() {
        let bytes = read(root, LOCK)?;
        let lock = parse(&bytes)?;
        if let Some(dir) = &policy.guidelines {
            let source = root.resolve(Path::new(dir)).map_err(invalid)?;
            ids = guidelines::locked_rules(&source, &bytes).map_err(invalid)?;
        } else {
            // The compact v1.3 lock contains only digests. Ship an orientation
            // subset for that exact policy, never for a different revision.
            let index = parse(include_bytes!("../../../assets/brief-invariants.json"))?;
            if lock
                == *index
                    .get("lock")
                    .ok_or_else(|| invalid("missing Guidelines lock"))?
            {
                ids = serde_json::from_value(
                    index
                        .get("ids")
                        .ok_or_else(|| invalid("missing Guidelines ids"))?
                        .clone(),
                )
                .map_err(invalid)?;
            }
        }
    }
    if ids.is_empty() {
        missing.insert("guidelines");
    }
    for key in &policy.rules {
        if Path::new(key).extension().is_some_and(|ext| ext == "json") {
            let bytes = read(root, key)?;
            guidelines::collect_ids(&parse(&bytes)?, &mut ids);
        }
    }
    for id in &policy.checks {
        guidelines::collect_ids(&json!({"id":id}), &mut ids);
    }
    Ok(ids)
}

pub(super) fn policy(
    root: &RepositoryRoot,
    snap: &snapshot::Snapshot,
    missing: &mut BTreeSet<&str>,
) -> Result<(Vec<Value>, BTreeSet<String>), GraphError> {
    let policy = lifecycle::brief_policy(root).map_err(invalid)?;
    let ids = rules(root, &policy, missing)?;
    let mut paths = BTreeMap::new();
    for (key, b) in &snap.files {
        let kind = if matches!(key.as_str(), "ci/lint-sites.tsv" | "ci/lint-sites.toml") {
            "lint"
        } else if key.ends_with("proofs/kani/Cargo.toml") {
            "kani"
        } else if Path::new(key).extension().is_some_and(|ext| ext == "lean") {
            "lean"
        } else if key.ends_with("replay-inputs.sha256") || key.ends_with("proofs/production.json") {
            "replay"
        } else if key.starts_with(".critx/profiles/") {
            "profile"
        } else {
            continue;
        };
        paths.insert(key.as_str(), (kind, Some(&b.sha256), policy.floor(key)));
    }
    let profile = &policy.profile;
    let key = profile.key.as_str();
    paths.insert(key, ("profile", Some(&profile.sha256), policy.floor(key)));
    for (pattern, risk) in &policy.patterns {
        let entry = paths
            .entry(pattern)
            .or_insert(("profile", None, policy.minimum));
        entry.2 = entry.2.max(*risk);
    }
    for prefix in lifecycle::PROTECTED {
        paths
            .entry(prefix)
            .or_insert(("profile", None, policy.floor(prefix)));
    }
    let mut protected = Vec::new();
    for (pattern, (kind, binding, floor)) in paths {
        let mut row = json!({"pattern":pattern,"kind":kind});
        if floor != RiskClass::Routine {
            put(&mut row, "floor", json!(floor))?;
        }
        if let Some(binding) = binding {
            put(&mut row, "binding", json!(binding))?;
        }
        protected.push(row);
    }
    protected.sort_by_key(|r| {
        (
            r["floor"] != "severe",
            r["pattern"] != key,
            r["binding"].is_null(),
        )
    });
    Ok((protected, ids))
}

type Features = BTreeMap<String, Vec<String>>;

fn features(root: &RepositoryRoot, host: &Value) -> Result<Features, GraphError> {
    #[cfg(feature = "host")]
    if let Some(installed) = crate::host::installed_features(root.canonical_path()) {
        return Ok(installed);
    }
    let probes = host
        .pointer("/probes/critx-workflow/features")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("missing Workflow capability probes"))?;
    let result = lifecycle::execute(root, lifecycle::Operation::Capabilities);
    let caps = result
        .pointer("/result/features")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("missing Workflow capabilities"))?;
    let mut names = BTreeSet::new();
    for probe in probes {
        let name = probe["name"]
            .as_str()
            .ok_or_else(|| invalid("missing feature name"))?;
        if caps.get(&name.replace('-', "_")) == Some(&Value::Bool(true)) {
            names.insert(name.to_owned());
        }
    }
    Ok(BTreeMap::from([(
        "critx-workflow".into(),
        names.into_iter().collect(),
    )]))
}

#[derive(serde::Serialize)]
pub(super) struct Environment {
    host: Features,
    guard: Option<(String, u32, u32)>,
}

pub(super) fn environment(root: &RepositoryRoot) -> Result<Environment, GraphError> {
    let mut host = Features::new();
    let mut guard = None;
    if let Some(key) = ["critx-host.json", TEMPLATE]
        .into_iter()
        .find(|k| root.canonical_path().join(k).is_file())
    {
        let binding = parse(&read(root, key)?)?;
        if binding.get("format").and_then(Value::as_str) != Some("critx-host/1") {
            return Err(invalid("invalid host format"));
        }
        host = features(root, &binding)?;
        if let Some(g) = binding.get("guard") {
            let (id, memory, seconds): (String, u32, u32) =
                serde_json::from_value(json!([g["id"], g["memory_mib"], g["seconds"]]))
                    .map_err(invalid)?;
            if memory == 0 || seconds == 0 {
                return Err(invalid("invalid guard limits"));
            }
            guard = Some((id, memory, seconds));
        }
    }
    // Describe a pinned repository guard even when the current shell
    // selects a different external implementation for other commands.
    let local = root
        .canonical_path()
        .join("tools/scripts/guarded-validation.py");
    let path = if local.is_file() {
        local
    } else {
        verify::guard_path(root)
    };
    if guard.is_none()
        && path.is_file()
        && sha256_hex(&scan::read_bounded_regular(&path, 1 << 20, "guard")?).as_str()
            == verify::GUARD
    {
        guard = Some((
            "guarded-validation.py".into(),
            verify::MEMORY.try_into().map_err(invalid)?,
            verify::SECONDS.try_into().map_err(invalid)?,
        ));
    }
    Ok(Environment { host, guard })
}

impl Environment {
    pub(super) fn project(
        self,
        build: &mut Value,
        names: &BTreeMap<String, String>,
        missing: &mut BTreeSet<&str>,
    ) -> Result<(), GraphError> {
        if let Some((id, memory, seconds)) = self.guard {
            build["guard"] = json!(id);
            build["memory_mib"] = json!(memory);
            build["seconds"] = json!(seconds);
        } else {
            missing.insert("guard");
        }
        if self.host.is_empty() {
            missing.insert("host");
        }
        let sets = build["feature_sets"]
            .as_array_mut()
            .ok_or_else(|| invalid("feature sets"))?;
        for (tool, features) in self.host.into_iter().rev() {
            let package = names.get(&tool).unwrap_or(&tool);
            sets.insert(0,json!({"id":format!("host:{tool}"),"package":package,"defaults":false,"features":features}));
        }
        Ok(())
    }
}
