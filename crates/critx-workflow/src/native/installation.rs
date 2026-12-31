//! Operator-only enrollment records. Decoding these records is not enrollment.
use super::{Error, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use critx_runners::engine::{ExecutorClass, Qualification, ToolEnvironment, local::*};
use critx_state::runtime::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedArtifact {
    pub binding: ArtifactBinding,
    pub base64: String,
}
impl CapturedArtifact {
    pub fn capture(id: String, format: String, bytes: &[u8]) -> Result<Self> {
        let binding = super::binding(id, format, bytes);
        binding.validate().map_err(|_| Error::Invalid)?;
        Ok(Self {
            binding,
            base64: STANDARD.encode(bytes),
        })
    }
    pub fn open(&self) -> Result<critx_runners::engine::provider::OwnedArtifact> {
        let bytes = STANDARD.decode(&self.base64).map_err(|_| Error::Invalid)?;
        if STANDARD.encode(&bytes) != self.base64 || !self.binding.matches(&bytes) {
            return Err(Error::Invalid);
        }
        self.binding.validate().map_err(|_| Error::Invalid)?;
        Ok(critx_runners::engine::provider::OwnedArtifact {
            binding: self.binding.clone(),
            bytes: bytes.into_boxed_slice(),
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationRecord {
    pub capability: ArtifactBinding,
    pub implementation: ArtifactBinding,
    pub environment: ArtifactBinding,
    pub profile: String,
    pub runtime: String,
    pub target: String,
    pub class: ExecutorClass,
    pub evidence: ArtifactBinding,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
    pub limits: ExecutionLimits,
    pub controls: Vec<ControlAction>,
    pub maximum_parallel: u16,
}
impl QualificationRecord {
    pub(super) fn native(&self) -> Qualification {
        Qualification {
            capability: self.capability.clone(),
            implementation: self.implementation.clone(),
            environment: self.environment.clone(),
            profile: self.profile.clone(),
            runtime: self.runtime.clone(),
            target: self.target.clone(),
            class: self.class,
            evidence: self.evidence.clone(),
            observed_at_ms: self.observed_at_ms,
            expires_at_ms: self.expires_at_ms,
            limits: self.limits.clone(),
            controls: self.controls.clone(),
            maximum_parallel: self.maximum_parallel,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledFile {
    pub path: PathBuf,
    pub binding: ArtifactBinding,
}
impl InstalledFile {
    fn native(&self) -> HostFile {
        HostFile {
            path: self.path.clone(),
            binding: self.binding.clone(),
        }
    }
}
/// Inert helper metadata; only native admission/reopening reconstructs authority.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledMappingHelpers {
    pub directory: PathBuf,
    pub uidmap: InstalledFile,
    pub gidmap: InstalledFile,
}
impl std::fmt::Debug for InstalledMappingHelpers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstalledMappingHelpers")
            .finish_non_exhaustive()
    }
}
impl InstalledMappingHelpers {
    pub(super) fn native(&self) -> MappingHelpers {
        MappingHelpers {
            directory: self.directory.clone(),
            uidmap: self.uidmap.native(),
            gidmap: self.gidmap.native(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InstalledArgument {
    Literal(String),
    Parameter(String),
    Artifact(ArtifactBinding),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledOutput {
    pub name: String,
    pub id: String,
    pub format: String,
    pub maximum_bytes: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeQualificationRecord {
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
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalInstallation {
    pub registration: String,
    pub capability: ArtifactBinding,
    pub manifest: ArtifactBinding,
    pub tool: InstalledFile,
    pub runtime: InstalledFile,
    pub runtime_dependencies: Vec<InstalledFile>,
    pub mapping_helpers: InstalledMappingHelpers,
    pub runtime_version_stdout: String,
    pub runtime_arguments: BTreeMap<String, String>,
    pub runtime_environment: BTreeMap<String, String>,
    pub image: String,
    pub arguments: Vec<InstalledArgument>,
    pub outputs: Vec<InstalledOutput>,
    pub result_file: String,
    pub result_id: String,
    pub observed_environment: ToolEnvironment,
    pub qualification: RuntimeQualificationRecord,
}
impl LocalInstallation {
    /// Internal reconstruction only after native installation evidence admission
    /// or verified reopening of that exact private enrollment. Inert operator
    /// metadata cannot mint a public LocalRegistration or runtime qualification.
    pub(super) fn native(&self, reader: std::sync::Arc<dyn ReportReader>) -> LocalRegistration {
        let q = &self.qualification;
        LocalRegistration {
            reader,
            registration: self.registration.clone(),
            capability: self.capability.clone(),
            manifest: self.manifest.clone(),
            tool: self.tool.native(),
            runtime: self.runtime.native(),
            runtime_dependencies: self
                .runtime_dependencies
                .iter()
                .map(InstalledFile::native)
                .collect(),
            mapping_helpers: self.mapping_helpers.native(),
            runtime_version_stdout: self.runtime_version_stdout.as_bytes().to_vec(),
            runtime_arguments: self.runtime_arguments.clone(),
            runtime_environment: self.runtime_environment.clone(),
            image: self.image.clone(),
            arguments: self
                .arguments
                .iter()
                .map(|a| match a {
                    InstalledArgument::Literal(v) => Argument::Literal(v.clone()),
                    InstalledArgument::Parameter(v) => Argument::Parameter(v.clone()),
                    InstalledArgument::Artifact(v) => Argument::Artifact(v.clone()),
                })
                .collect(),
            outputs: self
                .outputs
                .iter()
                .map(|o| OutputFile {
                    name: o.name.clone(),
                    id: o.id.clone(),
                    format: o.format.clone(),
                    maximum_bytes: o.maximum_bytes,
                })
                .collect(),
            result_file: self.result_file.clone(),
            result_id: self.result_id.clone(),
            observed_environment: self.observed_environment.clone(),
            qualification: RuntimeQualification {
                evidence: q.evidence.clone(),
                runtime: q.runtime.clone(),
                capability: q.capability.clone(),
                image: q.image.clone(),
                profile: q.profile.clone(),
                class: q.class,
                observed_at_ms: q.observed_at_ms,
                expires_at_ms: q.expires_at_ms,
                limits: q.limits.clone(),
                cgroup_v2_cpu_memory_pids: q.cgroup_v2_cpu_memory_pids,
                read_only_mounts_and_root: q.read_only_mounts_and_root,
                no_network_devices_or_sockets: q.no_network_devices_or_sockets,
                timeout_and_descendant_stop: q.timeout_and_descendant_stop,
                fixed_runtime_dependency_closure: q.fixed_runtime_dependency_closure,
            },
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRoots {
    pub work: PathBuf,
    pub output: PathBuf,
    pub scratch: PathBuf,
}
/// One explicit single-use allocation per activity. Output and scratch must be
/// independent bounded tmpfs filesystems; the facade never mounts or resets them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteInstallation {
    pub socket: PathBuf,
    pub credential_file: PathBuf,
    pub service: ArtifactBinding,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installation {
    pub format: String,
    pub mission: String,
    pub executor: String,
    pub profile: String,
    pub ledger: String,
    pub provider: ProviderIdentity,
    pub policy: ArtifactBinding,
    pub registry: ArtifactBinding,
    pub artifacts: Vec<CapturedArtifact>,
    pub definitions: Vec<ArtifactBinding>,
    pub qualifications: Vec<QualificationRecord>,
    pub local: Vec<LocalInstallation>,
    pub remote: Option<RemoteInstallation>,
    pub plan_ttl_ms: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Enrollment {
    pub format: String,
    pub uid: u32,
    pub installation: critx_wire::Digest,
    pub binary: critx_wire::Digest,
    pub nonce: critx_wire::Digest,
    pub installed_at_ms: u64,
}
