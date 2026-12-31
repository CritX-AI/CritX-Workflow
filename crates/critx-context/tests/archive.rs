#![allow(clippy::unwrap_used, clippy::panic)]
use critx_context::*;
use serde_json::json;
use std::collections::BTreeMap;
fn scope() -> Scope {
    Scope {
        installation: "owned-fixture".into(),
        subject: ScopeKind::Session("session-A".into()),
    }
}
fn binding() -> Binding {
    Binding::writable(scope(), "fresh-A".into()).unwrap()
}
fn capture() -> CanonicalCapture {
    CanonicalCapture::from_messages(&[
        json!({"role":"user","content":"a€b\nquoted \"text\""}),
        json!({"role":"assistant","content":"response"}),
    ])
    .unwrap()
}
fn source_verified<S: Storage>(
    archive: &Archive<S>,
    reference: &CaptureRef,
) -> WholeSourceEvidence {
    let mut state = archive.begin_source_verification(reference).unwrap();
    loop {
        if let Some(evidence) = archive.verify_source_step(&mut state, 1).unwrap().complete {
            return evidence;
        }
    }
}
fn transfer<S: Storage>(
    archive: &Archive<S>,
    roots: Vec<CaptureRef>,
    receipts: Vec<String>,
) -> TransferBundle {
    archive
        .export(
            &TransferSelection {
                captures: roots,
                curation_receipts: receipts,
                missing: MissingDisposition::Reject,
            },
            &ExportGrant {
                source_binding: archive.binding().id().unwrap(),
                authorized_scope: archive.binding().scope.clone(),
                exporter: "fixture-owner".into(),
                max_bytes: MAX_TRANSFER_BYTES,
                max_objects: MAX_TRANSFER_OBJECTS,
            },
        )
        .unwrap()
}
fn import_grant(bundle: &TransferBundle) -> ImportGrant {
    ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: bundle.manifest().unwrap().source_binding_sha256,
        expected_exporter: "fixture-owner".into(),
        target_scope: Scope {
            installation: "recovery-installation".into(),
            subject: ScopeKind::Mission("mission-A".into()),
        },
        new_binding_nonce: "recovery-B".into(),
        allow_recorded_missing: false,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    }
}
#[test]
fn no_default_archive_preserves_canonical_bytes_across_restart_and_utf8_pages() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let captured = capture();
    let reference = archive.capture(&captured).unwrap();
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let page = archive.read_range(&reference, offset, 3).unwrap();
        assert_eq!(page.evidence.declared_raw_sha256, captured.raw_sha256());
        bytes.extend_from_slice(&page.bytes);
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(bytes, captured.bytes());
    let euro = bytes.windows(3).position(|v| v == "€".as_bytes()).unwrap();
    assert_eq!(
        archive.read_range(&reference, euro + 1, 1).unwrap().bytes,
        vec![0x82]
    );
    assert!(matches!(
        archive.read_text(&reference, euro + 1, 3),
        Err(Error::Capture)
    ));
    assert!(matches!(
        archive.read_text(&reference, euro, 2),
        Err(Error::Capture)
    ));
    assert_eq!(archive.read_text(&reference, euro, 3).unwrap().0, "€");
    assert_eq!(
        source_verified(&archive, &reference).checked_bytes(),
        captured.bytes().len()
    );
    let archive = Archive::open(archive.into_storage(), &scope()).unwrap();
    assert_eq!(archive.resolve(&reference.manifest).unwrap(), reference);
    assert!(archive.resolve(&reference.raw_sha256).is_err());
    assert!(archive.resolve("../manifest").is_err());
    assert_eq!(archive.project(&reference, None).unwrap().messages.len(), 2);
    assert_eq!(source_verified(&archive, &reference).capture(), &reference);
}
#[test]
fn canonical_boundary_rejects_duplicate_keys_noncanonical_and_nonmessages() {
    for input in [
        b"[{\"a\":1,\"a\":2}]".as_slice(),
        b"[ {\"a\":1}]",
        b"[1]",
        b"[]",
        b"[{\"b\":1,\"a\":2}]",
    ] {
        assert!(CanonicalCapture::from_canonical_json(input.to_vec()).is_err());
    }
    assert!(CanonicalCapture::from_canonical_json(vec![b' '; MAX_CAPTURE_BYTES + 1]).is_err());
}
#[test]
fn limits_scope_isolation_cursor_freshness_and_no_status_integrity_claim() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let reference = archive.capture(&capture()).unwrap();
    archive.capture(&capture()).unwrap();
    let page = archive.status(None, 1).unwrap();
    let cursor = page.next.unwrap();
    assert!(!page.whole_archive_verified);
    let mut source = archive.begin_source_verification(&reference).unwrap();
    let mut whole = archive.begin_archive_verification().unwrap();
    assert!(matches!(
        archive.read_range(&reference, 0, MAX_RANGE_BYTES + 1),
        Err(Error::Budget(LimitDetails { budget: "bytes", observed, ceiling: MAX_RANGE_BYTES, .. }))
            if observed == MAX_RANGE_BYTES + 1
    ));
    assert!(matches!(
        archive.read_range(&reference, reference.bytes + 1, 1),
        Err(Error::Budget(LimitDetails { budget: "offset", observed, ceiling, .. }))
            if observed == reference.bytes + 1 && ceiling == reference.bytes
    ));
    assert!(matches!(
        archive.status(None, MAX_PAGE_ENTRIES + 1),
        Err(Error::Budget(LimitDetails { budget: "entries", observed, ceiling: MAX_PAGE_ENTRIES, .. }))
            if observed == MAX_PAGE_ENTRIES + 1
    ));
    archive.capture(&capture()).unwrap();
    assert!(matches!(
        archive.status(Some(&cursor), 1),
        Err(Error::Stale)
    ));
    assert!(matches!(
        archive.verify_source_step(&mut source, 1),
        Err(Error::Stale)
    ));
    assert!(matches!(
        archive.verify_archive_step(&mut whole, 1),
        Err(Error::Stale)
    ));
    let archive = Archive::open(archive.into_storage(), &scope()).unwrap();
    assert!(matches!(
        archive.status(Some(&cursor), 1),
        Err(Error::Stale)
    ));
    let wrong = Scope {
        installation: "other".into(),
        subject: scope().subject,
    };
    assert!(matches!(
        Archive::open(archive.into_storage(), &wrong),
        Err(Error::Binding)
    ));
    let mut isolated = Archive::create(
        MemoryStorage::new(),
        Binding::writable(
            Scope {
                installation: "owned-fixture".into(),
                subject: ScopeKind::Mission("session-A".into()),
            },
            "mission".into(),
        )
        .unwrap(),
    )
    .unwrap();
    let other = isolated.capture(&capture()).unwrap();
    assert_ne!(other.manifest, reference.manifest); // source digest same, scope-bound manifest different
    assert_eq!(other.raw_sha256, reference.raw_sha256);
}
#[derive(Debug)]
struct FaultStorage {
    inner: MemoryStorage,
    overrides: BTreeMap<String, Option<Vec<u8>>>,
}
impl Storage for FaultStorage {
    fn read(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>> {
        if let Some(value) = self.overrides.get(name) {
            if value.as_ref().is_some_and(|v| v.len() > max) {
                return Err(Error::Limit);
            }
            Ok(value.clone())
        } else {
            self.inner.read(name, max)
        }
    }
    fn put_immutable(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.inner.put_immutable(name, bytes)
    }
    fn replace_head(&mut self, bytes: &[u8]) -> Result<()> {
        self.inner.replace_head(bytes)
    }
    fn admit_creation(&self) -> Result<()> {
        self.inner.admit_creation()
    }
    fn publish(&mut self) -> Result<()> {
        self.inner.publish()
    }
}
#[test]
fn authenticated_partial_range_does_not_claim_unread_tail_integrity() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let captured =
        CanonicalCapture::from_messages(&[json!({"content":"x".repeat(CHUNK_BYTES * 2)})]).unwrap();
    let reference = archive.capture(&captured).unwrap();
    let tail_id =
        critx_wire::sha256_hex(captured.bytes().chunks(CHUNK_BYTES).last().unwrap()).to_string();
    let mut overrides = BTreeMap::new();
    overrides.insert(format!("{tail_id}.chunk"), Some(b"corrupt".to_vec()));
    let archive = Archive::open(
        FaultStorage {
            inner: archive.into_storage(),
            overrides,
        },
        &scope(),
    )
    .unwrap();
    let range = archive.read_range(&reference, 0, 16).unwrap();
    assert_eq!(range.bytes, &captured.bytes()[..16]);
    assert_eq!(range.evidence.authenticated_chunks.len(), 1);
    assert!(!archive.status(None, 1).unwrap().whole_archive_verified);
    let mut verification = archive.begin_source_verification(&reference).unwrap();
    let mut failed = false;
    for _ in 0..100 {
        match archive.verify_source_step(&mut verification, 1) {
            Err(Error::Integrity) => {
                failed = true;
                break;
            }
            Ok(progress) => assert!(progress.complete.is_none()),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(failed);
    assert!(matches!(
        archive.verify_source_step(&mut verification, 1),
        Err(Error::Integrity)
    ));
    let archive = Archive::open(archive.into_storage(), &scope()).unwrap();
    assert!(matches!(
        archive.read_range(&reference, reference.bytes - 1, 1),
        Err(Error::Integrity)
    ));
}
#[test]
fn manifest_corruption_is_rejected_before_any_source_exposure() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let reference = archive.capture(&capture()).unwrap();
    let mut overrides = BTreeMap::new();
    overrides.insert(
        format!("{}.manifest", reference.manifest),
        Some(b"{}".to_vec()),
    );
    let archive = Archive::open(
        FaultStorage {
            inner: archive.into_storage(),
            overrides,
        },
        &scope(),
    )
    .unwrap();
    assert!(matches!(
        archive.read_range(&reference, 0, 1),
        Err(Error::Integrity)
    ));
}
#[test]
fn whole_archive_is_an_explicit_bounded_operation() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    for _ in 0..5 {
        archive.capture(&capture()).unwrap();
    }
    let mut state = archive.begin_archive_verification().unwrap();
    assert!(
        archive
            .verify_archive_step(&mut state, 1)
            .unwrap()
            .complete
            .is_none()
    );
    let evidence = loop {
        if let Some(evidence) = archive.verify_archive_step(&mut state, 1).unwrap().complete {
            break evidence;
        }
    };
    assert_eq!(evidence.captures(), 5);
    assert_eq!(
        evidence.checked_bytes(),
        (capture().bytes().len() * 5) as u64
    );
    assert!(!archive.status(None, 1).unwrap().whole_archive_verified);
}
#[test]
fn curation_preserves_raw_and_logical_import_is_new_readonly_binding() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let captured = capture();
    let reference = archive.capture(&captured).unwrap();
    let receipt = CurationReceipt {
        scope: scope(),
        capture: reference.clone(),
        excluded_messages: vec![0],
        reason: "user selection".into(),
    };
    let receipt_id = archive.record_curation(&receipt).unwrap();
    assert_eq!(
        archive
            .project(&reference, Some(&receipt))
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        archive
            .read_range(&reference, 0, MAX_RANGE_BYTES)
            .unwrap()
            .bytes,
        captured.bytes()
    );
    let bundle = transfer(&archive, vec![reference.clone()], vec![receipt_id.clone()]);
    let grant = import_grant(&bundle);
    let old_cursor = {
        archive.capture(&captured).unwrap();
        archive.status(None, 1).unwrap().next.unwrap()
    };
    let mut old_verification = archive.begin_source_verification(&reference).unwrap();
    let mut recovered = Archive::import(MemoryStorage::new(), &bundle, &grant).unwrap();
    assert_eq!(recovered.binding().mode, BindingMode::ReadOnlyRecovery);
    assert_ne!(
        recovered.binding().id().unwrap(),
        archive.binding().id().unwrap()
    );
    assert_eq!(
        recovered
            .read_range(&reference, 0, MAX_RANGE_BYTES)
            .unwrap()
            .bytes,
        captured.bytes()
    );
    assert!(matches!(recovered.capture(&captured), Err(Error::ReadOnly)));
    assert!(matches!(
        recovered.status(Some(&old_cursor), 1),
        Err(Error::Stale)
    ));
    assert!(matches!(
        recovered.verify_source_step(&mut old_verification, 1),
        Err(Error::Stale)
    ));
    let imported_receipt = recovered.curation(&receipt_id).unwrap();
    assert_eq!(imported_receipt, receipt);
    assert_eq!(
        recovered
            .project(&reference, Some(&imported_receipt))
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        source_verified(&recovered, &reference).capture(),
        &reference
    );
}
#[test]
fn import_rejects_trust_tamper_missing_duplicate_extra_objects_and_old_binding() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let reference = archive.capture(&capture()).unwrap();
    let bundle = transfer(&archive, vec![reference], vec![]);
    let grant = import_grant(&bundle);
    let mut untrusted = grant.clone();
    untrusted.trusted_manifest_sha256 = "0".repeat(64);
    assert!(matches!(
        Archive::import(MemoryStorage::new(), &bundle, &untrusted),
        Err(Error::Unauthorized)
    ));
    let mut wrong_scope = grant.clone();
    wrong_scope.expected_source_binding = "0".repeat(64);
    assert!(matches!(
        Archive::import(MemoryStorage::new(), &bundle, &wrong_scope),
        Err(Error::Unauthorized)
    ));
    let mut old = grant.clone();
    old.new_binding_nonce = archive.binding().nonce.clone();
    assert!(matches!(
        Archive::import(MemoryStorage::new(), &bundle, &old),
        Err(Error::Unauthorized)
    ));
    let mut corrupt = bundle.clone();
    corrupt.objects[0].bytes[0] ^= 1;
    assert!(Archive::import(MemoryStorage::new(), &corrupt, &grant).is_err());
    let mut missing = bundle.clone();
    missing.objects.pop();
    assert!(Archive::import(MemoryStorage::new(), &missing, &grant).is_err());
    let mut duplicate = bundle.clone();
    duplicate.objects.push(duplicate.objects[0].clone());
    assert!(Archive::import(MemoryStorage::new(), &duplicate, &grant).is_err());
    let mut tiny = grant.clone();
    tiny.max_bytes = 1;
    assert!(Archive::import(MemoryStorage::new(), &bundle, &tiny).is_err());
    let mut traversal = bundle.clone();
    traversal.objects[0].identity.sha256 = "../outside".into();
    assert!(Archive::import(MemoryStorage::new(), &traversal, &grant).is_err());
    let mut not_empty = MemoryStorage::new();
    not_empty.put_immutable("unrelated", b"owned").unwrap();
    assert!(matches!(
        Archive::import(not_empty, &bundle, &grant),
        Err(Error::Binding)
    ));
}
#[test]
fn missing_disposition_is_explicit_and_never_treats_corruption_as_missing() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let reference = archive.capture(&capture()).unwrap();
    let mut overrides = BTreeMap::new();
    overrides.insert(format!("{}.manifest", reference.manifest), None);
    let archive = Archive::open(
        FaultStorage {
            inner: archive.into_storage(),
            overrides,
        },
        &scope(),
    )
    .unwrap();
    let selection = TransferSelection {
        captures: vec![reference.clone()],
        curation_receipts: vec![],
        missing: MissingDisposition::RecordMissing,
    };
    let grant = ExportGrant {
        source_binding: archive.binding().id().unwrap(),
        authorized_scope: scope(),
        exporter: "fixture-owner".into(),
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    let bundle = archive.export(&selection, &grant).unwrap();
    assert_eq!(bundle.manifest().unwrap().missing_captures, vec![reference]);
    let mut grant = import_grant(&bundle);
    assert!(matches!(
        Archive::import(MemoryStorage::new(), &bundle, &grant),
        Err(Error::Missing)
    ));
    grant.allow_recorded_missing = true;
    let recovered = Archive::import(MemoryStorage::new(), &bundle, &grant).unwrap();
    assert!(recovered.status(None, 1).unwrap().captures.is_empty());
}

#[test]
fn projection_cannot_advertise_an_unrecorded_exclusion_receipt() {
    let mut archive = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let capture = archive.capture(&capture()).unwrap();
    let receipt = CurationReceipt {
        scope: scope(),
        capture: capture.clone(),
        excluded_messages: vec![0],
        reason: "explicit retirement".into(),
    };
    assert!(matches!(
        archive.project(&capture, Some(&receipt)),
        Err(Error::Missing)
    ));
    let id = archive.record_curation(&receipt).unwrap();
    let projection = archive.project(&capture, Some(&receipt)).unwrap();
    assert_eq!(projection.receipt_id, Some(id.clone()));
    assert_eq!(archive.curation(&id).unwrap(), receipt);
}

#[test]
fn three_tiers_recover_exact_spans_and_refuse_forged_lineage_or_bytes() {
    use critx_context::summary_dag::{
        KeepRecord, SourceSpan, SummaryDag, SummaryNode, SummaryTier, verify_and_expand_summary,
    };
    let mut store = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let mut dag = SummaryDag::default();
    let doctrine = critx_wire::sha256_hex(b"keep").to_string();
    let mut leaves = Vec::new();
    let mut chunk = String::new();
    for i in 0..3 {
        let source =
            CanonicalCapture::from_messages(&[json!({"n":i}), json!({"other":"unrelated"})])
                .unwrap();
        chunk = source.raw_sha256();
        let original = store.capture(&source).unwrap();
        let span = SourceSpan::messages(&store, &original, 0..1).unwrap();
        let leaf = SummaryNode::leaf(
            vec![span],
            doctrine.clone(),
            "model".into(),
            KeepRecord::default(),
            "derived".into(),
        );
        leaves.push(dag.insert(leaf).unwrap());
    }
    let mut parents = Vec::new();
    for pair in leaves.windows(2) {
        let node = dag
            .parent(
                SummaryTier::Tier2,
                pair.to_vec(),
                doctrine.clone(),
                "model".into(),
                KeepRecord::default(),
                "middle".into(),
            )
            .unwrap();
        parents.push(dag.insert(node).unwrap());
    }
    assert!(
        dag.parent(
            SummaryTier::Tier3,
            leaves.clone(),
            doctrine.clone(),
            "model".into(),
            KeepRecord::default(),
            "bad".into()
        )
        .is_err()
    );
    let mut root = dag
        .parent(
            SummaryTier::Tier3,
            parents,
            doctrine,
            "model".into(),
            KeepRecord::default(),
            "root".into(),
        )
        .unwrap();
    let key = dag.insert(root.clone()).unwrap();
    root.children.push(key.clone());
    assert!(dag.insert(root).is_err());
    let id = dag.save(&mut store).unwrap();
    assert_eq!(store.capture_count(), 3);
    let restored = SummaryDag::load(&store, &id).unwrap();
    let expanded = verify_and_expand_summary(&store, &restored, &key).unwrap();
    assert_eq!(expanded.len(), 3);
    for (i, s) in expanded.iter().enumerate() {
        assert_eq!(s.bytes, format!("{{\"n\":{i}}}").as_bytes());
        assert_eq!(s.authenticated_chunks.len(), 1);
    }
    dag.nodes.get_mut(&key).unwrap().derived_observation = false;
    assert!(verify_and_expand_summary(&store, &dag, &key).is_err());
    let mut bad = restored.nodes.get(leaves.first().unwrap()).unwrap().clone();
    bad.spans.first_mut().unwrap().raw_byte_offsets.end += 1;
    let mut invalid = SummaryDag::default();
    let id = invalid.insert(bad).unwrap();
    assert!(verify_and_expand_summary(&store, &invalid, &id).is_err());
    let broken = Archive::open(
        FaultStorage {
            inner: store.into_storage(),
            overrides: BTreeMap::from([(format!("{chunk}.chunk"), Some(b"altered".to_vec()))]),
        },
        &scope(),
    )
    .unwrap();
    assert!(verify_and_expand_summary(&broken, &restored, &key).is_err());
}
