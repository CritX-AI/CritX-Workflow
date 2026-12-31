#![allow(clippy::unwrap_used)]
use critx_state::{governance::*, records::*};
use critx_wire::{
    Digest, NativeEnvelope, NativeFormat, Producer, SchemaBinding, canonical_json_bytes, sha256_hex,
};
use std::collections::{BTreeMap, BTreeSet};
#[test]
fn all_embedded_state_payloads_and_envelopes_use_exact_schema_bytes() {
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 1000, 1).unwrap();
    let actor = trust.authenticate("owner", 1, 10, 1, 1).unwrap();
    let g = Governance::initialize("mission", &actor, trust, 10).unwrap();
    let e = Entry {
        id: "note".into(),
        revision: 1,
        parents: vec![],
        kind: KnowledgeKind::Observation,
        title: "Exact content".into(),
        author: "owner".into(),
        created: 10,
        changed: 10,
        sources: vec![],
        sensitivity: Sensitivity::Repository,
        validity: Validity {
            not_before: 0,
            expires: 1000,
            revoked: false,
        },
        body: Body::Held {
            digest: Digest::from_bytes(b"retained\n"),
        },
        supersedes: None,
        restored_from: None,
    };
    let k = KnowledgeSnapshot {
        format: KNOWLEDGE_SCHEMA_ID.into(),
        store: "knowledge".into(),
        mission: "mission".into(),
        revision: 1,
        parent: None,
        owners: BTreeSet::from(["owner".into()]),
        policy_generation: 1,
        tombstone_generation: 0,
        active: BTreeMap::from([("note".into(), binding(&e).unwrap())]),
        tombstones: BTreeMap::new(),
        restored: BTreeMap::new(),
        indexed: true,
        readonly_history: false,
    };
    let receipt = Receipt {
        format: RECEIPT_SCHEMA_ID.into(),
        store: "knowledge".into(),
        request: "initialize".into(),
        binding: Digest::from_bytes(b"native request binding"),
        previous: None,
        head: Head {
            revision: 1,
            digest: binding(&k).unwrap(),
        },
    };
    let attachment = Attachment {
        store: "knowledge".into(),
        owner: "owner".into(),
        mode: AttachmentMode::Pinned {
            snapshot: binding(&k).unwrap(),
        },
        required: true,
        allowed_entries: BTreeSet::from(["note".into()]),
        read: true,
        write: false,
        disclose: false,
    };
    let review = ReviewState {
        format: "critx-native-review-state/2".into(),
        id: "reviews".into(),
        revision: 1,
        parent: None,
        policy_generation: 1,
        entity_generation: 1,
        decisions: BTreeMap::new(),
    };
    let manifest = StoreManifest {
        format: "critx-state-store/2".into(),
        store: "knowledge".into(),
        owners: k.owners.clone(),
        policy: StorePolicyBinding {
            generation: 1,
            mission: Some("mission".into()),
            mission_state: Some(binding(g.mission()).unwrap()),
        },
        schema: SchemaBinding {
            id: StateRecordKind::Knowledge.id().into(),
            sha256: StateRecordKind::Knowledge.sha256(),
        },
        active_snapshot: Some(receipt.head.clone()),
        manifest: Some(receipt.head.digest.clone()),
    };
    let archive = ArchiveBundle {
        format: "critx-knowledge-archive/1".into(),
        entry: "note".into(),
        revisions: BTreeMap::from([(binding(&e).unwrap(), e.clone())]),
        content: BTreeMap::from([(Digest::from_bytes(b"retained\n"), "retained\n".into())]),
        restricted: false,
    };
    let mut execution_manifest = manifest.clone();
    execution_manifest.format = StateRecordKind::ExecutionManifest.id().into();
    execution_manifest.schema = SchemaBinding {
        id: StateRecordKind::Execution.id().into(),
        sha256: StateRecordKind::Execution.sha256(),
    };
    let records = [
        (
            StateRecordKind::Dispatch,
            include_bytes!("fixtures/dispatch.json").to_vec(),
        ),
        (
            StateRecordKind::Execution,
            include_bytes!("fixtures/execution.json").to_vec(),
        ),
        (
            StateRecordKind::ExecutionManifest,
            encode(&execution_manifest).unwrap(),
        ),
        (StateRecordKind::Mission, encode(g.mission()).unwrap()),
        (StateRecordKind::Knowledge, encode(&k).unwrap()),
        (StateRecordKind::Receipt, encode(&receipt).unwrap()),
        (StateRecordKind::Entry, encode(&e).unwrap()),
        (StateRecordKind::Attachment, encode(&attachment).unwrap()),
        (StateRecordKind::Review, encode(&review).unwrap()),
        (StateRecordKind::Manifest, encode(&manifest).unwrap()),
        (StateRecordKind::Archive, encode(&archive).unwrap()),
    ];
    for (kind, bytes) in records {
        let schema =
            jsonschema::draft202012::new(&serde_json::from_slice(kind.bytes()).unwrap()).unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        schema.validate(&value).unwrap();
        validate_state_payload(kind, &bytes).unwrap();
        let ptr = if matches!(kind, StateRecordKind::Execution) {
            value["operations"]["first"]["activities"]["verify"]["selection"]["reader"] =
                false.into();
            "/operations/first/activities/verify/selection/reader"
        } else {
            value["bad/~field"] = true.into();
            "/bad~1~0field"
        };
        assert!(!schema.is_valid(&value));
        assert!(
            matches!(validate_state_payload(kind,&canonical_json_bytes(&value).unwrap()), Err(StateError::Schema(path)) if path==ptr)
        );
        assert_eq!(kind.sha256(), sha256_hex(kind.bytes()));
        let envelope = NativeEnvelope {
            format: NativeFormat::V2,
            kind: kind.kind().into(),
            record_id: "fixture".into(),
            schema: SchemaBinding {
                id: kind.id().into(),
                sha256: kind.sha256(),
            },
            producer: Producer {
                package: "critx-state-schema-test".into(),
                version: "0.0.0".into(),
            },
            canonical_release: Some("Hephaestus".into()),
            required_capabilities: vec![],
            payload: serde_json::from_slice(&bytes).unwrap(),
        };
        let raw = canonical_json_bytes(&envelope).unwrap();
        assert_eq!(
            validate_state_record(kind, &raw, &[]).unwrap().raw_sha256,
            Digest::from_bytes(&raw)
        );
        let mut changed = envelope;
        changed.schema.sha256 = sha256_hex(b"not the selected schema");
        assert!(
            validate_state_record(kind, &canonical_json_bytes(&changed).unwrap(), &[]).is_err()
        );
    }
}

#[test]
fn unknown_dispatch_version_is_refused_before_any_input_read() {
    let kind = StateRecordKind::Dispatch;
    let invalid = include_bytes!("fixtures/dispatch-invalid-version.json");
    let schema =
        jsonschema::draft202012::new(&serde_json::from_slice(kind.bytes()).unwrap()).unwrap();
    assert!(!schema.is_valid(&serde_json::from_slice(invalid).unwrap()));
    assert!(
        matches!(validate_state_payload(kind, invalid), Err(StateError::Schema(p)) if p == "/format")
    );

    #[cfg(feature = "execution-ledger")]
    {
        use critx_state::{execution::Admission, ledger::LedgerSnapshot};
        let mut snap: LedgerSnapshot = decode(include_bytes!("fixtures/execution.json")).unwrap();
        let op = snap.operations.get_mut("first").unwrap();
        let digest = Digest::from_bytes(invalid);
        op.dispatch = digest.clone();
        let result = Admission::reopen(
            op,
            |r| {
                assert_eq!(
                    r, &digest,
                    "must refuse the journal before fetching its input bodies"
                );
                Ok(invalid.to_vec())
            },
            &Default::default(),
        );
        assert!(
            matches!(result, Err(critx_state::Error::Protocol(StateError::Schema(p))) if p == "/format")
        );
    }
}
