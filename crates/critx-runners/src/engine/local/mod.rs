//! Bounded local execution behind native registration and durable StepPermit.
//! No constructor, preparation, compilation or planning method spawns a process.
//! The Linux x86_64 OCI profile requires an explicitly qualified installed Podman
//! closure and dedicated size-bounded tmpfs roots; nothing is installed or mounted.
mod budget;
mod facts;
pub use crate::engine::{ComponentIdentity, EnvironmentVariable, ToolEnvironment};
pub use budget::local_evidence_requirements;
pub use facts::{Assessment, ProcessCapture, ProcessObservation, ReportReader};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod custody;
mod mapping_helpers;
pub use mapping_helpers::MappingHelpers;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod observer;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod phases;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod podman;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod process;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod result;
use crate::engine::{CompiledPlan, ExecutorClass};
use critx_state::runtime::{self as checks, ArtifactBinding, ExecutionLimits};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use custody::OwnedRoots;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use observer::{FileExecutionObserver, NativeExecutionObserver};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use podman::{
    LocalFailure, LocalRun, LocalRunner, OciInvocation, continuation_control, cpu_quota,
    observed_stop, unix_time_ms,
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use result::{RetainedArtifact, assess};
use std::{collections::BTreeMap, path::PathBuf};
/// Owned exact-byte input closure shared with bounded blocking custody phases.
/// Bodies are moved once; the runner never copies payloads to cross executors.
#[derive(Debug)]
pub struct LocalSource {
    pub binding: ArtifactBinding,
    pub bytes: Vec<u8>,
}
pub type LocalSources = std::sync::Arc<[LocalSource]>;

pub const SANDBOX_PROFILE: &str = "critx-check.local-sandbox/1";
pub const TRUSTED_NATIVE_PROFILE: &str = "critx-check.trusted-native/1";

#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    #[error("local host prerequisite unavailable: {0}")]
    Unsupported(&'static str),
    #[error("local binding rejected: {0}")]
    Invalid(&'static str),
    #[error("local bound exceeded: {0}")]
    Bound(&'static str),
    #[error("local evidence capacity exceeded: {0}")]
    Capacity(&'static str),
    #[error("local native I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("local engine admission: {0}")]
    Engine(crate::engine::EngineError),
    #[error("local check contract: {0}")]
    Native(#[from] critx_state::records::StateError),
    #[error(transparent)]
    Wire(#[from] critx_wire::WireError),
    #[error("local native state: {0}")]
    State(critx_state::Error),
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[error("local kernel operation: {0}")]
    Kernel(#[from] rustix::io::Errno),
}
impl From<crate::engine::EngineError> for LocalError {
    fn from(error: crate::engine::EngineError) -> Self {
        match error {
            crate::engine::EngineError::Capacity(message) => Self::Capacity(message),
            other => Self::Engine(other),
        }
    }
}
impl From<critx_state::Error> for LocalError {
    fn from(error: critx_state::Error) -> Self {
        match error {
            critx_state::Error::Capacity(message) => Self::Capacity(message),
            other => Self::State(other),
        }
    }
}
pub type Result<T, E = LocalError> = std::result::Result<T, E>;

/// Host enrollment data, deliberately not Deserialize/Serialize. This binds
/// actual installed bytes, not an executable selected by a plan or config file.
#[derive(Debug, Clone)]
pub struct HostFile {
    pub path: PathBuf,
    pub binding: ArtifactBinding,
}
/// Closed argv slots. Values become one literal argv element, never shell text.
#[derive(Debug, Clone)]
pub enum Argument {
    Literal(String),
    Parameter(String),
    /// Resolves to `/input/<raw-sha256>`, not an artifact-provided filesystem path.
    Artifact(ArtifactBinding),
}
#[derive(Debug, Clone)]
pub struct OutputFile {
    pub name: String,
    pub id: String,
    pub format: String,
    pub maximum_bytes: u64,
}
/// Include the protocol result record in the enrolled maximum output population.
pub fn enrolled_output_ceiling(outputs: &[OutputFile]) -> Result<u64> {
    outputs
        .iter()
        .try_fold(checks::MAX_RECORD_BYTES as u64, |total, output| {
            total
                .checked_add(output.maximum_bytes)
                .ok_or(LocalError::Bound("enrolled output ceilings"))
        })
}
/// Separate native qualification of the runtime's actual controls. These are
/// attestations by a trusted host, NOT tests performed by this library. The exact
/// evidence must cover cgroup-v2 CPU bandwidth, memory/swap/pids enforcement,
/// read-only mount closure, runtime timeout and descendant stop/inspect behavior.
/// A missing mechanism or an unqualified helper/config invalidates enrollment.
#[derive(Debug, Clone)]
pub struct RuntimeQualification {
    pub evidence: ArtifactBinding,
    pub runtime: ArtifactBinding,
    pub capability: ArtifactBinding,
    pub image: String,
    pub profile: String,
    pub class: ExecutorClass,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
    pub limits: ExecutionLimits,
    pub cgroup_v2_cpu_memory_pids: bool,
    pub read_only_mounts_and_root: bool,
    pub no_network_devices_or_sockets: bool,
    pub timeout_and_descendant_stop: bool,
    pub fixed_runtime_dependency_closure: bool,
}
/// Installation-owned OCI registration. This object can only enter through a
/// native caller; serialized artifacts never construct executable registrations.
#[derive(Debug, Clone)]
pub struct LocalRegistration {
    pub reader: std::sync::Arc<dyn ReportReader>,
    pub registration: String,
    pub capability: ArtifactBinding,
    /// Exact inert invocation-manifest bytes; this resource is also bound by the
    /// engine capability descriptor and its native qualification.
    pub manifest: ArtifactBinding,
    pub tool: HostFile,
    pub runtime: HostFile,
    /// Sole private host PATH containing the two exact native mapping links.
    pub mapping_helpers: MappingHelpers,
    /// All runtime config, OCI/helper binaries, libraries and version metadata
    /// required by the selected deployment; qualification binds this full closure.
    pub runtime_dependencies: Vec<HostFile>,
    /// Exact stdout from the admitted runtime --version observation.
    pub runtime_version_stdout: Vec<u8>,
    /// Fixed native global arguments, e.g. absolute --runtime/--root/--runroot.
    /// Validated against the closed allowlist; no --url/--connection/--remote.
    pub runtime_arguments: BTreeMap<String, String>,
    /// Closed host-control environment. No PATH, shell, proxy or endpoint values.
    pub runtime_environment: BTreeMap<String, String>,
    /// Local immutable image ID sha256:<64 hex>. Pulling is always disabled.
    pub image: String,
    pub arguments: Vec<Argument>,
    pub outputs: Vec<OutputFile>,
    /// Raw tool report retained before the registered reader interprets it.
    pub result_file: String,
    pub result_id: String,
    /// Actual native host observation. Unmeasured dependencies remain unknown;
    /// these fields are never copied from the requested environment by the runner.
    pub observed_environment: ToolEnvironment,
    pub qualification: RuntimeQualification,
}
impl LocalRegistration {
    /// Deterministic inert projection. Hash these bytes when enrolling the native
    /// registration and include that binding in descriptor.resources. This binds
    /// argv, environment, output mapping, runtime configs and qualification to the
    /// plan without granting artifact data the power to register any executable.
    pub fn manifest_bytes(&self) -> Result<Vec<u8>> {
        if self.runtime_dependencies.len() > checks::MAX_ARTIFACTS
            || self.arguments.len() > 1024
            || self.outputs.len() > 1022
        {
            return Err(LocalError::Bound("native registration inventory"));
        }
        let files: Vec<_> = self
            .runtime_dependencies
            .iter()
            .map(|f| serde_json::json!({"path": f.path, "binding": f.binding}))
            .collect();
        let arguments: Vec<_> = self
            .arguments
            .iter()
            .map(|a| match a {
                Argument::Literal(v) => serde_json::json!({"literal": v}),
                Argument::Parameter(v) => serde_json::json!({"parameter": v}),
                Argument::Artifact(v) => serde_json::json!({"artifact": v}),
            })
            .collect();
        let outputs: Vec<_> = self
            .outputs
            .iter()
            .map(|f| {
                serde_json::json!({
                    "name": f.name, "id": f.id, "format": f.format, "maximum_bytes": f.maximum_bytes
                })
            })
            .collect();
        let bytes = critx_wire::canonical_json_bytes(&serde_json::json!({
            "format": "critx-local-registration/2", "registration": self.registration,
            "tool": {"path": self.tool.path, "binding": self.tool.binding},
            "runtime": {"path": self.runtime.path, "binding": self.runtime.binding},
            "mapping_helpers": {
                "directory": self.mapping_helpers.directory,
                "uidmap": {"path": self.mapping_helpers.uidmap.path, "binding": self.mapping_helpers.uidmap.binding},
                "gidmap": {"path": self.mapping_helpers.gidmap.path, "binding": self.mapping_helpers.gidmap.binding},
            },
            "runtime_dependencies": files, "runtime_version_stdout": self.runtime_version_stdout,
            "runtime_arguments": self.runtime_arguments, "runtime_environment": self.runtime_environment,
            "image": self.image, "arguments": arguments, "outputs": outputs,
            "reader": self.reader.identity(), "result_file": self.result_file, "result_id": self.result_id,
            "observed_environment": self.observed_environment, "qualification_evidence": self.qualification.evidence,
            "profile": self.qualification.profile, "class": self.qualification.class,
            "qualification_limits": self.qualification.limits,
            "qualification_observed_at_ms": self.qualification.observed_at_ms,
            "qualification_expires_at_ms": self.qualification.expires_at_ms,
        })).map_err(|_| LocalError::Invalid("native registration manifest encoding"))?;
        if bytes.len() > checks::MAX_RECORD_BYTES {
            return Err(LocalError::Bound("native registration manifest"));
        }
        Ok(bytes)
    }
    /// Inert registration validation. No version probe, runtime discovery or spawn.
    pub fn validate(&self, plan: &CompiledPlan, activity: &str, now_ms: u64) -> Result<()> {
        self.observed_environment.validate()?;
        let check = plan.check(activity)?;
        let descriptor = check.registered().descriptor();
        let q = &self.qualification;
        let expected_class = match plan.plan().profile.as_str() {
            SANDBOX_PROFILE => ExecutorClass::LocalSandbox,
            TRUSTED_NATIVE_PROFILE => ExecutorClass::TrustedNative,
            _ => {
                return Err(LocalError::Unsupported(
                    "unregistered local isolation profile",
                ));
            }
        };
        if cfg!(not(all(target_os = "linux", target_arch = "x86_64"))) {
            return Err(LocalError::Unsupported("local host requires Linux x86_64"));
        }
        if self.reader.identity() != &check.definition().selection.reader {
            return Err(LocalError::Invalid(
                "report reader differs from frozen selection",
            ));
        }
        if self.manifest.format != "critx-local-registration/2"
            || !descriptor.resources.contains(&self.manifest)
            || !self.manifest.matches(&self.manifest_bytes()?)
        {
            return Err(LocalError::Invalid(
                "native invocation manifest differs from admitted resource",
            ));
        }
        if !matches!(
            check.definition().effect_class,
            checks::EffectClass::Pure | checks::EffectClass::OwnedWorkspace
        ) {
            return Err(LocalError::Unsupported(
                "local runner cannot admit external or physical effects",
            ));
        }
        if self.registration != descriptor.registration
            || self.capability != *check.registered().binding()
            || self.tool.binding != descriptor.implementation
            || q.capability != self.capability
            || q.runtime != self.runtime.binding
            || q.image != self.image
            || q.profile != plan.plan().profile
            || q.class != expected_class
            || q.observed_at_ms > now_ms
            || q.expires_at_ms <= now_ms
            || !check.definition().limits.within(&q.limits)
            || !q.cgroup_v2_cpu_memory_pids
            || !q.read_only_mounts_and_root
            || !q.no_network_devices_or_sockets
            || !q.timeout_and_descendant_stop
            || !q.fixed_runtime_dependency_closure
        {
            return Err(LocalError::Invalid(
                "stale, incomplete or mismatched native runtime qualification",
            ));
        }
        // Existing engine registry qualification and this concrete runtime adapter
        // must name the same current native evidence, profile and executor class.
        let admitted = check
            .registered()
            .qualifications
            .get(&q.profile)
            .ok_or(LocalError::Invalid("missing engine runtime qualification"))?;
        if admitted.class != q.class
            || admitted.evidence != q.evidence
            || admitted.runtime != plan.plan().executor
            || admitted.expires_at_ms <= now_ms
        {
            return Err(LocalError::Invalid(
                "runtime qualification differs from engine registry",
            ));
        }
        self.image
            .parse::<critx_wire::Digest>()
            .map_err(|_| LocalError::Invalid("image must be immutable local sha256 ID"))?;
        if self.runtime_version_stdout.is_empty()
            || self.runtime_version_stdout.len() > 16 * 1024
            || self.arguments.len() > 1024
            || self.outputs.len() > 1022
            || self.runtime_dependencies.len() > 1024
        {
            return Err(LocalError::Bound("native registration inventory"));
        }
        let allowed_args = [
            "--root",
            "--runroot",
            "--runtime",
            "--storage-driver",
            "--cgroup-manager",
            "--tmpdir",
        ];
        for (key, value) in &self.runtime_arguments {
            if !allowed_args.contains(&key.as_str())
                || value.is_empty()
                || value.len() > 4096
                || value.contains('\0')
            {
                return Err(LocalError::Invalid("unallowlisted runtime global argument"));
            }
        }
        validate_runtime_environment(&self.runtime_environment)?;
        if !self.runtime_arguments.contains_key("--runtime")
            || !self.runtime_environment.contains_key("CONTAINERS_CONF")
        {
            return Err(LocalError::Unsupported(
                "fixed OCI runtime and container configuration required",
            ));
        }
        self.mapping_helpers.validate_metadata()?;
        for helper in [&self.mapping_helpers.uidmap, &self.mapping_helpers.gidmap] {
            if !self
                .runtime_dependencies
                .iter()
                .any(|file| file.path == helper.path && file.binding == helper.binding)
            {
                return Err(LocalError::Invalid(
                    "mapping helper is not in the exact runtime closure",
                ));
            }
        }
        let mut native_bytes = 0u64;
        for file in std::iter::once(&self.runtime)
            .chain(std::iter::once(&self.tool))
            .chain(&self.runtime_dependencies)
        {
            file.binding.validate()?;
            native_bytes = native_bytes
                .checked_add(file.binding.bytes)
                .ok_or(LocalError::Bound("native dependency bytes"))?;
            if native_bytes > 512 * 1024 * 1024 {
                return Err(LocalError::Bound("native dependency closure"));
            }
            if !file.path.is_absolute() || file.path.as_os_str().len() > 4096 {
                return Err(LocalError::Invalid(
                    "relative or oversized native executable/dependency",
                ));
            }
        }
        for key in [
            "CONTAINERS_CONF",
            "CONTAINERS_STORAGE_CONF",
            "CONTAINERS_REGISTRIES_CONF",
        ] {
            let path = self
                .runtime_environment
                .get(key)
                .ok_or(LocalError::Unsupported(
                    "explicit runtime config closure required",
                ))?;
            if !self
                .runtime_dependencies
                .iter()
                .any(|file| file.path == std::path::Path::new(path))
            {
                return Err(LocalError::Invalid("runtime config is not byte-bound"));
            }
        }
        let runtime_path = &self.runtime_arguments["--runtime"];
        if !self
            .runtime_dependencies
            .iter()
            .any(|file| file.path == std::path::Path::new(runtime_path))
        {
            return Err(LocalError::Invalid("OCI runtime is not byte-bound"));
        }
        if self.observed_environment.runtime.as_ref() != Some(&self.runtime.binding)
            || self.observed_environment.isolation_profile != q.profile
            || self.observed_environment.os != "linux"
            || self.observed_environment.architecture != "x86_64"
            || !self.observed_environment.network.is_empty()
            || !self.observed_environment.devices.is_empty()
            || !self.observed_environment.secret_bindings.is_empty()
            || !self.observed_environment.observed.iter().any(|c| {
                c.artifact.as_ref() == Some(&self.tool.binding)
                    && c.version.as_deref().is_some_and(|v| !v.is_empty())
            })
        {
            return Err(LocalError::Invalid(
                "incomplete actual tool/environment observation",
            ));
        }
        validate_tool_variables(&self.observed_environment.variables)?;
        Ok(())
    }
}

pub(crate) fn validate_runtime_environment(environment: &BTreeMap<String, String>) -> Result<()> {
    const ALLOWED: [&str; 6] = [
        "HOME",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "CONTAINERS_CONF",
        "CONTAINERS_STORAGE_CONF",
        "CONTAINERS_REGISTRIES_CONF",
    ];
    for (key, value) in environment {
        if !ALLOWED.contains(&key.as_str())
            || !value.starts_with('/')
            || value.len() > 4096
            || value.contains(['\0', '\n'])
        {
            return Err(LocalError::Invalid("unallowlisted runtime environment"));
        }
    }
    Ok(())
}

pub(crate) fn validate_tool_variables(variables: &[EnvironmentVariable]) -> Result<()> {
    for variable in variables {
        if variable.name == "PATH" || variable.name.contains('=') || variable.name.contains('\0') {
            return Err(LocalError::Invalid(
                "PATH or invalid tool environment assignment",
            ));
        }
        variable.value.validate()?;
        if matches!(
            variable.value,
            crate::engine::TypedValue::Artifact(_) | crate::engine::TypedValue::Binding(_)
        ) {
            return Err(LocalError::Unsupported(
                "secret/binding/artifact environment assignments are not supported",
            ));
        }
    }
    Ok(())
}

/// Cancellation is latched in the shared ledger. Pause stops successors, not the
/// already admitted bounded atomic step. Resume is exclusively engine admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveControl {
    Continue,
    Pause,
    Cancel,
}
