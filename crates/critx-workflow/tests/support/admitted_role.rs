//! Shared, isolated admission fixture for a stand-in process.
use super::agents::{records::*, *};
use critx_state::{
    governance::*,
    records::{Action, Scope, Subject, Validity},
};
use critx_wire::{Digest, canonical_json_bytes};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
type FixtureResult<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
use critx_state::store::{CommitRequest, FileStore, StateStore, StoreKind};
use std::path::Path;
pub(crate) fn binding(path: &str) -> RawRef {
    RawRef {
        path: path.into(),
        sha256: Digest::from_bytes(path.as_bytes()),
        bytes: path.len() as u64,
    }
}
pub(crate) fn limits() -> Resources {
    Resources {
        context_tokens: 8192,
        output_tokens: 2048,
        wall_seconds: 600,
        memory_bytes: 1_048_576,
    }
}
pub(crate) fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|s| (*s).into()).collect()
}
pub(crate) fn fixture() -> (NativePolicy, Value) {
    let mut policy = NativePolicy {
        bindings: vec![
            binding("native:host-policy-r1"),
            binding("native:mission-policy-r1"),
        ],
        models: BTreeMap::new(),
        runtimes: BTreeMap::new(),
        definitions: BTreeMap::new(),
        required_roles: set(&["worker"]),
        obligations: vec![],
        resources: limits(),
    };
    let definition = RoleDefinition {
        format: "critx-agent-role/1".into(),
        id: "worker".into(),
        class: "implementer".into(),
        purpose: "Bounded implementation".into(),
        instructions: binding("instructions:worker"),
        input: binding("contract:input"),
        output: binding("contract:output"),
        required_capabilities: vec!["implement".into()],
        isolation: Isolation::InProcess,
        memory_off: false,
    };
    let bytes = canonical_json_bytes(&definition).unwrap();
    let role_ref = RawRef {
        path: "roles/worker.json".into(),
        sha256: Digest::from_bytes(&bytes),
        bytes: bytes.len() as u64,
    };
    policy.register_definition(&role_ref, &bytes).unwrap();
    let mut models = serde_json::Map::new();
    for name in ["m0", "m1", "m2", "m3", "m4", "m5"] {
        policy.models.insert(
            name.into(),
            ModelRegistration {
                provider: "provider".into(),
                model: name.into(),
                adapter: "native-adapter".into(),
                tokenizer: "tokenizer".into(),
                budget_policy: "bounded".into(),
                allowed_revisions: set(&["unavailable"]),
                reasoning: set(&["high", "medium"]),
                max_temperature: 1.0,
                max_output_tokens: 1024,
                max_context_tokens: 8192,
                capabilities: set(&["implement", "review"]),
            },
        );
        models.insert(name.into(), json!({"provider":"provider","model":name,"requested_revision":"unavailable","adapter":"native-adapter","tokenizer":"tokenizer","budget_policy":"bounded","fallback_models":[],"inference":{"temperature":0.5,"top_p":1.0,"max_output_tokens":512,"reasoning":"high"}}));
    }
    policy.runtimes.insert(
        "runtime".into(),
        RuntimeRegistration {
            environment: "environment".into(),
            tools: set(&["edit", "memory"]),
            memory_tools: set(&["memory"]),
            capabilities: set(&["implement", "review"]),
            read_scopes: set(&["repo"]),
            write_scopes: set(&["repo"]),
            memory_bindings: BTreeMap::from([(
                "knowledge:read".into(),
                BTreeSet::from([binding("knowledge:snapshot")]),
            )]),
            retention: set(&["private"]),
            export_policies: set(&["reviewed"]),
            sensitivities: set(&["repository"]),
            separate_sessions: true,
            memory_off: true,
            resources: limits(),
        },
    );
    let config = json!({"format":"critx-agent-config/1","revision":1,"selection":"A","roles":{"worker":role_ref},"models":models,"contexts":{"ctx":{"runtime":"runtime","tools":["edit"],"environment":"environment","memory":{"mode":"none"},"read_scopes":["repo"],"write_scopes":[],"retention":"private","export_policy":"reviewed","sensitivity":"repository","isolation":"in_process","evidence_capture":"evidence","resources":limits(),"capabilities":["implement"]}},"profiles":{"A":{"worker":{"model_ref":"m0","context_ref":"ctx"}},"B":{"worker":{"model_ref":"m1","context_ref":"ctx"}}},"role_overrides":{}});
    (policy, config)
}
pub(crate) fn layer(kind: LayerKind, value: impl std::borrow::Borrow<Value>) -> Layer {
    Layer::parse(
        kind,
        match kind {
            LayerKind::Installation => "installation.json",
            LayerKind::Repository => "repository.json",
            LayerKind::Mission => "mission.json",
            LayerKind::User => "user.json",
            LayerKind::Session => "session.json",
        },
        &canonical_json_bytes(value.borrow()).unwrap(),
    )
    .unwrap()
}
pub(crate) fn protected_role(role: &str) -> (NativePolicy, Value) {
    let (mut policy, mut install) = fixture();
    let old = policy.definitions.values().next().unwrap().definition();
    let mut def = old.clone();
    def.id = role.into();
    def.class = "protected-critic".into();
    def.isolation = Isolation::SeparateSession;
    def.memory_off = true;
    let b = canonical_json_bytes(&def).unwrap();
    let reference = RawRef {
        path: "roles/critic.json".into(),
        sha256: Digest::from_bytes(&b),
        bytes: b.len() as u64,
    };
    policy.register_definition(&reference, &b).unwrap();
    policy.obligations.push(ProtectedObligation {
        id: "required-review".into(),
        role: role.into(),
        class: def.class,
        allowed_definitions: BTreeSet::from([reference.sha256.clone()]),
        required_capabilities: set(&["review"]),
        allowed_models: set(&["m0", "m1"]),
        memory_off: true,
        separate_session: true,
        independent_review: true,
    });
    if role != "worker" {
        policy.required_roles = set(&[role]);
        install
            .get_mut("roles")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("worker");
        for profile in install
            .get_mut("profiles")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            let a = profile.as_object_mut().unwrap().remove("worker").unwrap();
            profile.as_object_mut().unwrap().insert(role.into(), a);
        }
    }
    install
        .get_mut("roles")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(role.into(), json!(reference));
    let context = install
        .pointer_mut("/contexts/ctx")
        .unwrap()
        .as_object_mut()
        .unwrap();
    context.insert("isolation".into(), json!("separate_session"));
    context.insert("capabilities".into(), json!(["implement", "review"]));
    (policy, install)
}
pub(crate) fn evidence(snapshot: &Snapshot) -> IsolationEvidence {
    IsolationEvidence {
        session_id: "fresh-session".into(),
        parent_session_id: "parent-session".into(),
        runtime: "runtime".into(),
        snapshot: snapshot.digest().clone(),
        review_packet: binding("review:packet"),
        observation: binding("host:isolation-observation"),
        separate_fresh_session: true,
        automatic_recall_disabled: true,
        knowledge_retrieval_disabled: true,
        parent_snippets_absent: true,
        hidden_summaries_absent: true,
        memory_tools_disabled: true,
        writeback_disabled: true,
        evidence_capture: Capture::Evidence,
        capture_feedback_disabled: true,
        independent_review: true,
        observed_at: 10,
        provider_reported_identity: None,
        provider_reported_revision: None,
    }
}

pub(crate) struct Host {
    pub(crate) journal: FileStore,
    pub(crate) actor: AuthenticatedPrincipal,
    pub(crate) gov: Governance,
    pub(crate) trust: HostTrust,
    pub(crate) manage: Scope,
    pub(crate) time: u64,
}

impl Host {
    pub(crate) fn new(private: &Path, work: &str) -> FixtureResult<Self> {
        let mut journal = FileStore::open(private.join("journal"), work, StoreKind::Mission)?;
        let time: u64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        let trust = HostTrust::default();
        trust.enroll("owner", Some("human-owner"), u64::MAX, 1)?;
        let actor = trust.authenticate("owner", 1, time, 1, 1)?;
        let gov = Governance::initialize(work, &actor, trust.clone(), time)?;
        let manage = Scope {
            mission: work.into(),
            resource: work.into(),
            action: Action::Govern,
            destination: None,
            artifact: None,
        };
        let cap = gov.authorize(&actor, &manage, time)?;
        journal.commit(CommitRequest::mission(
            "init",
            None,
            &critx_state::records::encode(gov.mission())?,
            &cap,
            &gov,
            time,
        ))?;
        Ok(Self {
            journal,
            actor,
            gov,
            trust,
            manage,
            time,
        })
    }

    pub(crate) fn admit(&mut self, role: &str) -> FixtureResult<(Dispatch, AdmittedPolicy)> {
        let (native, install) = protected_role(role);
        let policy = AdmittedPolicy::admit(
            &self.gov,
            &self.actor,
            self.gov.mission().id.as_str(),
            native.clone(),
            self.time,
        )?;
        let layers = [layer(LayerKind::Installation, install)];
        let snap = resolve(&layers, &policy, &self.gov, self.time)?;
        let mut ev = evidence(&snap);
        ev.observed_at = self.time;
        let scope = Scope {
            mission: self.gov.mission().id.as_str().into(),
            resource: role.into(),
            action: Action::RequestExecution,
            destination: Some(ev.session_id.clone()),
            artifact: Some(snap.digest().clone()),
        };
        let grant = self.trust.attest_authority(
            &self.gov,
            &self.actor,
            scope,
            Validity {
                not_before: self.time,
                expires: self.time + 600_000,
                revoked: false,
            },
            self.time,
        )?;
        self.gov.issue_authority_grant(
            &grant,
            role,
            Subject::Principal("owner".into()),
            self.time,
        )?;
        self.actor = self.trust.authenticate(
            "owner",
            1,
            self.time,
            self.gov.mission().policy_generation,
            self.gov.mission().entity_generation,
        )?;
        let cap = self.gov.authorize(&self.actor, &self.manage, self.time)?;
        let head = self.journal.head()?;
        self.journal.commit(CommitRequest::mission(
            role,
            head.as_ref(),
            &critx_state::records::encode(self.gov.mission())?,
            &cap,
            &self.gov,
            self.time,
        ))?;
        let policy = AdmittedPolicy::admit(
            &self.gov,
            &self.actor,
            self.gov.mission().id.as_str(),
            native,
            self.time,
        )?;
        let snap = resolve(&layers, &policy, &self.gov, self.time)?;
        let dispatch = snap.admit_dispatch(role, &policy, &self.gov, &self.actor, ev, self.time)?;
        Ok((dispatch, policy))
    }
}
