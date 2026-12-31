use super::*;
use std::process::Command;

pub fn transfer(b: &[u8]) {
    let bundle = critx_context::TransferBundle {
        manifest_bytes: b.to_vec(),
        objects: Vec::new(),
    };
    if let Ok(manifest) = bundle.manifest() {
        let reread = critx_context::TransferBundle {
            manifest_bytes: serde_json::to_vec(&manifest).unwrap(),
            objects: Vec::new(),
        };
        assert!(reread.manifest().is_ok());
    }
}

// A decimal byte length and ':' precede the manifest and each object, in manifest order.
fn frame<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let colon = input.iter().position(|&b| b == b':')?;
    let len = std::str::from_utf8(&input[..colon]).ok()?.parse().ok()?;
    let (body, rest) = input[colon + 1..].split_at_checked(len)?;
    *input = rest;
    Some(body)
}

fn framed_import(
    mut b: &[u8],
) -> Option<(
    critx_context::TransferManifest,
    critx_context::TransferBundle,
)> {
    use critx_context::*;
    let bytes = frame(&mut b)?;
    let mut bundle = TransferBundle {
        manifest_bytes: bytes.to_vec(),
        objects: Vec::new(),
    };
    let mut m = bundle.manifest().ok()?;
    for identity in std::mem::take(&mut m.objects) {
        let bytes = frame(&mut b)?;
        bundle.objects.push(TransferObject {
            identity,
            bytes: bytes.to_vec(),
        });
    }
    b.is_empty().then_some((m, bundle))
}

pub fn import(b: &[u8]) {
    use critx_context::*;
    let input = match b.split_first() {
        Some((&mode @ (b'M' | b'C' | b'R'), body)) => {
            super::import_fixture::bundle(mode, body).ok()
        }
        _ => framed_import(b),
    };
    let Some((m, bundle)) = input else { return };
    // Synthetic trust pin for this isolated receiver, never a host authorization.
    let grant = ImportGrant {
        trusted_manifest_sha256: bundle.manifest_sha256(),
        expected_source_binding: m.source_binding_sha256,
        expected_exporter: m.exporter,
        target_scope: m.source.scope,
        new_binding_nonce: "recovered".into(),
        allow_recorded_missing: true,
        max_bytes: MAX_TRANSFER_BYTES,
        max_objects: MAX_TRANSFER_OBJECTS,
    };
    if let Ok(archive) = Archive::import(MemoryStorage::new(), &bundle, &grant) {
        assert_eq!(
            archive.status(None, 1).unwrap().total_captures,
            m.captures.len() as u64
        );
        let storage = archive.into_storage();
        for object in bundle.objects {
            let suffix = match object.identity.kind {
                ObjectKind::Manifest => "manifest",
                ObjectKind::Chunk => "chunk",
                ObjectKind::Curation => "curation",
            };
            let name = format!("{}.{suffix}", object.identity.sha256);
            assert_eq!(
                storage.read(&name, object.bytes.len()).unwrap(),
                Some(object.bytes)
            );
        }
    }
}

pub fn effect(b: &[u8]) {
    use critx_state::ledger::effect;
    if let Ok(observation) = effect::decode(b) {
        assert!(effect::encode(&observation).is_ok());
    }
}
pub fn snapshot(b: &[u8]) {
    use critx_state::review::coupling;
    if let Ok(snapshot) = coupling::decode(b) {
        assert!(coupling::encode(&snapshot).is_ok());
    }
}
pub fn packet(b: &[u8]) {
    scratch("packet.json", b, |root, _| {
        let root = RepositoryRoot::open_absolute(root).unwrap();
        let _ = critx_workflow::packet::with_packet(&root, "packet.json", |_, _| Ok(()));
    });
}
pub fn adapt(b: &[u8]) {
    scratch("conversion.json", b, |root, _| {
        fs::write(
            root.join("requirements.json"),
            include_bytes!("packet-requirements.json"),
        )
        .unwrap();
        let root = RepositoryRoot::open_absolute(root).unwrap();
        let _ = critx_workflow::packet::adapt_file(&root, "conversion.json");
    });
}
const INPUT: &[u8] = include_bytes!("../corpus/archive_input/seed");
fn create(input: &[u8], policy: Option<&[u8]>) {
    scratch("input.json", input, |root, _| {
        let policy = policy.map(|p| {
            fs::write(root.join("policy.json"), p).unwrap();
            Path::new("policy.json")
        });
        fs::write(root.join("first.txt"), b"same payload").unwrap();
        let dest = tempfile::tempdir().unwrap();
        let output = dest.path().join("case.tar.zst");
        let root = RepositoryRoot::open_absolute(root).unwrap();
        if critx_workflow::archive::create(&root, Path::new("input.json"), &output, policy).is_ok()
        {
            let archives = RepositoryRoot::open_absolute(dest.path()).unwrap();
            assert!(critx_workflow::archive::verify(&archives, Path::new("case.tar.zst")).is_ok());
        }
    });
}
pub fn archive_input(b: &[u8]) {
    create(b, None);
}
pub fn archive_policy(b: &[u8]) {
    create(INPUT, Some(b));
}

pub fn submitted_plan(b: &[u8]) {
    use critx_workflow::lifecycle::{Operation, Work, execute};
    // Only the frozen planning operation on this synthetic root. No native actor or runner.
    let tree = {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(dir.path())
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .args([
                        "-c",
                        "core.hooksPath=/dev/null",
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.invalid"
                    ])
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "--quiet", "--initial-branch=main", "--template="]);
        fs::write(
            dir.path().join("critx-guidelines.lock"),
            include_bytes!("../../critx-guidelines.lock"),
        )
        .unwrap();
        fs::write(dir.path().join("chapter.md"), b"# Chapter\n").unwrap();
        git(&["add", "--", "chapter.md", "critx-guidelines.lock"]);
        git(&["commit", "--quiet", "--no-gpg-sign", "-m", "Fixture"]);
        dir
    };
    fs::write(tree.path().join("plan.json"), b).unwrap();
    let root = RepositoryRoot::open_absolute(tree.path()).unwrap();
    let req = Work {
        profile: Some("mission".into()),
        source: Some("plan.json".into()),
        work_id: Some("chapter".into()),
        base: Some("HEAD".into()),
        ..Default::default()
    };
    let _ = execute(&root, Operation::Work(req));
}
