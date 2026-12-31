#![no_main]
mod composed;
mod import_fixture;
#[path = "../../crates/critx-runners/catalog/tools/json-scan.rs"]
#[expect(
    dead_code,
    reason = "J-TEST: exercise scan without the binary's stdin main"
)]
mod json_scan;
mod report_fixture;
// Exercise the runner's private parser without launching a stage or widening its API.
#[path = "../../crates/critx-runners/src/report_paths.rs"]
mod report_paths;
use critx_runners::Result;
use critx_state::progress::*;
use critx_wire::{ArtifactSet, Limits, SealedArtifact};
use critx_workflow::RepositoryRoot;
use std::{fs, io::Write, path::Path, sync::LazyLock};

fn invalid(message: impl Into<String>) -> critx_runners::Error {
    critx_runners::Error::Input(message.into())
}

fn round_trip<T: std::fmt::Debug + Eq>(
    b: &[u8],
    decode: fn(&[u8]) -> critx_state::progress::Result<T>,
    encode: fn(&T) -> critx_state::progress::Result<Vec<u8>>,
) {
    if let Ok(record) = decode(b) {
        assert_eq!(decode(&encode(&record).unwrap()).unwrap(), record);
    }
}

fn scratch(key: &str, bytes: &[u8], check: impl FnOnce(&Path, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(key);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    check(dir.path(), &path);
}
fn runner(b: &[u8]) {
    scratch("record.json", b, |root, path| {
        let _ = critx_runners::check_at(path, Some(root), &Limits::default());
    });
}
fn package(b: &[u8]) {
    const KEY: &str = "verification/manifest.json";
    // The checked-in sample supplies every other original, never instructions to execute.
    static SAMPLE: LazyLock<(serde_json::Value, Vec<(String, Vec<u8>)>)> = LazyLock::new(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/critx-runners/catalog/fixtures/sample");
        let inv: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("source-inventory.json")).unwrap()).unwrap();
        let files = inv["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["key"].as_str().unwrap())
            .filter(|key| *key != KEY)
            .map(|key| (key.to_owned(), fs::read(root.join(key)).unwrap()))
            .collect();
        (inv, files)
    });
    scratch(KEY, b, |root, path| {
        for (key, body) in &SAMPLE.1 {
            let dest = root.join(key);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, body).unwrap();
        }
        let mut inv = SAMPLE.0.clone();
        let row = inv["entries"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["key"] == KEY)
            .unwrap();
        row["byte_len"] = b.len().into();
        row["sha256"] = critx_wire::sha256_hex(b).to_string().into();
        fs::write(
            root.join("source-inventory.json"),
            serde_json::to_vec(&inv).unwrap(),
        )
        .unwrap();
        if let Ok(report) = critx_runners::check_at(path, Some(root), &Limits::default()) {
            if report.detail.get("manifest").is_some() {
                assert_eq!(report.detail["dispatched"], false);
            }
        }
    });
}
fn archive(b: &[u8]) {
    scratch("case.tar.zst", b, |root, _| {
        let root = RepositoryRoot::open_absolute(root).unwrap();
        let _ = critx_workflow::archive::verify(&root, Path::new("case.tar.zst"));
    });
}
fn archive_members(b: &[u8]) {
    let mut output = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
    output.include_checksum(true).unwrap();
    output.write_all(b).unwrap();
    archive(&output.finish().unwrap());
}
fn archive_manifest(b: &[u8]) {
    let mut tar = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_ustar();
    h.set_path("manifest.json").unwrap();
    h.set_size(b.len() as u64);
    h.set_mode(0o600);
    h.set_uid(0);
    h.set_gid(0);
    h.set_mtime(0);
    h.set_entry_type(tar::EntryType::Regular);
    h.set_cksum();
    tar.append(&h, b).unwrap();
    archive_members(&tar.into_inner().unwrap());
}
fn files(b: &[u8], f: impl FnOnce(&ArtifactSet<'_>, &Path)) {
    let s = ArtifactSet::new(
        &[SealedArtifact {
            key: "entry.json",
            bytes: b,
        }],
        Limits::default().artifacts,
    )
    .unwrap();
    f(&s, Path::new("entry.json"));
}
fn assurance_case(b: &[u8]) {
    scratch("case.json", b, |root, _| {
        let _ = critx_workflow::assurance_case::inspect(
            &RepositoryRoot::open_absolute(root).unwrap(),
            Path::new("case.json"),
        );
    });
}
fn assurance(b: &[u8]) {
    files(b, |s, k| {
        let _ = critx_workflow::assurance::check_artifacts(s, k);
    });
}
fn evaluation(b: &[u8]) {
    files(b, |s, k| {
        let _ = critx_workflow::evaluation::evaluate_artifacts(s, k);
    });
}
fn capture(b: &[u8]) {
    if let Ok(c) = critx_context::CanonicalCapture::from_canonical_json(b.to_vec()) {
        assert_eq!(b, c.bytes());
        assert_eq!(
            serde_json::from_slice::<Vec<serde_json::Value>>(b)
                .unwrap()
                .len(),
            c.message_count()
        );
    }
}
fn review(b: &[u8]) {
    let l = Limits::default();
    if let Ok(r) = critx_protocol::review::decode(b, &l) {
        let encoded = critx_protocol::review::canonical_bytes(&r).unwrap();
        assert_eq!(
            critx_protocol::review::canonical_bytes(
                &critx_protocol::review::decode(&encoded, &l).unwrap()
            )
            .unwrap(),
            encoded
        );
    }
}
fn requirements(b: &[u8]) {
    if let Ok(r) = critx_protocol::review::Requirements::decode(b, &Limits::default()) {
        assert!(r.canonical_bytes().is_ok());
    }
}
fn inspection(b: &[u8]) {
    use critx_protocol::review::graph::{ReviewDocument, ReviewRecordKind::*};
    if let Ok(v) = critx_wire::parse_bounded_json(b, Limits::default().json) {
        let digest = critx_wire::sha256_digest(b);
        for kind in [Graph, Traversal, Risk, Gaps] {
            if let Ok(r) = ReviewDocument::new(kind, v.clone(), digest.clone()) {
                assert_eq!(r.raw_sha256(), &digest);
            }
        }
    }
}
fn saved_session(b: &[u8]) {
    scratch("field-notes/review/handoff-r1.json", b, |root, _| {
        for data in [
            include_bytes!("../../crates/critx-review/tests/fixtures/session/draft.md").as_slice(),
            include_bytes!("../../crates/critx-review/tests/fixtures/session/source.json"),
        ] {
            let dir = root.join("field-notes/blobs");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(critx_wire::sha256_hex(data).as_str()), data).unwrap();
        }
        if let Ok(Some((r, _))) = critx_review::store::latest(root, "field-notes", "handoff") {
            assert_eq!(r.revision, 1);
        }
    });
}
fn agent_config(b: &[u8]) {
    use critx_workflow::agents::records::Config;
    if let Ok(c) = Config::parse(b) {
        assert_eq!(Config::parse(&c.encode().unwrap()).unwrap(), c);
    }
}
fn agent_role(b: &[u8]) {
    let _ = critx_workflow::agents::records::RoleDefinition::parse(b);
}
fn native_record(b: &[u8]) {
    use critx_workflow::native_records::*;
    for k in NativeKind::ALL {
        let _ = validate(k, b);
    }
}
fn state(b: &[u8]) {
    use critx_state::records::*;
    for k in StateRecordKind::ALL {
        let _ = validate_state_payload(k, b);
    }
}
fn signer_profile(b: &[u8]) {
    let _ = critx_workflow::release_signing::profile::parse_profile(b);
}
fn certificate(b: &[u8]) {
    if let Some(spki) = critx_workflow::release_signing::profile::certificate_spki(b) {
        assert!(spki.len() <= b.len());
    }
}
fn view(b: &[u8]) {
    if let Ok(v) = critx_wire::parse_bounded_json(b, Limits::default().json) {
        let _ = critx_workflow::packet::project::read_view(&v);
    }
}

// The selector is fixed for a process; mutations cannot switch reader or corpus.
static READER: LazyLock<fn(&[u8])> =
    LazyLock::new(|| match std::env::var("WORKFLOW_FUZZ_TARGET").as_deref() {
        Ok("repo_graph") => |b| {
            let _ = critx_protocol::repo_graph::RepoGraph::decode(b, &Limits::default());
        },
        Ok("graph_overlay") => |b| {
            let _ = critx_protocol::repo_graph::GraphOverlay::decode(b, &Limits::default());
        },
        Ok("legacy_overlay") => |b| {
            if let Ok(graph) = critx_protocol::repo_graph::RepoGraph::decode(
                include_bytes!("../corpus/repo_graph/seed"),
                &Limits::default(),
            ) {
                let _ = critx_workflow::repo_graph::overlay::upgrade(b, &graph);
            }
        },
        Ok("repo_brief") => |b| {
            let _ = critx_protocol::repo_brief::RepoBrief::decode(b, &Limits::default());
        },
        Ok("verify_request") => |b| {
            let _ = critx_workflow::verify::VerifyRequest::decode(b);
        },
        Ok("graph_request") => |b| {
            let _ = critx_workflow::repo_graph::RepoGraphRequest::decode(b);
        },
        Ok("context_transfer") => composed::transfer,
        Ok("context_import") => composed::import,
        Ok("report_paths") => report_fixture::report,
        Ok("json_scan") => |bytes| {
            let keys = json_scan::scan(bytes, true);
            assert_eq!(json_scan::scan(bytes, false), keys.map(|_| 0));
        },
        Ok("effect") => composed::effect,
        Ok("review_snapshot") => composed::snapshot,
        Ok("packet_members") => composed::packet,
        Ok("packet_adapter") => composed::adapt,
        Ok("archive_input") => composed::archive_input,
        Ok("archive_policy") => composed::archive_policy,
        Ok("submitted_plan") => composed::submitted_plan,
        Ok("agent_config") => agent_config,
        Ok("agent_role") => agent_role,
        Ok("archive") => archive,
        Ok("archive_manifest") => archive_manifest,
        Ok("archive_members") => archive_members,
        Ok("assurance") => assurance,
        Ok("assurance_case") => assurance_case,
        Ok("capture") => capture,
        Ok("certificate") => certificate,
        Ok("decision") => runner,
        Ok("evaluation") => evaluation,
        Ok("gate_receipt") => |b| round_trip(b, decode_gate_receipt, encode_gate_receipt),
        Ok("inspection") => inspection,
        Ok("native_record") => native_record,
        Ok("package") => package,
        Ok("plan") => runner,
        Ok("pointer") => |b| {
            let _ = critx_state::progress::decode_pointer(b);
        },
        Ok("progress") => |b| {
            let _ = critx_state::progress::decode_progress(b);
        },
        Ok("receipt") => runner,
        Ok("receiver_state") => |b| round_trip(b, decode_receiver_state, encode_receiver_state),
        Ok("requirements") => requirements,
        Ok("review") => review,
        Ok("saved_session") => saved_session,
        Ok("signer_profile") => signer_profile,
        Ok("state") => state,
        Ok("store_manifest") => |b| round_trip(b, decode_store_manifest, encode_store_manifest),
        Ok("view") => view,
        _ => panic!("select a registered Workflow reader"),
    });
workflow_fuzz::target!(|bytes| READER(bytes));
