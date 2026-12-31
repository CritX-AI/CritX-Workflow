use super::*;
use crate::{
    governance::HostTrust,
    records::{Action, Scope},
};
use std::{io, process::Command};

use crate::store_parent::fixture;

fn admission() -> Result<(Governance, Capability, Vec<u8>)> {
    let trust = HostTrust::default();
    trust.enroll("owner", Some("human"), 1000, 1)?;
    let owner = trust.authenticate("owner", 1, 10, 1, 1)?;
    let governance = Governance::initialize("mission", &owner, trust, 10)?;
    let auth = governance.authorize(
        &owner,
        &Scope {
            mission: "mission".into(),
            resource: "mission".into(),
            action: Action::Govern,
            destination: None,
            artifact: None,
        },
        10,
    )?;
    let bytes = state::encode(governance.mission())?;
    Ok((governance, auth, bytes))
}

#[test]
fn interrupted_writer_reconciles_the_original_request() -> Result<()> {
    // Invoke this test binary itself as the helper, with no production failpoint API.
    let (g, auth, bytes) = admission()?;
    let request = || CommitRequest::mission("original", None, &bytes, &auth, &g, 10);
    if let Some(dir) = std::env::var_os("CRITX_TEST_STORE_ROOT") {
        let mut store = FileStore::open_objects(PathBuf::from(dir), "mission", StoreKind::Mission)?;
        let result = store.commit(request());
        return Err(Error::Backend(format!("child missed its stop: {result:?}")));
    }
    let binding = request_binding("mission", StoreKind::Mission, &request())?;
    let root = fixture()?;
    for (index, (step, published)) in [
        ("writer:locked", false),
        #[cfg(windows)]
        ("object:created", false),
        #[cfg(windows)]
        ("object:written", false),
        #[cfg(windows)]
        ("object:flushed", false),
        ("snapshot:published", false),
        ("event:published", false),
        ("index:published", false),
        ("catalog:created", false),
        ("catalog:written", false),
        ("catalog:flushed", false),
        ("catalog:published", true),
        ("manifest:created", true),
        ("manifest:written", true),
        ("manifest:flushed", true),
        ("manifest:published", true),
        ("catalog:confirmed", true),
    ]
    .into_iter()
    .enumerate()
    {
        (|| -> Result<()> {
            let path = root.path().join(index.to_string());
            let mut store = FileStore::open(&path, "mission", StoreKind::Mission)?;
            let child = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "store::publication_tests::interrupted_writer_reconciles_the_original_request",
                    "--nocapture",
                ])
                .env("CRITX_TEST_STORE_ROOT", &path)
                .env("CRITX_TEST_STORE_STOP", step)
                .output()?;
            assert_eq!(
                child.status.code(),
                Some(86),
                "expected child exit at {step}, got {child:?}"
            );
            let locked = store.commit(request());
            assert!(
                matches!(locked, Err(Error::WriterBusy(_))),
                "{step}: expected dead writer's lock, got {locked:?}"
            );
            let state = store.reconcile("original", &binding)?;
            assert!(
                matches!(
                    (&state, published),
                    (Readback::Published(_), true) | (Readback::NotPublished, false)
                ),
                "{step}: expected published={published}, got {state:?}"
            );
            // The parent has reaped the only writer. Model explicit host recovery, not stealing.
            fs::remove_file(path.join(".native/writer-lock"))?;
            let replay = store.commit(request())?;
            assert!(
                matches!(
                    (&replay, published),
                    (Publication::Replayed(_), true) | (Publication::Published(_), false)
                ),
                "{step}: unexpected same-request retry: {replay:?}"
            );
            store.repair_manifest()?;
            assert!(
                store.manifest_is_current()?,
                "{step}: projection differs after repair"
            );
            Ok(())
        })()
        .map_err(|e| Error::Backend(format!("{step}: {e}")))?;
    }
    Ok(())
}

#[test]
fn lock_exclusion_and_immutable_collision_preserve_first_bytes() -> Result<()> {
    let root = fixture()?;
    let store = FileStore::open(root.path(), "mission", StoreKind::Mission)?;
    let guard = store.lock()?;
    let second = FileStore::open(root.path(), "mission", StoreKind::Mission);
    assert!(
        matches!(second, Err(Error::WriterBusy(_))),
        "expected busy, got {second:?}"
    );
    let message = second.unwrap_err().to_string();
    assert!(message.contains(&guard.path.display().to_string()));
    assert!(message.contains("remove") && message.contains("only if no process"));
    drop(guard);
    let _guard = store.lock()?;
    let held = store.put_immutable("records/first", b"retained")?;
    assert_eq!(store.put_immutable("records/first", b"retained")?, held);
    let different = store.put_immutable("records/first", b"different");
    assert!(
        different.is_err(),
        "expected immutable collision, got {different:?}"
    );
    assert_eq!(store.get_immutable("records/first", &held)?, b"retained");
    Ok(())
}

#[cfg(windows)]
#[test]
fn junctions_and_aliases_are_refused() -> Result<()> {
    let root = fixture()?;
    let outside = fixture()?;
    let store = FileStore::open_objects(root.path(), "mission", StoreKind::Mission)?;
    let link = root.path().join("linked");
    junction::create(outside.path(), &link)?;
    let bytes = b"outside";
    fs::write(outside.path().join("held"), bytes)?;
    for root in [link.clone(), link.join("nested")] {
        let result = FileStore::open_objects(&root, "mission", StoreKind::Mission);
        assert!(result.is_err(), "junction {root:?} admitted: {result:?}");
    }
    assert!(
        store.put_immutable("linked/new", bytes).is_err(),
        "published through a junction"
    );
    assert!(
        !outside.path().join("new").exists(),
        "junction target changed"
    );
    assert!(
        store
            .get_immutable("linked/held", &Digest::from_bytes(bytes))
            .is_err(),
        "read through a junction"
    );
    junction::delete(link)?;
    let long = format!(
        "{}/{}/{}/Record",
        "a".repeat(100),
        "b".repeat(100),
        "c".repeat(100)
    );
    let digest = store.put_immutable(&long, bytes)?;
    assert_eq!(store.get_immutable(&long, &digest)?, bytes);
    for alias in [
        long.replace("Record", "record"),
        "nested/NUL.json".into(),
        "record:stream".into(),
        "a/../record".into(),
    ] {
        let result = store.put_immutable(&alias, bytes);
        assert!(
            result.is_err(),
            "expected alias refusal for {alias}, got {result:?}"
        );
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn open_reader_holds_old_catalog_and_retry_uses_original_identity() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let root = fixture()?;
    let mut store = FileStore::open(root.path(), "mission", StoreKind::Mission)?;
    let (g, auth, bytes) = admission()?;
    let request = || CommitRequest::mission("reader", None, &bytes, &auth, &g, 10);
    let catalog = store.root().join(".native/catalog.json");
    let old = fs::read(&catalog)?;
    let mut reader = OpenOptions::new().read(true).share_mode(1).open(&catalog)?;
    platform::RETRY_WAITS.set(0);
    let result = store.commit(request())?;
    let Publication::Uncertain {
        request: id,
        binding,
    } = result
    else {
        return Err(Error::Backend(format!(
            "expected uncertainty while reader denies delete, got {result:?}"
        )));
    };
    assert!(
        platform::RETRY_WAITS.get() >= 8,
        "expected bounded retries on the delete-denying reader"
    );
    assert_eq!(store.reconcile(&id, &binding)?, Readback::NotPublished);
    let mut held = Vec::new();
    reader.read_to_end(&mut held)?;
    assert_eq!(held, old, "blocking reader observed modified catalog bytes");
    drop(reader);
    // A real store reader shares deletion. On local NTFS it keeps the old file, not the name.
    let mut store_reader = platform::read_file(&catalog)?;
    let result = store.commit(request())?;
    assert!(
        matches!(result, Publication::Published(_)),
        "expected publication with a store reader, got {result:?}"
    );
    held.clear();
    store_reader.read_to_end(&mut held)?;
    assert_eq!(
        held, old,
        "store reader did not retain the complete old catalog"
    );
    assert_ne!(fs::read(&catalog)?, old, "catalog name did not advance");
    let settled = store.reconcile(&id, &binding)?;
    assert!(
        matches!(settled, Readback::Published(_)),
        "same request failed to settle: {settled:?}"
    );
    Ok(())
}

#[test]
fn retry_waits_only_for_contention_and_never_more_than_eight_times() {
    for (code, moving, expected) in [
        (32, false, 8),
        (33, false, 8),
        (5, true, 8),
        (5, false, 0),
        (2, true, 0),
    ] {
        let mut waits = 0;
        let result: io::Result<()> = platform::Native::retry(
            (),
            moving,
            |()| Err((io::Error::from_raw_os_error(code), ())),
            || waits += 1,
        );
        assert_eq!(waits, expected, "code={code}, moving={moving}");
        assert_eq!(result.err().and_then(|e| e.raw_os_error()), Some(code));
    }
}

#[cfg(windows)]
#[test]
fn no_clobber_move_leaves_the_first_name_and_cleans_the_stage() -> Result<()> {
    let root = fixture()?;
    let path = root.path().join("held");
    fs::write(&path, b"first")?;
    let mut stage = tempfile::NamedTempFile::new_in(root.path())?;
    stage.write_all(b"different")?;
    let stage = stage.into_temp_path();
    let original = stage.to_path_buf();
    let result = platform::persist_new(stage, &path);
    assert!(
        matches!(&result, Err(e) if e.kind() == io::ErrorKind::AlreadyExists),
        "expected collision, got {result:?}"
    );
    assert_eq!(fs::read(path)?, b"first");
    assert!(!original.try_exists()?, "failed stage not cleaned up");
    Ok(())
}

#[cfg(windows)]
#[test]
fn interrupted_immutable_stage_is_not_a_review_save() -> Result<()> {
    if let Some(dir) = std::env::var_os("CRITX_TEST_STORE_ROOT") {
        let store = FileStore::open_objects(PathBuf::from(dir), "mission", StoreKind::Mission)?;
        store.put_immutable("review-saves/2.json", b"interrupted")?;
        return Err(Error::Invalid("child missed object:written"));
    }
    let root = fixture()?;
    let store = FileStore::open_objects(root.path(), "mission", StoreKind::Mission)?;
    store.put_immutable("review-saves/1.json", b"published")?;
    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "store::publication_tests::interrupted_immutable_stage_is_not_a_review_save",
            "--nocapture",
        ])
        .env("CRITX_TEST_STORE_ROOT", root.path())
        .env("CRITX_TEST_STORE_STOP", "object:written")
        .output()?;
    assert_eq!(child.status.code(), Some(86), "object:written: {child:?}");
    let listed = fs::read_dir(store.root().join("review-saves"))?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    assert_eq!(listed, [std::ffi::OsString::from("1.json")]);
    let stages = fs::read_dir(store.root().join(".native"))?.collect::<io::Result<Vec<_>>>()?;
    assert!(
        stages
            .iter()
            .any(|e| e.file_name().to_string_lossy().starts_with("stage-")),
        "object:written: missing interrupted stage under .native"
    );
    Ok(())
}
