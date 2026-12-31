//! A workspace for a release round's tests: a work whose promoted release plan binds a release
//! description at `description.json`, observing one source checkout, and the decision that judges
//! the files a round may send. The decision is made when the test says, through the work's own
//! records, as `released_work` in the recorder's tests makes it.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "J-TEST: a fixture workspace in a temporary directory; every step is an assertion"
)]
use crate::{
    RepositoryRoot,
    lifecycle::{
        Work, journal, plan, prepare_checkouts,
        store::{Bodies, Store, bind},
    },
};
use critx_protocol::{self as protocol, Decision, Plan, Record, State, Status};
use critx_wire::{Bytes, Key, RecordRef, canonical_json_bytes};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

use crate::agents;
#[path = "../../../../tests/support/admitted_role.rs"]
mod admitted_role;

/// Keep the command's rendered sheet and the answer it would append, so a test can run another
/// journal transition in between.
pub(crate) async fn shown_answer(
    ports: &super::Ports<'_, impl super::RoundJournal, impl super::Binding>,
    round: &str,
    step: &str,
    allow: bool,
    at: u64,
) -> super::Result<(super::RoundCapture, super::Sheet, String, String)> {
    let v = super::seen(ports, round).await?;
    let mut request = super::AnswerRequest {
        round: round.into(),
        effects: vec![format!("{step}@{}", super::sheet_ref(&v.sheet, &v.r)?)],
        allow: Some(allow),
        ..Default::default()
    };
    request.channel = super::Channel::Terminal {
        line: request.command(),
    };
    let cx = super::Context {
        v: &v,
        now_ms: at,
        channel: request.channel.clone(),
    };
    let picked = super::selection(&request, &cx)?;
    let answer = super::record(
        &request,
        &cx,
        super::Answered {
            rows: &picked.rows,
            clause: &picked.clause,
            allow,
            id: &format!("fixture-{step}-{at}"),
        },
        at,
    )?;
    let text = super::render(&cx)?;
    Ok((v.r, v.sheet, answer, text))
}

/// Publish a work decision after the recorder has finished preparing the answer, immediately
/// before it enters the PostgreSQL writer. All journal operations use the enrolled recorder.
pub(crate) struct BeforeAppend<'a, F>(pub &'a super::Recorder, pub F);
impl<F: Fn()> super::FrozenInputs for BeforeAppend<'_, F> {
    async fn frozen(
        &self,
        r: &super::RoundCapture,
        b: &Bytes,
    ) -> super::Result<Vec<u8>, super::JournalError> {
        super::FrozenInputs::frozen(self.0, r, b).await
    }
}
impl<F: Fn()> super::RoundJournal for BeforeAppend<'_, F> {
    async fn capture(
        &self,
        round: &str,
    ) -> super::Result<super::RoundCapture, super::JournalError> {
        self.0.capture(round).await
    }
    async fn capture_at(
        &self,
        round: &str,
        sequence: u64,
    ) -> super::Result<super::RoundCapture, super::JournalError> {
        Ok(self.0.capture_at(round, sequence).await?)
    }
    async fn lookup(
        &self,
        round: &str,
        id: &str,
        digest: &super::Digest,
    ) -> super::Result<super::AnswerLookup, super::JournalError> {
        self.0.lookup(round, id, digest).await
    }
    async fn append<G>(
        &self,
        round: &str,
        head: &super::Digest,
        sheet: super::Sheet,
        text: String,
        guard: impl FnOnce(&super::RoundCapture) -> super::Result<G, super::Refusal>,
    ) -> super::Result<super::RoundCapture, super::JournalError> {
        (self.1)();
        self.0.append(round, head, sheet, text, guard).await
    }
}
/// The work of the fixture workspace.
pub(crate) const WORK: &str = "product";

/// A workspace with a promoted release plan.
#[derive(Debug)]
pub(crate) struct Workspace {
    pub root: RepositoryRoot,
    /// The source checkout the plan observed, a work tree with one commit.
    pub source: std::path::PathBuf,
    pub commit: String,
    /// How many decisions were made.
    decisions: std::cell::Cell<u64>,
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::lifecycle::owner::tests::git_env::run(|g| {
        g.current_dir(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
    });
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Workspace {
    /// Exercise the enrolled dashboard attachment, including selection of the bound file store.
    pub(crate) fn dashboard(&self, round: &str) -> critx_dash::SnapshotPage {
        use critx_dash::{Observe, Page, RunId, Viewer};
        let root = &self.root;
        let viewer =
            Viewer::new(
                |id: Option<&RunId>| {
                    Ok(tokio::task::block_in_place(|| {
                        crate::lifecycle::application::current(root, id)
                    })
                    .unwrap())
                },
                64,
            );
        viewer
            .snapshot(Some(&RunId(round.into())), Page::default())
            .unwrap()
    }

    pub(crate) fn dashboard_during_command(&self, round: &str) -> critx_dash::SnapshotPage {
        let _command = Store::open(&self.root, WORK, false).unwrap();
        self.dashboard(round)
    }

    pub(crate) fn observe(&self) -> impl Sized + '_ {
        Store::observe(&self.root, WORK).unwrap().unwrap()
    }

    /// A workspace in `dir` whose work's promoted plan binds `description` and observes the
    /// source `source` at its one commit, which holds `files`.
    pub(crate) fn promoted(
        dir: &Path,
        source: &str,
        description: &[u8],
        files: &[(&str, &str)],
    ) -> Self {
        let checkout = dir.join(source);
        std::fs::create_dir_all(&checkout).unwrap();
        for (path, text) in files {
            let path = checkout.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::write(
            checkout.join("critx-guidelines.lock"),
            include_bytes!(concat!(env!("OUT_DIR"), "/critx-guidelines.lock")),
        )
        .unwrap();
        let families = br#"{"provider/m0":"fixture"}"#;
        std::fs::create_dir_all(checkout.join(".critx")).unwrap();
        std::fs::write(
            checkout.join(".critx/workflow.json"),
            br#"{"family_map":"families.json"}"#,
        )
        .unwrap();
        std::fs::write(checkout.join("families.json"), families).unwrap();
        git(&checkout, &["init", "-q", "--template=", "-b", "main"]);
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-qm", "Pin inputs"]);
        git(
            &checkout,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        let commit = crate::lifecycle::git::head(&checkout).unwrap();
        std::fs::write(
            dir.join("critx-guidelines.lock"),
            include_bytes!(concat!(env!("OUT_DIR"), "/critx-guidelines.lock")),
        )
        .unwrap();
        std::fs::write(dir.join("chapter.md"), "chapter").unwrap();
        std::fs::write(dir.join("description.json"), description).unwrap();
        let mut plan: Value = serde_json::from_slice(include_bytes!(
            "../../../../tests/fixtures/lifecycle/release.json"
        ))
        .unwrap();
        plan["description"] = json!("description.json");
        plan["observed_commits"] = json!({ source: &commit });
        plan["cells"] = json!([]);
        let family_key = Key::parse(&format!("{source}/families.json")).unwrap();
        plan["routes"][0]["reviewer"] = json!({"provider":"provider","model":"m0","family":"fixture","family_map":Bytes::of(family_key,families)});
        std::fs::write(
            dir.join("source.json"),
            canonical_json_bytes(&plan).unwrap(),
        )
        .unwrap();
        let root = RepositoryRoot::open_absolute(dir).unwrap();
        let release = |s: &str| Work {
            profile: Some("release".into()),
            source: Some(s.into()),
            ..Default::default()
        };
        prepare_checkouts(&root, release("source.json"), None, None).unwrap();
        plan::promote(&root, &release(WORK), None).unwrap();
        Self {
            root,
            source: checkout,
            commit,
            decisions: std::cell::Cell::new(0),
        }
    }
    /// Dispatch through the lifecycle with a pinned stand-in that emits one answer, not a model.
    pub(crate) fn critic(&self, private: &Path) -> RecordRef {
        use std::os::unix::fs::PermissionsExt as _;
        let mut host = admitted_role::Host::new(private, WORK).unwrap();
        let (dispatch, policy) = host.admit("critic").unwrap();
        let reply = json!({"verdict":"approve","findings":[]});
        let event = json!({"type":"message_end","message":{"role":"assistant","provider":"provider","model":"m0","stopReason":"stop","content":[{"type":"text","text":reply.to_string()}]}});
        let program = private.join("critic-standin");
        let body = format!("#!/bin/sh\nprintf '%s\\n' '{event}'\n");
        std::fs::write(&program, &body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let launcher = private.join("launcher.json");
        std::fs::write(
            &launcher,
            json!({"executable":program,"sha256":critx_wire::sha256_hex(body.as_bytes())})
                .to_string(),
        )
        .unwrap();
        let critic = crate::lifecycle::NativeCritic {
            dispatch: &dispatch,
            policy: &policy,
            governance: &host.gov,
            journal: &host.journal,
            launcher_config: &launcher,
        };
        let result = crate::lifecycle::NativeCritic::release(&self.root, WORK, Some(&critic));
        assert_eq!(result["result"]["critic"]["attached"], false, "{result}");
        serde_json::from_value(result["result"]["dispatch_basis"].clone()).unwrap()
    }
    pub(crate) fn correct(&self, job: &str, page: &[u8]) -> (String, RecordRef, RecordRef) {
        let dir = self.root.canonical_path();
        let (old, mut bodies) = crate::lifecycle::owner::judged_delivery(
            &self.root,
            WORK,
            &self.root,
            &dir.join("out"),
        )
        .unwrap();
        let files = old
            .inventory
            .iter()
            .map(|b| {
                let mut body = bodies.remove(&b.key).unwrap();
                match b.key.as_str() {
                    "site/index.html" => body = page.to_vec(),
                    "steps/post-tag/checks.json" => {
                        let mut check: Value = serde_json::from_slice(&body).unwrap();
                        check["jobs"] = json!([job]);
                        body = canonical_json_bytes(&check).unwrap();
                    }
                    _ => (),
                }
                (b.key.to_string(), body)
            })
            .collect::<Vec<_>>();
        std::fs::write(self.source.join("site/index.html"), page).unwrap();
        git(&self.source, &["commit", "-qam", "Correct guide"]);
        let commit = git(&self.source, &["rev-parse", "HEAD"]);
        let pins = json!({"atlas":commit});
        let source = dir.join("source.json");
        let mut plan: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
        plan["observed_commits"] = pins.clone();
        std::fs::write(source, plan.to_string()).unwrap();
        let release = |s: &str| Work {
            profile: Some("release".into()),
            source: Some(s.into()),
            ..Default::default()
        };
        prepare_checkouts(&self.root, release("source.json"), None, None).unwrap();
        plan::promote(&self.root, &release(WORK), None).unwrap();
        (pins.to_string(), old.decision, self.decide(&files))
    }
    /// The owner's fulfilled decision on the current plan, judging exactly `files` (key, bytes):
    /// the candidate inventory every file that may leave is checked against.
    pub(crate) fn decide(&self, files: &[(String, Vec<u8>)]) -> RecordRef {
        self.decisions.set(self.decisions.get() + 1);
        let id = format!("release-decision-{}", self.decisions.get());
        self.decide_named(files, &id)
    }
    pub(crate) fn decide_named(&self, files: &[(String, Vec<u8>)], id: &str) -> RecordRef {
        let id = id.to_owned();
        let work = Store::open(&self.root, WORK, false).unwrap();
        let (key, plan) = work.latest_plan().unwrap();
        let w = &work;
        let k = &key;
        let mut inventory: Vec<Bytes> = files
            .iter()
            .map(|(key, body)| Bytes::of(Key::parse(key).unwrap(), body))
            .collect();
        inventory.sort_by(|a, b| a.key.cmp(&b.key));
        let candidate =
            critx_wire::inventory_bytes(&inventory, &critx_wire::Limits::default()).unwrap();
        let mut del = Bodies::from([
            (Key::parse("chapter.md").unwrap(), b"chapter".to_vec()),
            (Key::parse("candidate.json").unwrap(), candidate),
            (
                Key::parse("argument.json").unwrap(),
                br#"{"format":"critx.assurance-case/2"}"#.to_vec(),
            ),
            (k.clone(), w.read(k).unwrap()),
        ]);
        for (key, body) in files {
            del.insert(Key::parse(key).unwrap(), body.clone());
        }
        let snapshot = w.view(&del).unwrap();
        del.insert(snapshot.key.clone(), w.read(&snapshot.key).unwrap());
        let pending = Decision {
            work_id: w.work.clone(),
            id: id.clone(),
            revision: std::num::NonZeroU64::MIN,
            plan: w.saved(k, Plan::FORMAT).unwrap(),
            snapshot,
            results: BTreeMap::from([(
                "AC-1".into(),
                protocol::CriterionResult {
                    status: Status::Pending,
                    support: vec![],
                    reason: None,
                },
            )]),
            state: State::AwaitingAcceptance,
            reason: "only the owner's judgement remains".into(),
            predecessor: None,
            owner_input: None,
            observed_commits: plan.observed_commits,
        };
        let b1 = protocol::encode(&Record::Decision(Box::new(pending.clone()))).unwrap();
        let k1 = w.stage("decision", &id, 1).unwrap();
        w.write(&k1, &b1, false).unwrap();
        let r1 = bind(k1, &b1, Decision::FORMAT);
        journal::record(w, &r1, &[], None).unwrap();
        let input = format!("fixture owner acceptance {id}");
        let blob = w.blob(input.as_bytes()).unwrap();
        let mut fulfilled = pending;
        fulfilled.results.get_mut("AC-1").unwrap().status = Status::AcceptedByOwner;
        fulfilled.state = State::Fulfilled;
        fulfilled.revision = std::num::NonZeroU64::new(2).unwrap();
        fulfilled.predecessor = Some(r1);
        fulfilled.owner_input = Some(Bytes::of(blob, input.as_bytes()));
        let b = protocol::encode(&Record::Decision(Box::new(fulfilled))).unwrap();
        let key = w.stage("decision", &id, 2).unwrap();
        w.write(&key, &b, false).unwrap();
        let r = bind(key, &b, Decision::FORMAT);
        journal::record(w, &r, &[], None).unwrap();
        r
    }
}
