use super::records::*;
use super::{AdmittedPolicy, IsolationEvidence};
use critx_state::governance::{AuthenticatedPrincipal, Governance};
use critx_state::records::{Action, Scope};
use critx_wire::{Digest, validate_reference};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Exact supplied source; parsing neither discovers files nor reads a live profile.
#[derive(Debug, Clone)]
pub struct Layer {
    source: Source,
    config: Arc<Config>,
}
impl Layer {
    pub fn parse(kind: LayerKind, path: &str, bytes: &[u8]) -> Result<Self> {
        validate_reference(path, "config source")?;
        let config = Config::parse(bytes)?;
        Ok(Self {
            source: Source {
                layer: kind,
                path: path.into(),
                revision: config.revision,
                sha256: Digest::from_bytes(bytes),
                bytes: bytes.len() as u64,
            },
            config: Arc::new(config),
        })
    }
    /// Missing explicitly selected inputs fail; only an optional conventional input
    /// can be absent. A malformed present optional file is still an error.
    pub fn supplied(
        kind: LayerKind,
        path: &str,
        bytes: Option<&[u8]>,
        explicitly_selected: bool,
    ) -> Result<Option<Self>> {
        match bytes {
            Some(b) => Self::parse(kind, path, b).map(Some),
            None if !explicitly_selected => Ok(None),
            None => Err(AgentError::Invalid("missing explicitly selected config")),
        }
    }
    pub fn source(&self) -> &Source {
        &self.source
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
}

/// Immutable after admission; all getters borrow. Clones share the same snapshot.
#[derive(Debug, Clone)]
pub struct Snapshot(Arc<Resolution>);
impl Snapshot {
    pub fn resolution(&self) -> &Resolution {
        &self.0
    }
    pub fn digest(&self) -> &Digest {
        &self.0.effective_digest
    }
    pub fn explain(&self, pointer: &str) -> Option<&Origin> {
        self.0.origins.get(pointer)
    }
    pub fn role(&self, role: &str) -> Option<&ResolvedRole> {
        self.0.roles.get(role)
    }
    pub fn profiles(layers: &[Layer]) -> Result<Vec<String>> {
        Ok(Self::profile_names(layers)?.into_iter().collect())
    }
    fn profile_names(layers: &[Layer]) -> Result<BTreeSet<String>> {
        ordered(layers)?;
        let mut names = BTreeSet::new();
        for layer in layers {
            for (name, p) in &layer.config.profiles {
                match p {
                    Field::Set(_) => {
                        names.insert(name.clone());
                    }
                    Field::Delete => {
                        names.remove(name);
                    }
                    Field::Missing => {}
                }
            }
        }
        if names.len() > MAX_ENTRIES {
            return Err(AgentError::Invalid("merged profile bound"));
        }
        Ok(names)
    }
    /// Separate current effect admission. Preferences/policy admission never grant
    /// dispatch authority. Actual host session evidence is mandatory on every run.
    pub fn admit_dispatch(
        &self,
        role: &str,
        policy: &AdmittedPolicy,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        evidence: IsolationEvidence,
        now: u64,
    ) -> Result<Dispatch> {
        policy.recheck(g, now)?;
        if self.0.admitted_policy_digest != *policy.digest() {
            return Err(AgentError::Policy("snapshot policy changed"));
        }
        let resolved = self
            .role(role)
            .ok_or_else(|| AgentError::Unknown(role.into()))?;
        policy.validate_role(role, resolved)?;
        evidence.validate(resolved, self.digest(), policy, now)?;
        let scope = Scope {
            mission: policy.mission.clone(),
            resource: role.into(),
            action: Action::RequestExecution,
            destination: Some(evidence.session_id.clone()),
            artifact: Some(self.digest().clone()),
        };
        let capability = g
            .authorize(actor, &scope, now)
            .map_err(super::policy::auth)?;
        Ok(Dispatch {
            snapshot: self.clone(),
            role: role.into(),
            evidence,
            capability,
            scope,
        })
    }
}
#[derive(Debug)]
pub struct Dispatch {
    snapshot: Snapshot,
    role: String,
    evidence: IsolationEvidence,
    capability: critx_state::governance::Capability,
    scope: Scope,
}
impl Dispatch {
    /// Digest of the actual admitted execution capability, separate from the preference snapshot.
    pub fn admission_digest(&self) -> &Digest {
        self.capability.binding()
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }
    pub fn role(&self) -> &ResolvedRole {
        &self.snapshot.0.roles[&self.role]
    }
    pub fn evidence(&self) -> &IsolationEvidence {
        &self.evidence
    }
    /// Recheck immediately before a new effect or resume; no grant renewal.
    pub fn recheck(&self, g: &Governance, policy: &AdmittedPolicy, now: u64) -> Result<()> {
        policy.recheck(g, now)?;
        if self.snapshot.0.admitted_policy_digest != *policy.digest() {
            return Err(AgentError::Policy("dispatch policy changed"));
        }
        g.recheck(&self.capability, &self.scope, now)
            .map_err(super::policy::auth)
    }
}

pub fn resolve(
    layers: &[Layer],
    policy: &AdmittedPolicy,
    g: &Governance,
    now: u64,
) -> Result<Snapshot> {
    Snapshot::profile_names(layers)?;
    policy.recheck(g, now)?;
    let mut selection = None;
    for (i, layer) in layers.iter().enumerate() {
        match &layer.config.selection {
            Field::Set(name) => selection = Some((name.clone(), i)),
            Field::Delete => selection = None,
            Field::Missing => {}
        }
    }
    let (selected, selection_source) =
        selection.ok_or(AgentError::Invalid("explicit profile selection required"))?;
    let mut origins = BTreeMap::new();
    let mut masks = BTreeMap::new();
    origins.insert(
        "/selected_profile".into(),
        Origin {
            source: selection_source,
            pointer: "/selection".into(),
            binding: None,
        },
    );
    let mut registry = serde_json::json!({"roles":{},"models":{},"contexts":{}});
    let mut assignments = Value::Object(Map::new());
    let mut exists = false;
    for (i, layer) in layers.iter().enumerate() {
        let data = serde_json::to_value(layer.config())?;
        for key in ["roles", "models", "contexts"] {
            merge(
                &mut registry[key],
                &data[key],
                &format!("/{key}"),
                &format!("/{key}"),
                i,
                &mut origins,
                &mut masks,
            );
            if registry[key]
                .as_object()
                .is_none_or(|m| m.len() > MAX_ENTRIES)
            {
                return Err(AgentError::Invalid("merged registry bound"));
            }
        }
        if let Some(profile) = data["profiles"].get(&selected) {
            let source_path = format!("/profiles/{}", escape(&selected));
            if deleted(profile) {
                exists = false;
                assignments = Value::Object(Map::new());
                clear(&mut origins, "/assignments");
                clear(&mut masks, "/assignments");
                masks.insert(
                    "/assignments".into(),
                    Origin {
                        source: i,
                        pointer: source_path,
                        binding: None,
                    },
                );
            } else {
                exists = true;
                masks.remove("/assignments");
                merge(
                    &mut assignments,
                    profile,
                    "/assignments",
                    &source_path,
                    i,
                    &mut origins,
                    &mut masks,
                );
            }
        }
        merge(
            &mut assignments,
            &data["role_overrides"],
            "/assignments",
            "/role_overrides",
            i,
            &mut origins,
            &mut masks,
        );
    }
    if !exists {
        return Err(AgentError::Unknown(selected));
    }
    let assignments = assignments
        .as_object()
        .ok_or(AgentError::Invalid("assignments object"))?;
    if assignments.len() > MAX_ENTRIES {
        return Err(AgentError::Invalid("resolved role bound"));
    }
    for required in policy
        .policy
        .required_roles
        .iter()
        .chain(policy.policy.obligations.iter().map(|o| &o.role))
    {
        if !assignments.contains_key(required) {
            return Err(AgentError::Policy("required role removed"));
        }
    }
    let mut roles = BTreeMap::new();
    for (id, value) in assignments {
        let mut value = value.clone();
        let model_id = value
            .get("model_ref")
            .and_then(Value::as_str)
            .ok_or(AgentError::Invalid("required model_ref missing"))?;
        let model_value = registry["models"]
            .get(model_id)
            .ok_or_else(|| AgentError::Unknown(model_id.into()))?;
        let model: Model = serde_json::from_value(model_value.clone())?;
        let model_path = format!("/models/{}", escape(model_id));
        let inference_path = format!("/assignments/{}/inference", escape(id));
        if !masks.contains_key(&inference_path) {
            let defaults = serde_json::to_value(&model.inference)?;
            let inference = value
                .as_object_mut()
                .ok_or(AgentError::Invalid("assignment object"))?
                .entry("inference")
                .or_insert_with(|| serde_json::json!({}));
            let inference = inference
                .as_object_mut()
                .ok_or(AgentError::Invalid("inference object"))?;
            for (key, default) in defaults
                .as_object()
                .ok_or(AgentError::Invalid("model inference object"))?
            {
                let path = format!("{inference_path}/{key}");
                if !inference.contains_key(key) && !masks.contains_key(&path) {
                    inference.insert(key.clone(), default.clone());
                    copy_origins(
                        &mut origins,
                        &format!("{model_path}/inference/{key}"),
                        &path,
                    );
                }
            }
        }
        let assignment: Assignment = serde_json::from_value(value)?;
        let context_value = registry["contexts"]
            .get(&assignment.context_ref)
            .ok_or_else(|| AgentError::Unknown(assignment.context_ref.clone()))?;
        let context: Context = serde_json::from_value(context_value.clone())?;
        let definition_ref: RawRef = serde_json::from_value(
            registry["roles"]
                .get(id)
                .ok_or_else(|| AgentError::Unknown(id.clone()))?
                .clone(),
        )?;
        let registered = policy
            .policy
            .definitions
            .get(&definition_ref.sha256)
            .ok_or_else(|| AgentError::Unknown(definition_ref.path.clone()))?;
        if registered.reference() != &definition_ref {
            return Err(AgentError::Invalid("role raw path/hash/length binding"));
        }
        let definition = registered.definition().clone();
        let resolved = ResolvedRole {
            definition_ref,
            definition,
            assignment,
            model,
            context,
        };
        policy.validate_role(id, &resolved)?;
        roles.insert(id.clone(), resolved);
    }
    // Expand shared registry origins into every effective role binding; retain
    // original config pointers rather than inventing merged-source provenance.
    for (id, role) in &roles {
        let path = format!("/roles/{}", escape(id));
        let source = origins
            .get(&path)
            .ok_or(AgentError::Invalid("definition origin missing"))?
            .source;
        copy_origins(&mut origins, &path, &format!("{path}/definition_ref"));
        let mut definition_origins = BTreeMap::new();
        record(
            &serde_json::to_value(&role.definition)?,
            &format!("{path}/definition"),
            "",
            source,
            &mut definition_origins,
        );
        for origin in definition_origins.values_mut() {
            origin.binding = Some(role.definition_ref.clone());
        }
        origins.extend(definition_origins);
        copy_origins(
            &mut origins,
            &format!("/assignments/{}", escape(id)),
            &format!("{path}/assignment"),
        );
        copy_origins(
            &mut origins,
            &format!("/models/{}", escape(&role.assignment.model_ref)),
            &format!("{path}/model"),
        );
        copy_origins(
            &mut origins,
            &format!("/contexts/{}", escape(&role.assignment.context_ref)),
            &format!("{path}/context"),
        );
    }
    // Only actual effective binding paths belong in per-field origins. Dormant
    // registries and the fold's internal assignment namespace are not result fields.
    origins.retain(|path, _| {
        if path == "/selected_profile" {
            return true;
        }
        let Some((role, field)) = path.strip_prefix("/roles/").and_then(|p| p.split_once('/'))
        else {
            return false;
        };
        roles.contains_key(role)
            && matches!(
                field.split('/').next(),
                Some("definition_ref" | "definition" | "assignment" | "model" | "context")
            )
    });
    let mut resolution = Resolution {
        format: RESOLUTION_FORMAT.into(),
        selected_profile: selected,
        sources: layers.iter().map(|l| l.source.clone()).collect(),
        origins,
        masks,
        roles,
        policy_bindings: policy.policy.bindings.clone(),
        admitted_policy_digest: policy.digest().clone(),
        diagnostics: vec![
            "preferences only; native dispatch and save require separate current authorization"
                .into(),
        ],
        effective_digest: Digest::from_bytes(&[]),
    };
    resolution.effective_digest = resolution.recompute_digest()?;
    Ok(Snapshot(Arc::new(resolution)))
}
fn ordered(layers: &[Layer]) -> Result<()> {
    if layers.is_empty()
        || layers.len() > 5
        || layers[0].source.layer != LayerKind::Installation
        || layers
            .windows(2)
            .any(|w| w[0].source.layer >= w[1].source.layer)
    {
        return Err(AgentError::Invalid(
            "explicit installation-first unique ordered layers required",
        ));
    }
    Ok(())
}
pub(super) fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn deleted(v: &Value) -> bool {
    v.get("$delete") == Some(&Value::Bool(true))
}
fn clear(map: &mut BTreeMap<String, Origin>, path: &str) {
    let prefix = format!("{path}/");
    map.retain(|k, _| k != path && !k.starts_with(&prefix));
}
fn record(
    value: &Value,
    target: &str,
    source: &str,
    index: usize,
    origins: &mut BTreeMap<String, Origin>,
) {
    origins.insert(
        target.into(),
        Origin {
            source: index,
            pointer: source.into(),
            binding: None,
        },
    );
    if let Some(m) = value.as_object() {
        for (k, v) in m {
            record(
                v,
                &format!("{target}/{}", escape(k)),
                &format!("{source}/{}", escape(k)),
                index,
                origins,
            );
        }
    }
    if let Some(a) = value.as_array() {
        for (i, v) in a.iter().enumerate() {
            record(
                v,
                &format!("{target}/{i}"),
                &format!("{source}/{i}"),
                index,
                origins,
            );
        }
    }
}
fn copy_origins(origins: &mut BTreeMap<String, Origin>, from: &str, to: &str) {
    let prefix = format!("{from}/");
    let copy: Vec<_> = origins
        .iter()
        .filter(|(k, _)| *k == from || k.starts_with(&prefix))
        .map(|(k, v)| (format!("{to}{}", &k[from.len()..]), v.clone()))
        .collect();
    origins.extend(copy);
}
/// Fold maps; arrays/scalars and union variant changes replace atomically.
fn merge(
    target: &mut Value,
    patch: &Value,
    path: &str,
    source: &str,
    index: usize,
    origins: &mut BTreeMap<String, Origin>,
    masks: &mut BTreeMap<String, Origin>,
) {
    if let Some(p) = patch.as_object() {
        let changed_variant = p.get("mode").is_some_and(Value::is_string)
            && target.get("mode").is_some_and(Value::is_string)
            && p.get("mode") != target.get("mode");
        if changed_variant || !target.is_object() {
            *target = Value::Object(Map::new());
            clear(origins, path);
            clear(masks, path);
        }
        for (k, v) in p {
            let dest = format!("{path}/{}", escape(k));
            let src = format!("{source}/{}", escape(k));
            if deleted(v) {
                if let Some(m) = target.as_object_mut() {
                    m.remove(k);
                }
                clear(origins, &dest);
                clear(masks, &dest);
                masks.insert(
                    dest,
                    Origin {
                        source: index,
                        pointer: src,
                        binding: None,
                    },
                );
            } else {
                masks.remove(&dest);
                if let Value::Object(map) = target {
                    let entry = map.entry(k.clone()).or_insert(Value::Null);
                    merge(entry, v, &dest, &src, index, origins, masks);
                }
            }
        }
        // The map node describes the last contributing source; leaves retain
        // their own exact sources, including inherited siblings.
        origins.insert(
            path.into(),
            Origin {
                source: index,
                pointer: source.into(),
                binding: None,
            },
        );
    } else {
        *target = patch.clone();
        clear(origins, path);
        clear(masks, path);
        record(patch, path, source, index, origins);
    }
}
