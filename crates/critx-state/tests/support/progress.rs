#![allow(dead_code, clippy::unwrap_used, clippy::panic)]
//! Synthetic native fixture; no producer readiness or release qualification.
use critx_state::progress::{self, producer::*};
use critx_state::{governance::*, progress::*, records::*, store::Publication};
use critx_wire::{Digest, Sha256Hex, canonical_json_bytes};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub struct Temp(pub PathBuf);
impl Temp {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "critx-progress-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub struct Arithmetic {
    pub binding: Digest,
}
impl QualificationVerifier for Arithmetic {
    fn binding(&self) -> &Digest {
        &self.binding
    }
    fn verify(
        &self,
        _: &CoveredComponent,
        _: &QualificationCheck,
        evidence: &[u8],
        population: &[u8],
    ) -> critx_state::Result<bool> {
        // Independently recompute each synthetic integer square; neither a producer
        // pass boolean nor a fixture output copied back as a result is accepted.
        let inputs: Vec<u64> = serde_json::from_slice(population)
            .map_err(|_| critx_state::Error::Invalid("integer population"))?;
        let outputs: Vec<u64> = serde_json::from_slice(evidence)
            .map_err(|_| critx_state::Error::Invalid("integer evidence"))?;
        Ok(inputs.len() == outputs.len()
            && inputs
                .iter()
                .zip(outputs)
                .all(|(n, square)| n.checked_mul(*n) == Some(square)))
    }
}
pub struct Fixture {
    pub temp: Temp,
    pub governance: Governance,
    pub actor: AuthenticatedPrincipal,
    pub review: Capability,
    pub read: Capability,
    pub receiver: Receiver,
    pub source: SourceRoot,
    pub repositories: Repositories,
    pub qualifier: Arithmetic,
    pub requirements: PacketRequirements,
    pub record: BuildProgress,
}
fn put(root: &Path, path: &str, bytes: &[u8]) -> RepositoryBinding {
    let target = root.join(path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, bytes).unwrap();
    RepositoryBinding {
        repository: "synthetic".into(),
        path: path.into(),
        sha256: Sha256Hex::from_bytes(bytes),
        bytes: bytes.len() as u64,
    }
}
impl Fixture {
    pub fn new() -> Self {
        let temp = Temp::new();
        let producer = temp.0.join("producer");
        std::fs::create_dir(&producer).unwrap();
        let repo = temp.0.join("repository");
        std::fs::create_dir(&repo).unwrap();
        let interface = InterfaceBinding {
            kind: InterfaceBindingKind::Schema,
            id: "integer-square".into(),
            version: "1.0.0".into(),
            source: put(&repo, "interface.json", b"{\"type\":\"integer\"}"),
        };
        let component = CoveredComponent {
            id: "arithmetic".into(),
            source_build_id: "synthetic-arithmetic".into(),
            source: put(&repo, "source.txt", b"checked integer square"),
            bindings: vec![interface.clone()],
            target: TargetBinding {
                target: "x86_64-unknown-linux-gnu".into(),
                toolchain: Binding {
                    id: "synthetic".into(),
                    version: "1.0.0".into(),
                    sha256: Sha256Hex::from_bytes(b"native integer arithmetic"),
                },
                features: vec![],
            },
            artifacts: vec![put(&repo, "artifact.txt", b"synthetic artifact")],
            original_qualification: vec![put(
                &repo,
                "original.txt",
                b"synthetic original qualification",
            )],
            checks: vec![QualificationCheck {
                id: "squares".into(),
                disposition: QualificationCheckDisposition::Passed,
                evidence: put(&repo, "evidence.json", b"[4,9,16]"),
                population: put(&repo, "population.json", b"[2,3,4]"),
            }],
            depends_on: vec![],
            exclusions: vec![],
            unavailable_targets: vec![],
            compatibility: put(&repo, "compatibility.txt", b"synthetic native contract"),
        };
        let qualifier = Arithmetic {
            binding: Digest::from_bytes(b"native checked-u64 square verifier v1"),
        };
        let requirements = PacketRequirements {
            packet: "B01-synthetic".into(),
            revision: 1,
            interfaces: vec![interface.clone()],
            roots: BTreeSet::from(["arithmetic".into()]),
            components: BTreeMap::from([(
                "arithmetic".into(),
                ComponentRequirement {
                    target: component.target.clone(),
                    component: Digest::from_bytes(&canonical_json_bytes(&component).unwrap()),
                    checks: BTreeSet::from(["squares".into()]),
                },
            )]),
            qualification_verifier: qualifier.binding.clone(),
            maximum_object_bytes: 1024 * 1024,
            maximum_total_bytes: 4 * 1024 * 1024,
            maximum_objects: 64,
        };
        let mut record =
            decode_progress(include_bytes!("../fixtures/progress/draft-sequence1.json")).unwrap();
        record.stream_id = "synthetic-native-progress".into();
        record.interfaces = Interfaces {
            state: InterfacesState::Frozen,
            frozen_bindings: vec![interface.clone()],
        };
        record.finalized_build = Some(FinalizedBuild {
            readiness: FinalizedBuildReadiness::FinalizedForIntegration,
            build_id: "synthetic-build".into(),
            milestone: "synthetic-native-admission".into(),
            source_binding: put(&repo, "build.txt", b"synthetic native admission"),
            covered_components: vec![component],
            interface_bindings: vec![interface],
            artifact_inventory: put(&repo, "inventory.txt", b"synthetic inventory"),
            limitations: vec!["Synthetic arithmetic, not ReGen qualification".into()],
        });
        let trust = HostTrust::default();
        trust
            .enroll("alice", Some("human-alice"), 10000, 1)
            .unwrap();
        let actor = trust.authenticate("alice", 1, 10, 1, 1).unwrap();
        let governance = Governance::initialize("mission", &actor, trust, 10).unwrap();
        let scope = Scope {
            mission: "mission".into(),
            resource: "progress".into(),
            action: Action::Review,
            destination: None,
            artifact: None,
        };
        let review = governance.authorize(&actor, &scope, 10).unwrap();
        let read = governance
            .authorize(
                &actor,
                &Scope {
                    action: Action::Read,
                    ..scope
                },
                10,
            )
            .unwrap();
        let mut receiver = Receiver::open(
            temp.0.join("state"),
            temp.0.join("continuity"),
            "progress",
            "mission",
        )
        .unwrap();
        assert!(matches!(
            receiver
                .initialize("initialize", &governance, &review, 10)
                .unwrap(),
            Publication::Published(_)
        ));
        let source = SourceRoot::open(&producer).unwrap();
        let repositories = Repositories::new(BTreeMap::from([(
            "synthetic".into(),
            SourceRoot::open(repo).unwrap(),
        )]))
        .unwrap();
        let this = Self {
            temp,
            governance,
            actor,
            review,
            read,
            receiver,
            source,
            repositories,
            qualifier,
            requirements,
            record,
        };
        this.write_record();
        this
    }
    pub fn context(&self) -> GateContext<'_> {
        GateContext {
            requirements: &self.requirements,
            producer: &self.source,
            repositories: &self.repositories,
            qualification: &self.qualifier,
            governance: &self.governance,
            authorization: &self.review,
            now: 10,
        }
    }
    pub fn write_record(&self) -> progress::ProducerAnchor {
        let bytes = canonical_json_bytes(&self.record).unwrap();
        decode_progress(&bytes).unwrap();
        let sha256 = Sha256Hex::from_bytes(&bytes);
        let pointer = BuildPointer {
            schema: BuildPointerSchema::V1,
            stream_id: self.record.stream_id.clone(),
            sequence: self.record.sequence,
            record: format!("records/{sha256}.json"),
            sha256,
        };
        let root = self.temp.0.join("producer");
        std::fs::create_dir_all(root.join("records")).unwrap();
        std::fs::write(root.join(&pointer.record), bytes).unwrap();
        std::fs::write(
            root.join("current.json"),
            canonical_json_bytes(&pointer).unwrap(),
        )
        .unwrap();
        progress::ProducerAnchor {
            stream_id: pointer.stream_id,
            sequence: pointer.sequence,
            record_sha256: pointer.sha256.to_artifact_digest(),
        }
    }
    pub fn advance(&mut self) {
        let digest = Sha256Hex::from_bytes(&canonical_json_bytes(&self.record).unwrap());
        self.record.sequence += 1;
        self.record.predecessor = Some(digest);
    }
    pub fn publish(&mut self, prepared: PreparedGate) -> critx_state::Result<GatePublication> {
        let ctx = GateContext {
            requirements: &self.requirements,
            producer: &self.source,
            repositories: &self.repositories,
            qualification: &self.qualifier,
            governance: &self.governance,
            authorization: &self.review,
            now: 10,
        };
        self.receiver.publish(prepared, &ctx)
    }
    pub fn inspect_publish(&mut self, request: &str) -> critx_state::Result<GatePublication> {
        let prepared = self.receiver.inspect(&self.context(), request)?;
        self.publish(prepared)
    }
}
