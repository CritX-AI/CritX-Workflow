use super::records::*;
use super::{AdmittedPolicy, Layer, Snapshot, resolve};
use critx_state::governance::{AuthenticatedPrincipal, Governance};
use critx_state::records::{Action, Scope};
use critx_wire::Digest;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy)]
pub enum AssignmentField {
    Model,
    Context,
    Inference,
    Temperature,
    TopP,
    MaxOutputTokens,
    Reasoning,
}
impl AssignmentField {
    fn path(self) -> &'static [&'static str] {
        match self {
            Self::Model => &["model_ref"],
            Self::Context => &["context_ref"],
            Self::Inference => &["inference"],
            Self::Temperature => &["inference", "temperature"],
            Self::TopP => &["inference", "top_p"],
            Self::MaxOutputTokens => &["inference", "max_output_tokens"],
            Self::Reasoning => &["inference", "reasoning"],
        }
    }
}
#[derive(Debug, Clone)]
pub enum Edit {
    Select(String),
    Override {
        role: String,
        patch: AssignmentPatch,
    },
    /// Remove a local override to expose lower sources, unlike Mask.
    Remove {
        role: String,
    },
    Mask {
        role: String,
    },
    ResetOverrides,
    RemoveField {
        role: String,
        field: AssignmentField,
    },
    MaskField {
        role: String,
        field: AssignmentField,
    },
}
fn edit(config: &mut Config, operation: &Edit) -> Result<()> {
    match operation {
        Edit::Select(name) => {
            critx_wire::validate_identifier(name, "profile")?;
            config.selection = Field::Set(name.clone());
        }
        Edit::Override { role, patch } => {
            critx_wire::validate_identifier(role, "role")?;
            let mut value = match config.role_overrides.get(role) {
                Some(Field::Set(p)) => serde_json::to_value(p)?,
                _ => serde_json::json!({}),
            };
            overlay(&mut value, &serde_json::to_value(patch)?);
            config
                .role_overrides
                .insert(role.clone(), Field::Set(serde_json::from_value(value)?));
        }
        Edit::Remove { role } => {
            config.role_overrides.remove(role);
        }
        Edit::Mask { role } => {
            critx_wire::validate_identifier(role, "role")?;
            config.role_overrides.insert(role.clone(), Field::Delete);
        }
        Edit::RemoveField { role, field } | Edit::MaskField { role, field } => {
            critx_wire::validate_identifier(role, "role")?;
            let masking = matches!(operation, Edit::MaskField { .. });
            let mut value = match config.role_overrides.get(role) {
                Some(Field::Set(p)) => serde_json::to_value(p)?,
                _ => serde_json::json!({}),
            };
            let path = field.path();
            if path.len() == 2 && masking && !value[path[0]].is_object() {
                value[path[0]] = serde_json::json!({});
            }
            let parent = if path.len() == 2 {
                value.get_mut(path[0])
            } else {
                Some(&mut value)
            };
            if let Some(map) = parent.and_then(serde_json::Value::as_object_mut) {
                let key = path[path.len() - 1];
                if masking {
                    map.insert(key.into(), serde_json::json!({"$delete":true}));
                } else {
                    map.remove(key);
                }
            }
            config
                .role_overrides
                .insert(role.clone(), Field::Set(serde_json::from_value(value)?));
        }
        Edit::ResetOverrides => config.role_overrides.clear(),
    }
    config.revision = config
        .revision
        .checked_add(1)
        .ok_or(AgentError::Invalid("revision overflow"))?;
    Ok(())
}
fn overlay(target: &mut serde_json::Value, patch: &serde_json::Value) {
    if patch.get("$delete").is_some() || !patch.is_object() {
        *target = patch.clone();
        return;
    }
    if !target.is_object() || target.get("$delete").is_some() {
        *target = serde_json::json!({});
    }
    for (key, value) in patch.as_object().into_iter().flatten() {
        if let serde_json::Value::Object(map) = target {
            let entry = map.entry(key.clone()).or_insert(serde_json::Value::Null);
            overlay(entry, value);
        }
    }
}
/// Session commands mutate only this owned overlay. Persistent user inputs are
/// never rewritten by a switch/reset. Previously admitted Dispatch stays pinned.
#[derive(Debug)]
pub struct Session {
    layers: Vec<Layer>,
    current: Snapshot,
}
impl Session {
    pub fn new(
        mut layers: Vec<Layer>,
        policy: &AdmittedPolicy,
        g: &Governance,
        now: u64,
    ) -> Result<Self> {
        if !layers
            .iter()
            .any(|l| l.source().layer == LayerKind::Session)
        {
            layers.push(Layer::parse(
                LayerKind::Session,
                "session:agents",
                &Config::empty().encode()?,
            )?);
        }
        let current = resolve(&layers, policy, g, now)?;
        Ok(Self { layers, current })
    }
    pub fn snapshot(&self) -> &Snapshot {
        &self.current
    }
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }
    pub fn apply(
        &mut self,
        operation: Edit,
        policy: &AdmittedPolicy,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Preview> {
        let index = self
            .layers
            .len()
            .checked_sub(1)
            .ok_or(AgentError::Invalid("session layer missing"))?;
        if self.layers[index].source().layer != LayerKind::Session {
            return Err(AgentError::Invalid("session must be highest layer"));
        }
        let mut config = self.layers[index].config().clone();
        edit(&mut config, &operation)?;
        let bytes = config.encode()?;
        let scope = save_scope(policy, LayerKind::Session, "session:agents", &bytes);
        g.authorize(actor, &scope, now)
            .map_err(super::policy::auth)?;
        let mut layers = self.layers.clone();
        layers[index] = Layer::parse(LayerKind::Session, "session:agents", &bytes)?;
        let next = resolve(&layers, policy, g, now)?;
        let preview = Preview::between(&self.current, &next);
        self.layers = layers;
        self.current = next;
        Ok(preview)
    }
    /// Prepare, preview and bind one explicit persistence target. This does not
    /// write it or clear the session overlay; save never silently changes scope.
    pub fn prepare_save(
        &self,
        target: SaveTarget,
        operations: &[Edit],
        policy: &AdmittedPolicy,
        g: &Governance,
        now: u64,
    ) -> Result<PreparedSave> {
        if target.kind == LayerKind::Session {
            return Err(AgentError::Invalid("session is not a persistence target"));
        }
        critx_wire::validate_reference(&target.path, "save target")?;
        let index = self
            .layers
            .iter()
            .position(|l| l.source().layer == target.kind);
        let mut config = match index {
            Some(i) => {
                let layer = &self.layers[i];
                if layer.source().path != target.path
                    || target.expected.as_ref() != Some(&layer.source().sha256)
                {
                    return Err(AgentError::Conflict);
                }
                layer.config().clone()
            }
            None if target.expected.is_none() => Config::empty(),
            None => return Err(AgentError::Conflict),
        };
        if operations.is_empty() || operations.len() > 64 {
            return Err(AgentError::Invalid("save operation bound"));
        }
        for op in operations {
            edit(&mut config, op)?;
        }
        let bytes = config.encode()?;
        let layer = Layer::parse(target.kind, &target.path, &bytes)?;
        let mut layers = self.layers.clone();
        if let Some(i) = index {
            layers[i] = layer;
        } else {
            layers.push(layer);
            layers.sort_by_key(|l| l.source().layer);
        }
        let next = resolve(&layers, policy, g, now)?;
        Ok(PreparedSave {
            preview: Preview::between(&self.current, &next),
            scope: save_scope(policy, target.kind, &target.path, &bytes),
            policy_digest: policy.digest().clone(),
            target,
            bytes,
        })
    }
}
#[derive(Debug, Clone)]
pub struct SaveTarget {
    pub kind: LayerKind,
    pub path: String,
    pub expected: Option<Digest>,
}
#[derive(Debug, Clone)]
pub struct Preview {
    pub before: Digest,
    pub after: Digest,
    pub affected_future_roles: Vec<String>,
    pub in_flight_unchanged: bool,
}
impl Preview {
    fn between(before: &Snapshot, after: &Snapshot) -> Self {
        let mut changed = BTreeMap::new();
        for (id, role) in &before.resolution().roles {
            if after.role(id) != Some(role) {
                changed.insert(id.clone(), ());
            }
        }
        for (id, role) in &after.resolution().roles {
            if before.role(id) != Some(role) {
                changed.insert(id.clone(), ());
            }
        }
        Self {
            before: before.digest().clone(),
            after: after.digest().clone(),
            affected_future_roles: changed.into_keys().collect(),
            in_flight_unchanged: true,
        }
    }
}
#[derive(Debug)]
pub struct PreparedSave {
    preview: Preview,
    target: SaveTarget,
    bytes: Vec<u8>,
    scope: Scope,
    policy_digest: Digest,
}
impl PreparedSave {
    pub fn preview(&self) -> &Preview {
        &self.preview
    }
    pub fn target(&self) -> &SaveTarget {
        &self.target
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    /// Separate fresh authorization at commit, not cached preparation authority.
    pub fn commit(
        &self,
        store: &mut impl ConfigStore,
        policy: &AdmittedPolicy,
        g: &Governance,
        actor: &AuthenticatedPrincipal,
        now: u64,
    ) -> Result<Source> {
        policy.recheck(g, now)?;
        if self.policy_digest != *policy.digest() {
            return Err(AgentError::Policy("save policy changed"));
        }
        let capability = g
            .authorize(actor, &self.scope, now)
            .map_err(super::policy::auth)?;
        g.recheck(&capability, &self.scope, now)
            .map_err(super::policy::auth)?;
        store.compare_exchange(&self.target, &self.bytes)?;
        Ok(
            Layer::parse(self.target.kind, &self.target.path, &self.bytes)?
                .source()
                .clone(),
        )
    }
}
fn save_scope(policy: &AdmittedPolicy, kind: LayerKind, path: &str, bytes: &[u8]) -> Scope {
    let layer = match kind {
        LayerKind::Installation => "installation",
        LayerKind::Repository => "repository",
        LayerKind::Mission => "mission",
        LayerKind::User => "user",
        LayerKind::Session => "session",
    };
    Scope {
        mission: policy.mission.clone(),
        resource: format!("agents:config:{layer}"),
        action: Action::Govern,
        destination: Some(path.into()),
        artifact: Some(Digest::from_bytes(bytes)),
    }
}
/// A host store must atomically compare raw bytes/head and durably publish the
/// whole replacement, or fail. Implementations never authorize configuration.
pub trait ConfigStore {
    fn compare_exchange(&mut self, target: &SaveTarget, bytes: &[u8]) -> Result<()>;
}

/// Cooperating single-writer files CAS in an explicitly selected existing root.
/// No roots are discovered/created, and no installation or live path is implicit.
/// Qualified local filesystem required; stale lock recovery is a host decision.
#[derive(Debug)]
pub struct FilesConfigStore {
    root: PathBuf,
}
impl FilesConfigStore {
    pub fn open(root: &Path) -> Result<Self> {
        require_file_publication()?;
        let m = fs::symlink_metadata(root).map_err(io)?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(AgentError::Invalid("save root must be a real directory"));
        }
        Ok(Self {
            root: fs::canonicalize(root).map_err(io)?,
        })
    }
}
struct Lock {
    path: PathBuf,
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl ConfigStore for FilesConfigStore {
    fn compare_exchange(&mut self, target: &SaveTarget, bytes: &[u8]) -> Result<()> {
        require_file_publication()?;
        Config::parse(bytes)?;
        // A single bounded child filename prevents traversal and symlinked parents.
        let path = Path::new(&target.path);
        if path.components().count() != 1
            || !matches!(
                path.components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err(AgentError::Invalid(
                "save path must be one root-relative filename",
            ));
        }
        let destination = self.root.join(path);
        let lock_path = self.root.join(".agents-save.lock");
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    AgentError::Conflict
                } else {
                    io(e)
                }
            })?;
        let guard = Lock { path: lock_path };
        lock.sync_all().map_err(io)?;
        drop(lock);
        let old = match fs::symlink_metadata(&destination) {
            Ok(meta) => {
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || meta.len() > MAX_CONFIG_BYTES as u64
                {
                    return Err(AgentError::Invalid("save target type/size"));
                }
                let mut b = Vec::new();
                fs::File::open(&destination)
                    .map_err(io)?
                    .take((MAX_CONFIG_BYTES + 1) as u64)
                    .read_to_end(&mut b)
                    .map_err(io)?;
                if b.len() > MAX_CONFIG_BYTES {
                    return Err(AgentError::Invalid("save target byte bound"));
                }
                Some(Digest::from_bytes(&b))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io(e)),
        };
        if old != target.expected {
            return Err(AgentError::Conflict);
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
        let mut staged = None;
        for _ in 0..32 {
            let path = self.root.join(format!(
                ".agents-save-{}-{}.stage",
                std::process::id(),
                NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(file) => {
                    staged = Some((Lock { path }, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io(error)),
            }
        }
        let (stage, mut file) = staged.ok_or(AgentError::Conflict)?;
        // This guard removes only this invocation's stage on ordinary failure.
        // Older interrupted stages remain available for explicit owner recovery.
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        let desired = Digest::from_bytes(bytes);
        fs::rename(&stage.path, &destination).map_err(|_| AgentError::UncertainSave {
            desired: desired.clone(),
        })?;
        fs::File::open(&self.root)
            .and_then(|file| file.sync_all())
            .map_err(|_| AgentError::UncertainSave {
                desired: desired.clone(),
            })?;
        drop(stage);
        drop(guard);
        fs::File::open(&self.root)
            .and_then(|file| file.sync_all())
            .map_err(|_| AgentError::UncertainSave { desired })?;
        Ok(())
    }
}
fn require_file_publication() -> Result<()> {
    if cfg!(windows) {
        return Err(AgentError::Invalid(
            "unsupported Windows native profile persistence",
        ));
    }
    Ok(())
}
fn io(e: std::io::Error) -> AgentError {
    AgentError::Store(e)
}

/// Bind a separately authenticated host directory observation to stable identity.
/// No SDK or verifier is provided here. The host, not this data, authenticates.
#[derive(Debug, Clone)]
pub struct DirectoryObservation {
    pub issuer: String,
    pub immutable_subject: String,
    pub sid: Option<String>,
    pub groups: Vec<String>,
    pub mapping_revision: RawRef,
    pub observation: RawRef,
    pub fetched_at: u64,
    pub expires_at: u64,
    pub complete_groups: bool,
    pub revocation_current: bool,
    pub authenticated_subject: bool,
    pub verified_tls: bool,
    pub referral_policy_satisfied: bool,
    pub deployment_security_satisfied: bool,
}
impl DirectoryObservation {
    /// Bounded admission evidence only, never a Principal/Capability constructor.
    /// Display can cache for at most five minutes; privileged use is fresh-only.
    pub fn usable(&self, now: u64, privileged: bool) -> Result<(&str, &str)> {
        critx_wire::validate_reference(&self.issuer, "directory issuer")?;
        critx_wire::validate_reference(&self.immutable_subject, "directory subject")?;
        if let Some(sid) = &self.sid {
            critx_wire::validate_reference(sid, "SID")?;
        }
        self.mapping_revision.validate()?;
        self.observation.validate()?;
        if self.groups.len() > 1024
            || self.groups.iter().any(|g| g.is_empty() || g.len() > 256)
            || self.fetched_at > now
            || now >= self.expires_at
            || now - self.fetched_at > 300
            || (privileged && now != self.fetched_at)
            || !self.complete_groups
            || !self.revocation_current
            || !self.authenticated_subject
            || !self.verified_tls
            || !self.referral_policy_satisfied
            || !self.deployment_security_satisfied
        {
            return Err(AgentError::Policy(
                "directory identity incomplete/stale/unqualified",
            ));
        }
        Ok((&self.issuer, &self.immutable_subject))
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod windows_publication_tests {
    use super::*;

    #[test]
    fn native_profile_save_refuses_before_target_lock_or_stage_mutation() {
        let root =
            std::env::temp_dir().join(format!("critx-unsupported-save-{}", std::process::id()));
        let mut store = FilesConfigStore { root: root.clone() };
        let target = SaveTarget {
            kind: LayerKind::User,
            path: "agents.json".into(),
            expected: None,
        };
        let bytes = critx_wire::canonical_json_bytes(&Config::empty()).unwrap();
        assert!(!root.exists());
        assert!(matches!(
            store.compare_exchange(&target, &bytes),
            Err(AgentError::Invalid(
                "unsupported Windows native profile persistence"
            ))
        ));
        assert!(!root.exists());
    }
}
