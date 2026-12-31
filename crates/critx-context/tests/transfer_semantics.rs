#![allow(clippy::unwrap_used)]
use critx_context::*;
use serde_json::json;
fn setup() -> (Archive<MemoryStorage>, CaptureRef) {
    let scope = Scope {
        installation: "fixture".into(),
        subject: ScopeKind::Session("one".into()),
    };
    let mut archive = Archive::create(
        MemoryStorage::new(),
        Binding::writable(scope, "first".into()).unwrap(),
    )
    .unwrap();
    let capture =
        CanonicalCapture::from_messages(&[json!({"content":"immutable fixture"})]).unwrap();
    let reference = archive.capture(&capture).unwrap();
    (archive, reference)
}
fn bundle(archive: &Archive<MemoryStorage>, reference: &CaptureRef) -> TransferBundle {
    archive
        .export(
            &TransferSelection {
                captures: vec![reference.clone()],
                curation_receipts: vec![],
                missing: MissingDisposition::Reject,
            },
            &ExportGrant {
                source_binding: archive.binding().id().unwrap(),
                authorized_scope: archive.binding().scope.clone(),
                exporter: "owner".into(),
                max_bytes: MAX_TRANSFER_BYTES,
                max_objects: MAX_TRANSFER_OBJECTS,
            },
        )
        .unwrap()
}
fn grant(bundle: &TransferBundle) -> ImportGrant {
    ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: bundle.manifest().unwrap().source_binding_sha256,
        expected_exporter: "owner".into(),
        target_scope: Scope {
            installation: "fixture".into(),
            subject: ScopeKind::Mission("recovered".into()),
        },
        new_binding_nonce: "second".into(),
        allow_recorded_missing: false,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    }
}
/// Make the object/manifest hashes internally authentic but lie about the whole raw source digest.
/// A range-level authentication check alone cannot catch this; full import verification must.
fn wrong_raw_digest(bundle: &mut TransferBundle) {
    let mut manifest = bundle.manifest().unwrap();
    let index = bundle
        .objects
        .iter()
        .position(|o| o.identity.kind == ObjectKind::Manifest)
        .unwrap();
    let mut object: serde_json::Value =
        serde_json::from_slice(&bundle.objects[index].bytes).unwrap();
    object["raw_sha256"] = json!("0".repeat(64));
    let bytes = critx_wire::canonical_value_bytes(&object).unwrap();
    let id = critx_wire::sha256_hex(&bytes).to_string();
    bundle.objects[index].bytes = bytes;
    bundle.objects[index].identity.sha256 = id.clone();
    bundle.objects[index].identity.bytes = bundle.objects[index].bytes.len();
    manifest.objects[index] = bundle.objects[index].identity.clone();
    manifest.captures[0].manifest = id;
    manifest.captures[0].raw_sha256 = "0".repeat(64);
    bundle.manifest_bytes = critx_wire::canonical_json_bytes(&manifest).unwrap();
}
#[test]
fn import_checks_whole_raw_digest_even_with_a_trusted_authentic_manifest_and_chunks() {
    let (archive, reference) = setup();
    let mut bundle = bundle(&archive, &reference);
    wrong_raw_digest(&mut bundle);
    assert!(matches!(
        Archive::import(MemoryStorage::new(), &bundle, &grant(&bundle)),
        Err(Error::Integrity)
    ));
}
#[test]
fn new_binding_can_be_reexported_without_rewriting_raw_source_identity() {
    let (archive, reference) = setup();
    let original = bundle(&archive, &reference);
    let recovered = Archive::import(MemoryStorage::new(), &original, &grant(&original)).unwrap();
    let second = bundle(&recovered, &reference);
    assert_eq!(second.manifest().unwrap().captures, vec![reference.clone()]);
    assert_eq!(
        second.manifest().unwrap().source.imported_from,
        Some(original.manifest_sha256())
    );
    let mut next_grant = grant(&second);
    next_grant.new_binding_nonce = "third".into();
    let recovered_again = Archive::import(MemoryStorage::new(), &second, &next_grant).unwrap();
    assert_eq!(
        recovered.project(&reference, None).unwrap().messages,
        recovered_again.project(&reference, None).unwrap().messages
    );
}
#[test]
fn exact_binding_attachment_rejects_a_different_nonce() {
    let (archive, _) = setup();
    let mut expected = archive.binding().clone();
    expected.nonce = "different".into();
    assert!(matches!(
        Archive::open_bound(archive.into_storage(), &expected),
        Err(Error::Binding)
    ));
}
#[cfg(all(feature = "unix-store", any(target_os = "linux", target_os = "macos")))]
#[test]
fn semantically_bad_import_keeps_written_objects_private_until_complete_validation() {
    use std::os::unix::fs::PermissionsExt;
    let parent = std::env::temp_dir().join(format!(
        "critx-context-semantic-import-{}",
        std::process::id()
    ));
    std::fs::create_dir(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (archive, reference) = setup();
    let mut bundle = bundle(&archive, &reference);
    wrong_raw_digest(&mut bundle);
    let result = Archive::import(
        native::NativeStorage::stage(&parent, "recovered", "invalid").unwrap(),
        &bundle,
        &grant(&bundle),
    );
    assert!(matches!(result, Err(Error::Integrity)));
    assert!(!parent.join("recovered").exists());
    assert!(parent.join(".stage-invalid/binding.json").is_file()); // private crash/recovery evidence retained
    std::fs::remove_dir_all(parent).unwrap();
}

#[test]
fn raw_streams_cannot_enter_message_only_receipts_or_missing_transfers() -> Result<()> {
    let (mut archive, _) = setup();
    let receipt = begin_observation(&mut archive)?.finish(Some(0), Completeness::Complete)?;
    let mut raw = archive.resolve(&receipt.manifest)?;
    let scope = archive.binding().scope.clone();
    assert!(matches!(
        archive.record_curation(&CurationReceipt {
            scope: scope.clone(),
            capture: raw.clone(),
            excluded_messages: Vec::new(),
            reason: "fixture".into()
        }),
        Err(Error::Capture)
    ));
    raw.manifest = critx_wire::sha256_hex(b"missing").to_string();
    let result = archive.export(
        &TransferSelection {
            captures: vec![raw],
            curation_receipts: Vec::new(),
            missing: MissingDisposition::RecordMissing,
        },
        &ExportGrant {
            source_binding: archive.binding().id()?,
            authorized_scope: scope,
            exporter: "test".into(),
            max_bytes: MAX_TRANSFER_BYTES,
            max_objects: MAX_TRANSFER_OBJECTS,
        },
    );
    assert!(matches!(result, Err(Error::Capture)));
    Ok(())
}
