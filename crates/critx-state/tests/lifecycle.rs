//! Verifies: AC-04-3, AC-06-1 (storage and capture only).
#[path = "support/store_parent.rs"]
mod store_parent;
use critx_protocol::{BindingViews, Decision, Plan, Run, ViewId};
use critx_state::{
    lifecycle::RecordSnapshot,
    store::{FileStore, StoreKind},
};
use critx_wire::{ArtifactSet, Key, Limits, SealedArtifact};

#[test]
fn capture_keeps_original_lifecycle_bytes_and_separates_the_delivery_from_the_baseline()
-> Result<(), Box<dyn std::error::Error>> {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lifecycle");
    let mut files = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(fixtures)? {
        let path = entry?.path();
        files.insert(
            path.file_name()
                .ok_or("fixture name")?
                .to_str()
                .ok_or("fixture key")?
                .to_owned(),
            std::fs::read(path)?,
        );
    }
    let limits = Limits::default();
    let set = |subject: &'static [u8]| {
        let mut items: Vec<_> = files
            .iter()
            .map(|(k, b)| SealedArtifact { key: k, bytes: b })
            .collect();
        items.push(SealedArtifact {
            key: "repo/src/lib.rs",
            bytes: subject,
        });
        critx_protocol::add_installed_profiles(&mut items);
        ArtifactSet::new(&items, limits.artifacts)
    };
    let mut views = BindingViews::default();
    views.sets.insert(ViewId::Delivery, set(b"B")?);
    views
        .sets
        .insert(ViewId::Baseline(Key::parse("plan.json")?), set(b"A")?);
    for attempt in ["critic-run.json", "implementation.json", "run.json"] {
        views
            .sets
            .insert(ViewId::Attempt(Key::parse(attempt)?), set(b"B")?);
    }
    views.sets.insert(
        ViewId::AttemptInputs(Key::parse("implementation.json")?),
        set(b"A")?,
    );
    let fixture = store_parent::fixture()?;
    let root = fixture.path();
    let open = || FileStore::open_objects(root, "records", StoreKind::Mission);
    let store = open()?;
    let mut listed = Vec::new();
    for (name, format) in [
        ("plan.json", Plan::FORMAT),
        ("run.json", Run::FORMAT),
        ("decision.json", Decision::FORMAT),
    ] {
        let key = Key::parse(name)?;
        let view = match format {
            Plan::FORMAT => ViewId::Baseline(key.clone()),
            Run::FORMAT => ViewId::Attempt(key.clone()),
            _ => ViewId::Delivery,
        };
        if view != ViewId::Delivery {
            assert!(
                matches!(store.retain_record(format,ViewId::Delivery,&key,&views,&limits),Err(critx_state::Error::Refusal(e)) if e.pointer=="/view")
            );
        }
        listed.push(store.retain_record(format, view, &Key::parse(name)?, &views, &limits)?);
    }
    drop(store);
    let snapshot = RecordSnapshot::capture(root, &listed, &limits)?;
    let mut wrong = listed[0].clone();
    wrong.byte_len += 1;
    assert!(
        matches!(RecordSnapshot::capture(root,&[wrong],&limits),Err(critx_state::Error::Refusal(r)) if r.code==critx_protocol::Code::BindingMismatch)
    );
    fixture.close()?;
    assert_eq!(snapshot.references().len(), listed.len());
    for r in &listed {
        assert_eq!(snapshot.bytes(&r.key)?, files[r.key.as_str()]);
        assert_eq!(
            snapshot.record(&r.format, &r.key, &limits)?.format(),
            r.format
        );
    }
    assert!(snapshot.bytes(&Key::parse("exam.json")?).is_err());
    Ok(())
}
