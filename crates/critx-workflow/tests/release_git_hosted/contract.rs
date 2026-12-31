//! Produce request bytes from the provider readings and a sealed inventory. The fixed fences and
//! effect are inputs to wire conformance, not claims that a live ledger would issue at entries 1 and 2.
use super::{
    host::{self, Prepared, Round, Step},
    support::{Lab, Standin, sha256_file},
    targets::{
        Adapter, Moment, Purpose, Readback,
        cargo_adapter::{Pinned, Registry, Versions},
        git_adapter::{Host, Program},
        github_adapter::{Github, HOSTED_FORMAT, Hosted, Kind, TRANSFER_FORMAT},
    },
};
use base64::Engine as _;
use critx_state::release::Outcome;
use critx_wire::{Digest, canonical_json_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path, sync::Arc};
const ROOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/release-targets"
);
const RAW: &str = include_str!("../fixtures/release-targets/contract/inventory.json");
const FIRST: &[u8] = include_bytes!("../fixtures/release-targets/contract/first-publish.json");
const RESUME: &[u8] = include_bytes!("../fixtures/release-targets/contract/partial-resume.json");
const WORKFLOW: &str = include_str!("../fixtures/release-targets/contract-workflow.yml");
#[derive(Deserialize)]
struct Named<'a> {
    key: &'a str,
}
#[derive(Deserialize)]
struct Files<'a> {
    #[serde(borrow)]
    files: Vec<Named<'a>>,
}
fn tool(lab: &Lab, name: &str, body: &str) -> Program {
    let path = lab.path(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    Program {
        sha256: sha256_file(&path),
        path,
    }
}
const COMMIT: &str = "592253e3786803d6d47f3347141a0e17a4434a03";
const REPO: &str = "example/project";
fn providers(
    lab: &Lab,
) -> (
    Standin,
    Arc<super::targets::git_adapter::Environment>,
    Arc<Github>,
) {
    let gh = Standin::new(
        lab,
        &json!({"host":"github.lab","repository":REPO,"files":{COMMIT:{".github/workflows/release.yml":WORKFLOW}},"runs":[],"releases":[],"next_id":11,"dispatch":{"plan":[{"mode":"drop"},{"mode":"drop"},{"mode":"drop"}]}}),
    );
    let mut b = lab.binding(Some(&gh));
    b.hosts.insert(
        "provider".into(),
        Host {
            host: "github.lab".into(),
            repository: REPO.into(),
            git: String::new(),
        },
    );
    let skopeo = tool(
        lab,
        "skopeo",
        include_str!("../fixtures/release-targets/contract-skopeo.py"),
    );
    b.programs.insert("skopeo".into(), skopeo);
    let curl = tool(
        lab,
        "curl",
        include_str!("../fixtures/release-targets/contract-curl.py"),
    );
    let curl = Pinned {
        path: curl.path,
        sha256: Digest::parse(&format!("sha256:{}", curl.sha256)).unwrap(),
    };
    let registry = Registry {
        service: "registry".into(),
        scheme: "http".into(),
        index: "http://registry.test/".into(),
        api: "http://registry.test".into(),
        download: "http://registry.test/archive/{crate}/{version}".into(),
        owner: "fixture".into(),
        authorization: None,
        timeout_seconds: 2,
        version_api: true,
        versions: Versions {
            replace: false,
            basis: curl.clone(),
        },
    };
    let env = lab.environment_with(b);
    let publish = Arc::new(Github::new(Kind::Hosted, env.clone()).with_registry(registry, curl));
    (gh, env, publish)
}

fn test_round(
    lab: &Lab,
    env: &Arc<super::targets::git_adapter::Environment>,
    publish: Arc<Github>,
    files: &[&'static str],
) -> Round {
    let mut adapters: BTreeMap<String, Arc<dyn Adapter>> = BTreeMap::new();
    adapters.insert("hosted.release".into(), publish);
    for k in [Kind::TransferCreate, Kind::TransferUpload] {
        adapters.insert(k.name().into(), Arc::new(Github::new(k, env.clone())));
    }
    let step = |id, kind, coord: &str, needs| Step {
        id,
        kind,
        needs,
        target: Some(host::target("provider", coord)),
        params: host::source(kind, "project"),
    };
    let mut steps = vec![
        step("create", "transfer.create", "transfer-1", &[]),
        step("publish", "hosted.release", "v1.0.0", &["create"]),
    ];
    for &file in files {
        steps.push(step(
            file,
            "transfer.upload",
            &format!("transfer-1/{file}"),
            &["create"],
        ));
    }
    Round::new(
        "contract",
        steps,
        adapters,
        lab.put(
            "pins.json",
            json!({"project":COMMIT}).to_string().as_bytes(),
        ),
    )
}

fn prepare(round: &mut Round, lab: &Lab, files: &[&str]) -> std::path::PathBuf {
    let draft = json!({"format":TRANSFER_FORMAT,"repository":REPO,"tag":"transfer-1","title":"Transfer","body":"Sealed"});
    let present=Digest::from_bytes(&canonical_json_bytes(&json!({"repository":REPO,"tag":"transfer-1","name":"Transfer","body":"Sealed","draft":true})).unwrap());
    let seal = |key: &str, b: &[u8]| host::seal(&lab.path("custody"), key, b);
    round.prepare(
        "create",
        Prepared {
            before: None,
            after: present,
            sealed: vec![seal("draft.json", draft.to_string().as_bytes())],
        },
    );
    let record = Hosted {
        format: HOSTED_FORMAT.into(),
        repository: REPO.into(),
        commit: COMMIT.into(),
        workflow_sha256: super::support::sha256_text(WORKFLOW),
        inventory_sha256: super::support::sha256_text(RAW),
        expires: "2099-01-01T00:00:00Z".into(),
        transfer: "transfer-1".into(),
        registry: Some(super::targets::github_adapter::RegistryAccount {
            service: "registry".into(),
            owner: "fixture".into(),
        }),
    };
    let (inventory, open, complete) = record.resolve(RAW.as_bytes(), "v1.0.0").unwrap();
    assert_eq!(inventory.version, "1.0.0");
    round.prepare(
        "publish",
        Prepared {
            before: Some(open),
            after: complete,
            sealed: vec![
                seal("publication.json", &serde_json::to_vec(&record).unwrap()),
                seal("inventory.json", RAW.as_bytes()),
            ],
        },
    );
    let data = lab.path("files");
    fs::create_dir(&data).unwrap();
    assert!(
        std::process::Command::new("tar")
            .arg("-xzf")
            .arg(Path::new(ROOT).join("contract-payloads.tar.gz"))
            .arg("-C")
            .arg(&data)
            .status()
            .unwrap()
            .success()
    );
    fs::write(data.join("inventory.json"), RAW).unwrap();
    for &f in files {
        let bytes = fs::read(data.join(f)).unwrap();
        round.prepare(
            f,
            Prepared {
                before: None,
                after: Digest::from_bytes(&bytes),
                sealed: vec![seal(f, &bytes)],
            },
        );
    }
    let batch: Vec<_> = ["create", "publish"]
        .into_iter()
        .chain(files.iter().copied())
        .collect();
    round.answer(&batch, true);
    data
}

#[test]
fn first_and_partial_dispatch_bytes_follow_the_destination_reading() {
    let lab = Lab::new();
    let (gh, env, publish) = providers(&lab);
    let names: Files<'static> = serde_json::from_str(RAW).unwrap();
    let files: Vec<_> = names
        .files
        .iter()
        .map(|f| f.key)
        .chain(["inventory.json"])
        .collect();
    let mut round = test_round(&lab, &env, publish.clone(), &files);
    let data = prepare(&mut round, &lab, &files);
    for f in ["create"].into_iter().chain(files) {
        if f == "inventory.json" {
            let mut s = gh.state();
            *s.get_mut("next_id").unwrap() = json!(33);
            gh.set_state(&s);
        }
        let c = round.claim(f).unwrap();
        round.deliver(&c);
        assert_eq!(round.outcome(f), Some(Outcome::Applied), "{f}");
    }
    let mut c = round.claim("publish").unwrap();
    c.intent.effect = Digest::parse(&format!("sha256:{}", "a".repeat(64))).unwrap();
    let params = host::source("hosted.release", "project");
    let emit = |claim: &critx_state::release::Claim| {
        let now = Moment {
            purpose: Purpose::Delivery,
            now_ms: claim.claimed_at_ms,
            lease_until_ms: claim.lease_until_ms,
        };
        let proof = match publish.observe(&round.r, &params, claim, &now).unwrap() {
            Readback::Before { proof, .. } => Some(proof),
            _ => None,
        }
        .unwrap();
        publish
            .prepare(&round.r, &params, claim, &proof, &mut [])
            .unwrap();
        publish.send(&round.r, &params, claim, &mut []).unwrap();
        let encoded = gh
            .calls()
            .into_iter()
            .rev()
            .find_map(|v| v.get("request_b64")?.as_str().map(str::to_owned))
            .unwrap();
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap()
    };
    c.fence = 1;
    assert_eq!(emit(&c), FIRST);
    let mut dest: Value = serde_json::from_slice(include_bytes!(
        "../fixtures/release-targets/contract/destination.json"
    ))
    .unwrap();
    let mut state = gh.state();
    let name = "regen-1.0.0-aarch64-apple-darwin.tar.gz";
    let bytes = fs::read(data.join(name)).unwrap();
    dest.as_object_mut().unwrap().extend([("id".into(),json!(71)),("assets".into(),json!([{"id":91,"name":name,"size":bytes.len(),"content_b64":base64::engine::general_purpose::STANDARD.encode(bytes)}]))]);
    state
        .get_mut("releases")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(dest);
    gh.set_state(&state);
    c.fence = 2;
    assert_eq!(emit(&c), RESUME);
    state
        .pointer_mut("/releases/1/assets")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .clear();
    gh.set_state(&state);
    let mutated = emit(&c);
    assert_ne!(mutated, RESUME);
    let actual: Value = serde_json::from_slice(&mutated).unwrap();
    assert!(
        actual
            .pointer("/inputs/children")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with(&format!("asset:{name},"))
    );
}

fn serve_complete(lab: &Lab, gh: &Standin, data: &Path) -> Result<(), String> {
    let served = lab.path("served");
    fs::create_dir(&served).unwrap();
    let inv: Value = serde_json::from_str(RAW).unwrap();
    let mut assets = Vec::new();
    for (i, c) in inv
        .get("children")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let Some(file) = c.get("file").and_then(Value::as_str) else {
            continue;
        };
        match c.get("kind").unwrap().as_str().unwrap() {
            "release-asset" => {
                let bytes = fs::read(data.join(file)).unwrap();
                assets.push(json!({"id":100+i,"name":file,"size":bytes.len(),"content_b64":base64::engine::general_purpose::STANDARD.encode(bytes)}));
            }
            "crate" => {
                fs::copy(data.join(file), served.join(file)).unwrap();
            }
            "image" => {
                let hex = c
                    .get("manifest_digest")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .strip_prefix("sha256:")
                    .unwrap();
                let out = std::process::Command::new("tar")
                    .arg("-xOf")
                    .arg(data.join(file))
                    .arg(format!("blobs/sha256/{hex}"))
                    .output()
                    .unwrap();
                assert!(out.status.success());
                fs::write(served.join("manifest"), out.stdout).unwrap();
            }
            other => return Err(format!("unexpected fixture kind {other}")),
        }
    }
    let mut release: Value = serde_json::from_slice(include_bytes!(
        "../fixtures/release-targets/contract/destination.json"
    ))
    .unwrap();
    release.as_object_mut().unwrap().extend([
        ("id".into(), json!(71)),
        ("assets".into(), json!(assets)),
        ("draft".into(), json!(false)),
    ]);
    let mut state = gh.state();
    state
        .get_mut("releases")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(release);
    gh.set_state(&state);
    Ok(())
}

#[test]
fn all_destinations_settle_without_a_run_but_a_moved_image_or_changed_crate_forbids_dispatch()
-> Result<(), String> {
    let lab = Lab::new();
    let (gh, env, publish) = providers(&lab);
    let names: Files<'static> = serde_json::from_str(RAW).unwrap();
    let files: Vec<_> = names
        .files
        .iter()
        .map(|f| f.key)
        .chain(["inventory.json"])
        .collect();
    let mut round = test_round(&lab, &env, publish.clone(), &files);
    let data = prepare(&mut round, &lab, &files);
    let creation = round.claim("create").unwrap();
    round.deliver(&creation);
    let claim = round.claim("publish").unwrap();
    serve_complete(&lab, &gh, &data)?;
    let params = host::source("hosted.release", "project");
    let moment = Moment {
        purpose: Purpose::Verification,
        now_ms: round.now,
        lease_until_ms: claim.lease_until_ms,
    };
    let read = || publish.observe(&round.r, &params, &claim, &moment).unwrap();
    let Readback::Observed(o) = read() else {
        return Err("expected a complete destination reading".into());
    };
    assert_eq!(o.outcome, Outcome::Correspondence);
    let proof = o.evidence.first().unwrap();
    let table: super::targets::github_adapter::Reading =
        serde_json::from_slice(&lab.evidence(proof)).unwrap();
    assert!(table.complete() && table.rows.len() == 9);
    for (key, child) in [
        ("manifest", "image"),
        ("regen-a-1.0.0.crate", "crate:regen-a@1.0.0"),
    ] {
        let path = lab.path("served").join(key);
        let old = fs::read(&path).unwrap();
        fs::write(&path, b"different bytes").unwrap();
        let Readback::Before { proof, .. } = read() else {
            return Err("changed destination settled".into());
        };
        let table: super::targets::github_adapter::Reading =
            serde_json::from_slice(&lab.evidence(&proof)).unwrap();
        assert!(!table.open() && !table.complete());
        assert!(
            table
                .rows
                .iter()
                .any(|r| r.child == child && r.read == "other")
        );
        assert!(
            publish
                .prepare(&round.r, &params, &claim, &proof, &mut [])
                .is_err()
        );
        fs::write(path, old).unwrap();
    }
    assert!(!gh.calls().iter().any(|call| call.get("dispatch").is_some()));
    Ok(())
}
