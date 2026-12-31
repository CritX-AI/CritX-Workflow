//! The package and site adapters in a durable round on a private PostgreSQL ledger. Each case
//! asserts the journal's outcome, the requests counted by the stand-in service itself, and what
//! the destination holds.
#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: fixture setup, journal readbacks and destination readbacks are asserted in an isolated test database"
)]

use super::*;
use crate::native::release::{
    OperatorOptions, ReleaseHost,
    targets::{
        Adapter,
        cargo_adapter::{
            self, observation,
            standins::{self, Crates, Service},
            upload_inputs,
        },
        cloudflare_adapter::{
            self, access_inputs, content, rollback_inputs, state, tests as site, version,
        },
    },
};
use critx_state::release::SheetRow;
use critx_wire::RecordRef;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Mutex, time::Duration};

const LEASE_MS: u64 = 5_000;
/// What the site shows as active: content identities with percentages, and the version.
type Active = (Vec<(String, u32)>, String);
/// A site member's precondition, intended state and sealed inputs.
type SiteMember = (Option<Digest>, Digest, Vec<(Bytes, File)>);
const UPLOADS: &str = "/api/v1/crates/new";

fn bytes(key: &str, data: &[u8]) -> Bytes {
    Bytes::of(Key::parse(key).unwrap(), data)
}
fn reference(b: &Bytes, format: &str) -> RecordRef {
    RecordRef {
        key: b.key.clone(),
        sha256: b.sha256.clone(),
        byte_len: b.byte_len,
        format: format.into(),
    }
}
fn utc(ms: u64) -> String {
    let text = critx_wire::format_utc_millis(i128::from(ms)).unwrap();
    let (seconds, fraction) = text.trim_end_matches('Z').split_once('.').unwrap();
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{seconds}Z")
    } else {
        format!("{seconds}.{fraction}Z")
    }
}
async fn past(end: u64) {
    tokio::time::sleep(Duration::from_millis(end.saturating_sub(clock()) + 1)).await;
}

/// The private ledger's fixture: the crates, both stand-ins, the adapters' bindings, and what
/// was active on the site when each site round started.
#[derive(Debug)]
struct Lab {
    root: PathBuf,
    /// A staging directory with no Cargo configuration above it, removed with the handle.
    _staging: tempfile::TempDir,
    registry: Service,
    site: Service,
    cargo: cargo_adapter::Binding,
    site_binding: cloudflare_adapter::Binding,
    prior: Mutex<BTreeMap<String, Active>>,
}
impl Lab {
    fn options(&self) -> OperatorOptions {
        OperatorOptions {
            root: self.root.join("state"),
            credential_file: std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE")
                .unwrap()
                .into(),
        }
    }
    fn installed(self: &Arc<Self>) -> Installed {
        let mut a = NativeActivities::default();
        cargo_adapter::register(&mut a, self.cargo.clone()).unwrap();
        cloudflare_adapter::register(&mut a, self.site_binding.clone()).unwrap();
        let local = Arc::new(Local(self.root.join("git")));
        for k in ["history.project", "history.scan", "ci.observe", "git.tag"] {
            a.register(k, local.clone()).unwrap();
        }
        let mut i = Installed::new(a, Some(self.clone()), Some(self.clone()));
        i.lease_ms = LEASE_MS;
        i
    }
    /// What the site shows as active now, through its API: the version by its identifier, as a
    /// state names a version no send of the round created.
    fn active(&self) -> Active {
        let api = "/client/v4/accounts/acct/workers/scripts/guide";
        let (_, body) = self
            .site
            .http("GET", &format!("{api}/deployments"), b"")
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v
            .pointer("/result/deployments/0/versions/0/version_id")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        (vec![(version(&id), 100)], id)
    }
    /// The sealed site files of a release version.
    fn site_files(&self, release: &str) -> Result<Vec<(Bytes, File)>> {
        let dir = self.root.join(format!("site-{release}"));
        [
            // In key order, as an owner's answer lists sealed entries.
            ("site/_headers", "/\n  X-Frame-Options: DENY\n".into()),
            ("site/_redirects", "/old /guide/ 301\n".into()),
            (
                "site/guide/index.html",
                format!("<p>Chapter one of {release}</p>\n"),
            ),
            ("site/index.html", format!("<h1>Guide {release}</h1>\n")),
        ]
        .into_iter()
        .map(|(key, body)| {
            let path = dir.join(key);
            fs::create_dir_all(path.parent().ok_or("no directory")?).map_err(err)?;
            fs::write(&path, &body).map_err(err)?;
            Ok((bytes(key, body.as_bytes()), File::open(&path).map_err(err)?))
        })
        .collect()
    }
    fn site_member(&self, r: &RoundCapture, id: &str) -> Result<SiteMember> {
        let (prior, prior_id) = self
            .prior
            .lock()
            .unwrap()
            .get(&r.membership.round)
            .cloned()
            .ok_or("no recorded prior version")?;
        let files = self.site_files(&r.membership.version)?;
        let refs: Vec<Bytes> = files.iter().map(|(b, _)| b.clone()).collect();
        let new = vec![(content(&refs)?, 100)];
        let (closed, open) = (
            &self.site_binding.access.closed,
            &self.site_binding.access.open,
        );
        let records = self.root.join("records");
        Ok(match id {
            "deploy" => (Some(state(&prior, closed)), state(&new, closed), files),
            "open" => (
                Some(state(&new, closed)),
                state(&new, open),
                access_inputs(&records, open)?,
            ),
            "close" => (
                Some(state(&new, open)),
                state(&new, closed),
                access_inputs(&records, closed)?,
            ),
            "rollback" => (
                Some(state(&new, closed)),
                state(&prior, closed),
                rollback_inputs(&records, &prior_id)?,
            ),
            _ => return Err(format!("no site step {id}")),
        })
    }
    async fn record(&self, train: &TrainHost, round: &str, steps: &[&str], allow: bool) {
        let r = train.status(round).await.unwrap();
        let entry = bytes("payload", r.membership.version.as_bytes());
        let rows: BTreeMap<String, SheetRow> = r
            .membership
            .steps
            .iter()
            .filter(|(id, _)| r.write_row(id).is_some_and(|row| row.settlement.is_none()))
            .filter_map(|(id, m)| {
                let target = m.target.clone()?;
                // An unsealed write stays on the sheet but supplies no entries to answer.
                let entries = self.recheck(&r, id).map_or_else(
                    |_unsealed| Vec::new(),
                    |row| row.sealed.into_iter().map(|(b, _)| b).collect(),
                );
                Some((
                    id.clone(),
                    SheetRow {
                        target,
                        entries,
                        held: r.held.get(id).cloned(),
                    },
                ))
            })
            .collect();
        let mut steps = steps.to_vec();
        steps.sort_unstable();
        let members: Vec<Value> = steps
            .iter()
            .map(|id| json!({"step": id, "entries": rows.get(*id).unwrap().entries}))
            .collect();
        let sheet = Sheet {
            round: round.into(),
            head: r.head.clone(),
            number: r.sheet.as_ref().map_or(1, |(n, _)| n + 1),
            decision: reference(
                &bytes("decision", r.head.as_str().as_bytes()),
                "critx.decision/1",
            ),
            rows,
        };
        tokio::time::sleep(Duration::from_millis(3)).await;
        let answered = clock();
        let text = json!({"format":"critx.release-authorization/2","id":format!("answer-{}-{answered}", r.sequence),"work_id":"lab","revision":1,"round":round,
            "description":reference(&r.membership.description,"critx.release-description/1"),"environment":{"kind":"lab","binding":r.membership.bindings},
            "sheet":{"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")},"members":members,
            "authority":"local-owner","instruction":"synthetic local fixture","corrections":"none","channel":"terminal","answered_at":utc(answered),"answer":if allow{"allow"}else{"deny"},
            "decision":sheet.decision,"candidate":reference(&entry,"critx.inventory/1"),"argument":reference(&entry,"critx.assurance-case/2")}).to_string();
        train
            .record_answer(round, &r.head, sheet, text)
            .await
            .unwrap();
    }
}
impl Resolver for Lab {
    fn prepare(
        &self,
        r: &RoundCapture,
        _: &ReleaseDescription,
        pins: &[u8],
    ) -> Result<Prepared, PreparationError> {
        Ok(Prepared {
            reference: r.revision.pins.clone(),
            body: pins.to_vec(),
        })
    }
    fn recheck(&self, r: &RoundCapture, id: &str) -> Result<PreparedMember> {
        let m = r.membership.steps.get(id).ok_or("unknown step")?;
        let target = m.target.clone();
        let (before, after, sealed) = match m.kind.as_str() {
            "lock.resolve" | "history.project" | "history.scan" | "ci.observe" => {
                (None, Digest::from_bytes(id.as_bytes()), Vec::new())
            }
            "git.tag" => {
                let path = self.root.join("tag-record");
                fs::write(&path, b"v0.1.0").map_err(err)?;
                (
                    None,
                    Digest::from_bytes(b"tag"),
                    vec![(bytes("tag", b"v0.1.0"), File::open(path).map_err(err)?)],
                )
            }
            "crate.upload" => {
                let coordinate = &target.as_ref().ok_or("no destination")?.coordinate;
                let (name, release) = coordinate.split_once('/').ok_or("no version")?;
                let (sealed, after) = upload_inputs(r, &self.cargo.staging, name, release)?;
                (None, after, sealed)
            }
            "worker.deploy" | "access.set" => self.site_member(r, id)?,
            other => return Err(format!("no fixture for {other}")),
        };
        Ok(PreparedMember {
            target,
            before,
            after,
            request: None,
            sealed,
        })
    }
    fn reviewed_correction(&self, _: &RoundCapture, _: &Bytes, _: &Bytes) -> Result<(), Refusal> {
        Err(Refusal::unreviewed("no correction in these rounds"))
    }
    fn verify(&self, _: &RoundCapture, _: &ReleaseDescription) -> Result<BTreeMap<String, Bytes>> {
        Err("not verified in these rounds".into())
    }
}
impl Authority for Lab {
    fn critic(&self, r: &RoundCapture, _: &Bytes, _: &[u8]) -> Result<Bytes, PreparationError> {
        Ok(bytes("critic", r.head.as_str().as_bytes()))
    }
    fn check(&self, _: &RoundCapture, _: &Coverage, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// Local substitutes for the source steps a crate upload follows: reads of the projected history,
/// the scan and the checks, and a tag written to a local file.
#[derive(Debug)]
struct Local(PathBuf);
impl Adapter for Local {
    fn identity(&self) -> Digest {
        Digest::from_bytes(b"local source steps")
    }
    fn observe(&self, _: &RoundCapture, _: &Parameters, c: &Claim, _: &Moment) -> Result<Readback> {
        let mut o = observation(c, Outcome::Read);
        o.evidence.push(bytes("read", b"local read"));
        let Some(t) = &c.intent.target else {
            return Ok(Readback::Observed(o));
        };
        match fs::read(self.0.join(t.coordinate.replace('/', "_"))) {
            Ok(body) => {
                o.outcome = Outcome::Applied;
                o.state = Some(c.intent.after.clone());
                o.correlation = String::from_utf8_lossy(&body).into_owned();
                o.evidence = vec![bytes("tag", &body)];
                Ok(Readback::Observed(o))
            }
            Err(_) => Ok(Readback::Before {
                state: None,
                proof: bytes("absent", b"no tag"),
                withheld: None,
            }),
        }
    }
    fn send(&self, _: &RoundCapture, _: &Parameters, c: &Claim, _: &mut [File]) -> Result<Sent> {
        let t = c.intent.target.as_ref().ok_or("no target")?;
        fs::create_dir_all(&self.0).map_err(err)?;
        fs::write(
            self.0.join(t.coordinate.replace('/', "_")),
            c.intent.effect.as_str(),
        )
        .map_err(err)?;
        Ok(Sent::Accepted {
            correlation: c.intent.effect.to_string(),
        })
    }
}

async fn setup(root: PathBuf) -> Arc<Lab> {
    let crates = Crates::new(&root).unwrap();
    let registry = Service::start("registry.py", &root.join("registry"), &[]).unwrap();
    let site_service = Service::start("site.py", &root.join("site"), &[]).unwrap();
    let staging = standins::clean_staging().unwrap();
    let cargo = standins::binding(staging.path(), &crates, &registry.url()).unwrap();
    let site_binding = site::binding(&root, &site_service).unwrap();
    site::prior(&site_service).unwrap();
    let lab = Arc::new(Lab {
        root,
        _staging: staging,
        registry,
        site: site_service,
        cargo,
        site_binding,
        prior: Mutex::default(),
    });
    ReleaseHost::bootstrap(
        lab.options(),
        lab.root.join("local-target"),
        clock() + 2 * 86_400_000,
    )
    .await
    .unwrap();
    let bindings = lab.root.join("state/bindings-lab.json");
    fs::write(&bindings, br#"{"environment":"lab","targets":{"git":"lab-git","registry":"lab-registry","site":"lab-site"},"authorities":{"owner":"local-owner"}}"#).unwrap();
    fs::set_permissions(bindings, fs::Permissions::from_mode(0o600)).unwrap();
    lab
}
async fn begin(train: &TrainHost, round: &str, description: &Value) -> RoundCapture {
    let pins = json!({"chain": "1".repeat(40)}).to_string();
    let r = train
        .start(
            round,
            description.to_string().as_bytes(),
            pins.as_bytes(),
            "lab",
            None,
        )
        .await
        .unwrap();
    train.resume(&r).await.unwrap()
}
/// One delivery as the worker makes it: claim, then read, send on the precondition, read again.
async fn deliver(train: &TrainHost, round: &str, step: &str) -> Option<Claim> {
    let s = train.session(Permission::Manage).unwrap();
    let r = train.status(round).await.unwrap();
    let c = train.claim(&s, round, &r.head, step).await.unwrap()?;
    train
        .observe(&s, round, &r.head, &c, Some(&|| false))
        .await
        .unwrap();
    Some(c)
}
/// Reconciliation of an unresolved claim: it reads only after the lease has ended.
async fn reconcile(train: &TrainHost, round: &str, step: &str) {
    let s = train.session(Permission::Manage).unwrap();
    let r = train.status(round).await.unwrap();
    let c = r.steps.get(step).unwrap().claim.clone().unwrap();
    train.observe(&s, round, &r.head, &c, None).await.unwrap();
}
async fn outcome(train: &TrainHost, round: &str, step: &str) -> Outcome {
    let r = train.status(round).await.unwrap();
    r.steps
        .get(step)
        .unwrap()
        .observed
        .as_ref()
        .unwrap()
        .outcome
}

fn step(
    id: &str,
    kind: &str,
    selector: (&str, &str),
    needs: &[&str],
    destination: Option<&str>,
) -> Value {
    let mut s = json!({"id": id, "kind": kind, "needs": needs, "inputs": [], "outputs": [], "params": {selector.0: selector.1}});
    if let Some(d) = destination {
        let fields = s.as_object_mut().unwrap();
        fields.insert("destination".into(), json!(d));
        fields.insert("authority".into(), json!("owner"));
    }
    s
}
const CHAIN: [(&str, &str); 4] = [
    ("fork", "fork-dep"),
    ("core", "core-a"),
    ("mid", "mid-b"),
    ("cli", "cli-c"),
];
fn packages() -> Value {
    let mut units = serde_json::Map::new();
    let mut destinations = serde_json::Map::new();
    destinations.insert(
        "tag".into(),
        json!({"target":"git","coordinate":"refs/tags/v0.1.0","audience":"local"}),
    );
    let mut steps = vec![
        step("project", "history.project", ("source", "chain"), &[], None),
        step(
            "scan",
            "history.scan",
            ("source", "chain"),
            &["project"],
            None,
        ),
        step("checks", "ci.observe", ("source", "chain"), &[], None),
        step(
            "tag",
            "git.tag",
            ("source", "chain"),
            &["scan", "checks"],
            Some("tag"),
        ),
    ];
    let mut previous: Option<String> = None;
    for (unit, name) in CHAIN {
        units.insert(unit.into(), json!({"repo":"chain","kind":"manifest","path":format!("{unit}/Cargo.toml"),"uses":["uploaded"]}));
        destinations.insert(
            name.into(),
            json!({"target":"registry","coordinate":format!("{name}/0.1.0"),"audience":"local"}),
        );
        let needs: Vec<&str> = previous.iter().map(String::as_str).collect();
        steps.push(step(
            &format!("resolve-{unit}"),
            "lock.resolve",
            ("unit", unit),
            &needs,
            None,
        ));
        previous = Some(format!("resolve-{unit}"));
    }
    // Every lock and archive is sealed before the first upload; a consumer follows its provider.
    let mut provider = "resolve-cli".to_owned();
    for (unit, name) in CHAIN {
        let resolve = format!("resolve-{unit}");
        steps.push(step(
            &format!("upload-{unit}"),
            "crate.upload",
            ("unit", unit),
            &["tag", &resolve, &provider],
            Some(name),
        ));
        provider = format!("upload-{unit}");
    }
    let batch: Vec<String> = std::iter::once("tag".to_owned())
        .chain(CHAIN.iter().map(|(u, _)| format!("upload-{u}")))
        .collect();
    json!({"format":"critx.release-description/1","id":"chain","version":"0.1.0","sources":["chain"],"units":units,"checks":{},"correction_evidence":"exact_plan",
        "destinations":destinations,"authorities":{"owner":{"role":"publisher"}},"steps":steps,"batches":{"packages":{"steps":batch}},
        "validation":{"installable":{"needs":["upload-cli"],"destination":"cli-c","reader":"local","predicate":"installs"}}})
}
fn site_round(round: &str, release: &str, steps: &[(&str, &str, &[&str])]) -> Value {
    let mut destinations = serde_json::Map::new();
    let rows: Vec<Value> = steps
        .iter()
        .map(|(id, kind, needs)| {
            destinations.insert(
                (*id).into(),
                json!({"target":"site","coordinate":format!("{round}/{id}"),"audience":"local"}),
            );
            step(id, kind, ("unit", "guide"), needs, Some(id))
        })
        .collect();
    let ids: Vec<&str> = steps.iter().map(|(id, _, _)| *id).collect();
    json!({"format":"critx.release-description/1","id":round,"version":release,"sources":["chain"],
        "units":{"guide":{"repo":"chain","kind":"artifact","path":"site","uses":["delivered"]}},"checks":{},"correction_evidence":"exact_plan",
        "destinations":destinations,"authorities":{"owner":{"role":"publisher"}},"steps":rows,"batches":{"site":{"steps":ids}},
        "validation":{"served":{"needs":[ids.last().unwrap()],"destination":"deploy","reader":"local","predicate":"served"}}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and its URL file"]
async fn package_and_site_writes_settle_by_what_the_destination_shows() {
    let tmp = crate::native::release::private_tempdir().unwrap();
    let lab = setup(tmp.path().into()).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    Box::pin(uploads(&lab, train)).await;
    Box::pin(every_seal_first(&lab, train)).await;
    Box::pin(held_deployment(&lab, train)).await;
    Box::pin(not_releasable(&lab, train)).await;
    Box::pin(compensation(&lab, train)).await;
    host.shutdown().await.unwrap();
}

/// 429 against a lost reply after acceptance, and a lagging index.
async fn uploads(lab: &Lab, train: &TrainHost) {
    let id = "chain";
    begin(train, id, &packages()).await;
    for s in ["project", "scan", "checks"] {
        deliver(train, id, s).await.unwrap();
    }
    for (unit, _) in CHAIN {
        deliver(train, id, &format!("resolve-{unit}"))
            .await
            .unwrap();
        assert_eq!(
            outcome(train, id, &format!("resolve-{unit}")).await,
            Outcome::Read
        );
    }
    let rows = [
        "tag",
        "upload-fork",
        "upload-core",
        "upload-mid",
        "upload-cli",
    ];
    lab.record(train, id, &rows, true).await;
    deliver(train, id, "tag").await.unwrap();
    assert_eq!(outcome(train, id, "tag").await, Outcome::Applied);
    // The approved upstream archive is at the registry, as it is at the production one.
    let approved = fs::read(&lab.cargo.upstream.first().unwrap().archive.path).unwrap();
    let meta = json!({"name":"tiny-up","vers":"1.0.0","deps":[],"features":{}}).to_string();
    let planted = frame(meta.as_bytes(), &approved);
    assert_eq!(lab.registry.http("PUT", UPLOADS, &planted).unwrap().0, 200);
    let uploads = || lab.registry.count("PUT", UPLOADS);
    assert_eq!(uploads(), 1);

    Box::pin(rate_limited(lab, train, id)).await;
    Box::pin(lost_reply(lab, train, id)).await;
    Box::pin(lagging_index(lab, train, id)).await;
    Box::pin(returned_without_hand_over(lab, train, id)).await;
    assert_eq!(uploads(), 6);

    // Every lock and archive was sealed before the first upload was claimed.
    let s = train.session(Permission::Observe).unwrap();
    let history = s.state.store.round_history(id, s.access()).await.unwrap();
    let first_upload = history
        .iter()
        .find(|e| matches!(&e.entry, Entry::Intent { claim } if claim.intent.step.starts_with("upload-")))
        .unwrap()
        .sequence;
    let last_seal = history
        .iter()
        .filter(|e| matches!(&e.entry, Entry::Observation { observed } if observed.step.as_deref().is_some_and(|s| s.starts_with("resolve-"))))
        .map(|e| e.sequence)
        .max()
        .unwrap();
    assert!(last_seal < first_upload);
    // The registry ends with one version of each crate, holding the sealed bytes.
    for (_, name) in CHAIN {
        let (status, index) = lab
            .registry
            .http(
                "GET",
                &format!("/index/{}", cargo_adapter::index_path(name)),
                b"",
            )
            .unwrap();
        assert_eq!(
            (status, String::from_utf8_lossy(&index).lines().count()),
            (200, 1)
        );
        let (_, download) = lab
            .registry
            .http("GET", &format!("/api/v1/crates/{name}/0.1.0/download"), b"")
            .unwrap();
        let sealed = fs::read(
            lab.cargo
                .staging
                .join(format!("sealed/{name}/0.1.0/archive.crate")),
        )
        .unwrap();
        assert_eq!(download, sealed);
    }
    println!(
        "UPLOADS 429=not_applied_then_applied_after_wait sends=2 resent_bytes=identical lost_reply=uncertain_then_applied sends=1 reads_during_lease=0 registry_reports_lagging_version=unreadable,no_return,applied sends=1 returned_without_hand_over=correspondence sends=0 sealed_before_first_upload=true registry_versions=1_each"
    );
}

/// A 429 is the registry's refusal before admission: the same bytes go again after its wait,
/// once.
async fn rate_limited(lab: &Lab, train: &TrainHost, id: &str) {
    let uploads = || lab.registry.count("PUT", UPLOADS);
    lab.registry
        .control(
            "/_control/mode",
            &json!({"upload": "429-once", "retry_after": 2}),
        )
        .unwrap();
    deliver(train, id, "upload-fork").await.unwrap();
    assert_eq!(outcome(train, id, "upload-fork").await, Outcome::NotApplied);
    let wait = train
        .status(id)
        .await
        .unwrap()
        .steps
        .get("upload-fork")
        .unwrap()
        .wait_until_ms
        .unwrap();
    assert_eq!(uploads(), 2);
    assert!(
        deliver(train, id, "upload-fork").await.is_none(),
        "claimed before the registry's wait"
    );
    past(wait).await;
    let c = deliver(train, id, "upload-fork").await.unwrap();
    assert_eq!(
        (c.attempt, outcome(train, id, "upload-fork").await),
        (2, Outcome::Applied)
    );
    assert_eq!(uploads(), 3);
    // The refused and the resent upload are the same bytes: the sealed frame.
    let refused = fs::read(lab.root.join("registry/bodies/1")).unwrap();
    let resent = fs::read(lab.root.join("registry/bodies/2")).unwrap();
    let sealed = lab.cargo.staging.join("sealed/fork-dep/0.1.0");
    let expected = frame(
        &fs::read(sealed.join("publish.json")).unwrap(),
        &fs::read(sealed.join("archive.crate")).unwrap(),
    );
    assert_eq!((refused == resent, resent == expected), (true, true));
}

/// A reply lost after acceptance is held; while the lease is live nothing is read or sent; after
/// it the index and the download settle it as applied, with no second send.
async fn lost_reply(lab: &Lab, train: &TrainHost, id: &str) {
    let uploads = || lab.registry.count("PUT", UPLOADS);
    lab.registry
        .control("/_control/mode", &json!({"upload": "lose-reply-once"}))
        .unwrap();
    let c = deliver(train, id, "upload-core").await.unwrap();
    assert_eq!(outcome(train, id, "upload-core").await, Outcome::Uncertain);
    assert_eq!(uploads(), 4);
    // While the lease is live, reconciliation neither reads the registry nor sends.
    let reads = lab.registry.count("GET", "/");
    reconcile(train, id, "upload-core").await;
    assert_eq!(outcome(train, id, "upload-core").await, Outcome::Uncertain);
    assert_eq!((lab.registry.count("GET", "/"), uploads()), (reads, 4));
    past(c.lease_until_ms).await;
    reconcile(train, id, "upload-core").await;
    assert_eq!(outcome(train, id, "upload-core").await, Outcome::Applied);
    assert_eq!(uploads(), 4);
}

/// A lost reply while the index lags: the registry reports the version apart from its index, so
/// every reading after the send could not be read; the claim is held, never returned or sent
/// again, and settles from the download once the index serves it.
async fn lagging_index(lab: &Lab, train: &TrainHost, id: &str) {
    let uploads = || lab.registry.count("PUT", UPLOADS);
    lab.registry
        .control(
            "/_control/mode",
            &json!({"lag": true, "upload": "lose-reply-once"}),
        )
        .unwrap();
    let c = deliver(train, id, "upload-mid").await.unwrap();
    assert_eq!(outcome(train, id, "upload-mid").await, Outcome::Uncertain);
    assert_eq!(uploads(), 5);
    past(c.lease_until_ms).await;
    reconcile(train, id, "upload-mid").await;
    let r = train.status(id).await.unwrap();
    let held = r.held.get("upload-mid").unwrap();
    assert!(!held.releasable && held.unreadable_at_ms.is_some());
    assert_eq!(outcome(train, id, "upload-mid").await, Outcome::Uncertain);
    assert!(deliver(train, id, "upload-mid").await.is_none());
    assert_eq!(uploads(), 5);
    lab.registry
        .control("/_control/mode", &json!({"lag": false}))
        .unwrap();
    reconcile(train, id, "upload-mid").await;
    assert_eq!(outcome(train, id, "upload-mid").await, Outcome::Applied);
    assert_eq!(uploads(), 5);
}

/// A claim that was returned without its request ever being handed over: when another publisher
/// then uploads the sealed bytes, the version corresponds; it was not this round's upload.
async fn returned_without_hand_over(lab: &Lab, train: &TrainHost, id: &str) {
    let uploads = || lab.registry.count("PUT", UPLOADS);
    let s = train.session(Permission::Manage).unwrap();
    let r = train.status(id).await.unwrap();
    let c = train
        .claim(&s, id, &r.head, "upload-cli")
        .await
        .unwrap()
        .unwrap();
    past(c.lease_until_ms).await;
    reconcile(train, id, "upload-cli").await;
    assert_eq!(outcome(train, id, "upload-cli").await, Outcome::Returned);
    let sealed = lab.cargo.staging.join("sealed/cli-c/0.1.0");
    let other = frame(
        &fs::read(sealed.join("publish.json")).unwrap(),
        &fs::read(sealed.join("archive.crate")).unwrap(),
    );
    assert_eq!(lab.registry.http("PUT", UPLOADS, &other).unwrap().0, 200);
    let sent = uploads();
    let again = deliver(train, id, "upload-cli").await.unwrap();
    assert_eq!(
        (again.attempt, outcome(train, id, "upload-cli").await),
        (2, Outcome::Correspondence)
    );
    assert_eq!(uploads(), sent);
}

/// Two independent packages and no edge between them: an upload waits until every
/// `lock.resolve` of the round is in the journal.
async fn every_seal_first(lab: &Lab, train: &TrainHost) {
    let uploads = || lab.registry.count("PUT", UPLOADS);
    let id = "solo";
    begin(train, id, &solo()).await;
    for s in ["project", "scan", "checks", "resolve-solo-e"] {
        deliver(train, id, s).await.unwrap();
    }
    lab.record(train, id, &["tag", "upload-solo-e"], true).await;
    deliver(train, id, "tag").await.unwrap();
    let sent = uploads();
    deliver(train, id, "upload-solo-e").await.unwrap();
    assert_eq!(outcome(train, id, "upload-solo-e").await, Outcome::NotRun);
    assert_eq!(uploads(), sent);
    deliver(train, id, "resolve-solo-f").await.unwrap();
    lab.record(train, id, &["upload-solo-e", "upload-solo-f"], true)
        .await;
    let c = deliver(train, id, "upload-solo-e").await.unwrap();
    assert_eq!(
        (c.attempt, outcome(train, id, "upload-solo-e").await),
        (2, Outcome::Applied)
    );
    assert_eq!(uploads(), sent + 1);
    println!("EVERY_SEAL_FIRST unsealed_sibling=not_run sends=0 after_both_seals=applied sends=1");
}
fn solo() -> Value {
    let mut units = serde_json::Map::new();
    let mut destinations = serde_json::Map::new();
    destinations.insert(
        "tag".into(),
        json!({"target":"git","coordinate":"solo/v0.1.0","audience":"local"}),
    );
    let mut steps = vec![
        step("project", "history.project", ("source", "chain"), &[], None),
        step(
            "scan",
            "history.scan",
            ("source", "chain"),
            &["project"],
            None,
        ),
        step("checks", "ci.observe", ("source", "chain"), &[], None),
        step(
            "tag",
            "git.tag",
            ("source", "chain"),
            &["scan", "checks"],
            Some("tag"),
        ),
    ];
    for unit in ["solo-e", "solo-f"] {
        units.insert(unit.into(), json!({"repo":"chain","kind":"manifest","path":format!("{unit}/Cargo.toml"),"uses":["uploaded"]}));
        destinations.insert(
            unit.into(),
            json!({"target":"registry","coordinate":format!("{unit}/0.1.0"),"audience":"local"}),
        );
        let resolve = format!("resolve-{unit}");
        steps.push(step(&resolve, "lock.resolve", ("unit", unit), &[], None));
        steps.push(step(
            &format!("upload-{unit}"),
            "crate.upload",
            ("unit", unit),
            &["tag", &resolve],
            Some(unit),
        ));
    }
    json!({"format":"critx.release-description/1","id":"solo","version":"0.1.0","sources":["chain"],"units":units,"checks":{},"correction_evidence":"exact_plan",
        "destinations":destinations,"authorities":{"owner":{"role":"publisher"}},"steps":steps,"batches":{"packages":{"steps":["tag","upload-solo-e","upload-solo-f"]}},
        "validation":{"installable":{"needs":["upload-solo-e"],"destination":"solo-e","reader":"local","predicate":"installs"}}})
}
/// A registry upload frame: the metadata JSON and the archive, each after its length.
fn frame(meta: &[u8], archive: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(meta.len()).unwrap().to_le_bytes().to_vec();
    out.extend_from_slice(meta);
    out.extend_from_slice(&u32::try_from(archive.len()).unwrap().to_le_bytes());
    out.extend_from_slice(archive);
    out
}

/// A deployment whose reply is lost and which the site does not show.
async fn held_deployment(lab: &Lab, train: &TrainHost) {
    let deployments = || lab.site.count("POST", site::DEPLOYMENTS);
    let id = "site-a";
    lab.prior.lock().unwrap().insert(id.into(), lab.active());
    begin(
        train,
        id,
        &site_round(
            id,
            "2",
            &[
                ("deploy", "worker.deploy", &[]),
                ("open", "access.set", &["deploy"]),
            ],
        ),
    )
    .await;
    lab.record(train, id, &["deploy", "open"], true).await;
    let start = deployments();
    lab.site
        .control("/_control/mode", &json!({"deploy": "lose-reply-once"}))
        .unwrap();
    let c = deliver(train, id, "deploy").await.unwrap();
    assert_eq!(outcome(train, id, "deploy").await, Outcome::Uncertain);
    assert_eq!(deployments(), start + 1);
    let r = train.status(id).await.unwrap();
    let held = r.held.get("deploy").unwrap();
    assert!(held.releasable);
    assert!(
        matches!(&held.last_read, Some(Reading::Present { digest, .. }) if Some(digest) == c.intent.before.as_ref())
    );
    // Resume sends nothing.
    assert!(deliver(train, id, "deploy").await.is_none());
    past(c.lease_until_ms).await;
    reconcile(train, id, "deploy").await;
    assert!(deliver(train, id, "deploy").await.is_none());
    assert_eq!(deployments(), start + 1);
    // A denial releases nothing.
    lab.record(train, id, &["deploy"], false).await;
    assert!(deliver(train, id, "deploy").await.is_none());
    assert_eq!(deployments(), start + 1);
    // The owner's release: exactly one new attempt, sent only because the adapter's fresh reading
    // before it showed the precondition again.
    lab.record(train, id, &["deploy", "open"], true).await;
    assert_eq!(
        train
            .status(id)
            .await
            .unwrap()
            .steps
            .get("deploy")
            .unwrap()
            .released,
        Some(c.fence)
    );
    let again = deliver(train, id, "deploy").await.unwrap();
    assert_eq!(
        (again.attempt, outcome(train, id, "deploy").await),
        (2, Outcome::Applied)
    );
    assert_eq!(deployments(), start + 2);
    assert!(deliver(train, id, "deploy").await.is_none());
    deliver(train, id, "open").await.unwrap();
    assert_eq!(outcome(train, id, "open").await, Outcome::Applied);
    assert_eq!(
        lab.site.http("GET", "/", b"").unwrap(),
        (200, b"<h1>Guide 2</h1>\n".to_vec())
    );
    println!(
        "HELD_DEPLOYMENT lost=uncertain releasable=true resume_sends=0 deny_sends=0 release_sends=1 applied=true open=applied"
    );
}

/// A held deployment whose site shows a third version, or cannot be read, is not releasable.
async fn not_releasable(lab: &Lab, train: &TrainHost) {
    let deployments = || lab.site.count("POST", site::DEPLOYMENTS);
    let (closed, _) = site::rules();
    for (id, release) in [("site-b", "3"), ("site-c", "4")] {
        lab.site
            .control(
                "/_control/access",
                &json!({"name": "reset", "decision": closed.decision, "include": closed.include}),
            )
            .unwrap();
        lab.prior.lock().unwrap().insert(id.into(), lab.active());
        begin(
            train,
            id,
            &site_round(id, release, &[("deploy", "worker.deploy", &[])]),
        )
        .await;
        lab.record(train, id, &["deploy"], true).await;
        lab.site
            .control("/_control/mode", &json!({"deploy": "lose-reply-once"}))
            .unwrap();
        let c = deliver(train, id, "deploy").await.unwrap();
        assert!(
            train
                .status(id)
                .await
                .unwrap()
                .held
                .get("deploy")
                .unwrap()
                .releasable
        );
        if id == "site-b" {
            // A third version carrying the tag of the version this round's deployment intends.
            let refs: Vec<Bytes> = lab
                .site_files(release)
                .unwrap()
                .into_iter()
                .map(|(b, _)| b)
                .collect();
            site::activate(&lab.site, &content(&refs).unwrap()).unwrap();
        } else {
            lab.site
                .control("/_control/mode", &json!({"api": "down"}))
                .unwrap();
        }
        past(c.lease_until_ms).await;
        reconcile(train, id, "deploy").await;
        let r = train.status(id).await.unwrap();
        let held = r.held.get("deploy").unwrap();
        assert!(!held.releasable);
        if id == "site-c" {
            assert!(held.unreadable_at_ms.is_some());
        }
        let sent = deployments();
        lab.record(train, id, &["deploy"], true).await;
        assert_eq!(
            train
                .status(id)
                .await
                .unwrap()
                .steps
                .get("deploy")
                .unwrap()
                .released,
            None
        );
        assert!(deliver(train, id, "deploy").await.is_none());
        assert_eq!(deployments(), sent);
        lab.site
            .control("/_control/mode", &json!({"api": "normal"}))
            .unwrap();
    }
    println!(
        "NOT_RELEASABLE third_version_with_the_intended_tag=allow_releases_nothing sends=0 unreadable=allow_releases_nothing sends=0"
    );
}

/// With the site opened on a new version, compensation closes access first and only then
/// restores the recorded version; the reverse order sends nothing.
async fn compensation(lab: &Lab, train: &TrainHost) {
    let deployments = || lab.site.count("POST", site::DEPLOYMENTS);
    let forward: &[(&str, &str, &[&str])] = &[
        ("deploy", "worker.deploy", &[]),
        ("open", "access.set", &["deploy"]),
        ("close", "access.set", &["open"]),
        ("rollback", "worker.deploy", &["close"]),
    ];
    let id = "site-d";
    let before = lab.active();
    lab.prior.lock().unwrap().insert(id.into(), before.clone());
    begin(train, id, &site_round(id, "5", forward)).await;
    lab.record(train, id, &["deploy", "open", "close", "rollback"], true)
        .await;
    for s in ["deploy", "open", "close", "rollback"] {
        deliver(train, id, s).await.unwrap();
        assert_eq!(outcome(train, id, s).await, Outcome::Applied, "{s}");
    }
    assert_eq!(lab.active(), before);
    assert_eq!(lab.site.http("GET", "/", b"").unwrap().0, 302);

    let reverse: &[(&str, &str, &[&str])] = &[
        ("deploy", "worker.deploy", &[]),
        ("open", "access.set", &["deploy"]),
        ("rollback", "worker.deploy", &["open"]),
        ("close", "access.set", &["rollback"]),
    ];
    let id = "site-e";
    lab.prior.lock().unwrap().insert(id.into(), lab.active());
    begin(train, id, &site_round(id, "6", reverse)).await;
    lab.record(train, id, &["deploy", "open", "rollback", "close"], true)
        .await;
    deliver(train, id, "deploy").await.unwrap();
    deliver(train, id, "open").await.unwrap();
    let sent = deployments();
    deliver(train, id, "rollback").await.unwrap();
    assert_eq!(outcome(train, id, "rollback").await, Outcome::NotRun);
    assert_eq!(deployments(), sent);
    assert!(deliver(train, id, "close").await.is_none());
    assert_eq!(
        lab.site.http("GET", "/", b"").unwrap(),
        (200, b"<h1>Guide 6</h1>\n".to_vec())
    );
    println!(
        "COMPENSATION close_then_rollback=applied,applied restored=recorded_version reverse_order=rollback_not_run sends=0"
    );
}
