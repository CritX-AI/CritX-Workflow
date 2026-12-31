#![allow(clippy::unwrap_used, reason = "bounded synthetic contract assertions")]
use critx_state::{
    ledger::effect::{
        self, EffectAdapter, EffectEvidence, EffectObservation, FailureKind, NoEffectJustification,
        ObserverMechanism, StopStatus, UncertaintyKind,
    },
    records::{self as state, Record, StateRecordKind},
    runtime::{ActorObservation, ArtifactBinding},
};
use critx_wire::{Digest, canonical_json_bytes};

fn binding(id: &str) -> ArtifactBinding {
    ArtifactBinding {
        id: id.into(),
        format: "synthetic/1".into(),
        digest: Digest::from_bytes(id.as_bytes()),
        bytes: id.len() as u64,
    }
}
fn observation() -> EffectObservation {
    EffectObservation {
        format: effect::FORMAT.into(),
        plan: binding("plan"),
        attempt: "attempt".into(),
        check: "check:task".into(),
        activity: "task".into(),
        effect: "original-effect".into(),
        definition: binding("definition"),
        capability: binding("capability"),
        delivery: 1,
        admitted_fence: 2,
        current_fence: 3,
        atomic_deadline_ms: 100,
        observer: ActorObservation {
            principal: "observer".into(),
            issuer: "issuer".into(),
            authentication_binding: Digest::from_bytes(b"authentication"),
            authority_binding: Digest::from_bytes(b"authority"),
            policy_generation: 1,
        },
        observed_at_ms: 20,
        mechanism: ObserverMechanism::Handler {
            capability: binding("capability"),
        },
        evidence: EffectEvidence::Stopped {
            adapter: EffectAdapter::NativeTask {
                task: "original-native-task".into(),
            },
            status: StopStatus::OriginalEffectTerminated,
        },
        sources: vec![binding("native-source-attestation")],
    }
}
#[test]
fn closed_native_evidence_roundtrips_and_has_pinned_state_schema_identity() {
    let mut record = observation();
    let adapter = EffectAdapter::NativeTask {
        task: "original-native-task".into(),
    };
    for evidence in [
        record.evidence.clone(),
        EffectEvidence::Failed {
            adapter: adapter.clone(),
            failure: FailureKind::HandlerFailed,
        },
        EffectEvidence::Unknown {
            adapter: adapter.clone(),
            reason: UncertaintyKind::AcknowledgementLost,
        },
        EffectEvidence::NoEffect {
            adapter,
            justification: NoEffectJustification::NativeEffectAbsent,
        },
    ] {
        record.evidence = evidence;
        let bytes = effect::encode(&record).unwrap();
        let validator = jsonschema::draft202012::new(
            &serde_json::from_slice(StateRecordKind::EffectObservation.bytes()).unwrap(),
        )
        .unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        validator.validate(&value).unwrap();
        value["sources"][0]["bytes"] = false.into();
        assert!(!validator.is_valid(&value));
        assert!(
            matches!(state::validate_state_payload(StateRecordKind::EffectObservation,&canonical_json_bytes(&value).unwrap()),Err(state::StateError::Schema(p)) if p=="/sources/0/bytes")
        );
        assert_eq!(effect::decode(&bytes).unwrap(), record);
        state::validate_state_payload(StateRecordKind::EffectObservation, &bytes).unwrap();
        assert_eq!(effect::decode(&bytes).unwrap().sources, record.sources);
    }
    assert_eq!(StateRecordKind::EffectObservation.id(), effect::FORMAT);
    assert_eq!(
        StateRecordKind::EffectObservation.kind(),
        "effect_observation"
    );
}
#[test]
fn opaque_ack_only_unbounded_and_open_native_evidence_fail_closed() {
    assert!(effect::decode(b"native observer asserted stop").is_err());
    assert!(
        effect::decode(br#"{"format":"critx-effect-observation/2","body":"stopped"}"#).is_err()
    );
    let valid = observation();
    for status in [
        StopStatus::CancellationRequested,
        StopStatus::CancellationAcknowledged,
    ] {
        let mut record = valid.clone();
        record.evidence = EffectEvidence::Stopped {
            adapter: EffectAdapter::NativeTask {
                task: "original-native-task".into(),
            },
            status,
        };
        assert!(record.validate().is_err());
        assert!(effect::decode(&canonical_json_bytes(&record).unwrap()).is_err());
    }
    let mut open = serde_json::to_value(&valid).unwrap();
    open["evidence"]["opaque_fallback"] = serde_json::json!(true);
    assert!(effect::decode(&canonical_json_bytes(&open).unwrap()).is_err());
    let mut missing = valid.clone();
    missing.sources.clear();
    assert!(effect::encode(&missing).is_err());
    let mut duplicate = valid.clone();
    duplicate.sources.push(duplicate.sources[0].clone());
    assert!(effect::encode(&duplicate).is_err());
    let mut oversized = valid.clone();
    oversized.sources[0].bytes = effect::MAX_SOURCE_BYTES + 1;
    assert!(effect::encode(&oversized).is_err());
    let mut wrong_kind = valid;
    wrong_kind.mechanism = ObserverMechanism::EngineAdmissionHold;
    assert!(effect::encode(&wrong_kind).is_err());
}
