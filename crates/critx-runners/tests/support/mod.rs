#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "isolated synthetic fixture helpers"
)]
use critx_protocol::{BindingViews, ViewId};
use critx_runners::engine::{Result as EngineResult, *};
use critx_state::{
    governance::*,
    records::{Subject, Validity},
};
use critx_state::{
    ledger::{Permission, permission_scope},
    runtime::*,
};
pub use critx_wire::{ArtifactLimits, ArtifactSet, SealedArtifact};
use critx_wire::{Bytes, Digest, Key, Limits, RecordRef, canonical_json_bytes};
use serde_json::json;
fn key(k: &str) -> Key {
    Key::parse(k).unwrap()
}
fn reference(k: &str, format: &str, b: &[u8]) -> RecordRef {
    RecordRef {
        key: key(k),
        format: format.into(),
        byte_len: b.len() as u64,
        sha256: critx_wire::sha256_hex(b),
    }
}
use std::collections::{BTreeMap, BTreeSet};
pub fn binding(id: &str, format: &str, bytes: &[u8]) -> ArtifactBinding {
    ArtifactBinding {
        id: id.into(),
        format: format.into(),
        digest: Digest::from_bytes(bytes),
        bytes: bytes.len() as u64,
    }
}
pub struct Fixture {
    pub held: Vec<(ArtifactBinding, Vec<u8>)>,
    pub policy: ArtifactBinding,
    pub registry: ArtifactBinding,
    pub qualifications: Vec<Qualification>,
    pub plan: Dispatch,
    pub runtime: RuntimeSelection,
    pub trust: HostTrust,
    pub governance: Governance,
}
impl Fixture {
    pub fn new() -> Self {
        Self::with_capability_parallel(2)
    }
    pub fn with_capability_parallel(maximum_parallel: u16) -> Self {
        Self::environment_fixture(maximum_parallel, ExecutorClass::TrustedNative, |_| {})
    }
    pub fn environment_fixture(
        maximum_parallel: u16,
        class: ExecutorClass,
        modify: impl FnOnce(&mut ToolEnvironment),
    ) -> Self {
        let trust = HostTrust::default();
        trust
            .enroll("owner", Some("human-owner"), 100_000, 1)
            .unwrap();
        let actor = trust.authenticate("owner", 1, 10, 1, 1).unwrap();
        let governance = Governance::initialize("examination", &actor, trust.clone(), 10).unwrap();
        let mut held = Vec::new();
        let mut insert = |id: &str, format: &str, bytes: Vec<u8>| {
            let reference = binding(id, format, &bytes);
            held.push((reference.clone(), bytes));
            reference
        };
        let implementation = insert(
            "tool",
            "fixture-binary/1",
            b"synthetic native implementation identity; not an executable".to_vec(),
        );
        let evidence = insert(
            "qualification",
            "fixture-observation/1",
            b"synthetic host qualification for unit testing only".to_vec(),
        );
        insert("input", "text/1", b"input body".to_vec());
        insert("configuration", "config/1", b"{}".to_vec());
        let parameters = insert(
            "parameters",
            "application/json",
            canonical_json_bytes(&ParameterSchema { rules: vec![] }).unwrap(),
        );
        let mut env = ToolEnvironment {
            id: "native".into(),
            requested: vec![ComponentIdentity {
                id: "tool".into(),
                version: Some("1".into()),
                artifact: Some(implementation.clone()),
                unavailable_reason: None,
            }],
            observed: vec![],
            os: "linux".into(),
            architecture: "x86_64".into(),
            kernel: None,
            runtime: None,
            locale: "C".into(),
            timezone: "UTC".into(),
            clock: "host".into(),
            seed: None,
            variables: vec![],
            inputs: vec![],
            configurations: vec![],
            mounts: vec![],
            network: vec![],
            devices: vec![],
            secret_bindings: vec![],
            isolation_profile: "fixture".into(),
            unknowns: vec![],
            limitations: vec![],
        };
        modify(&mut env);
        let environment = insert(
            "environment",
            "application/json",
            canonical_json_bytes(&env).unwrap(),
        );
        let run_schema = critx_protocol::formats()
            .find(|f| f.id == critx_protocol::Run::FORMAT)
            .unwrap();
        let schema = insert(
            "run.schema.json",
            "application/schema+json",
            run_schema.schema.to_vec(),
        );
        let retry = RetryPolicy {
            maximum_deliveries: 2,
            strategy: RetryStrategy::PureRecompute,
            reconciliation_capability: None,
        };
        let descriptor = CapabilityDescriptor {
            format: CapabilityDescriptor::FORMAT.into(),
            id: "capability".into(),
            revision: 1,
            registration: "native:fixture".into(),
            implementation: implementation.clone(),
            operations: vec![Operation::Test],
            classes: vec![ActivityClass::Tests],
            parameter_schema: parameters.clone(),
            environment: environment.clone(),
            result_schema: schema.clone(),
            resources: vec![],
            profiles: vec!["fixture".into()],
            effect: EffectClass::Pure,
            limits: ExecutionLimits::reference(),
            retry: retry.clone(),
            maximum_parallel,
            controls: vec![
                ControlAction::Pause,
                ControlAction::Resume,
                ControlAction::Cancel,
            ],
        };
        let raw = canonical_json_bytes(&descriptor).unwrap();
        let capability = binding("capability", CapabilityDescriptor::FORMAT, &raw);
        held.push((capability.clone(), raw));
        let mut planned = Vec::new();
        for (check, activity, deps) in [
            ("check:a", "a", vec![]),
            ("check:b", "b", vec!["a".into()]),
            ("check:c", "c", vec![]),
        ] {
            let raw = format!("tool = '{activity}'\n").into_bytes();
            let k = format!("catalog/{activity}.toml");
            let definition = Bytes::of(key(&k), &raw);
            held.push((ArtifactBinding::catalog(&definition), raw));
            planned.push(Stage{role:critx_protocol::Role::Verify,dispatch_basis:None,activity:activity.into(),stage_id:check.into(),run_id:format!("run-{activity}"),cell_id:"cell".into(),target:"x86_64-unknown-linux-gnu".into(),operation:Operation::Test,class:ActivityClass::Tests,definition,selection:serde_json::from_value(json!({"catalog_entry":k,"policy":"policy","reader":{"id":"fixture","version":"1","build":"1"},"parameters":{},"features":[],"subjects":{},"inputs":{},"required_outputs":[]})).unwrap(),effect:format!("effect:{activity}"),capability:capability.clone(),effect_class:EffectClass::Pure,limits:ExecutionLimits::reference(),retry:retry.clone(),dependencies:deps,capability_parallel:maximum_parallel});
        }
        let policy = PolicyDefinition {
            format: PolicyDefinition::FORMAT.into(),
            id: "policy".into(),
            revision: 1,
            mission: "examination".into(),
            issuer: "fixture-host".into(),
            scope_requirements: Digest::from_bytes(b"exact execution scopes"),
            permitted_descriptors: BTreeSet::from([capability.digest.clone()]),
            profiles: BTreeMap::from([(
                "fixture".into(),
                ProfilePolicy {
                    class,
                    runtime: "fixture-runtime".into(),
                    target: "x86_64-unknown-linux-gnu".into(),
                    limits: ExecutionLimits::reference(),
                    permitted_effects: vec![EffectClass::Pure],
                    maximum_parallel: 2,
                    required_controls: vec![ControlAction::Cancel],
                },
            )]),
            required_gates: vec![],
            required_native: vec![],
            limits: ExecutionLimits::reference(),
            maximum_parallel: 2,
        };
        let raw = canonical_json_bytes(&policy).unwrap();
        let policy_ref = binding("policy", PolicyDefinition::FORMAT, &raw);
        held.push((policy_ref.clone(), raw));
        let manifest = RegistryManifest {
            format: "critx-check-registry/1".into(),
            id: "registry".into(),
            revision: 1,
            capabilities: vec![capability.clone()],
        };
        let raw = canonical_json_bytes(&manifest).unwrap();
        let registry = binding("registry", "critx-check-registry/1", &raw);
        held.push((registry.clone(), raw));
        let provider = ProviderIdentity {
            implementation: "files".into(),
            version: "0.2.0".into(),
            namespace: "fixture".into(),
            binding: Digest::from_bytes(b"native selected provider"),
        };
        let (pk, pb) = critx_protocol::BUILTIN_PROFILES[0];
        let subjects = Bytes::of(key("input"), b"input body");
        let original=canonical_json_bytes(&json!({"format":"critx.plan/1","work_id":"examination","id":"plan","revision":1,"objective":"Examine original subject","domain_owner":"owner","context":{"profile":reference(pk,"critx.profile/1",pb),"guidelines":Bytes::of(key("configuration"),b"{}"),"rules":[],"catalog":planned.iter().map(|s|&s.definition).collect::<Vec<_>>(),"risk_class":"routine","rigor":"scope_limited","release_type":"development","triggers":[]},"scope":{"subjects":[subjects],"outputs":[],"in":["original-subject-mission"],"out":[],"constraints":[],"effects":[],"reversibility":"local"},"criteria":[],"cells":[{"id":"cell","units":["fixture"],"suite":"fixture@1","target":"x86_64-unknown-linux-gnu","features":[]}]})).unwrap();
        held.push((
            binding("plan.json", critx_protocol::Plan::FORMAT, &original),
            original,
        ));
        let plan = Dispatch {
            attempt: "attempt".into(),
            request: "reserve".into(),
            operation_id: "operation".into(),
            stages: planned,
            semantic_preferences: Digest::from_bytes(b"semantic preferences"),
            registry: registry.clone(),
            executor: "fixture-runtime".into(),
            profile: "fixture".into(),
            ledger: "ledger".into(),
            provider: provider.clone(),
            authority: AuthorityRequirements {
                mission: "examination".into(),
                principal: "owner".into(),
                delegates: vec![],
                issuer: "fixture-host".into(),
                scope: policy.scope_requirements,
                policy: policy_ref.clone(),
                gates: vec![],
                expires_at_ms: 100_000,
            },
            maximum_parallel: 2,
            limits: ExecutionLimits::reference(),
            created_at_ms: 1,
            expires_at_ms: 100_000,
        };
        let qualifications = vec![Qualification {
            capability,
            implementation,
            environment,
            profile: "fixture".into(),
            runtime: "fixture-runtime".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            class,
            evidence,
            observed_at_ms: 1,
            expires_at_ms: 100_000,
            limits: ExecutionLimits::reference(),
            controls: vec![
                ControlAction::Pause,
                ControlAction::Resume,
                ControlAction::Cancel,
            ],
            maximum_parallel: 2,
        }];
        Self {
            held,
            policy: policy_ref,
            registry,
            qualifications,
            plan,
            runtime: RuntimeSelection {
                executor: "fixture-runtime".into(),
                profile: "fixture".into(),
                ledger: "ledger".into(),
                provider,
            },
            trust,
            governance,
        }
    }
    pub fn actor(&self) -> AuthenticatedPrincipal {
        self.trust
            .authenticate(
                "owner",
                1,
                10,
                self.governance.mission().policy_generation,
                self.governance.mission().entity_generation,
            )
            .unwrap()
    }
    pub fn supplied(&self) -> Vec<SealedArtifact<'_>> {
        let mut v: Vec<_> = self
            .held
            .iter()
            .map(|(r, b)| SealedArtifact {
                key: &r.id,
                bytes: b,
            })
            .collect();
        critx_protocol::add_installed_profiles(&mut v);
        v
    }
    pub fn sources(&self) -> ArtifactSet<'_> {
        ArtifactSet::new(&self.supplied(), ArtifactLimits::default()).unwrap()
    }
    pub fn originals(&self) -> RoundInputs {
        let mut inputs = RoundInputs::default();
        inputs.sets.insert(
            ViewId::Baseline(key("plan.json")),
            self.supplied()
                .into_iter()
                .filter(|a| {
                    matches!(a.key, "input" | "configuration" | "policy" | "plan.json")
                        || a.key.starts_with("catalog/")
                        || a.key.starts_with(".critx/")
                })
                .map(|a| (key(a.key), std::sync::Arc::from(a.bytes)))
                .collect(),
        );
        inputs
    }
    pub fn views(&self) -> BindingViews<'_> {
        let mut views = BindingViews::default();
        views
            .sets
            .insert(ViewId::Baseline(key("plan.json")), self.sources());
        views
    }
    pub fn bytes(&self, reference: &ArtifactBinding) -> &[u8] {
        &self
            .held
            .iter()
            .find(|(binding, _)| binding == reference)
            .unwrap()
            .1
    }
    pub fn registry(&self) -> Registry {
        let supplied = self.supplied();
        let sources = ArtifactSet::new(&supplied, ArtifactLimits::default()).unwrap();
        Registry::admit(
            self.policy.clone(),
            self.bytes(&self.policy),
            self.registry.clone(),
            self.bytes(&self.registry),
            &sources,
            self.qualifications.clone(),
            &self.governance,
            &self.actor(),
            10,
        )
        .unwrap()
    }
    pub fn plan_bytes(&self) -> (ArtifactBinding, Box<[u8]>) {
        let (r, b) = self
            .held
            .iter()
            .find(|(r, _)| r.format == critx_protocol::Plan::FORMAT)
            .unwrap();
        (r.clone(), b.clone().into_boxed_slice())
    }
    pub fn compile(&self, registry: &Registry) -> EngineResult<CompiledPlan> {
        CompiledPlan::compile(
            &key("plan.json"),
            self.originals(),
            &self.sources(),
            &Limits::default(),
            self.plan.clone(),
            registry,
            &self.runtime,
            &self.plan.semantic_preferences,
            &self.governance,
            10,
        )
    }
    pub fn grant(&mut self, permission: Permission, expires: u64) {
        let (plan, _) = self.plan_bytes();
        let scope = permission_scope(
            "examination",
            "ledger",
            &self.runtime.provider,
            Some(&plan.digest),
            permission,
        );
        let authority = self
            .trust
            .attest_authority(
                &self.governance,
                &self.actor(),
                scope,
                Validity {
                    not_before: 1,
                    expires,
                    revoked: false,
                },
                10,
            )
            .unwrap();
        self.governance
            .issue_authority_grant(
                &authority,
                permission.label(),
                Subject::Principal("owner".into()),
                10,
            )
            .unwrap();
    }
    pub fn result(&self, activity: &str, pass: bool) -> critx_state::lifecycle::ValidatedRecord {
        self.run_outputs(activity, pass, &[])
    }
    pub fn run_outputs(
        &self,
        activity: &str,
        pass: bool,
        outputs: &[(&str, &[u8])],
    ) -> critx_state::lifecycle::ValidatedRecord {
        self.run_outcome(activity, if pass { "completed" } else { "failed" }, outputs)
    }
    pub fn run_outcome(
        &self,
        activity: &str,
        outcome: &str,
        outputs: &[(&str, &[u8])],
    ) -> critx_state::lifecycle::ValidatedRecord {
        let stage = self
            .plan
            .stages
            .iter()
            .find(|s| s.activity == activity)
            .unwrap();
        let (plan, raw) = self.plan_bytes();
        let inputs = critx_wire::inventory_bytes(
            &[
                stage.definition.clone(),
                Bytes::of(key("policy"), self.bytes(&self.policy)),
            ],
            &Limits::default(),
        )
        .unwrap();
        let name = format!("{}.json", stage.run_id);
        let k = key(&name);
        let raw=canonical_json_bytes(&json!({"format":"critx.run/1","work_id":"examination","id":stage.run_id,"revision":1,"plan":reference(&plan.id,&plan.format,&raw),"cell_id":stage.cell_id,"stage_id":stage.stage_id,"activity":activity,"role":"verify","target":stage.target,"inputs":reference("inputs.json","critx.inventory/1",&inputs),"outputs":outputs.iter().map(|(k,b)|Bytes::of(key(k),b)).collect::<Vec<_>>(),"outcome":outcome,"selection":stage.selection,"tool_receipt":{"tool":{"id":"fixture","version":"1","sha256":critx_wire::sha256_hex(b"tool")},"argv":["tool"],"configuration":{},"inputs":{},"outputs":{},"coverage":[],"omissions":[],"termination":{"code":0}}})).unwrap();
        let mut items = self.supplied();
        items.push(SealedArtifact {
            key: &name,
            bytes: &raw,
        });
        items.push(SealedArtifact {
            key: "inputs.json",
            bytes: &inputs,
        });
        items.extend(
            outputs
                .iter()
                .map(|&(key, bytes)| SealedArtifact { key, bytes }),
        );
        let mut views = self.views();
        let id = ViewId::Attempt(k.clone());
        views.sets.insert(
            id.clone(),
            ArtifactSet::new(&items, Default::default()).unwrap(),
        );
        critx_state::lifecycle::ValidatedRecord::read(
            critx_protocol::Run::FORMAT,
            id,
            &k,
            &views,
            &Default::default(),
        )
        .unwrap()
    }
}
