//! Hosted kinds against the `gh` stand-in. The stand-in counts every dispatch it receives; the
//! host counts every send it hands over.
use super::{
    host::{self, Counted, Prepared, Round, Step},
    support::{Lab, Standin},
    targets::{
        Adapter, Readback, Sent,
        git_adapter::{Environment, Host, SourceBinding},
        github_adapter::{self as h, CiDispatch, Github, Kind},
    },
};
use base64::Engine as _;
use critx_state::release::{Outcome, Reading};
use critx_wire::{Bytes, Digest};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const SERVICE: &str = "lab-github";
const COMMIT: &str = "1111111111111111111111111111111111111111";
const WORKFLOW: &str = "name: release\non:\n  workflow_dispatch:\n";
const ASSETS: [(&str, &str, &str); 4] = [
    ("linux.tar", "atlas-1.4.0-linux.tar", "linux bytes"),
    ("windows.zip", "atlas-1.4.0-windows.zip", "windows bytes"),
    ("macos.tar", "atlas-1.4.0-macos.tar", "macos bytes"),
    ("SHA256SUMS", "SHA256SUMS", "sums"),
];

fn sha(text: &str) -> String {
    Digest::from_bytes(text.as_bytes())
        .as_str()
        .trim_start_matches("sha256:")
        .to_owned()
}
fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}
fn state(plan: &Value, runs: &Value) -> Value {
    json!({"host":"github.example","repository":"lab/atlas","files":{COMMIT:{".github/workflows/release.yml":WORKFLOW}},
        "runs":runs,"releases":[],"next_id":100,"dispatch":{"plan":plan}})
}
fn binding(lab: &Lab, gh: &Standin) -> Arc<Environment> {
    let mut b = lab.binding(Some(gh));
    b.hosts.insert(
        SERVICE.into(),
        Host {
            host: "github.example".into(),
            repository: "lab/atlas".into(),
            git: String::new(),
        },
    );
    b.sources.insert(
        "atlas".into(),
        SourceBinding {
            service: Some(SERVICE.into()),
            ..SourceBinding::default()
        },
    );
    lab.environment_with(b)
}
fn record(lab: &Lab, key: &str, value: &Value) -> (Bytes, std::path::PathBuf) {
    host::seal(&lab.path("custody"), key, value.to_string().as_bytes())
}
fn pins(lab: &Lab) -> Bytes {
    lab.put(
        "pins.json",
        json!({ "atlas": COMMIT }).to_string().as_bytes(),
    )
}
fn round_of(
    lab: &Lab,
    env: &Arc<Environment>,
    kind: Kind,
    target: Option<&str>,
) -> (Round, Arc<Counted>) {
    let counted = Counted::new(Arc::new(Github::new(kind, env.clone())));
    let mut adapters: BTreeMap<String, Arc<dyn Adapter>> = BTreeMap::new();
    adapters.insert(kind.name().into(), counted.clone());
    let round = Round::new(
        kind.name().replace('.', "-").as_str(),
        vec![Step {
            id: "step",
            kind: kind.name(),
            needs: &[],
            target: target.map(|c| host::target(SERVICE, c)),
            params: host::source(kind.name(), "atlas"),
        }],
        adapters,
        pins(lab),
    );
    (round, counted)
}

// ---------------------------------------------------------------------------------------------
// hosted.release

struct HostedLab {
    lab: Lab,
    gh: Standin,
    round: Round,
    adapter: Arc<Counted>,
    inventory: String,
}
fn hosted(plan: &Value, runs: &Value) -> HostedLab {
    hosted_with(plan, runs, &[])
}
fn hosted_graph(lab: &Lab, env: &Arc<Environment>) -> (Round, Arc<Counted>) {
    let mut adapters: BTreeMap<String, Arc<dyn Adapter>> = BTreeMap::new();
    let adapter = Counted::new(Arc::new(Github::new(Kind::Hosted, env.clone())));
    adapters.insert("hosted.release".into(), adapter.clone());
    for k in [
        Kind::TransferCreate,
        Kind::TransferUpload,
        Kind::TransferDelete,
    ] {
        adapters.insert(k.name().into(), Arc::new(Github::new(k, env.clone())));
    }
    let step = |id, kind, coord: &str, needs| Step {
        id,
        kind,
        needs,
        target: Some(host::target(SERVICE, coord)),
        params: host::source(kind, "atlas"),
    };
    let mut steps = vec![
        step("create", "transfer.create", "transfer-1", &[]),
        step(
            "cleanup",
            "transfer.delete",
            "transfer-1",
            &["create", "step"],
        ),
        step(
            "step",
            "hosted.release",
            "v1.4.0",
            &[
                "create",
                "inventory",
                "linux.tar",
                "windows.zip",
                "macos.tar",
                "SHA256SUMS",
            ],
        ),
    ];
    for (id, file) in ASSETS
        .iter()
        .map(|(id, file, _)| (*id, *file))
        .chain([("inventory", "inventory.json")])
    {
        steps.push(step(
            id,
            "transfer.upload",
            &format!("transfer-1/{file}"),
            &["create"],
        ));
    }
    (
        Round::new("hosted-release", steps, adapters, pins(lab)),
        adapter,
    )
}

fn hosted_with(plan: &Value, runs: &Value, extra: &[Value]) -> HostedLab {
    hosted_from(&state(plan, runs), extra)
}

fn hosted_from(initial: &Value, extra: &[Value]) -> HostedLab {
    let lab = Lab::new();
    let gh = Standin::new(&lab, initial);
    let env = binding(&lab, &gh);
    let files: Vec<_> = ASSETS
        .iter()
        .map(|(_, file, text)| json!({"key":file,"length":text.len(),"sha256":sha(text)}))
        .collect();
    let mut children = vec![
        json!({"id":"release-draft","kind":"release-draft","tag":"v1.4.0","title":"v1.4.0","notes":"Atlas 1.4.0"}),
    ];
    children.extend(ASSETS.iter().map(
        |(_, file, _)| json!({"id":format!("asset:{file}"),"kind":"release-asset","file":file}),
    ));
    children.push(json!({"id":"release-publish","kind":"release-publish"}));
    children.extend_from_slice(extra);
    let doc = json!({"format":"regen.release-inventory/1","repository":"lab/atlas","version":"1.4.0","commit":COMMIT,"files":files,"children":children});
    let raw = doc.to_string();
    let inventory = sha(&raw);
    let publication = json!({"format":h::HOSTED_FORMAT,"repository":"lab/atlas","workflow_sha256":sha(WORKFLOW),"commit":COMMIT,
        "inventory_sha256":inventory,"expires":"2026-12-31T00:00:00Z","transfer":"transfer-1"});
    let draft = json!({"format":h::TRANSFER_FORMAT,"repository":"lab/atlas","tag":"transfer-1","title":"Transfer","body":"Sealed files"});
    let uploads = ASSETS
        .iter()
        .copied()
        .chain([("inventory", "inventory.json", raw.as_str())]);
    let (mut round, adapter) = hosted_graph(&lab, &env);
    let present=Digest::from_bytes(&critx_wire::canonical_json_bytes(&json!({"repository":"lab/atlas","tag":"transfer-1","name":"Transfer","body":"Sealed files","draft":true})).unwrap());
    round.prepare(
        "cleanup",
        Prepared {
            before: Some(present.clone()),
            after: Digest::from_bytes(b"transfer draft absent at receipt identifier"),
            sealed: vec![record(&lab, "transfer/draft.json", &draft)],
        },
    );
    round.prepare(
        "create",
        Prepared {
            before: None,
            after: present,
            sealed: vec![record(&lab, "transfer/draft.json", &draft)],
        },
    );
    for (id, file, text) in uploads.clone() {
        round.prepare(
            id,
            Prepared {
                before: None,
                after: Digest::from_bytes(text.as_bytes()),
                sealed: vec![host::seal(&lab.path("custody"), file, text.as_bytes())],
            },
        );
    }
    let (open, complete) = h::hosted_states(&inventory);
    round.prepare(
        "step",
        Prepared {
            before: Some(open),
            after: complete,
            sealed: vec![
                record(&lab, "hosted/publication.json", &publication),
                host::seal(&lab.path("custody"), "inventory.json", raw.as_bytes()),
            ],
        },
    );
    let ids: Vec<_> = ["create"]
        .into_iter()
        .chain(uploads.map(|(id, _, _)| id))
        .collect();
    round.answer(
        &ids.iter().copied().chain(["step"]).collect::<Vec<_>>(),
        true,
    );
    for id in ids {
        let c = round.claim(id).unwrap();
        round.deliver(&c);
        if id == "create" && initial.get("lose_creation_reply") == Some(&Value::Bool(true)) {
            round.past_leases();
            round.reconcile();
            assert_eq!(round.outcome(id), Some(Outcome::Correspondence));
        } else {
            assert_eq!(round.outcome(id), Some(Outcome::Applied), "{id}");
        }
    }
    HostedLab {
        lab,
        gh,
        round,
        adapter,
        inventory,
    }
}
#[test]
fn a_lost_creation_reply_still_publishes_using_the_read_draft_id() {
    let mut initial = state(
        &json!([{"artifacts":[{"id":777,"name":"sealed","expires_at":"2027-01-03T11:22:33Z"},{"id":778,"name":"log"}]}]),
        &json!([]),
    );
    let settings = initial.as_object_mut().unwrap();
    settings.insert("lose_creation_reply".into(), json!(true));
    settings.insert("count_downloads".into(), json!(true));
    let mut t = hosted_from(&initial, &[]);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Applied));
    let observation = t.round.step("step").observed.as_ref().unwrap();
    let table = t.lab.evidence_json(observation.evidence.first().unwrap());
    assert_eq!(
        table.get("sealed_artifacts"),
        Some(
            &json!([{"id":777,"run":table.pointer("/runs/0/id").unwrap(),"expires_at":"2027-01-03T11:22:33Z","visibility":"public"}])
        )
    );
    t.round.answer(&["cleanup"], true);
    t.round.work();
    assert_eq!(t.round.outcome("cleanup"), Some(Outcome::NotRun));
    assert_eq!(t.gh.dispatches().len(), 1);
    let state = t.gh.state();
    let releases = state.get("releases").unwrap().as_array().unwrap();
    assert_eq!(releases.len(), 2);
    assert!(
        releases
            .iter()
            .any(|r| r.get("id") == Some(&json!(101)) && r.get("draft") == Some(&Value::Bool(true)))
    );
    assert!(releases.iter().any(
        |r| r.get("tag_name").and_then(Value::as_str) == Some("v1.4.0")
            && r.get("draft") == Some(&Value::Bool(false))
    ));
    assert!(state.get("download_count").unwrap().as_u64().unwrap() > 1);
}

#[test]
fn an_in_flight_dispatch_without_a_handover_keeps_its_claim_attempt_number() {
    let mut t = hosted(&json!([]), &json!([]));
    let claim = t.round.claim("step").unwrap();
    assert_ne!(u64::from(claim.attempt), claim.fence);
    t.round.past_leases();
    t.round.reconcile();
    let step = t.round.step("step");
    assert!(step.handed_over.is_empty());
    assert!(step.in_flight.contains(&claim.fence));

    let adapter = Github::new(Kind::Hosted, binding(&t.lab, &t.gh));
    let read = adapter
        .observe(
            &t.round.r,
            &host::source("hosted.release", "atlas"),
            &claim,
            &super::targets::Moment {
                purpose: super::targets::Purpose::Verification,
                now_ms: t.round.now,
                lease_until_ms: claim.lease_until_ms,
            },
        )
        .unwrap();
    let proof = match read {
        Readback::Before { proof, .. } => Some(proof),
        _ => None,
    }
    .unwrap();
    let reading = t.lab.evidence_json(&proof);
    assert_eq!(
        reading.pointer("/unlisted/0/attempt"),
        Some(&json!(claim.fence))
    );
    assert_eq!(
        reading.pointer("/unlisted/0/attempt_number"),
        Some(&json!(claim.attempt))
    );
}

#[test]
fn an_unlisted_attempt_waits_for_expiry_and_margin_but_a_running_job_still_holds_cleanup() {
    let mut t = hosted(
        &json!([{"mode":"accept","listed":false,"write_limit":0},{"mode":"accept"}]),
        &json!([]),
    );
    t.round.work();
    t.round.past_leases();
    t.round.reconcile();
    t.round.answer(&["step"], true);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Applied));
    t.round.answer(&["cleanup"], true);
    let end = u64::try_from(
        critx_wire::parse_utc_micros("2026-12-31T00:00:00Z", "expires").unwrap() / 1000,
    )
    .unwrap();
    t.round.now = end + 300_000;
    let claim = t.round.claim("cleanup").unwrap();
    let cleanup = Github::new(Kind::TransferDelete, binding(&t.lab, &t.gh));
    let read = |round: &Round, now_ms| {
        cleanup.observe(
            &round.r,
            &host::source("transfer.delete", "atlas"),
            &claim,
            &super::targets::Moment {
                purpose: super::targets::Purpose::Delivery,
                now_ms,
                lease_until_ms: claim.lease_until_ms,
            },
        )
    };
    for now in [end - 1, end + 299_999] {
        assert!(read(&t.round, now).unwrap_err().contains("no listed run"));
    }
    assert!(matches!(
        read(&t.round, end + 300_000),
        Ok(Readback::Before { .. })
    ));
    let hidden = t.gh.state();
    let mut running = hidden.clone();
    *running.pointer_mut("/runs/0/hidden").unwrap() = json!(false);
    *running.pointer_mut("/runs/0/status").unwrap() = json!("in_progress");
    t.gh.set_state(&running);
    assert!(
        read(&t.round, end + 300_001)
            .unwrap_err()
            .contains("has not ended")
    );
    t.gh.set_state(&hidden);
    t.round.deliver(&claim);
    assert_eq!(t.round.outcome("cleanup"), Some(Outcome::Applied));
}

/// The rows of the table the held row's last reading names: child and what was read.
fn rows(t: &HostedLab) -> Vec<(String, String)> {
    let held = t.round.r.held.get("step").unwrap();
    let Some(Reading::Present { evidence, .. }) = &held.last_read else {
        return Vec::new();
    };
    let table = t.lab.evidence_json(evidence);
    table
        .get("rows")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r.get("child").unwrap().as_str().unwrap().to_owned(),
                r.get("read").unwrap().as_str().unwrap().to_owned(),
            )
        })
        .collect()
}
fn read(rows: &[(String, String)], what: &str) -> Vec<String> {
    rows.iter()
        .filter(|(_, r)| r == what)
        .map(|(c, _)| c.clone())
        .collect()
}

struct TransferLab {
    lab: Lab,
    gh: Standin,
    round: Round,
    counted: BTreeMap<&'static str, Arc<Counted>>,
}
const TRANSFER_INVENTORY: &[u8] =
    include_bytes!("../fixtures/release-targets/contract/inventory.json");
fn transfer_lab(lost: &str) -> TransferLab {
    let lab = Lab::new();
    let gh = Standin::new(&lab, &state(&json!([]), &json!([])));
    let env = binding(&lab, &gh);
    let mut adapters: BTreeMap<String, Arc<dyn Adapter>> = BTreeMap::new();
    let mut counted = BTreeMap::new();
    let mut steps = Vec::new();
    for (kind, coord, needs) in [
        (Kind::TransferCreate, "transfer-1", &[][..]),
        (
            Kind::TransferUpload,
            "transfer-1/inventory.json",
            &["transfer.create"][..],
        ),
        (
            Kind::TransferDelete,
            "transfer-1",
            &["transfer.create", "transfer.upload"][..],
        ),
    ] {
        let name = kind.name();
        let adapter = Counted::new(Arc::new(Github::new(kind, env.clone())));
        if lost == name {
            adapter.fault(host::Fault::LostReply);
        }
        if lost == "drop-deletion" && kind == Kind::TransferDelete {
            adapter.fault(host::Fault::Dropped);
        }
        adapters.insert(name.into(), adapter.clone());
        counted.insert(name, adapter);
        steps.push(Step {
            id: name,
            kind: name,
            needs,
            target: Some(host::target(SERVICE, coord)),
            params: host::source(name, "atlas"),
        });
    }
    let mut round = Round::new("transfer", steps, adapters, pins(&lab));
    let draft = json!({"format":h::TRANSFER_FORMAT,"repository":"lab/atlas","tag":"transfer-1","title":"Transfer","body":"Sealed files"});
    let present = Digest::from_bytes(&critx_wire::canonical_json_bytes(&json!({"repository":"lab/atlas","tag":"transfer-1","name":"Transfer","body":"Sealed files","draft":true})).unwrap());
    let sealed = vec![record(&lab, "transfer/draft.json", &draft)];
    round.prepare(
        "transfer.create",
        Prepared {
            before: None,
            after: present.clone(),
            sealed: sealed.clone(),
        },
    );
    let inventory = TRANSFER_INVENTORY;
    round.prepare(
        "transfer.upload",
        Prepared {
            before: None,
            after: Digest::from_bytes(inventory),
            sealed: vec![host::seal(
                &lab.path("custody"),
                "transfer/inventory.json",
                inventory,
            )],
        },
    );
    round.prepare(
        "transfer.delete",
        Prepared {
            before: Some(present),
            after: Digest::from_bytes(b"transfer draft absent at receipt identifier"),
            sealed,
        },
    );
    round.answer(
        &["transfer.create", "transfer.upload", "transfer.delete"],
        true,
    );
    TransferLab {
        lab,
        gh,
        round,
        counted,
    }
}

#[test]
fn transfer_reads_survive_lost_replies_and_cleanup_only_names_its_own_draft() {
    for lost in [
        "transfer.create",
        "transfer.upload",
        "transfer.delete",
        "already-absent",
        "drop-deletion",
        "none",
    ] {
        let TransferLab {
            lab,
            gh,
            mut round,
            counted,
        } = transfer_lab(lost);
        let inventory = TRANSFER_INVENTORY;
        let claim = round.claim("transfer.create").unwrap();
        round.deliver(&claim);
        if lost == "transfer.create" {
            round.past_leases();
            round.reconcile();
            round.work();
            assert_eq!(
                round.outcome("transfer.create"),
                Some(Outcome::Correspondence)
            );
            assert_eq!(counted.get("transfer.create").unwrap().sends(), 1);
            assert_eq!(round.outcome("transfer.upload"), Some(Outcome::Applied));
            assert_eq!(counted.get("transfer.delete").unwrap().sends(), 0);
            assert_eq!(gh.state().pointer("/releases/0/id"), Some(&json!(101)));
            continue;
        }
        assert_eq!(
            round
                .step("transfer.create")
                .observed
                .as_ref()
                .unwrap()
                .returned
                .as_deref(),
            Some("101")
        );
        let upload = round.claim("transfer.upload").unwrap();
        round.deliver(&upload);
        round.past_leases();
        round.reconcile();
        let read = &round
            .step("transfer.upload")
            .observed
            .as_ref()
            .unwrap()
            .evidence;
        let reading = lab.evidence_json(read.first().unwrap());
        assert_eq!(reading.get("asset"), Some(&json!(102)));
        assert_eq!(reading.get("release"), Some(&json!(101)));
        assert_eq!(
            reading.get("sha256"),
            Some(&json!(sha(std::str::from_utf8(inventory).unwrap())))
        );
        let mut state = gh.state();
        // A second draft at the same tag is not the cleanup target.
        if lost == "already-absent" {
            state
                .get_mut("releases")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .clear();
        }
        state
            .get_mut("releases")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(json!({"id":103,"tag_name":"transfer-1","draft":true,"assets":[]}));
        gh.set_state(&state);
        round.restart(
            "transfer.delete",
            counted.get("transfer.delete").unwrap().clone(),
        );
        round.work();
        round.past_leases();
        round.reconcile();
        round.work();
        if lost == "drop-deletion" {
            assert_eq!(round.outcome("transfer.delete"), Some(Outcome::Uncertain));
            assert_eq!(counted.get("transfer.delete").unwrap().sends(), 1);
            assert!(round.r.held.get("transfer.delete").unwrap().releasable);
            round.answer(&["transfer.delete"], true);
            round.work();
        }
        assert!(round.outcome("transfer.delete").unwrap().satisfies());
        let expected = match lost {
            "already-absent" => 0,
            "drop-deletion" => 2,
            _ => 1,
        };
        assert_eq!(counted.get("transfer.delete").unwrap().sends(), expected);
        assert_eq!(gh.state().pointer("/releases/0/id"), Some(&json!(103)));
    }
}

#[test]
fn a_hosted_run_that_wrote_two_of_five_children_is_held_and_released_for_the_rest_once() {
    let mut t = hosted(
        &json!([{"mode":"accept","write_limit":2},{"mode":"accept"}]),
        &json!([]),
    );
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Uncertain));
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (1, 1));
    let held = t.round.r.held.get("step").unwrap().clone();
    assert!(held.releasable, "{held:?}");
    let table = rows(&t);
    assert_eq!(
        read(&table, "found"),
        [
            "release-draft",
            "asset:atlas-1.4.0-linux.tar",
            "asset:atlas-1.4.0-windows.zip"
        ]
    );
    assert_eq!(
        read(&table, "absent"),
        [
            "asset:atlas-1.4.0-macos.tar",
            "asset:SHA256SUMS",
            "release-publish"
        ]
    );
    // Resume dispatches nothing, during the lease and after it.
    t.round.reconcile();
    t.round.work();
    t.round.past_leases();
    t.round.reconcile();
    t.round.work();
    assert_eq!(t.gh.dispatches().len(), 1);
    assert!(t.round.r.held.get("step").unwrap().releasable);
    // The owner's release: one more run, on the same commit and inventory, for the three open
    // children, naming the existing draft.
    t.round.answer(&["step"], true);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Applied));
    let dispatches = t.gh.dispatches();
    assert_eq!((t.adapter.sends(), dispatches.len()), (2, 2));
    let first = dispatches.first().unwrap().get("inputs").unwrap();
    let second = dispatches.get(1).unwrap().get("inputs").unwrap();
    assert_eq!(
        second.get("children").unwrap(),
        "asset:atlas-1.4.0-macos.tar,asset:SHA256SUMS,release-publish"
    );
    assert_eq!(
        first.get("children").unwrap(),
        "release-draft,asset:atlas-1.4.0-linux.tar,asset:atlas-1.4.0-windows.zip,asset:atlas-1.4.0-macos.tar,asset:SHA256SUMS,release-publish"
    );
    assert_eq!(first.get("draft").unwrap(), "");
    let draft = t.gh.state().pointer("/releases/0/id").unwrap().to_string();
    assert_eq!(second.get("draft").unwrap().as_str().unwrap(), draft);
    for key in ["commit", "inventory_sha256", "workflow_sha256", "expires"] {
        assert_eq!(first.get(key), second.get(key), "{key}");
    }
    assert_eq!(
        second.get("inventory_sha256").unwrap(),
        t.inventory.as_str()
    );
    assert_ne!(first.get("correlation"), second.get("correlation"));
    let state = t.gh.state();
    assert_eq!(state.pointer("/releases/0/draft"), Some(&json!(false)));
    assert_eq!(
        state
            .pointer("/releases/0/assets")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(state.get("releases").unwrap().as_array().unwrap().len(), 2);
    t.round.work();
    assert_eq!(t.gh.dispatches().len(), 2);
}

#[test]
fn a_hosted_draft_refuses_a_published_or_immutable_destination() {
    let mut t = hosted(&json!([]), &json!([]));
    t.round
        .r
        .membership
        .steps
        .get_mut("step")
        .unwrap()
        .operation = Some(critx_state::release::Operation::HostedDraft);
    let claim = t.round.claim("step").unwrap();
    let mut state = t.gh.state();
    let releases = state.get_mut("releases").unwrap().as_array_mut().unwrap();
    let index = releases.len();
    releases.push(Value::Null);
    let adapter = Github::new(Kind::Hosted, binding(&t.lab, &t.gh));
    for (draft, immutable) in [(true, false), (false, false), (true, true)] {
        *state.pointer_mut(&format!("/releases/{index}")).unwrap() = json!({
            "id":200,"tag_name":"v1.4.0","name":"v1.4.0","body":"Atlas 1.4.0",
            "assets":[],"draft":draft,"immutable":immutable
        });
        t.gh.set_state(&state);
        let read = adapter.observe(
            &t.round.r,
            &host::source("hosted.release", "atlas"),
            &claim,
            &super::targets::Moment {
                purpose: super::targets::Purpose::Verification,
                now_ms: t.round.now,
                lease_until_ms: claim.lease_until_ms,
            },
        );
        if draft && !immutable {
            assert!(matches!(read, Ok(Readback::Before { .. })));
        } else {
            assert!(
                matches!(read, Err(message) if message.contains("does not show a discardable unpublished draft"))
            );
        }
    }
    assert_eq!(t.gh.dispatches(), Vec::<Value>::new());
}

#[test]
fn a_child_holding_other_bytes_is_held_and_its_release_dispatches_nothing() {
    let mut t = hosted(&json!([{"mode":"accept","write_limit":2}]), &json!([]));
    t.round.work();
    assert!(t.round.r.held.get("step").unwrap().releasable);
    // Someone replaces one written child with other bytes.
    let mut s = t.gh.state();
    *s.pointer_mut("/releases/0/assets/1/content_b64").unwrap() = json!(b64("other bytes"));
    t.gh.set_state(&s);
    t.round.past_leases();
    t.round.reconcile();
    let held = t.round.r.held.get("step").unwrap().clone();
    assert!(!held.releasable, "{held:?}");
    assert_eq!(read(&rows(&t), "other"), ["asset:atlas-1.4.0-windows.zip"]);
    t.round.answer(&["step"], true);
    assert!(t.round.step("step").released.is_none());
    t.round.work();
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (1, 1));
}

#[test]
fn a_dispatch_whose_reply_was_lost_is_located_by_correlation_and_commit() {
    // A later run on the same commit with another correlation must not be taken as this one.
    let decoy = json!([{"id":9999,"run_attempt":1,"status":"in_progress","conclusion":null,"display_title":"release someone-else",
        "head_sha":COMMIT,"event":"workflow_dispatch","workflow":"release.yml","jobs":[],"log":""}]);
    let mut t = hosted(&json!([{"mode":"lose-reply"}]), &decoy);
    let claim = t.round.claim("step").unwrap();
    // Nor a run on another commit that carries this attempt's correlation, listed by a provider
    // that does not filter by commit.
    let mut s = t.gh.state();
    s.as_object_mut()
        .unwrap()
        .insert("ignore_head_sha".into(), json!(true));
    s.pointer_mut("/runs").unwrap().as_array_mut().unwrap().push(json!({"id":9998,"run_attempt":1,
        "status":"in_progress","conclusion":null,"display_title":format!("release {}", h::correlation(&claim)),
        "head_sha":"2222222222222222222222222222222222222222","event":"workflow_dispatch","workflow":"release.yml","jobs":[],"log":""}));
    let runs = s.get_mut("runs").unwrap().as_array_mut().unwrap();
    for (id, event, correlation) in [
        (9997, "push", h::correlation(&claim)),
        (
            9996,
            "workflow_dispatch",
            format!(
                "{}-99",
                claim.intent.effect.as_str().trim_start_matches("sha256:")
            ),
        ),
    ] {
        runs.push(json!({"id":id,"run_attempt":1,"status":"in_progress","display_title":format!("release {correlation}"),
            "head_sha":COMMIT,"event":event,"workflow":"release.yml"}));
    }
    t.gh.set_state(&s);
    t.round.deliver(&claim);
    assert_eq!(t.round.outcome("step"), Some(Outcome::Uncertain));
    assert_eq!(t.gh.dispatches().len(), 1);
    t.round.past_leases();
    t.round.reconcile();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Applied));
    t.round.work();
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (1, 1));
}

#[test]
fn a_changed_workflow_or_an_unreadable_provider_dispatches_nothing() {
    let mut t = hosted(&json!([]), &json!([]));
    let mut s = t.gh.state();
    *s.pointer_mut(&format!("/files/{COMMIT}/.github~1workflows~1release.yml"))
        .unwrap() = json!("name: changed\n");
    t.gh.set_state(&s);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::NotRun));
    assert_eq!(t.gh.dispatches().len(), 0);
    let mut t = hosted(&json!([]), &json!([]));
    let mut s = t.gh.state();
    s.as_object_mut()
        .unwrap()
        .insert("fail_reads".into(), json!(true));
    t.gh.set_state(&s);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::NotRun));
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (0, 0));
    // A child this adapter cannot read yet makes the reading unreadable: nothing is dispatched.
    let mut t = hosted_with(
        &json!([]),
        &json!([]),
        &[json!({"id":"atlas-cli","kind":"crate"})],
    );
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::NotRun));
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (0, 0));
    let observed = t.round.step("step").observed.clone().unwrap();
    assert!(matches!(observed.reading, Some(Reading::Unreadable { .. })));
}

// ---------------------------------------------------------------------------------------------
// ci.observe and ci.dispatch

fn ci_lab(runs: &Value) -> (Lab, Standin, Arc<Environment>) {
    let lab = Lab::new();
    let gh = Standin::new(&lab, &state(&json!([]), runs));
    let env = binding(&lab, &gh);
    (lab, gh, env)
}
fn observe_round(lab: &Lab, env: &Arc<Environment>, commit: &str, jobs: &[&str]) -> Round {
    observe_bound(lab, env, commit, jobs, &sha(WORKFLOW))
}
fn observe_bound(
    lab: &Lab,
    env: &Arc<Environment>,
    commit: &str,
    jobs: &[&str],
    workflow: &str,
) -> Round {
    let (mut round, _) = round_of(lab, env, Kind::Observe, None);
    let ci = json!({"format":h::CI_OBSERVE_FORMAT,"repository":"lab/atlas","workflow":".github/workflows/release.yml",
        "workflow_sha256":workflow,"commit":commit,"event":"push","jobs":jobs});
    round.prepare(
        "step",
        Prepared {
            before: None,
            after: Digest::from_bytes(b"checks"),
            sealed: vec![record(lab, "ci/observe.json", &ci)],
        },
    );
    round
}
fn run(id: u64, status: &str, jobs: &Value) -> Value {
    json!({"id":id,"run_attempt":1,"status":status,"conclusion":"success","display_title":"release","head_sha":COMMIT,
        "event":"push","workflow":"release.yml","jobs":jobs,"log":""})
}

#[test]
fn checks_are_green_only_when_every_required_job_succeeded() {
    let jobs = json!([{"id":1,"name":"build (linux)","status":"completed","conclusion":"success"},
        {"id":2,"name":"build (windows)","status":"completed","conclusion":"skipped"}]);
    let (lab, gh, env) = ci_lab(&json!([run(7, "completed", &jobs)]));
    let cases: [(&str, &[&str], Outcome); 4] = [
        (COMMIT, &["build (linux)"], Outcome::Read),
        (
            COMMIT,
            &["build (linux)", "build (windows)"],
            Outcome::Failed,
        ),
        (COMMIT, &["test"], Outcome::Failed),
        (
            "2222222222222222222222222222222222222222",
            &["build (linux)"],
            Outcome::Missing,
        ),
    ];
    let mut s = gh.state();
    s.pointer_mut("/files")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "2222222222222222222222222222222222222222".into(),
            json!({ ".github/workflows/release.yml": WORKFLOW }),
        );
    gh.set_state(&s);
    for (commit, required, expected) in cases {
        let mut round = observe_round(&lab, &env, commit, required);
        round.work();
        assert_eq!(round.outcome("step"), Some(expected), "{required:?}");
    }
    // Runs of a workflow file other than the bound one are not green.
    let mut round = observe_bound(&lab, &env, COMMIT, &["build (linux)"], &"0".repeat(64));
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::Failed));
    // A run that has not ended is read again once it has.
    let mut s = gh.state();
    *s.pointer_mut("/runs/0/status").unwrap() = json!("in_progress");
    gh.set_state(&s);
    let mut round = observe_round(&lab, &env, COMMIT, &["build (linux)"]);
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
    *s.pointer_mut("/runs/0/status").unwrap() = json!("completed");
    gh.set_state(&s);
    round.past_leases();
    round.reconcile();
    assert_eq!(round.outcome("step"), Some(Outcome::Read));
    assert_eq!(gh.dispatches().len(), 0);
}

fn dispatch_round(
    lab: &Lab,
    env: &Arc<Environment>,
    workflow_sha256: &str,
) -> (Round, Arc<Counted>) {
    dispatch_configured(lab, env, workflow_sha256, |_| ())
}

fn dispatch_configured(
    lab: &Lab,
    env: &Arc<Environment>,
    workflow_sha256: &str,
    configure: impl FnOnce(&mut CiDispatch),
) -> (Round, Arc<Counted>) {
    let (mut round, adapter) = round_of(lab, env, Kind::Dispatch, Some("release.yml"));
    let mut record = CiDispatch {
        occurrence: None,
        format: h::CI_DISPATCH_FORMAT.into(),
        repository: "lab/atlas".into(),
        workflow: ".github/workflows/release.yml".into(),
        workflow_sha256: workflow_sha256.into(),
        reference: "refs/heads/ci/all/rehearsal".into(),
        commit: COMMIT.into(),
        inputs: BTreeMap::from([
            ("version".into(), "1.4.0".into()),
            ("mode".into(), "rehearse".into()),
        ]),
    };
    configure(&mut record);
    round.prepare(
        "step",
        Prepared {
            before: None,
            after: h::dispatch_state(&record),
            sealed: vec![record_of(lab, &record)],
        },
    );
    round.answer(&["step"], true);
    (round, adapter)
}
fn record_of(lab: &Lab, record: &CiDispatch) -> (Bytes, std::path::PathBuf) {
    record_value(lab, &serde_json::to_value(record).unwrap())
}
fn record_value(lab: &Lab, value: &Value) -> (Bytes, std::path::PathBuf) {
    record(lab, "ci/dispatch.json", value)
}

#[test]
fn shared_dispatch_reads_the_identified_occurrence_or_withholds() {
    let (lab, gh, env) = ci_lab(&json!([]));
    let mut state = gh.state();
    *state.pointer_mut("/dispatch/plan").unwrap() = json!([{"mode":"accept","head_sha":COMMIT}]);
    gh.set_state(&state);
    let (mut original, _) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    original.work();
    assert_eq!(original.outcome("step"), Some(Outcome::Applied));
    let retired = original.retired();
    let correct = gh.state();
    for (field, wrong) in [
        ("event", json!("push")),
        ("display_title", json!("wrong fence")),
        ("head_sha", json!("2".repeat(40))),
        ("id", json!(777)),
        ("inputs", Value::Null),
        ("", Value::Null),
    ] {
        let mut state = correct.clone();
        if !field.is_empty() && field != "inputs" {
            *state.pointer_mut(&format!("/runs/0/{field}")).unwrap() = wrong;
        }
        gh.set_state(&state);
        let counted = Counted::new(Arc::new(Github::new(Kind::Dispatch, env.clone())));
        let mut follower = Round::new_linked(
            "following",
            vec![Step {
                id: "step",
                kind: "ci.dispatch",
                needs: &[],
                target: Some(host::target(SERVICE, "release.yml")),
                params: host::source("ci.dispatch", "atlas"),
            }],
            BTreeMap::from([("ci.dispatch".into(), counted.clone() as Arc<dyn Adapter>)]),
            pins(&lab),
            Some(retired.clone()),
        );
        let record = CiDispatch {
            format: h::CI_DISPATCH_FORMAT.into(),
            repository: "lab/atlas".into(),
            workflow: ".github/workflows/release.yml".into(),
            workflow_sha256: sha(WORKFLOW),
            commit: COMMIT.into(),
            reference: "refs/heads/ci/all/rehearsal".into(),
            occurrence: None,
            inputs: BTreeMap::from([
                (
                    "version".into(),
                    if field == "inputs" { "1.4.1" } else { "1.4.0" }.into(),
                ),
                ("mode".into(), "rehearse".into()),
            ]),
        };
        follower.prepare(
            "step",
            Prepared {
                before: None,
                after: h::dispatch_state(&record),
                sealed: vec![record_of(&lab, &record)],
            },
        );
        follower.answer(&["step"], true);
        follower.work();
        assert_eq!(
            follower.outcome("step"),
            Some(if field.is_empty() {
                Outcome::Correspondence
            } else {
                Outcome::NotRun
            }),
            "{field}"
        );
        assert_eq!((counted.sends(), gh.dispatches().len()), (0, 1));
    }
}

#[test]
fn a_dispatch_is_located_by_correlation_after_a_lost_reply_and_refused_dispatches_return() {
    let (lab, gh, env) = ci_lab(&json!([]));
    let mut s = gh.state();
    *s.pointer_mut("/dispatch/plan").unwrap() = json!([{"mode":"lose-reply","head_sha":COMMIT}]);
    gh.set_state(&s);
    let (mut round, adapter) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
    round.past_leases();
    round.reconcile();
    assert_eq!(round.outcome("step"), Some(Outcome::Applied));
    let dispatches = gh.dispatches();
    assert_eq!((adapter.sends(), dispatches.len()), (1, 1));
    let inputs = dispatches.first().unwrap().get("inputs").unwrap();
    let claim = round.step("step").claim.clone().unwrap();
    assert_eq!(
        dispatches.first().unwrap().get("ref"),
        Some(&json!("ci/all/rehearsal"))
    );
    assert_eq!(
        inputs,
        &json!({"version":"1.4.0","mode":"rehearse","correlation":h::correlation(&claim),"commit":COMMIT,"workflow_sha256":sha(WORKFLOW)})
    );
    // The provider's own refusal returns the claim with its wait.
    let (lab, gh, env) = ci_lab(&json!([]));
    let mut s = gh.state();
    *s.pointer_mut("/dispatch/plan").unwrap() = json!([{"mode":"refuse"}]);
    gh.set_state(&s);
    let (mut round, _) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    let claim = round.claim("step").unwrap();
    round.deliver(&claim);
    assert_eq!(round.outcome("step"), Some(Outcome::NotApplied));
    assert_eq!(
        round.step("step").wait_until_ms,
        Some(claim.claimed_at_ms + 5000)
    );
    // A workflow whose bytes differ from the sealed digest is not dispatched.
    let (lab, gh, env) = ci_lab(&json!([]));
    let (mut round, adapter) = dispatch_round(&lab, &env, &"0".repeat(64));
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::NotRun));
    assert_eq!((adapter.sends(), gh.dispatches().len()), (0, 0));
}

/// A refusal's wait is what the provider stated: a stated zero holds the dispatch as uncertain
/// (it may have been admitted), and a positive wait returns the claim; the retry after that wait
/// dispatches and settles, since the refused dispatch started no run to be read.
#[test]
fn a_refused_dispatch_keeps_its_stated_wait_and_has_no_run_to_read() {
    let (lab, gh, env) = ci_lab(&json!([]));
    let mut s = gh.state();
    *s.pointer_mut("/dispatch/plan").unwrap() = json!([{"mode":"refuse","retry_after":0}]);
    gh.set_state(&s);
    let (mut round, _) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    let claim = round.claim("step").unwrap();
    round.deliver(&claim);
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
    assert_eq!(round.step("step").wait_until_ms, None);
    assert!(round.r.held.contains_key("step"));

    let (lab, gh, env) = ci_lab(&json!([]));
    let mut s = gh.state();
    *s.pointer_mut("/dispatch/plan").unwrap() =
        json!([{"mode":"refuse","retry_after":2}, {"mode":"accept","head_sha":COMMIT}]);
    gh.set_state(&s);
    let (mut round, adapter) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    let first = round.claim("step").unwrap();
    round.deliver(&first);
    assert_eq!(round.outcome("step"), Some(Outcome::NotApplied));
    let wait = round.step("step").wait_until_ms.unwrap();
    assert_eq!(wait, first.claimed_at_ms + 2000);
    assert!(round.claim("step").is_none(), "claimed before the wait");
    round.now = wait;
    let second = round.claim("step").unwrap();
    round.deliver(&second);
    assert_eq!(round.outcome("step"), Some(Outcome::Applied));
    assert_eq!((adapter.sends(), gh.dispatches().len()), (2, 2));
}

// ---------------------------------------------------------------------------------------------
// Complete listings and runs listed late

fn set(gh: &Standin, key: &str, value: Value) {
    let mut s = gh.state();
    s.as_object_mut().unwrap().insert(key.into(), value);
    gh.set_state(&s);
}

#[test]
fn assets_on_a_later_page_are_read_found_and_with_other_bytes() {
    let mut t = hosted(&json!([{"mode":"accept","write_limit":4}]), &json!([]));
    set(&t.gh, "page_size", json!(2));
    t.round.work();
    assert!(t.round.r.held.get("step").unwrap().releasable);
    let table = rows(&t);
    assert_eq!(
        read(&table, "found"),
        [
            "release-draft",
            "asset:atlas-1.4.0-linux.tar",
            "asset:atlas-1.4.0-windows.zip",
            "asset:atlas-1.4.0-macos.tar",
            "asset:SHA256SUMS"
        ]
    );
    assert_eq!(read(&table, "absent"), ["release-publish"]);
    // The fourth asset, on the second page, now holds other bytes.
    let mut s = t.gh.state();
    *s.pointer_mut("/releases/0/assets/3/content_b64").unwrap() = json!(b64("other bytes"));
    t.gh.set_state(&s);
    t.round.past_leases();
    t.round.reconcile();
    assert!(!t.round.r.held.get("step").unwrap().releasable);
    assert_eq!(read(&rows(&t), "other"), ["asset:SHA256SUMS"]);
    t.round.answer(&["step"], true);
    t.round.work();
    assert_eq!(t.gh.dispatches().len(), 1);
}

#[test]
fn jobs_on_a_later_page_and_jobs_named_alike_decide_the_checks() {
    let failed = json!([{"id":1,"name":"build","status":"completed","conclusion":"success"},
        {"id":2,"name":"test","status":"completed","conclusion":"failure"}]);
    let alike = json!([{"id":1,"name":"build","status":"completed","conclusion":"success"},
        {"id":2,"name":"build","status":"completed","conclusion":"failure"}]);
    for (jobs, required, expected) in [
        (&failed, &["build"][..], Outcome::Read),
        (&failed, &["build", "test"][..], Outcome::Failed),
        (&alike, &["build"][..], Outcome::Failed),
    ] {
        let (lab, gh, env) = ci_lab(&json!([run(7, "completed", jobs)]));
        set(&gh, "page_size", json!(1));
        let mut round = observe_round(&lab, &env, COMMIT, required);
        round.work();
        assert_eq!(round.outcome("step"), Some(expected), "{jobs} {required:?}");
    }
}

#[test]
fn a_listing_beyond_its_bound_is_no_reading() {
    let runs: Vec<Value> = (1..=51)
        .map(|id| run(id, "completed", &json!([])))
        .collect();
    let (lab, gh, env) = ci_lab(&json!(runs));
    set(&gh, "page_size", json!(1));
    let mut round = observe_round(&lab, &env, COMMIT, &["build"]);
    round.work();
    // A read step whose reading failed stays open for the next reading.
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
}

/// A dispatch handed over whose run is not listed reads as "could not be read" right after the
/// send, and after the lease as "no run listed", whether its reply was received or lost, and the
/// same with an adapter rebuilt from the journal (a restarted controller).
fn handed_over_without_a_listed_run(mode: &str) {
    let mut t = hosted(
        &json!([{"mode":mode,"write_limit":0,"listed":false},{"mode":"accept"}]),
        &json!([]),
    );
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Uncertain), "{mode}");
    let held = t.round.r.held.get("step").unwrap().clone();
    assert!(
        !held.releasable && held.unreadable_at_ms.is_some(),
        "{mode} {held:?}"
    );
    // During the lease nothing is read again.
    t.round.reconcile();
    assert!(!t.round.r.held.get("step").unwrap().releasable);
    // After the lease: the precondition, and the table names the attempt.
    t.round.past_leases();
    t.round.reconcile();
    assert!(t.round.r.held.get("step").unwrap().releasable, "{mode}");
    let claim = t.round.step("step").claim.clone().unwrap();
    let unlisted = |t: &HostedLab| {
        let held = t.round.r.held.get("step").unwrap().clone();
        let Some(Reading::Present { evidence, .. }) = &held.last_read else {
            return Value::Null;
        };
        t.lab
            .evidence_json(evidence)
            .get("unlisted")
            .cloned()
            .unwrap_or(Value::Null)
    };
    let named = unlisted(&t);
    let entry = named.get(0).unwrap();
    assert_eq!(
        entry.get("correlation").unwrap(),
        h::correlation(&claim).as_str(),
        "{named}"
    );
    assert_eq!(entry.get("claimed_at_ms").unwrap(), claim.claimed_at_ms);
    assert!(
        entry
            .get("note")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("may still appear")
    );
    // A restarted controller knows only the journal and reads the same.
    let env = binding(&t.lab, &t.gh);
    let fresh = Counted::new(Arc::new(Github::new(Kind::Hosted, env)));
    t.round.restart("hosted.release", fresh.clone());
    t.round.reconcile();
    assert!(t.round.r.held.get("step").unwrap().releasable, "{mode}");
    assert_eq!(unlisted(&t), named);
    // The run appears late, ended and having written nothing: still open, nothing unlisted.
    let mut s = t.gh.state();
    if let Some(run) = s.pointer_mut("/runs/0/hidden") {
        *run = json!(false);
    }
    t.gh.set_state(&s);
    t.round.reconcile();
    assert!(t.round.r.held.get("step").unwrap().releasable, "{mode}");
    // The owner's release: one more dispatch, which completes the publication.
    t.round.answer(&["step"], true);
    t.round.work();
    assert_eq!(t.round.outcome("step"), Some(Outcome::Applied), "{mode}");
    assert_eq!(t.adapter.sends() + fresh.sends(), 2);
}

#[test]
fn an_acknowledged_dispatch_without_a_listed_run_is_read_after_its_lease_as_no_run_listed() {
    handed_over_without_a_listed_run("accept");
}

#[test]
fn a_lost_dispatch_without_a_listed_run_is_read_after_its_lease_as_no_run_listed() {
    handed_over_without_a_listed_run("drop");
}
#[test]
fn a_released_dispatch_stays_accounted_for_when_the_new_attempt_has_the_live_lease() {
    let mut t = hosted(
        &json!([{"mode":"accept","listed":false,"write_limit":0},{"mode":"accept","write_limit":1}]),
        &json!([]),
    );
    t.round.work();
    let first = t.round.step("step").claim.clone().unwrap();
    assert!(!t.round.r.held.get("step").unwrap().releasable);
    t.round.past_leases();
    t.round.reconcile();
    assert!(t.round.r.held.get("step").unwrap().releasable);
    t.round.answer(&["step"], true);
    t.round.work();
    let live = t.round.step("step").claim.as_ref().unwrap();
    assert!(first.lease_until_ms <= t.round.now && t.round.now < live.lease_until_ms);
    let held = t.round.r.held.get("step").unwrap();
    assert!(!held.latest_read_failed);
    let Some(Reading::Present { evidence, .. }) = &held.last_read else {
        return assert!(matches!(held.last_read, Some(Reading::Present { .. })));
    };
    let live_table = t.lab.evidence_json(evidence);
    assert_eq!(
        live_table.pointer("/unlisted/0/correlation"),
        Some(&json!(h::correlation(&first)))
    );
    assert!(live_table.pointer("/runs/0").is_some());
    assert_eq!(
        live_table.pointer("/unlisted/0/lease_until_ms"),
        Some(&json!(first.lease_until_ms))
    );
    t.round.past_leases();
    t.round.reconcile();
    let s = t.round.step("step");
    assert!(s.predecessor.is_none());
    assert_ne!(s.claim.as_ref().unwrap().fence, first.fence);
    let read = t
        .round
        .r
        .held
        .get("step")
        .unwrap()
        .last_read
        .as_ref()
        .unwrap();
    let Reading::Present { evidence, .. } = read else {
        return assert!(matches!(read, Reading::Present { .. }));
    };
    let table = t.lab.evidence_json(evidence);
    assert_eq!(
        table.pointer("/unlisted/0/correlation"),
        Some(&json!(h::correlation(&first)))
    );
    assert_eq!(
        table.pointer("/unlisted/0/lease_until_ms"),
        Some(&Value::Null)
    );
    assert_eq!(t.gh.dispatches().len(), 2);
}

#[test]
fn a_page_that_repeats_an_item_and_a_list_that_moves_are_no_reading() {
    // The second page of jobs repeats the success of the first and omits the failure of the
    // same name: the stated total still matches the rows, but one job was not seen.
    let alike = json!([{"id":1,"name":"build","status":"completed","conclusion":"success"},
        {"id":2,"name":"build","status":"completed","conclusion":"failure"}]);
    let (lab, gh, env) = ci_lab(&json!([run(7, "completed", &alike)]));
    set(&gh, "page_size", json!(1));
    set(&gh, "repeat", json!("jobs"));
    let mut round = observe_round(&lab, &env, COMMIT, &["build"]);
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
    // The draft's asset list shifts between the two readings of one listing.
    let mut t = hosted(&json!([{"mode":"accept","write_limit":4}]), &json!([]));
    set(&t.gh, "shift", json!("assets"));
    t.round.work();
    let held = t.round.r.held.get("step").unwrap().clone();
    assert!(
        !held.releasable && held.unreadable_at_ms.is_some(),
        "{held:?}"
    );
}

#[test]
fn a_request_is_prepared_only_in_a_delivery() {
    // Reconciliation at the open state prepares nothing.
    let mut t = hosted(&json!([{"mode":"drop"}]), &json!([]));
    let env = binding(&t.lab, &t.gh);
    let adapter = Arc::new(Github::new(Kind::Hosted, env));
    t.round.replace_adapter("hosted.release", adapter.clone());
    t.round.work();
    assert_eq!(adapter.prepared(), 0, "taken by its send");
    t.round.past_leases();
    t.round.reconcile();
    assert!(t.round.r.held.get("step").unwrap().releasable);
    assert_eq!(adapter.prepared(), 0, "a reconciliation prepares nothing");
}

#[test]
fn a_dispatch_handed_over_without_a_listed_run_reads_the_same_after_a_restart() {
    let (lab, gh, env) = ci_lab(&json!([]));
    set(
        &gh,
        "dispatch",
        json!({"plan":[{"mode":"accept","listed":false,"head_sha":COMMIT}]}),
    );
    let (mut round, _) = dispatch_round(&lab, &env, &sha(WORKFLOW));
    round.work();
    assert_eq!(round.outcome("step"), Some(Outcome::Uncertain));
    assert!(!round.r.held.get("step").unwrap().releasable);
    // After the lease, with an adapter that knows only the journal: no run listed.
    round.past_leases();
    let fresh = Counted::new(Arc::new(Github::new(Kind::Dispatch, env.clone())));
    round.replace_adapter("ci.dispatch", fresh.clone());
    round.reconcile();
    let held = round.r.held.get("step").unwrap().clone();
    assert!(held.releasable, "{held:?}");
    let Some(Reading::Absent { evidence, .. }) = &held.last_read else {
        return assert!(held.last_read.is_some(), "{held:?}");
    };
    let claim = round.step("step").claim.clone().unwrap();
    let reading = lab.evidence_json(evidence);
    assert_eq!(
        reading
            .pointer("/unlisted/0/correlation")
            .and_then(Value::as_str),
        Some(h::correlation(&claim).as_str()),
        "{reading}"
    );
    // The run appears: the dispatch is applied, and nothing was dispatched again.
    let mut s = gh.state();
    *s.pointer_mut("/runs/0/hidden").unwrap() = json!(false);
    gh.set_state(&s);
    round.reconcile();
    assert_eq!(round.outcome("step"), Some(Outcome::Applied));
    assert_eq!(gh.dispatches().len(), 1);
    assert_eq!(fresh.sends(), 0);
}

/// The old grounds for "no run listed" were this adapter's memory of the dispatches it handed
/// over and had not read since; the new ones are what the host says of the reading: right after
/// the send, or within a held claim's lease, an unlisted run is no reading; afterwards it is named
/// in the table. They differ for a dispatch handed over by a controller that stopped before
/// recording anything: the journal shows the claim and no hand-over, and the old reading at
/// reconciliation left that dispatch out of the table. Reconciliation now names it as an attempt
/// whose run may still appear, here and for a restarted controller's new adapter.
#[test]
fn a_dispatch_sent_by_a_controller_that_stopped_before_recording_it_is_named_at_reconciliation() {
    // The request is dropped on its way: nothing is written and no run is listed.
    let mut t = hosted(&json!([{"mode":"drop"}]), &json!([]));
    let claim = t.round.claim("step").unwrap();
    let r = t.round.r.clone();
    let params = host::source("hosted.release", "atlas");
    let delivery = super::targets::Moment {
        purpose: super::targets::Purpose::Delivery,
        now_ms: claim.claimed_at_ms,
        lease_until_ms: claim.lease_until_ms,
    };
    // The stopped controller's delivery: its reading, preparation and send, nothing recorded.
    let env = binding(&t.lab, &t.gh);
    let stopped = Github::new(Kind::Hosted, env.clone());
    let proof = match stopped.observe(&r, &params, &claim, &delivery).unwrap() {
        Readback::Before { proof, .. } => Some(proof),
        _ => None,
    }
    .unwrap();
    stopped
        .prepare(&r, &params, &claim, &proof, &mut [])
        .unwrap();
    assert!(matches!(
        stopped.send(&r, &params, &claim, &mut []).unwrap(),
        Sent::Unknown
    ));
    assert_eq!(t.gh.dispatches().len(), 1);
    assert!(t.round.step("step").observed.is_none());
    // Reconciliation after the lease, by a new adapter that knows only the journal.
    let fresh = Counted::new(Arc::new(Github::new(Kind::Hosted, env)));
    t.round.replace_adapter("hosted.release", fresh.clone());
    t.round.past_leases();
    t.round.reconcile();
    // The journal shows no hand-over, so the claim is not a held row; its reading is on record.
    let seen = t.round.step("step").observed.clone().unwrap();
    assert_eq!(seen.outcome, Outcome::Uncertain);
    let evidence = match &seen.reading {
        Some(Reading::Present { evidence, .. }) => Some(evidence),
        _ => None,
    }
    .unwrap();
    let unlisted = t
        .lab
        .evidence_json(evidence)
        .get("unlisted")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        unlisted.pointer("/0/correlation").and_then(Value::as_str),
        Some(h::correlation(&claim).as_str()),
        "{unlisted}"
    );
    assert_eq!((fresh.sends(), t.gh.dispatches().len()), (0, 1));
}

#[test]
fn contradictory_or_extra_assets_and_incomplete_publication_forbid_dispatch() {
    let mut t = hosted(&json!([{"mode":"accept","write_limit":1}]), &json!([]));
    t.round.work();
    t.round.past_leases();
    let partial = t.gh.state();
    for problem in [
        "size",
        "digest",
        "state",
        "extra",
        "footer",
        "published",
        "body",
        "title",
        "bound-id",
    ] {
        let mut s = partial.clone();
        let asset = s.pointer_mut("/releases/0/assets/0").unwrap();
        match problem {
            "size" => asset["size"] = json!(999),
            "digest" => asset["digest"] = json!(format!("sha256:{}", "0".repeat(64))),
            "state" => asset["state"] = json!("starter"),
            "extra" => s
                .pointer_mut("/releases/0/assets")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(json!({"id":800,"name":"extra","size":0,"content_b64":""})),
            "body" => {
                *s.pointer_mut("/releases/0/body").unwrap() = json!(format!(
                    "Changed notes\n\nInventory: sha256:{}",
                    t.inventory
                ));
            }
            "title" => *s.pointer_mut("/releases/0/name").unwrap() = json!("different title"),
            "bound-id" => *s.pointer_mut("/releases/0/id").unwrap() = json!(9999),
            "footer" => {
                s.pointer_mut("/releases/0").unwrap()["body"] =
                    json!(format!("Inventory: sha256:{}\n", t.inventory));
            }
            _ => s.pointer_mut("/releases/0").unwrap()["draft"] = json!(false),
        }
        t.gh.set_state(&s);
        t.round.reconcile();
        assert!(!t.round.r.held.get("step").unwrap().releasable, "{problem}");
        assert!(!read(&rows(&t), "other").is_empty(), "{problem}");
        assert_eq!(t.gh.dispatches().len(), 1);
    }
}

#[test]
fn a_hosted_dispatch_cannot_outlive_its_answer_or_its_sealed_expiry() {
    let mut crossing = hosted(&json!([]), &json!([]));
    crossing.round.now = 1_798_675_200_000 - 1;
    crossing.round.reading_ms = 1;
    crossing.round.work();
    assert_eq!(
        (crossing.adapter.sends(), crossing.gh.dispatches().len()),
        (0, 0)
    );
    let mut t = hosted(&json!([]), &json!([]));
    t.round
        .answer_until(&["step"], true, Some(t.round.now + 300_000));
    t.round.work();
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (0, 0));
    let mut t = hosted(&json!([]), &json!([]));
    t.round.now = 1_798_675_200_000; // 2026-12-31T00:00:00Z, exactly the hard cap.
    t.round.work();
    assert_eq!((t.adapter.sends(), t.gh.dispatches().len()), (0, 0));
}

#[test]
#[expect(
    clippy::indexing_slicing,
    reason = "J-TEST: assertions index fixed test slice positions after checking length"
)]
fn a_rehearsal_can_use_the_checked_main_commit_without_a_temporary_branch() {
    for reference in ["main", "refs/heads/main"] {
        let (lab, gh, env) = ci_lab(&json!([]));
        let mut state = gh.state();
        *state.pointer_mut("/dispatch/plan").unwrap() =
            json!([{"mode":"accept","head_sha":COMMIT}]);
        gh.set_state(&state);
        let (mut round, _) = dispatch_configured(&lab, &env, &sha(WORKFLOW), |r| {
            r.reference = reference.into();
        });
        round.work();
        assert_eq!(round.outcome("step"), Some(Outcome::Applied));
        let dispatches = gh.dispatches();
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0]["ref"], "main");
        assert_eq!(dispatches[0]["inputs"]["mode"], "rehearse");
        assert_eq!(dispatches[0]["inputs"]["commit"], COMMIT);
    }
}

#[test]
fn release_rehearsals_refuse_publication_inputs_or_a_tag() {
    for invalid in [
        "tag",
        "branch",
        "empty",
        "publish",
        "bundle",
        "inventory_digest",
    ] {
        let (lab, gh, env) = ci_lab(&json!([]));
        let (mut round, adapter) =
            dispatch_configured(&lab, &env, &sha(WORKFLOW), |r| match invalid {
                "tag" => r.reference = "refs/tags/v1.4.0".into(),
                "branch" => r.reference = "refs/heads/main-preview".into(),
                "empty" => r.reference = "refs/heads/ci/all/".into(),
                "publish" => {
                    r.inputs.insert("mode".into(), "publish".into());
                }
                key => {
                    r.inputs.insert(key.into(), String::new());
                }
            });
        round.work();
        assert_eq!(
            (adapter.sends(), gh.dispatches().len()),
            (0, 0),
            "{invalid}"
        );
    }
}
