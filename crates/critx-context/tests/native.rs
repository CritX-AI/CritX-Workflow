#![cfg(all(feature = "unix-store", any(target_os = "linux", target_os = "macos")))]
#![allow(clippy::unwrap_used)]
use critx_context::native::NativeStorage;
use critx_context::*;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(1);
#[derive(Debug)]
struct OwnedTemp(PathBuf);
impl OwnedTemp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "critx-context-owned-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
}
impl Drop for OwnedTemp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn scope() -> Scope {
    Scope {
        installation: "test".into(),
        subject: ScopeKind::Mission("mission".into()),
    }
}
fn binding() -> Binding {
    Binding::writable(scope(), "original".into()).unwrap()
}
fn capture() -> CanonicalCapture {
    CanonicalCapture::from_messages(&[serde_json::json!({"content":"owned fixture"})]).unwrap()
}
fn archive(temp: &OwnedTemp) -> Archive<NativeStorage> {
    Archive::create(
        NativeStorage::stage(&temp.0, "archive", "creation").unwrap(),
        binding(),
    )
    .unwrap()
}
#[test]
fn descriptor_archive_reopens_exactly_and_preserves_interrupted_unpublished_bytes() {
    let temp = OwnedTemp::new();
    let mut archive = archive(&temp);
    let captured = capture();
    let reference = archive.capture(&captured).unwrap();
    drop(archive);
    let pending = temp.0.join("archive/.pending-crash");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)
        .unwrap()
        .write_all(b"interrupted owned data")
        .unwrap();
    let mut reopened =
        Archive::open(NativeStorage::open(&temp.0, "archive").unwrap(), &scope()).unwrap();
    assert_eq!(
        reopened
            .read_range(&reference, 0, MAX_RANGE_BYTES)
            .unwrap()
            .bytes,
        captured.bytes()
    );
    reopened.capture(&captured).unwrap();
    assert_eq!(fs::read(&pending).unwrap(), b"interrupted owned data");
}
#[test]
fn traversal_symlink_permissions_hardlinks_and_exclusive_lock_fail_closed() {
    let temp = OwnedTemp::new();
    assert!(NativeStorage::stage(&temp.0, "../escape", "stage").is_err());
    let mut archive = archive(&temp);
    let reference = archive.capture(&capture()).unwrap();
    assert!(matches!(
        NativeStorage::open(&temp.0, "archive"),
        Err(Error::Busy)
    ));
    drop(archive);
    symlink(temp.0.join("archive"), temp.0.join("alias")).unwrap();
    assert!(matches!(
        NativeStorage::open(&temp.0, "alias"),
        Err(Error::UnsafePath)
    ));
    let manifest_path = temp
        .0
        .join("archive")
        .join(format!("{}.manifest", reference.manifest));
    let saved = fs::read(&manifest_path).unwrap();
    fs::remove_file(&manifest_path).unwrap();
    let outside = temp.0.join("outside");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&outside)
        .unwrap()
        .write_all(&saved)
        .unwrap();
    symlink(&outside, &manifest_path).unwrap();
    let archive =
        Archive::open(NativeStorage::open(&temp.0, "archive").unwrap(), &scope()).unwrap();
    assert!(matches!(
        archive.read_range(&reference, 0, 1),
        Err(Error::UnsafePath)
    ));
    drop(archive);
    fs::remove_file(&manifest_path).unwrap();
    fs::hard_link(&outside, &manifest_path).unwrap();
    let archive =
        Archive::open(NativeStorage::open(&temp.0, "archive").unwrap(), &scope()).unwrap();
    assert!(matches!(
        archive.read_range(&reference, 0, 1),
        Err(Error::UnsafePath)
    ));
    drop(archive);
    fs::remove_file(&manifest_path).unwrap();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&manifest_path)
        .unwrap()
        .write_all(&saved)
        .unwrap();
    fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o644)).unwrap();
    let archive =
        Archive::open(NativeStorage::open(&temp.0, "archive").unwrap(), &scope()).unwrap();
    assert!(matches!(
        archive.read_range(&reference, 0, 1),
        Err(Error::UnsafePath)
    ));
    drop(archive);
    fs::set_permissions(temp.0.join("archive"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        NativeStorage::open(&temp.0, "archive"),
        Err(Error::UnsafePath)
    ));
}
#[test]
fn failed_native_import_never_publishes_a_partial_binding() {
    let temp = OwnedTemp::new();
    let mut archive = archive(&temp);
    let reference = archive.capture(&capture()).unwrap();
    let grant = ExportGrant {
        source_binding: archive.binding().id().unwrap(),
        authorized_scope: scope(),
        exporter: "owner".into(),
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    let bundle = archive
        .export(
            &TransferSelection {
                captures: vec![reference],
                curation_receipts: vec![],
                missing: MissingDisposition::Reject,
            },
            &grant,
        )
        .unwrap();
    let mut bad = bundle.clone();
    bad.objects[0].bytes[0] ^= 1;
    let grant = ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: archive.binding().id().unwrap(),
        expected_exporter: "owner".into(),
        target_scope: scope(),
        new_binding_nonce: "recovered".into(),
        allow_recorded_missing: false,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    assert!(
        Archive::import(
            NativeStorage::stage(&temp.0, "recovery", "failed-import").unwrap(),
            &bad,
            &grant
        )
        .is_err()
    );
    assert!(!temp.0.join("recovery").exists());
    let recovered = Archive::import(
        NativeStorage::stage(&temp.0, "recovery", "successful-import").unwrap(),
        &bundle,
        &grant,
    )
    .unwrap();
    assert_eq!(recovered.binding().mode, BindingMode::ReadOnlyRecovery);
    assert!(temp.0.join("recovery/binding.json").is_file());
    assert!(NativeStorage::stage(&temp.0, "recovery", "replacement").is_err());
}
#[cfg(feature = "redb-catalog")]
#[test]
fn disposable_catalog_rebuild_preserves_raw_after_index_loss_and_restart() {
    let temp = OwnedTemp::new();
    let mut archive = archive(&temp);
    let captured = capture();
    let reference = archive.capture(&captured).unwrap();
    let mut rebuild = archive.begin_catalog_rebuild().unwrap();
    while !archive.rebuild_catalog_step(&mut rebuild, 1).unwrap() {}
    assert_eq!(
        archive.catalog_hint(&reference.manifest).unwrap(),
        Some(reference.clone())
    );
    archive.capture(&captured).unwrap();
    assert!(matches!(
        archive.catalog_hint(&reference.manifest),
        Err(Error::Stale)
    ));
    drop(archive);
    fs::remove_file(temp.0.join("archive/catalog.redb")).unwrap();
    let mut archive =
        Archive::open(NativeStorage::open(&temp.0, "archive").unwrap(), &scope()).unwrap();
    assert_eq!(
        archive
            .read_range(&reference, 0, MAX_RANGE_BYTES)
            .unwrap()
            .bytes,
        captured.bytes()
    );
    let mut rebuild = archive.begin_catalog_rebuild().unwrap();
    while !archive.rebuild_catalog_step(&mut rebuild, 1).unwrap() {}
    assert_eq!(
        archive.catalog_hint(&reference.manifest).unwrap(),
        Some(reference.clone())
    );
    let mut state = archive.begin_source_verification(&reference).unwrap();
    loop {
        if archive
            .verify_source_step(&mut state, 1)
            .unwrap()
            .complete
            .is_some()
        {
            break;
        }
    }
    // Corrupt disposable metadata does not become source authority.
    fs::write(
        temp.0.join("archive/catalog.redb"),
        b"broken disposable index",
    )
    .unwrap();
    assert!(archive.catalog_hint(&reference.manifest).is_err());
    let mut rebuild = archive.begin_catalog_rebuild().unwrap();
    while !archive.rebuild_catalog_step(&mut rebuild, 1).unwrap() {}
    assert_eq!(
        archive
            .read_range(&reference, 0, MAX_RANGE_BYTES)
            .unwrap()
            .bytes,
        captured.bytes()
    );
}

#[test]
fn native_creation_and_import_reject_visible_unstaged_roots_before_writes() {
    let temp = OwnedTemp::new();
    for name in ["visible-create", "visible-import"] {
        fs::create_dir(temp.0.join(name)).unwrap();
        fs::set_permissions(temp.0.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let visible = NativeStorage::open(&temp.0, "visible-create").unwrap();
    assert!(Archive::create(visible, binding()).is_err());
    assert!(
        fs::read_dir(temp.0.join("visible-create"))
            .unwrap()
            .next()
            .is_none()
    );
    let mut source = Archive::create(MemoryStorage::new(), binding()).unwrap();
    let capture = source.capture(&capture()).unwrap();
    let bundle = source
        .export(
            &TransferSelection {
                captures: vec![capture],
                curation_receipts: vec![],
                missing: MissingDisposition::Reject,
            },
            &ExportGrant {
                source_binding: source.binding().id().unwrap(),
                authorized_scope: scope(),
                exporter: "owner".into(),
                max_bytes: MAX_TRANSFER_BYTES,
                max_objects: MAX_TRANSFER_OBJECTS,
            },
        )
        .unwrap();
    let grant = ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: source.binding().id().unwrap(),
        expected_exporter: "owner".into(),
        target_scope: scope(),
        new_binding_nonce: "recovery".into(),
        allow_recorded_missing: false,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    let visible = NativeStorage::open(&temp.0, "visible-import").unwrap();
    assert!(Archive::import(visible, &bundle, &grant).is_err());
    assert!(
        fs::read_dir(temp.0.join("visible-import"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[cfg(feature = "redb-catalog")]
#[test]
fn failed_catalog_publication_never_turns_into_false_completion_on_retry() {
    let temp = OwnedTemp::new();
    let mut archive = archive(&temp);
    let capture = archive.capture(&capture()).unwrap();
    let mut rebuild = archive.begin_catalog_rebuild().unwrap();
    let target = temp.0.join("archive/catalog.redb");
    fs::write(&target, b"owned publication obstruction").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(archive.rebuild_catalog_step(&mut rebuild, 1).is_err());
    assert!(archive.rebuild_catalog_step(&mut rebuild, 1).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"owned publication obstruction");
    fs::remove_file(target).unwrap();
    assert!(archive.rebuild_catalog_step(&mut rebuild, 1).unwrap());
    assert_eq!(
        archive.catalog_hint(&capture.manifest).unwrap(),
        Some(capture)
    );
}

#[test]
fn extract_is_exclusive_private_and_refuses_symlink_ancestors() {
    let dir = OwnedTemp::new();
    let mut store = archive(&dir);
    let reference = store.capture(&capture()).unwrap();
    let path = dir.0.join("extract");
    extract_to_file(&store, &reference, 0, reference.bytes, &path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), capture().bytes());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(extract_to_file(&store, &reference, 1, 2, &path).is_err());
    symlink(&dir.0, dir.0.join("link")).unwrap();
    assert!(extract_to_file(&store, &reference, 1, 2, &dir.0.join("link/output")).is_err());
    assert!(!dir.0.join("output").exists());
}

#[cfg(feature = "sqlite-index")]
#[test]
fn search_rebuilds_after_loss_and_rejects_tampered_hits() {
    let dir = OwnedTemp::new();
    let mut store = archive(&dir);
    let original = store.capture(&capture()).unwrap();
    let query = SearchQuery {
        query: "fixture".into(),
        limit: 2,
        session: None,
    };
    assert_eq!(context_search(&store, &query).unwrap().len(), 1);
    drop(store);
    let sidecar = dir.0.join("archive/.fts5.sqlite");
    assert_eq!(
        fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(&sidecar).unwrap();
    let reopen =
        || Archive::open(NativeStorage::open(&dir.0, "archive").unwrap(), &scope()).unwrap();
    let store = reopen();
    assert_eq!(context_search(&store, &query).unwrap().len(), 1);
    drop(store);
    let store = reopen();
    fs::write(
        dir.0.join(format!("archive/{}.chunk", original.raw_sha256)),
        b"damaged",
    )
    .unwrap();
    assert!(context_search(&store, &query).is_err());
    drop(store);
    fs::write(&sidecar, b"corrupt").unwrap();
    assert!(context_search(&reopen(), &query).is_err());
}
