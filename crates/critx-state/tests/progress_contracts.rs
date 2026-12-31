#![allow(clippy::unwrap_used, reason = "bounded synthetic contract assertions")]
//! Synthetic positive objects test protocol invariants, never producer qualification.
use critx_state::{
    progress::{
        self, GateCheck, GateOutcome, GateReceipt, NonAuthority, NotRecorded, Observation,
        PacketBinding, ProducerAnchor, ProgressError, ProgressRecordKind, ReceiverState,
        producer::*,
    },
    records::{self as state, Head, StoreManifest, StorePolicyBinding},
    runtime::ArtifactBinding,
};
use critx_wire::{Digest, Sha256Hex, canonical_json_bytes};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const DRAFT: &[u8] = include_bytes!("fixtures/progress/draft-sequence1.json");
const CURRENT: &[u8] = include_bytes!("fixtures/progress/current-sequence2.json");
const POINTER: &[u8] = include_bytes!("fixtures/progress/current-pointer.json");
fn reference(path: &str) -> RepositoryBinding {
    RepositoryBinding {
        repository: "synthetic".into(),
        path: path.into(),
        sha256: Sha256Hex::from_bytes(path.as_bytes()),
        bytes: path.len() as u64,
    }
}
fn interface(id: &str) -> InterfaceBinding {
    InterfaceBinding {
        kind: InterfaceBindingKind::Schema,
        id: id.into(),
        version: "1.0.0".into(),
        source: reference(&format!("contracts/{id}.json")),
    }
}
fn component(id: &str) -> CoveredComponent {
    CoveredComponent {
        id: id.into(),
        source_build_id: format!("source-build-{id}"),
        source: reference(&format!("source/{id}.json")),
        bindings: vec![interface("a")],
        target: TargetBinding {
            target: "x86_64-unknown-linux-gnu".into(),
            toolchain: Binding {
                id: "rust".into(),
                version: "1.90.0".into(),
                sha256: Sha256Hex::from_bytes(b"synthetic-toolchain"),
            },
            features: vec!["alpha".into(), "beta".into()],
        },
        artifacts: vec![reference(&format!("artifacts/{id}.bin"))],
        original_qualification: vec![reference(&format!("qualification/{id}.json"))],
        checks: vec![QualificationCheck {
            id: "synthetic-case".into(),
            disposition: QualificationCheckDisposition::Passed,
            evidence: reference(&format!("evidence/{id}.json")),
            population: reference("population/cases.json"),
        }],
        depends_on: vec![],
        exclusions: vec![],
        unavailable_targets: vec![],
        compatibility: reference("compatibility/report.json"),
    }
}
fn offered() -> BuildProgress {
    let mut progress = decode_progress(DRAFT).unwrap();
    progress.interfaces = Interfaces {
        state: InterfacesState::Frozen,
        frozen_bindings: vec![interface("a"), interface("b")],
    };
    let a = component("a");
    let mut b = component("b");
    b.bindings = vec![interface("b")];
    b.depends_on = vec!["a".into()];
    progress.finalized_build = Some(FinalizedBuild {
        readiness: FinalizedBuildReadiness::FinalizedForIntegration,
        build_id: "synthetic-build".into(),
        milestone: "synthetic-milestone".into(),
        source_binding: reference("source/build.json"),
        covered_components: vec![a, b],
        interface_bindings: progress.interfaces.frozen_bindings.clone(),
        artifact_inventory: reference("inventory/artifacts.json"),
        limitations: vec!["synthetic contract population only".into()],
    });
    progress
}
fn pointer(raw: &[u8], progress: &BuildProgress) -> BuildPointer {
    let sha256 = Sha256Hex::from_bytes(raw);
    BuildPointer {
        schema: BuildPointerSchema::V1,
        stream_id: progress.stream_id.clone(),
        sequence: progress.sequence,
        record: format!("records/{sha256}.json"),
        sha256,
    }
}
fn rejected(progress: &BuildProgress) {
    assert!(decode_progress(&canonical_json_bytes(progress).unwrap()).is_err());
}
fn anchor() -> ProducerAnchor {
    ProducerAnchor {
        stream_id: "synthetic-stream".into(),
        sequence: 1,
        record_sha256: Digest::from_bytes(b"synthetic-original-record"),
    }
}
fn receipt() -> GateReceipt {
    GateReceipt {
        format: GateReceipt::FORMAT.into(),
        id: "synthetic-gate".into(),
        revision: 1,
        packet: PacketBinding {
            packet: "packet:B01".into(),
            revision: 1,
            gate_configuration: Digest::from_bytes(b"synthetic-native-configuration"),
        },
        producer: Some(anchor()),
        offer: offered().finalized_build,
        observation: Some(Observation {
            boot_id: "synthetic-boot".into(),
            process_generation: "synthetic-process-generation".into(),
            monotonic_ns: 10,
        }),
        checks: vec![GateCheck {
            id: "synthetic-closure-check".into(),
            passed: true,
            detail: "synthetic contract assertion; no native observation".into(),
        }],
        outcome: GateOutcome::Eligible,
        continuity_gap_not_verified: false,
        prior_anchor: None,
        authority: NonAuthority::NotAuthorized,
        implementation_acceptance: NotRecorded::NotRecorded,
        domain_acceptance: NotRecorded::NotRecorded,
    }
}
fn receiver() -> ReceiverState {
    ReceiverState {
        format: ReceiverState::FORMAT.into(),
        store: "progress".into(),
        mission: "mission".into(),
        revision: 1,
        parent: None,
        owners: BTreeSet::from(["owner".into()]),
        policy_generation: 0,
        policy_binding: Digest::from_bytes(b"synthetic-policy"),
        anchor: None,
        last_gate: None,
        continuity_gap_not_verified: false,
    }
}

#[test]
fn draft_predecessor_and_current_record_are_not_offers() {
    let pointer = decode_pointer(POINTER).unwrap();
    let chain = decode_chain(&pointer, &[DRAFT, CURRENT]).unwrap();
    assert_eq!(chain[0].interfaces.state, InterfacesState::Draft);
    assert_eq!(chain[1].interfaces.state, InterfacesState::Frozen);
    assert!(
        chain
            .iter()
            .all(|progress| progress.finalized_build.is_none())
    );
    assert_eq!(
        chain[1].latest_attempt.as_ref().unwrap().disposition,
        BuildAttemptDisposition::InProgress
    );
    let mut waiting = receipt();
    waiting.outcome = GateOutcome::Waiting;
    waiting.producer = Some(ProducerAnchor {
        stream_id: chain[1].stream_id.clone(),
        sequence: 2,
        record_sha256: pointer.sha256.to_artifact_digest(),
    });
    waiting.offer = None;
    waiting.observation = None;
    waiting.checks[0].passed = false;
    progress::encode_gate_receipt(&waiting).unwrap();
    waiting.outcome = GateOutcome::Eligible;
    assert!(progress::encode_gate_receipt(&waiting).is_err());
}
#[test]
fn original_byte_identity_is_distinct_from_typed_equality() {
    let published = decode_pointer(POINTER).unwrap();
    let current = published.verify_progress(CURRENT).unwrap();
    let rewritten = canonical_json_bytes(&current).unwrap();
    assert_eq!(decode_progress(&rewritten).unwrap(), current);
    assert!(published.verify_progress(&rewritten).is_err());
    let digest = published.sha256.to_artifact_digest();
    assert!(Sha256Hex::parse(digest.as_str()).is_err());
    assert!(Digest::parse(published.sha256.as_str()).is_err());
}
#[test]
fn exact_ordered_frozen_bindings_are_not_unordered_membership() {
    let valid = offered();
    decode_progress(&canonical_json_bytes(&valid).unwrap()).unwrap();
    let mut reordered = valid.clone();
    reordered
        .finalized_build
        .as_mut()
        .unwrap()
        .interface_bindings
        .reverse();
    rejected(&reordered);
    // Even mutually equal arrays cannot repair noncanonical/duplicate identities.
    reordered.interfaces.frozen_bindings.reverse();
    rejected(&reordered);
    let mut duplicate = valid.clone();
    let mut same_identity = duplicate.interfaces.frozen_bindings[0].clone();
    same_identity.source = reference("other/source.json");
    duplicate
        .interfaces
        .frozen_bindings
        .insert(1, same_identity);
    duplicate
        .finalized_build
        .as_mut()
        .unwrap()
        .interface_bindings = duplicate.interfaces.frozen_bindings.clone();
    rejected(&duplicate);
    let mut mismatched_source = valid;
    mismatched_source
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0]
        .bindings[0]
        .source = reference("other/source.json");
    rejected(&mismatched_source);
}
#[test]
fn current_closure_is_sorted_unique_complete_and_acyclic() {
    let valid = offered();
    let mut missing = valid.clone();
    missing
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components
        .remove(0);
    rejected(&missing); // No reconstruction from another historical offer.
    let mut cyclic = valid.clone();
    cyclic.finalized_build.as_mut().unwrap().covered_components[0].depends_on = vec!["b".into()];
    rejected(&cyclic);
    let mut self_cycle = valid.clone();
    self_cycle
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0]
        .depends_on = vec!["a".into()];
    rejected(&self_cycle);
    let mut reversed = valid.clone();
    reversed
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components
        .reverse();
    rejected(&reversed);
    let mut duplicate = valid.clone();
    duplicate
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[1]
        .id = "a".into();
    rejected(&duplicate);
    let mut dependencies = valid.clone();
    dependencies
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[1]
        .depends_on = vec!["a".into(), "a".into()];
    rejected(&dependencies);
    let mut features = valid;
    features
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components[0]
        .target
        .features
        .reverse();
    decode_progress(&canonical_json_bytes(&features).unwrap()).unwrap();
    let mut third = component("c");
    third.depends_on = vec!["b".into(), "a".into()];
    features
        .finalized_build
        .as_mut()
        .unwrap()
        .covered_components
        .push(third);
    decode_progress(&canonical_json_bytes(&features).unwrap()).unwrap();
}
#[test]
fn structurally_valid_variants_do_not_select_consumer_requirements() {
    let valid = offered();
    let required = valid.finalized_build.as_ref().unwrap();
    let mut variants = Vec::new();
    let mut changed = required.clone();
    changed.covered_components[0].target.target = "aarch64-unknown-linux-gnu".into();
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].target.features = vec!["alpha".into()];
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].target.toolchain.sha256 =
        Sha256Hex::from_bytes(b"another-toolchain");
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].source = reference("other/source.json");
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].source_build_id = "another-build".into();
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].original_qualification[0] = reference("other/qualification.json");
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].artifacts[0] = reference("other/artifact.bin");
    variants.push(changed);
    let mut changed = required.clone();
    changed.covered_components[0].checks[0].population = reference("other/population.json");
    variants.push(changed);
    for variant in variants {
        variant.validate().unwrap(); // Shape alone cannot choose the consumer's target.
    }
}
#[test]
fn drafts_superseded_and_failed_newer_attempts_cannot_infer_readiness() {
    for state in [InterfacesState::Draft, InterfacesState::Superseded] {
        let mut progress = offered();
        progress.interfaces.state = state;
        rejected(&progress);
        progress.finalized_build = None;
        decode_progress(&canonical_json_bytes(&progress).unwrap()).unwrap();
    }
    let mut progress = offered();
    progress.phase = "failed-compilation-is-not-readiness".into();
    progress.latest_attempt = Some(BuildAttempt {
        build_id: "newer-failed-build".into(),
        source: reference("newer/source.json"),
        disposition: BuildAttemptDisposition::Failed,
        evidence: vec![reference("newer/failure.json")],
        retained_offer_build_id: Some("synthetic-build".into()),
    });
    decode_progress(&canonical_json_bytes(&progress).unwrap()).unwrap();
    progress
        .latest_attempt
        .as_mut()
        .unwrap()
        .retained_offer_build_id = Some("older-unlisted-offer".into());
    rejected(&progress);
}
#[test]
fn closed_shapes_required_nullable_fields_and_exact_scalar_types() {
    let valid = serde_json::to_value(offered()).unwrap();
    for pointer in [
        "/extra",
        "/interfaces/extra",
        "/finalized_build/extra",
        "/finalized_build/source_binding/extra",
        "/finalized_build/covered_components/0/target/extra",
        "/finalized_build/covered_components/0/checks/0/extra",
    ] {
        let mut value = valid.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        value
            .pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(key.into(), json!(true));
        assert!(
            matches!(decode_progress(&canonical_json_bytes(&value).unwrap()),Err(ProgressError::Schema(p)) if p==pointer),
            "{pointer}"
        );
    }
    for key in ["predecessor", "finalized_build", "latest_attempt"] {
        let mut value: Value = serde_json::from_slice(DRAFT).unwrap();
        value.as_object_mut().unwrap().remove(key);
        assert!(decode_progress(&canonical_json_bytes(&value).unwrap()).is_err());
        assert!(serde_json::from_value::<BuildProgress>(value).is_err());
    }
    for sequence in [
        json!("1"),
        json!(0),
        json!(-1),
        json!(9_007_199_254_740_992_u64),
    ] {
        let mut value: Value = serde_json::from_slice(DRAFT).unwrap();
        value["sequence"] = sequence;
        assert!(decode_progress(&canonical_json_bytes(&value).unwrap()).is_err());
    }
    for path in [
        "/absolute",
        "../parent",
        "safe/../parent",
        "safe//double",
        "safe\\windows",
        "drive:colon",
    ] {
        let mut value = valid.clone();
        value["finalized_build"]["source_binding"]["path"] = json!(path);
        assert!(decode_progress(&canonical_json_bytes(&value).unwrap()).is_err());
    }
    for array in ["artifacts", "original_qualification", "checks", "bindings"] {
        let mut value = valid.clone();
        value["finalized_build"]["covered_components"][0][array] = json!([]);
        assert!(decode_progress(&canonical_json_bytes(&value).unwrap()).is_err());
    }
}
#[test]
fn duplicate_key_raw_limits_depth_nodes_and_unicode_schema_lengths() {
    let duplicate =
        br#"{"schema":"regen.local-build-pointer/1","schema":"regen.local-build-pointer/1"}"#;
    assert!(matches!(
        decode_pointer(duplicate),
        Err(ProgressError::Wire(_))
    ));
    let raw = String::from_utf8(canonical_json_bytes(&offered()).unwrap()).unwrap();
    let nested_duplicate = raw.replacen(
        "\"repository\":\"synthetic\"",
        "\"repository\":\"synthetic\",\"repository\":\"synthetic\"",
        1,
    );
    assert_ne!(raw, nested_duplicate);
    assert!(matches!(
        decode_progress(nested_duplicate.as_bytes()),
        Err(ProgressError::Wire(_))
    ));
    assert!(matches!(
        decode_progress(&vec![b' '; MAX_RECORD_BYTES + 1]),
        Err(ProgressError::Wire(_))
    ));
    assert!(matches!(
        decode_progress(&[0xff]),
        Err(ProgressError::Wire(_))
    ));
    let deep = format!("{{\"notes\":{}0{}}}", "[".repeat(34), "]".repeat(34));
    assert!(matches!(
        decode_progress(deep.as_bytes()),
        Err(ProgressError::Wire(_))
    ));
    let nodes = format!("{{\"notes\":[{}]}}", vec!["null"; 16_384].join(","));
    assert!(matches!(
        decode_progress(nodes.as_bytes()),
        Err(ProgressError::Wire(_))
    ));
    let mut unicode = decode_progress(DRAFT).unwrap();
    unicode.notes = vec!["🦀".repeat(16_384)];
    decode_progress(&canonical_json_bytes(&unicode).unwrap()).unwrap();
    unicode.notes[0].push('🦀');
    rejected(&unicode);
}
#[test]
fn pointers_predecessors_and_chains_reject_rebinding_gaps_and_bound_overflow() {
    let mut head = decode_pointer(POINTER).unwrap();
    head.record = format!("records/{}.json", Sha256Hex::from_bytes(b"different"));
    assert!(decode_pointer(&canonical_json_bytes(&head).unwrap()).is_err());
    let mut current = decode_progress(CURRENT).unwrap();
    current.predecessor = Some(Sha256Hex::from_bytes(b"wrong predecessor bytes"));
    let raw = canonical_json_bytes(&current).unwrap();
    assert!(decode_chain(&pointer(&raw, &current), &[DRAFT, &raw]).is_err());
    current.predecessor = Some(Sha256Hex::from_bytes(DRAFT));
    current.sequence = 3;
    let raw = canonical_json_bytes(&current).unwrap();
    assert!(decode_chain(&pointer(&raw, &current), &[DRAFT, &raw]).is_err());
    current.sequence = 2;
    current.stream_id = "different-stream".into();
    let raw = canonical_json_bytes(&current).unwrap();
    assert!(decode_chain(&pointer(&raw, &current), &[DRAFT, &raw]).is_err());
    let head = decode_pointer(POINTER).unwrap();
    assert!(decode_chain(&head, &[]).is_err());
    assert!(decode_chain(&head, &vec![DRAFT; MAX_CHAIN_LINKS + 1]).is_err());
    let oversized = vec![b' '; MAX_RECORD_BYTES];
    assert!(
        decode_chain(
            &head,
            &vec![oversized.as_slice(); MAX_CHAIN_BYTES / MAX_RECORD_BYTES + 1]
        )
        .is_err()
    );
    let mut genesis = decode_progress(DRAFT).unwrap();
    genesis.predecessor = Some(Sha256Hex::from_bytes(b"not-null"));
    rejected(&genesis);
    let mut later = decode_progress(CURRENT).unwrap();
    later.predecessor = None;
    rejected(&later);
}
#[test]
fn gate_receipts_roundtrip_with_closed_non_authority_and_eligible_preconditions() {
    let receipt = receipt();
    let raw = progress::encode_gate_receipt(&receipt).unwrap();
    assert_eq!(progress::decode_gate_receipt(&raw).unwrap(), receipt);
    state::decode::<GateReceipt>(&raw).unwrap();
    for key in [
        "authority",
        "implementation_acceptance",
        "domain_acceptance",
    ] {
        let mut value = serde_json::to_value(&receipt).unwrap();
        value[key] = json!("granted");
        assert!(progress::decode_gate_receipt(&canonical_json_bytes(&value).unwrap()).is_err());
    }
    let mut variants = Vec::new();
    let mut invalid = receipt.clone();
    invalid.producer = None;
    variants.push(invalid);
    let mut invalid = receipt.clone();
    invalid.offer = None;
    variants.push(invalid);
    let mut invalid = receipt.clone();
    invalid.observation = None;
    variants.push(invalid);
    let mut invalid = receipt.clone();
    invalid.checks[0].passed = false;
    variants.push(invalid);
    let mut invalid = receipt.clone();
    invalid.checks.clear();
    variants.push(invalid);
    let mut invalid = receipt.clone();
    invalid.checks.push(invalid.checks[0].clone());
    variants.push(invalid);
    for invalid in variants {
        assert!(progress::encode_gate_receipt(&invalid).is_err());
    }
    // Qualification is scoped by the trusted native packet, not by every
    // optional component retained in the producer offer for lineage.
    let mut scoped = receipt.clone();
    let optional = &mut scoped.offer.as_mut().unwrap().covered_components[1];
    optional.checks[0].disposition = QualificationCheckDisposition::NotRun;
    optional
        .unavailable_targets
        .push(optional.target.target.clone());
    let raw = progress::encode_gate_receipt(&scoped).unwrap();
    assert_eq!(progress::decode_gate_receipt(&raw).unwrap(), scoped);
    let mut historical = receipt;
    historical.continuity_gap_not_verified = true;
    historical.prior_anchor = Some(anchor());
    let raw = progress::encode_gate_receipt(&historical).unwrap();
    assert!(
        progress::decode_gate_receipt(&raw)
            .unwrap()
            .continuity_gap_not_verified
    );
}
#[test]
fn receiver_state_binds_one_last_receipt_and_retains_snapshot_parent_lineage() {
    let initial = receiver();
    let raw = progress::encode_receiver_state(&initial).unwrap();
    assert_eq!(progress::decode_receiver_state(&raw).unwrap(), initial);
    state::decode::<ReceiverState>(&raw).unwrap();
    let mut next = initial.clone();
    next.revision = 2;
    next.parent = Some(Digest::from_bytes(&raw));
    next.anchor = Some(anchor());
    assert!(progress::encode_receiver_state(&next).is_err());
    let receipt_bytes = progress::encode_gate_receipt(&receipt()).unwrap();
    next.last_gate = Some(ArtifactBinding {
        id: "synthetic-gate".into(),
        format: GateReceipt::FORMAT.into(),
        digest: Digest::from_bytes(&receipt_bytes),
        bytes: receipt_bytes.len() as u64,
    });
    progress::encode_receiver_state(&next).unwrap();
    next.parent = None;
    assert!(progress::encode_receiver_state(&next).is_err());
    let mut value = serde_json::to_value(&initial).unwrap();
    value["owners"] = json!(["owner", "owner"]);
    let duplicate = canonical_json_bytes(&value).unwrap();
    assert!(progress::decode_receiver_state(&duplicate).is_err());
    assert!(state::decode::<ReceiverState>(&duplicate).is_err());
    value["owners"] = json!(["owner"]);
    value["receipt_history"] = json!([]);
    assert!(progress::decode_receiver_state(&canonical_json_bytes(&value).unwrap()).is_err());
}
#[test]
fn progress_schemas_are_pinned_closed_offline_and_store_identity_is_new() {
    for kind in ProgressRecordKind::ALL {
        let validator = jsonschema::draft202012::new(
            &serde_json::from_slice::<Value>(kind.schema_bytes()).unwrap(),
        )
        .unwrap();
        let value = match kind {
            ProgressRecordKind::GateReceipt => serde_json::to_value(receipt()).unwrap(),
            ProgressRecordKind::ReceiverState => serde_json::to_value(receiver()).unwrap(),
            ProgressRecordKind::Store => serde_json::to_value(StoreManifest {
                format: progress::STORE_FORMAT.into(),
                store: "progress".into(),
                owners: BTreeSet::new(),
                policy: StorePolicyBinding {
                    generation: 0,
                    mission: None,
                    mission_state: None,
                },
                schema: ProgressRecordKind::ReceiverState.schema_binding(),
                active_snapshot: None,
                manifest: None,
            })
            .unwrap(),
        };
        assert!(validator.is_valid(&value));
        kind.validate_payload(&value).unwrap();
        let mut open = value.clone();
        open["extra"] = json!(true);
        assert!(!validator.is_valid(&open));
        assert!(kind.validate_payload(&open).is_err());
        for key in value.as_object().unwrap().keys() {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(
                !validator.is_valid(&missing),
                "{} missing {key}",
                kind.format()
            );
            assert!(
                matches!(kind.validate_payload(&missing), Err(ProgressError::Schema(p)) if p==format!("/{key}"))
            );
        }
    }
    let snapshot = progress::encode_receiver_state(&receiver()).unwrap();
    let digest = Digest::from_bytes(&snapshot);
    let mut manifest = StoreManifest {
        format: progress::STORE_FORMAT.into(),
        store: "progress".into(),
        owners: BTreeSet::from(["owner".into()]),
        policy: StorePolicyBinding {
            generation: 0,
            mission: Some("mission".into()),
            mission_state: Some(Digest::from_bytes(b"synthetic-policy")),
        },
        schema: ProgressRecordKind::ReceiverState.schema_binding(),
        active_snapshot: Some(Head {
            revision: 1,
            digest: digest.clone(),
        }),
        manifest: Some(digest),
    };
    let raw = progress::encode_store_manifest(&manifest).unwrap();
    assert_eq!(progress::decode_store_manifest(&raw).unwrap(), manifest);
    manifest.schema = ProgressRecordKind::GateReceipt.schema_binding();
    assert!(progress::encode_store_manifest(&manifest).is_err());
    manifest.schema = ProgressRecordKind::ReceiverState.schema_binding();
    manifest.schema.sha256 = Sha256Hex::from_bytes(b"incorrect schema bytes");
    assert!(progress::encode_store_manifest(&manifest).is_err());
}

#[test]
fn native_progress_envelopes_pin_kind_schema_release_capabilities_and_raw_bytes() {
    use critx_wire::{NativeEnvelope, NativeFormat, Producer};
    let kind = ProgressRecordKind::GateReceipt;
    let mut envelope = NativeEnvelope {
        format: NativeFormat::V2,
        kind: kind.native_kind().into(),
        record_id: "synthetic-gate".into(),
        schema: kind.schema_binding(),
        producer: Producer {
            package: "synthetic-contract-test".into(),
            version: "0.1.0".into(),
        },
        canonical_release: Some("Hephaestus".into()),
        required_capabilities: vec![],
        payload: serde_json::to_value(receipt()).unwrap(),
    };
    let raw = serde_json::to_vec(&envelope).unwrap();
    let validated = progress::validate_progress_record(kind, &raw, &[]).unwrap();
    assert_eq!(validated.raw_sha256, Digest::from_bytes(&raw));
    let mut spaced = raw.clone();
    spaced.push(b'\n');
    assert_ne!(
        progress::validate_progress_record(kind, &spaced, &[])
            .unwrap()
            .raw_sha256,
        validated.raw_sha256
    );
    // Payload codecs are deliberately explicit: no observer wrapper or implicit
    // envelope/version alias can enter through the plain-payload decoder.
    assert!(progress::decode_gate_receipt(&raw).is_err());
    envelope.record_id = "another-gate".into();
    assert!(
        progress::validate_progress_record(kind, &serde_json::to_vec(&envelope).unwrap(), &[])
            .is_err()
    );
    envelope.record_id = "synthetic-gate".into();
    envelope.schema = ProgressRecordKind::ReceiverState.schema_binding();
    assert!(
        progress::validate_progress_record(kind, &serde_json::to_vec(&envelope).unwrap(), &[])
            .is_err()
    );
    envelope.schema = kind.schema_binding();
    envelope.kind = ProgressRecordKind::ReceiverState.native_kind().into();
    assert!(
        progress::validate_progress_record(kind, &serde_json::to_vec(&envelope).unwrap(), &[])
            .is_err()
    );
    envelope.kind = kind.native_kind().into();
    envelope.canonical_release = Some("Ares".into());
    assert!(
        progress::validate_progress_record(kind, &serde_json::to_vec(&envelope).unwrap(), &[])
            .is_err()
    );
    envelope.canonical_release = Some("Hephaestus".into());
    envelope
        .required_capabilities
        .push("synthetic-required-capability".into());
    let raw = serde_json::to_vec(&envelope).unwrap();
    assert!(progress::validate_progress_record(kind, &raw, &[]).is_err());
    progress::validate_progress_record(kind, &raw, &["synthetic-required-capability"]).unwrap();
    let mut future = serde_json::to_value(&envelope).unwrap();
    future["format"] = json!("critx-native/3");
    assert!(
        progress::validate_progress_record(
            kind,
            &serde_json::to_vec(&future).unwrap(),
            &["synthetic-required-capability"]
        )
        .is_err()
    );
}
