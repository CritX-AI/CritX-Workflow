use super::{Result, *};
use critx_runners::engine::{
    CapabilityDescriptor, ExecutorClass, PolicyDefinition, ProfilePolicy, Qualification,
    RegistryManifest,
};
use critx_runners::engine::{ComponentIdentity, ParameterSchema, ToolEnvironment};
use critx_state::runtime::*;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    #[serde(with = "stored_bytes::sources")]
    pub sources: Vec<(ArtifactBinding, Vec<u8>)>,
    pub implementation: ArtifactBinding,
    pub environment: ArtifactBinding,
    pub parameters: ArtifactBinding,
    pub capability: ArtifactBinding,
    pub policy: ArtifactBinding,
    pub registry: ArtifactBinding,
    pub evidence: ArtifactBinding,
    pub created: u64,
    pub expires: u64,
    pub target: String,
}
pub(super) fn limits() -> ExecutionLimits {
    ExecutionLimits {
        wall_ms: 300_000,
        cpu_ms: 300_000,
        memory_bytes: 128 * 1024 * 1024,
        processes: 1,
        scratch_bytes: 4 * 1024 * 1024,
        output_bytes: 2 * 1024 * 1024,
        log_bytes: 1024,
        cancel_grace_ms: 5000,
    }
}
pub(super) fn retry() -> RetryPolicy {
    RetryPolicy {
        maximum_deliveries: 1,
        strategy: RetryStrategy::Never,
        reconciliation_capability: None,
    }
}
impl Catalog {
    pub fn create(e: &Enrollment) -> Result<Self> {
        let mut s = Vec::new();
        let inventory = [
            ("release-model", include_bytes!("mod.rs").as_slice()),
            ("release-host", include_bytes!("host.rs").as_slice()),
            (
                "release-filesystem",
                include_bytes!("filesystem.rs").as_slice(),
            ),
            ("release-catalog", include_bytes!("catalog.rs").as_slice()),
            (
                "release-stored-bytes",
                include_bytes!("stored_bytes.rs").as_slice(),
            ),
        ]
        .into_iter()
        .map(|(id, b)| put(&mut s, id, "source/1", b.to_vec()))
        .collect::<Vec<_>>();
        let implementation = put(
            &mut s,
            "release-implementation",
            "critx-workflow.release-implementation/1",
            encoded(&serde_json::json!({"binary":e.binary,"sources":inventory,"profile":PROFILE}))?,
        );
        let component = ComponentIdentity {
            id: EXECUTOR.into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            artifact: Some(implementation.clone()),
            unavailable_reason: None,
        };
        let environment = ToolEnvironment {
            id: "release-environment".into(),
            requested: vec![component.clone()],
            observed: vec![component],
            os: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            kernel: e.observation["kernel"].as_str().map(str::to_owned),
            runtime: None,
            locale: "locale-independent".into(),
            timezone: "timezone-independent".into(),
            clock: "unix-system-time".into(),
            seed: None,
            variables: vec![],
            inputs: vec![],
            configurations: vec![],
            mounts: vec![],
            network: vec![],
            devices: vec![],
            secret_bindings: vec![],
            isolation_profile: PROFILE.into(),
            unknowns: vec!["No OS sandbox or hard resource enforcement is claimed".into()],
            limitations: vec![LIMITATIONS.into()],
        };
        let environment = put(
            &mut s,
            "release-environment",
            "critx-tool-environment/1",
            encoded(&environment).map_err(|_| Error::Invalid)?,
        );
        let parameters = put(
            &mut s,
            "release-parameters",
            "critx-parameter-schema/1",
            encoded(&ParameterSchema { rules: vec![] }).map_err(|_| Error::Invalid)?,
        );
        let result = put(
            &mut s,
            "release-readback-schema",
            "application/schema+json",
            RECORD_SCHEMA.to_vec(),
        );
        let descriptor = CapabilityDescriptor {
            format: CapabilityDescriptor::FORMAT.into(),
            id: "local-release".into(),
            revision: 1,
            registration: REGISTRATION.into(),
            implementation: implementation.clone(),
            operations: vec![Operation::Verify],
            classes: vec![ActivityClass::Comparison],
            parameter_schema: parameters.clone(),
            environment: environment.clone(),
            result_schema: result,
            resources: vec![],
            profiles: vec![PROFILE.into()],
            effect: EffectClass::OwnedWorkspace,
            limits: limits(),
            retry: retry(),
            maximum_parallel: 1,
            controls: vec![
                ControlAction::Pause,
                ControlAction::Resume,
                ControlAction::Cancel,
            ],
        };
        let capability = put(
            &mut s,
            "local-release",
            CapabilityDescriptor::FORMAT,
            encoded(&descriptor)?,
        );
        let target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
        let policy = PolicyDefinition {
            format: PolicyDefinition::FORMAT.into(),
            id: "release-policy".into(),
            revision: 1,
            mission: MISSION.into(),
            issuer: EXECUTOR.into(),
            scope_requirements: Digest::from_bytes(PROFILE.as_bytes()),
            permitted_descriptors: BTreeSet::from([capability.digest.clone()]),
            profiles: BTreeMap::from([(
                PROFILE.into(),
                ProfilePolicy {
                    class: ExecutorClass::TrustedNative,
                    runtime: EXECUTOR.into(),
                    target: target.clone(),
                    limits: limits(),
                    permitted_effects: vec![EffectClass::OwnedWorkspace],
                    maximum_parallel: 1,
                    required_controls: vec![
                        ControlAction::Pause,
                        ControlAction::Resume,
                        ControlAction::Cancel,
                    ],
                },
            )]),
            required_gates: vec![],
            required_native: vec![],
            limits: limits(),
            maximum_parallel: 1,
        };
        let policy = put(
            &mut s,
            "release-policy",
            PolicyDefinition::FORMAT,
            encoded(&policy)?,
        );
        let registry = put(
            &mut s,
            "release-registry",
            "critx-check-registry/1",
            encoded(&RegistryManifest {
                format: "critx-check-registry/1".into(),
                id: "release-registry".into(),
                revision: 1,
                capabilities: vec![capability.clone()],
            })?,
        );
        // Evidence is captured by the real enrollment operation, including actual
        // OS ownership and file write/rename/readback, never caller-provided flags.
        let evidence = put(
            &mut s,
            "release-native-observation",
            "critx-workflow.local-file-observation/1",
            encoded(&e.observation)?,
        );
        Ok(Self {
            sources: s,
            implementation,
            environment,
            parameters,
            capability,
            policy,
            registry,
            evidence,
            created: e.created_at_ms,
            expires: e.expires_at_ms,
            target,
        })
    }
    pub fn bytes(&self, r: &ArtifactBinding) -> Result<&[u8]> {
        self.sources
            .iter()
            .find(|(b, _)| b == r)
            .map(|(_, b)| b.as_slice())
            .ok_or(Error::Conflict)
    }
    pub fn qualification(&self) -> Qualification {
        Qualification {
            capability: self.capability.clone(),
            implementation: self.implementation.clone(),
            environment: self.environment.clone(),
            profile: PROFILE.into(),
            runtime: EXECUTOR.into(),
            target: self.target.clone(),
            class: ExecutorClass::TrustedNative,
            evidence: self.evidence.clone(),
            observed_at_ms: self.created,
            expires_at_ms: self.expires,
            limits: limits(),
            controls: vec![
                ControlAction::Pause,
                ControlAction::Resume,
                ControlAction::Cancel,
            ],
            maximum_parallel: 1,
        }
    }
}
