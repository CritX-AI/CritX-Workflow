#![expect(
    clippy::unwrap_used,
    reason = "J-TEST: fixture setup, child results and destination readbacks are asserted in an isolated test database"
)]

use super::*;
use crate::native::release::{
    OperatorOptions, ReleaseHost, command::RoundCommand, private_tempdir, targets::Adapter,
};
use clap::Parser;
use critx_state::release::SheetRow;
use critx_wire::RecordRef;
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

const CHILD: &str = "native::release::train_host::round_tests::local_client";
const SCHEMA: &str = "critx_release_hephaestus1";
/// Every refusal code a command or the recorder returns; `dispatch_withheld` stays in the host.
const CALLER_CODES: &[&str] = &[
    "invalid_input",
    "enrollment_unavailable",
    "provider_unavailable",
    "permission_denied",
    "commit_unknown",
    "history_conflict",
    "round_missing",
    "coordinate_reserved",
    "missing_attachment",
    "restore_required",
    "destination_unavailable",
    "answer_refused",
    "preparation_unavailable",
    "preparation_refused",
    "worker_busy",
    "provider_history_pending",
    "stale_head",
    "rebind_refused",
    "correction_unreviewed",
    "claim_unresolved",
    "round_closed",
    "verification_failed",
    "obligations_outstanding",
];
static OBSERVED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
/// A controller whose clock runs an hour ahead of the ledger's.
fn ahead() -> u64 {
    clock() + 3_600_000
}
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
#[derive(Debug)]
struct Lab(PathBuf);
impl Lab {
    fn options(&self) -> OperatorOptions {
        OperatorOptions {
            root: self.0.join("state"),
            credential_file: std::env::var_os("CRITX_DUROXIDE_TEST_PG_URL_FILE")
                .unwrap()
                .into(),
        }
    }
    fn installed(self: &Arc<Self>) -> Installed {
        let mut a = NativeActivities::default();
        for k in [
            "lock.resolve",
            "worker.deploy",
            "access.set",
            "crate.upload",
            "git.tag",
            "history.project",
            "history.scan",
            "ci.observe",
        ] {
            a.register(k, self.clone()).unwrap();
        }
        let mut i = Installed::new(a, Some(self.clone()), Some(self.clone()));
        i.lease_ms = 10_000;
        i
    }
    fn installed_ahead(self: &Arc<Self>) -> Installed {
        let mut i = self.installed();
        i.clock = ahead;
        i
    }
    /// Run SQL on the server's maintenance database, outside the fixture's own database.
    fn admin(&self, query: &str) -> String {
        let url = fs::read_to_string(self.options().credential_file).unwrap();
        let (scheme, rest) = url.trim().split_once("///").unwrap();
        let (_, params) = rest.split_once('?').unwrap();
        let o = Command::new("psql")
            .args([
                "-XAtq",
                "--dbname",
                &format!("{scheme}///postgres?{params}"),
                "-v",
                "ON_ERROR_STOP=1",
                "-c",
                query,
            ])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().into()
    }
    fn database(&self) -> String {
        let url = fs::read_to_string(self.options().credential_file).unwrap();
        let rest = url.trim().split_once("///").unwrap().1;
        rest.split_once('?').map_or(rest, |(db, _)| db).to_owned()
    }
    /// How often the adapter read the destination of a round's member.
    fn reads(&self, round: &str) -> usize {
        fs::read_to_string(self.0.join("reads"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.split(' ').next() == Some(round))
            .count()
    }
    /// End the database session that holds the round's lock, leaving the send on its way.
    fn sever(&self, round: &str) -> Result<()> {
        let key = format!("{SCHEMA}:@train/{}/", Digest::from_bytes(round.as_bytes()));
        let killed=self.sql(&format!("SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype='advisory' AND granted AND objsubid=1 AND classid::bigint=(hashtextextended('{key}',0)>>32 & 4294967295) AND objid::bigint=(hashtextextended('{key}',0) & 4294967295)"));
        assert_eq!(killed, "t");
        fs::write(self.0.join(format!("session-dropped-{round}")), b"dropped").map_err(err)
    }
    /// Write the sealed bytes with this claim's effect as the correlation; with a precondition,
    /// only over it, otherwise only where nothing is.
    fn arrive(&self, c: &Claim, files: &mut [File]) -> Result<()> {
        let dest = self.path(c);
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0).map_err(err)?;
        writeln!(tmp, "{}", c.intent.effect).map_err(err)?;
        let file = files.first_mut().ok_or("missing payload")?;
        file.rewind().map_err(err)?;
        std::io::copy(file, &mut tmp).map_err(err)?;
        tmp.as_file().sync_all().map_err(err)?;
        fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
        if let Some(expected) = &c.intent.before {
            let old = fs::read(&dest).map_err(err)?;
            if &Digest::from_bytes(split(&old)?.1) != expected {
                return Err("changed destination".into());
            }
            tmp.persist(&dest).map_err(err)?;
        } else {
            tmp.persist_noclobber(&dest).map_err(err)?;
        }
        File::open(dest.parent().unwrap())
            .and_then(|d| d.sync_all())
            .map_err(err)
    }
    fn sql(&self, query: &str) -> String {
        let url = fs::read_to_string(self.options().credential_file).unwrap();
        let o = Command::new("psql")
            .args([
                "-XAtq",
                "--dbname",
                url.trim(),
                "-v",
                "ON_ERROR_STOP=1",
                "-c",
                query,
            ])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "private PostgreSQL fixture query failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap().trim().into()
    }
    fn count(&self, coord: &str) -> usize {
        fs::read_to_string(self.0.join("requests"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == coord)
            .count()
    }
    fn path(&self, c: &Claim) -> PathBuf {
        self.0
            .join("dest")
            .join(&c.intent.target.as_ref().unwrap().coordinate)
    }
    async fn record(
        &self,
        train: &TrainHost,
        round: &str,
        steps: &[&str],
        allow: bool,
        expires: Option<u64>,
    ) {
        let r = train.status(round).await.unwrap();
        let (sheet, text) = Self::answer(&r, steps, allow, expires, clock(), "fixture");
        // The recorder's route: the public call on the train host, at the head it showed.
        train
            .record_answer(round, &r.head, sheet, text)
            .await
            .unwrap();
    }
    /// The displayed sheet and the exact text of an answer given at `answered_ms`.
    fn answer(
        r: &RoundCapture,
        steps: &[&str],
        allow: bool,
        expires: Option<u64>,
        answered_ms: u64,
        id: &str,
    ) -> (Sheet, String) {
        let round = r.membership.round.as_str();
        let entry = bytes("payload", r.membership.version.as_bytes());
        let sheet = Sheet {
            round: round.into(),
            head: r.head.clone(),
            number: r.sheet.as_ref().map_or(1, |(n, _)| n + 1),
            decision: reference(
                &bytes("decision", r.head.as_str().as_bytes()),
                "critx.decision/1",
            ),
            rows: r
                .membership
                .steps
                .keys()
                .filter_map(|id| {
                    let row = r.write_row(id).filter(|row| row.settlement.is_none())?;
                    Some((
                        id.clone(),
                        SheetRow {
                            target: row.target.clone(),
                            entries: vec![entry.clone()],
                            // The recorder shows what the journal holds for a write that may
                            // or may not have arrived.
                            held: r.held.get(id).cloned(),
                        },
                    ))
                })
                .collect(),
        };
        let mut a = json!({"format":"critx.release-authorization/2","id":format!("{id}-{}-{answered_ms}",r.sequence),"work_id":"lab","revision":1,"round":round,
            "description":reference(&r.membership.description,"critx.release-description/1"),"environment":{"kind":"lab","binding":r.membership.bindings},
            "sheet":{"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")},"members":steps.iter().map(|id|json!({"step":id,"entries":[entry]})).collect::<Vec<_>>(),
            "authority":"local-owner","instruction":"synthetic local file fixture","corrections":"none","channel":"terminal","answered_at":utc(answered_ms),"answer":if allow{"allow"}else{"deny"},
            "decision":sheet.decision,"candidate":reference(&entry,"critx.inventory/1"),"argument":reference(&entry,"critx.assurance-case/2")});
        if let Some(t) = expires {
            a.as_object_mut()
                .unwrap()
                .insert("expires".into(), json!(utc(t)));
        }
        (sheet, a.to_string())
    }
}
/// The shortest UTC text of a millisecond time, as the protocol requires.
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
impl Resolver for Lab {
    fn prepare(
        &self,
        r: &RoundCapture,
        _: &ReleaseDescription,
        pins: &[u8],
    ) -> Result<Prepared, PreparationError> {
        if r.membership.product == "transient" && !self.0.join("available").exists() {
            return Err(PreparationError::Unavailable);
        }
        if r.membership.product == "bad-pins" && r.revision.parent.is_none() {
            return Err(PreparationError::Correction);
        }
        assert_eq!(
            r.revision.pins,
            Bytes::of(r.revision.pins.key.clone(), pins)
        );
        Ok(Prepared {
            reference: r.revision.pins.clone(),
            body: pins.to_vec(),
        })
    }
    fn recheck(&self, r: &RoundCapture, id: &str) -> Result<PreparedMember> {
        // A delivery held in its last checks while its answer expires.
        if let Ok(end) = fs::read_to_string(self.0.join(format!("hold-{}", r.membership.round))) {
            let end: u64 = end.trim().parse().map_err(err)?;
            wait_for(|| clock() > end + 100);
        }
        let target = r.membership.steps.get(id).unwrap().target.clone();
        let v = &r.membership.version;
        // The recorder's sheet names a step's files under `steps/ID/`.
        let key = if matches!(
            r.membership.product.as_str(),
            "recorded" | "stale-settlement"
        ) {
            format!("steps/{id}/payload")
        } else {
            "payload".to_owned()
        };
        let sealed = if target.is_some() {
            vec![(
                bytes(&key, v.as_bytes()),
                File::open(self.0.join(format!("payload-{v}"))).map_err(err)?,
            )]
        } else {
            vec![]
        };
        Ok(PreparedMember {
            target,
            before: (v == "2").then(|| Digest::from_bytes(b"1")),
            after: Digest::from_bytes(v.as_bytes()),
            request: None,
            sealed,
        })
    }
    fn reviewed_correction(&self, _: &RoundCapture, p: &Bytes, c: &Bytes) -> Result<(), Refusal> {
        if p != &bytes(
            "pins.json",
            json!({"atlas":"2".repeat(40)}).to_string().as_bytes(),
        ) || c != &bytes("change.json", b"reviewed correction")
        {
            return Err(Refusal::unreviewed("private review detail"));
        }
        Ok(())
    }
    fn verify(&self, r: &RoundCapture, _: &ReleaseDescription) -> Result<BTreeMap<String, Bytes>> {
        let target = &r
            .membership
            .steps
            .get("second")
            .unwrap()
            .target
            .as_ref()
            .unwrap()
            .coordinate;
        let body = fs::read(self.0.join("dest").join(target)).map_err(err)?;
        let (_, payload) = split(&body)?;
        if payload != r.membership.version.as_bytes() {
            return Err("probe failed".into());
        }
        Ok(BTreeMap::from([(
            "readable".into(),
            bytes("probe", payload),
        )]))
    }
}
impl Authority for Lab {
    fn critic(&self, r: &RoundCapture, p: &Bytes, body: &[u8]) -> Result<Bytes, PreparationError> {
        // The authority is given the prepared artifact's exact bytes.
        assert_eq!(&Bytes::of(p.key.clone(), body), p);
        Ok(bytes("critic", r.head.as_str().as_bytes()))
    }
    /// The plan of the `keyed` product binds its description under its own key.
    fn description_key(&self, description: &[u8]) -> Result<Option<Key>> {
        let d = ReleaseDescription::read(description).map_err(err)?;
        Ok(
            (d.intent().get("id").and_then(Value::as_str) == Some("keyed"))
                .then(|| Key::parse("release/keyed.json").unwrap()),
        )
    }
    fn check(&self, r: &RoundCapture, a: &Coverage, pins: &[u8]) -> Result<()> {
        // The authority is given the round's frozen pins.
        assert_eq!(
            Bytes::of(r.revision.pins.key.clone(), pins),
            r.revision.pins
        );
        if r.membership.round == "atlas"
            && a.step == "second"
            && !self.0.join("release-sibling").exists()
        {
            return Err("withheld".into());
        }
        Ok(())
    }
}
fn split(body: &[u8]) -> Result<(&str, &[u8])> {
    let n = body
        .iter()
        .position(|b| *b == b'\n')
        .ok_or("missing record")?;
    let (correlation, payload) = body.split_at_checked(n).ok_or("missing record")?;
    Ok((
        std::str::from_utf8(correlation).map_err(err)?,
        payload.strip_prefix(b"\n").ok_or("missing payload")?,
    ))
}
impl Lab {
    /// Readings of the first step before a send that must not lead to one.
    fn unsendable(
        &self,
        r: &RoundCapture,
        c: &Claim,
        mut o: Observation,
    ) -> Option<Result<Readback>> {
        let precondition = || bytes("precondition", b"local file observation");
        Some(match r.membership.product.as_str() {
            // The adapter withholds before a send without a reading of the destination.
            "withheld" if self.0.join("withhold").exists() => Ok(Readback::Withheld {
                reason: Reason::of(Category::Unavailable),
            }),
            // The adapter reads the destination and withholds in the same return, with a
            // provider's text it retained under a key of its own choosing.
            "private" => Ok(Readback::Before {
                state: None,
                proof: precondition(),
                withheld: Some(Reason {
                    category: Category::OwnerNotBound,
                    statement: None,
                    private: Some(bytes(PRIVATE_KEY, b"the provider said no")),
                }),
            }),
            // The adapter speaks in the host's voice: a reading of the intended bytes with a
            // reason only the host gives.
            "host-voice" => {
                o.outcome = Outcome::Correspondence;
                o.state = Some(c.intent.after.clone());
                o.evidence = vec![bytes("receipt", b"someone else's receipt")];
                o.reason = Some(Reason::of(Category::LeaseOrAnswerEnded));
                Ok(Readback::Observed(o))
            }
            "rb-error" => Err("private provider detail".into()),
            "rb-other" => Ok(Readback::Before {
                state: Some(Digest::from_bytes(b"someone else's bytes")),
                proof: precondition(),
                withheld: None,
            }),
            "rb-wrong" => {
                o.outcome = Outcome::Applied;
                o.state = Some(Digest::from_bytes(b"other bytes"));
                o.correlation = c.intent.effect.to_string();
                Ok(Readback::Observed(o))
            }
            _ => return None,
        })
    }
}
impl Adapter for Lab {
    fn identity(&self) -> Digest {
        Digest::from_bytes(b"local conditional writer/2")
    }
    fn observe(&self, r: &RoundCapture, _: &Parameters, c: &Claim, _: &Moment) -> Result<Readback> {
        let mut o = observation(Some(c.intent.step.clone()), c.fence, Outcome::Read, None);
        o.evidence.push(bytes("read", b"native local read"));
        if c.intent.target.is_none() {
            if r.membership.product == "repair" && r.revision.parent.is_none() {
                o.outcome = Outcome::Failed;
            }
            // A scan whose trusted list is missing until the operator restores it.
            if r.membership.product == "rescan"
                && c.intent.step == "read"
                && !self.0.join("list-restored").exists()
            {
                o.outcome = Outcome::Missing;
            }
            return Ok(Readback::Observed(o));
        }
        let mut reads = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join("reads"))
            .map_err(err)?;
        writeln!(
            reads,
            "{} {} {}",
            r.membership.round, c.intent.step, c.attempt
        )
        .and_then(|()| reads.sync_all())
        .map_err(err)?;
        if r.membership.round == "atlas" && self.0.join("lag").exists() {
            return Err("private provider detail".into());
        }
        // A slow destination: the reading after a send takes its time.
        if self
            .0
            .join(format!("slow-read-{}", r.membership.round))
            .exists()
        {
            std::thread::sleep(Duration::from_millis(500));
        }
        // Readbacks before a send that must not lead to one.
        if c.intent.step == "first"
            && let Some(read) = self.unsendable(r, c, o.clone())
        {
            return read;
        }
        let prior = match fs::read(self.path(c)) {
            Ok(body) => {
                let (correlation, payload) = split(&body)?;
                let d = Digest::from_bytes(payload);
                if d == c.intent.after {
                    o.correlation = correlation.into();
                    o.state = Some(d);
                    o.outcome = if correlation == c.intent.effect.as_str() {
                        Outcome::Applied
                    } else {
                        Outcome::Correspondence
                    };
                    o.evidence = vec![bytes("receipt", &body)];
                    // A receipt that carries one reference naming no byte beside a good one.
                    if r.membership.product == "mixed" {
                        o.evidence.push(bytes("receipt-part", b""));
                    }
                    return Ok(Readback::Observed(o));
                }
                Some(d)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(err(e)),
        };
        Ok(Readback::Before {
            state: prior,
            proof: bytes("precondition", b"local file observation"),
            withheld: None,
        })
    }
    fn send(
        &self,
        r: &RoundCapture,
        _: &Parameters,
        c: &Claim,
        files: &mut [File],
    ) -> Result<Sent> {
        let coord = &c.intent.target.as_ref().unwrap().coordinate;
        let mut log = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join("requests"))
            .map_err(err)?;
        writeln!(log, "{coord}")
            .and_then(|()| log.sync_all())
            .map_err(err)?;
        let accepted = || Sent::Accepted {
            correlation: c.intent.effect.to_string(),
        };
        match r.membership.product.as_str() {
            // Acknowledged, but the destination shows nothing yet.
            "delayed" | "echo" => return Ok(accepted()),
            "timeout" | "withheld" | "recorded" => return Ok(Sent::Unknown),
            // Accepted with the deployment's own identifier, which the reading right after the
            // send does not show; the reading settles the write by its receipt.
            "deployed" => {
                self.arrive(c, files)?;
                return Ok(Sent::Accepted {
                    correlation: "deployment/7f3a".into(),
                });
            }
            // The reply is lost and the request never reached the destination.
            "lost" | "abandoned" | "guard" | "lapse" | "lookup"
                if c.attempt == 1 && c.intent.step == "first" =>
            {
                return Err("private lost reply".into());
            }
            // Someone else's content lands at the coordinate, and the reply is lost.
            "restored" | "old-object" if c.attempt == 1 && c.intent.step == "first" => {
                let dest = self.path(c);
                fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
                fs::write(dest, b"someone-else\nX").map_err(err)?;
                return Err("private lost reply".into());
            }
            // The request stays on its way past its lease, with its controller's session gone,
            // and arrives when the test lets it; then this controller ends.
            "race-hold" | "race-late" | "race-early"
                if c.attempt == 1 && c.intent.step == "first" =>
            {
                let round = &r.membership.round;
                self.sever(round)?;
                wait_long(|| self.0.join(format!("finish-send-{round}")).exists());
                let arrived = self.arrive(c, files).is_ok();
                fs::write(
                    self.0.join(format!("arrived-{round}")),
                    if arrived { "written" } else { "refused" },
                )
                .map_err(err)?;
                std::process::exit(87);
            }
            "renew" if c.attempt == 1 && c.intent.step == "first" => {
                return Ok(Sent::Refused {
                    proof: bytes("refused", b"rejected before admission"),
                    wait_ms: 4000,
                });
            }
            "empty-proof" => {
                return Ok(Sent::Refused {
                    proof: bytes("refused", b""),
                    wait_ms: 600,
                });
            }
            "early-wait" => {
                // A refusal that asks for no wait is not a typed refusal before admission.
                return Ok(Sent::Refused {
                    proof: bytes("refused", b"rejected before admission"),
                    wait_ms: 0,
                });
            }
            "retry" if c.attempt == 1 && c.intent.step == "first" => {
                return Ok(Sent::Refused {
                    proof: bytes("refused", b"rejected before admission"),
                    wait_ms: 600,
                });
            }
            _ => {}
        }
        if r.membership.round == "atlas" && c.intent.step == "first" {
            // Sever the actual dispatch transaction while the native handoff is still in flight.
            let key = format!("{SCHEMA}:@train/{}/", Digest::from_bytes(b"atlas"));
            let killed=self.sql(&format!("SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype='advisory' AND granted AND objsubid=1 AND classid::bigint=(hashtextextended('{key}',0)>>32 & 4294967295) AND objid::bigint=(hashtextextended('{key}',0) & 4294967295)"));
            assert_eq!(killed, "t");
            fs::write(self.0.join("session-dropped"), b"dropped").map_err(err)?;
            wait_for(|| self.0.join("finish-send").exists());
        }
        self.arrive(c, files)?;
        if r.membership.round == "atlas" && c.intent.step == "first" {
            std::process::exit(87);
        }
        Ok(accepted())
    }
}
#[derive(Parser)]
struct Client {
    #[command(subcommand)]
    command: RoundCommand,
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "child of the private PostgreSQL round test"]
async fn local_client() {
    let lab = Arc::new(Lab(std::env::var_os("CRITX_RELEASE_TEST_ROOT")
        .unwrap()
        .into()));
    let args: Vec<String> =
        serde_json::from_str(&std::env::var("CRITX_RELEASE_TEST_ARGS").unwrap()).unwrap();
    let command = Client::parse_from(args).command;
    let response = Box::pin(TrainHost::execute_with(
        Some(lab.options()),
        &command,
        lab.installed(),
    ))
    .await;
    println!("{}", response.document);
    std::process::exit(response.exit_code());
}
fn wait_for(f: impl FnMut() -> bool) {
    wait_until(f, 30);
}
fn wait_long(f: impl FnMut() -> bool) {
    wait_until(f, 180);
}
fn wait_until(mut f: impl FnMut() -> bool, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !f() {
        assert!(Instant::now() < deadline, "fixture deadline");
        std::thread::sleep(Duration::from_millis(50));
    }
}
fn child(lab: &Lab, args: &[&str]) -> Child {
    let cmd = std::iter::once("train")
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", CHILD, "--nocapture"])
        .current_dir(&lab.0)
        .env("CRITX_RELEASE_TEST_ROOT", &lab.0)
        .env(
            "CRITX_RELEASE_TEST_ARGS",
            serde_json::to_string(&cmd).unwrap(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
fn result(out: Output, args: &[&str]) -> (i32, Value) {
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("command").is_some())
        .ok_or_else(|| {
            format!(
                "no command result: {stdout} {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
        .unwrap();
    let code = out.status.code().unwrap();
    if let Some(e) = v.pointer("/error/code").and_then(Value::as_str) {
        OBSERVED.lock().unwrap().insert(e.into());
    }
    println!(
        "TRAIN_CASE {}",
        json!({"argv":args,"exit":code,"document":v})
    );
    (code, v)
}
fn run(lab: &Lab, args: &[&str], code: i32) -> Value {
    let (exit, v) = result(child(lab, args).wait_with_output().unwrap(), args);
    assert_eq!(exit, code, "{args:?}: {v}");
    v
}
fn at<'a>(value: &'a Value, pointer: &str) -> &'a Value {
    value.pointer(pointer).unwrap()
}
fn refused(lab: &Lab, args: &[&str], code: &str, message: &str) -> Value {
    let v = run(lab, args, 2);
    assert_eq!(at(&v, "/error/code"), code);
    assert!(
        at(&v, "/error/message").as_str().unwrap().contains(message),
        "{v}"
    );
    v
}
fn description(product: &str, one: &str, two: &str, version: &str) -> Value {
    json!({"format":"critx.release-description/1","id":product,"version":version,"sources":["atlas"],"units":{"guide":{"repo":"atlas","kind":"artifact","path":"guide","uses":["delivered"]}},"checks":{},"correction_evidence":"exact_plan","destinations":{"one":{"target":"store","coordinate":one,"audience":"local"},"two":{"target":"store","coordinate":two,"audience":"local"}},"authorities":{"owner":{"role":"publisher"}},"steps":[{"id":"read","kind":"lock.resolve","needs":[],"inputs":[],"outputs":[],"params":{"unit":"guide"}},{"id":"first","kind":"worker.deploy","needs":["read"],"inputs":[],"outputs":[],"params":{"unit":"guide"},"destination":"one","authority":"owner"},{"id":"second","kind":"access.set","needs":["first"],"inputs":[],"outputs":[],"params":{"unit":"guide"},"destination":"two","authority":"owner"}],"batches":{"delivery":{"steps":["first","second"]}},"validation":{"readable":{"needs":["second"],"destination":"two","reader":"local","predicate":"readable"}}})
}
fn doc(lab: &Lab, id: &str, v: &Value) {
    fs::write(lab.0.join(id), v.to_string()).unwrap();
}
/// A round whose first write is of the one kind whose duplicate arrival is harmless: a crate
/// version, which the registry never replaces once written (nobody deletes it while the round is open).
/// A crate upload is ordered after the source's tag, which follows the scan of its projected
/// history and the observed checks, so the round reads those and writes a tag first.
fn harmless(lab: &Lab, id: &str) {
    let mut d = description(id, &format!("{id}-one"), &format!("{id}-two"), "1");
    *d.pointer_mut("/steps/1/kind").unwrap() = json!("crate.upload");
    *d.pointer_mut("/steps/1/needs").unwrap() = json!(["read", "tag"]);
    d.pointer_mut("/destinations")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "three".into(),
            json!({"target":"store","coordinate":format!("{id}-tag"),"audience":"local"}),
        );
    let steps = d.pointer_mut("/steps").unwrap().as_array_mut().unwrap();
    steps.extend([
        json!({"id":"project","kind":"history.project","needs":[],"inputs":[],"outputs":[],"params":{"source":"atlas"}}),
        json!({"id":"scan","kind":"history.scan","needs":["project"],"inputs":[],"outputs":[],"params":{"source":"atlas"}}),
        json!({"id":"checks","kind":"ci.observe","needs":[],"inputs":[],"outputs":[],"params":{"source":"atlas"}}),
        json!({"id":"tag","kind":"git.tag","needs":["scan","checks"],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"three","authority":"owner"}),
    ]);
    doc(lab, id, &d);
}
fn fixture(lab: &Lab, id: &str) {
    doc(
        lab,
        id,
        &description(id, &format!("{id}-one"), &format!("{id}-two"), "1"),
    );
}
fn start<'a>(file: &'a str, id: &'a str, wait: &'a str) -> [&'a str; 10] {
    [
        "start",
        file,
        "--pins",
        "pins",
        "--bindings",
        "lab",
        "--round",
        id,
        "--wait-seconds",
        wait,
    ]
}
fn resume<'a>(id: &'a str, wait: &'a str) -> [&'a str; 4] {
    ["resume", id, "--wait-seconds", wait]
}
const ROWS: &[&str] = &["first", "second"];
/// The rows of a round made by `harmless`.
const HARMLESS_ROWS: &[&str] = &["first", "second", "tag"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn native_round_survives_controller_exit() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    admission(&lab);
    Box::pin(interrupted(&lab, train)).await;
    Box::pin(reservations(&lab, train)).await;
    Box::pin(uncertain_and_retry(&lab, train)).await;
    Box::pin(journal_routes(train)).await;
    Box::pin(race(&lab, train)).await;
    Box::pin(readback_failures(&lab, train)).await;
    Box::pin(refusals_before_admission(&lab, train)).await;
    Box::pin(renewal(&lab, train)).await;
    Box::pin(release_at_the_absence_precondition(&lab, train)).await;
    Box::pin(consent(&lab, train)).await;
    Box::pin(answers(&lab, train)).await;
    Box::pin(preparation(&lab, train)).await;
    codes(&lab);
    let seen = OBSERVED.lock().unwrap().clone();
    for code in &seen {
        assert!(CALLER_CODES.contains(&code.as_str()), "{code}");
    }
    assert!(!Code::DispatchWithheld.reaches_caller());
    println!("SURFACE {}", seen.into_iter().collect::<Vec<_>>().join(" "));
}
/// The two checks of the hand-over: the fresh reading must show the precondition, here an
/// existing object, and the answer must not have expired when the request is handed over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn the_hand_over_checks_the_reading_and_the_expiry() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    Box::pin(release_at_an_existing_object(&lab, train)).await;
    Box::pin(expiry_at_the_hand_over(&lab, train)).await;
    host.shutdown().await.unwrap();
}
/// A write conditioned on an existing object (the expected old digest): released only while the
/// destination shows that object, and sent only if it still does at the hand-over.
async fn release_at_an_existing_object(lab: &Lab, train: &TrainHost) {
    let id = "old-object";
    // Version 2 of the fixture expects the bytes of version 1 at the coordinate.
    doc(
        lab,
        id,
        &description(id, &format!("{id}-one"), &format!("{id}-two"), "2"),
    );
    let dest = lab.0.join(format!("dest/{id}-one"));
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let expected = || fs::write(&dest, b"prior\n1").unwrap();
    expected();
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    let r = train.status(id).await.unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let first = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.intent.before, Some(Digest::from_bytes(b"1")));
    train
        .observe(&s, id, &r.head, &first, Some(&|| false))
        .await
        .unwrap();
    let releasable = |round: &RoundCapture| round.held.get("first").unwrap().releasable;
    let released = |round: &RoundCapture| round.steps.get("first").unwrap().released;
    // Another object is at the coordinate: not releasable, and an allow releases nothing.
    assert!(!releasable(&train.status(id).await.unwrap()));
    lab.record(train, id, &["first"], true, None).await;
    assert_eq!(released(&train.status(id).await.unwrap()), None);
    // The expected object is restored and read after the lease: releasable, released, claimed.
    expected();
    past(first.lease_until_ms + 50).await;
    train.observe(&s, id, &r.head, &first, None).await.unwrap();
    assert!(releasable(&train.status(id).await.unwrap()));
    lab.record(train, id, &["first"], true, None).await;
    let second = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    // Changed again before the hand-over: nothing is sent.
    fs::write(&dest, b"someone-else\nY").unwrap();
    train
        .observe(&s, id, &r.head, &second, Some(&|| false))
        .await
        .unwrap();
    let after = train.status(id).await.unwrap();
    assert!(!releasable(&after) && released(&after).is_none());
    assert!(
        train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(lab.count(&format!("{id}-one")), 1);
    // Unchanged this time: exactly one more send.
    expected();
    train.observe(&s, id, &r.head, &first, None).await.unwrap();
    lab.record(train, id, &["first"], true, None).await;
    let third = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    train
        .observe(&s, id, &r.head, &third, Some(&|| false))
        .await
        .unwrap();
    let v = run(lab, &["status", id], 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "applied");
    assert_eq!(lab.count(&format!("{id}-one")), 2);
    println!(
        "OLD-OBJECT other_object=not_releasable allow_released_nothing expected_restored=released changed_before_hand_over=not_run sends_then=1 unchanged=applied sends=2"
    );
}
/// The answer expires while the delivery is in its last checks, after the delivery's own check
/// of the answer and before the hand-over: nothing is sent.
async fn expiry_at_the_hand_over(lab: &Lab, train: &TrainHost) {
    let id = "lapse";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    let r = train.status(id).await.unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let first = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    train
        .observe(&s, id, &r.head, &first, Some(&|| false))
        .await
        .unwrap();
    past(first.lease_until_ms + 50).await;
    train.observe(&s, id, &r.head, &first, None).await.unwrap();
    let end = (clock() + 4000) / 1000 * 1000 + 1;
    lab.record(train, id, &["first"], true, Some(end)).await;
    let second = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    fs::write(lab.0.join(format!("hold-{id}")), end.to_string()).unwrap();
    train
        .observe(&s, id, &r.head, &second, Some(&|| false))
        .await
        .unwrap();
    fs::remove_file(lab.0.join(format!("hold-{id}"))).unwrap();
    let after = train.status(id).await.unwrap();
    assert_eq!(
        after
            .steps
            .get("first")
            .unwrap()
            .claim
            .as_ref()
            .unwrap()
            .fence,
        first.fence
    );
    assert_eq!(lab.count(&format!("{id}-one")), 1);
    println!("LAPSE answer_expired_after_the_delivery_check=not_run sends=1");
}
async fn setup(lab: &Arc<Lab>) {
    ReleaseHost::bootstrap(
        lab.options(),
        lab.0.join("local-target"),
        clock() + 2 * 86_400_000,
    )
    .await
    .unwrap();
    let bindings = lab.0.join("state/bindings-lab.json");
    fs::write(&bindings,br#"{"environment":"lab","targets":{"store":"local-fixture"},"authorities":{"owner":"local-owner"}}"#).unwrap();
    fs::set_permissions(bindings, fs::Permissions::from_mode(0o600)).unwrap();
    for v in ["1", "2"] {
        fs::write(lab.0.join(format!("payload-{v}")), v).unwrap();
    }
    doc(lab, "pins", &json!({"atlas":"1".repeat(40)}));
    doc(lab, "fixed", &json!({"atlas":"2".repeat(40)}));
}
#[test]
fn admission_requires_an_unambiguous_nonpublishing_dispatch_binding() {
    let mut desc = description("atlas", "one", "two", "1");
    desc.pointer_mut("/steps/0").unwrap().clone_from(&json!({"id":"read","kind":"ci.dispatch","params":{"source":"atlas"},"authority":"owner","destination":"checks","inputs":[],"outputs":[],"needs":[]}));
    desc.get_mut("destinations")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "checks".into(),
            json!({"target":"store","coordinate":"run","audience":"local"}),
        );
    let desc = ReleaseDescription::read(&canonical_json_bytes(&desc).unwrap()).unwrap();
    let mut binding: Bindings = serde_json::from_value(json!({"environment":"lab","targets":{"store":"local-fixture"},"authorities":{"owner":"local-owner"},
        "publishing_workflows":{"local-fixture":[".github/workflows/publish.yaml"]}})).unwrap();
    for (role, refusal) in [
        (None, Some("bind the ci.dispatch operation")),
        (
            Some(critx_state::release::Operation::PublishedRelease),
            Some("bind the ci.dispatch operation"),
        ),
        (
            Some(critx_state::release::Operation::ChecksWorkflow(
                ".github/workflows/release.yml".into(),
            )),
            Some("binds a workflow that can publish"),
        ),
        (
            Some(critx_state::release::Operation::ChecksWorkflow(
                ".github/workflows/publish.yaml".into(),
            )),
            Some("binds a workflow that can publish"),
        ),
        (
            Some(critx_state::release::Operation::ChecksWorkflow(
                ".github/workflows/test.yml".into(),
            )),
            None,
        ),
    ] {
        if let Some(role) = role {
            binding
                .operations
                .entry("local-fixture".into())
                .or_default()
                .insert("run".into(), role);
        }
        let admitted = binding.members(&desc);
        if let Some(refusal) = refusal {
            assert!(admitted.unwrap_err().to_string().contains(refusal));
        } else {
            assert!(admitted.is_ok());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn close_and_following_admission_survive_a_refused_commit_and_lost_reply() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let desc = description("atlas", "one", "two", "1").to_string();
    let first = train
        .start("first", desc.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    lab.sql(&format!("CREATE FUNCTION {SCHEMA}.interrupt_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture commit interruption'; END $$"));
    let interrupt = || {
        lab.sql(&format!("CREATE CONSTRAINT TRIGGER interrupt_commit AFTER INSERT ON {SCHEMA}.critx_ledger DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {SCHEMA}.interrupt_commit()"))
    };
    let restore = || {
        lab.sql(&format!(
            "DROP TRIGGER interrupt_commit ON {SCHEMA}.critx_ledger"
        ))
    };
    let slots = |owner| {
        lab.sql(&format!("SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id LIKE '@train-slot/%' AND body=convert_to('{owner}','UTF8')"))
    };
    let original_slots = slots("first");
    interrupt();
    assert_eq!(
        train.retire("first").await.unwrap_err().code,
        Code::CommitUnknown
    );
    assert_eq!(
        train.status("first").await.unwrap().sequence,
        first.sequence
    );
    assert_eq!(slots("first"), original_slots);
    restore();
    // Discard the controller's response. Recovery learns the outcome only by reopening.
    drop(train.retire("first").await);
    host.shutdown().await.unwrap();
    let reopened = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = reopened.train();
    let closed = train.status("first").await.unwrap();
    assert_eq!(closed.closure, Some(Closure::Retired));
    assert_eq!(slots("first"), "1");
    interrupt();
    assert_eq!(
        train
            .start("second", desc.as_bytes(), &pins, "lab", Some("first"))
            .await
            .unwrap_err()
            .code,
        Code::CommitUnknown
    );
    assert_eq!(slots("second"), "0");
    assert_eq!(
        train.status("second").await.unwrap_err().code,
        Code::RoundMissing
    );
    assert_eq!(train.status("first").await.unwrap().current_follower, None);
    restore();
    drop(
        train
            .start("second", desc.as_bytes(), &pins, "lab", Some("first"))
            .await,
    );
    reopened.shutdown().await.unwrap();
    let reopened = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = reopened.train();
    let second = train.status("second").await.unwrap();
    assert_eq!(
        second.membership.follows.as_ref().unwrap().final_head,
        closed.head
    );
    let current = train.status("first").await.unwrap();
    assert_eq!(current.sequence, closed.sequence);
    assert_eq!(current.current_follower.as_deref(), Some("second"));
    let observer = train.session(Permission::Observe).unwrap();
    let historical = observer
        .state
        .store
        .capture_at("first", closed.sequence, observer.access())
        .await
        .unwrap();
    assert_eq!(historical.current_follower, None);
    reopened.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn a_disappearing_reservation_conflict_does_not_require_restoration() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let winner = description("atlas", "one", "two", "1").to_string();
    train
        .start("winner", winner.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    let loser = description("atlas", "one", "three", "2").to_string();
    let key = canonical_json_bytes(&("destination", "local-fixture", "one")).unwrap();
    let slot = format!("@train-slot/{}", Digest::from_bytes(&key));
    // Drop the conflicting row between INSERT and SELECT without depending on process timing.
    // The failed admission must roll back both the test deletion and its partial reservations.
    lab.sql(&format!(
        "CREATE FUNCTION {SCHEMA}.release_conflict() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN DELETE FROM {SCHEMA}.critx_ledger WHERE id='{slot}'; RETURN NULL; END $$;
         CREATE TRIGGER release_conflict AFTER INSERT ON {SCHEMA}.critx_ledger
         FOR EACH STATEMENT EXECUTE FUNCTION {SCHEMA}.release_conflict()"
    ));
    let refused = train
        .start("loser", loser.as_bytes(), &pins, "lab", None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::HistoryConflict);
    assert_eq!(
        train.status("loser").await.unwrap_err().code,
        Code::RoundMissing
    );
    assert_eq!(lab.sql(&format!("SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id LIKE '@train-slot/%' AND body=convert_to('loser','UTF8')")), "0");
    assert_eq!(lab.sql(&format!("SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id='{slot}' AND body=convert_to('winner','UTF8')")), "1");
    lab.sql(&format!(
        "DROP TRIGGER release_conflict ON {SCHEMA}.critx_ledger"
    ));
    train.retire("winner").await.unwrap();
    train
        .start("loser", loser.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    host.shutdown().await.unwrap();
}

async fn retirement_template(train: &TrainHost, lab: &Lab) -> RoundCapture {
    let prior = train
        .start(
            "template",
            description("template", "one", "two", "1")
                .to_string()
                .as_bytes(),
            &fs::read(lab.0.join("pins")).unwrap(),
            "lab",
            None,
        )
        .await
        .unwrap();
    train.retire("template").await.unwrap();
    prior
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn retirement_releases_only_the_version_slots_its_admission_allows() {
    use critx_state::release::Operation;
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let prior = retirement_template(train, &lab).await;
    let s = train.session(Permission::Manage).unwrap();
    let cases = [
        ("untouched", "git.push", None, None, true),
        ("push", "git.push", None, Some(Outcome::Applied), true),
        (
            "deployment",
            "worker.deploy",
            None,
            Some(Outcome::Applied),
            true,
        ),
        (
            "draft",
            "github.release",
            Some(Operation::UnpublishedDraft),
            Some(Outcome::Applied),
            true,
        ),
        ("refused", "git.tag", None, Some(Outcome::NotApplied), true),
        ("tag", "git.tag", None, Some(Outcome::Applied), false),
        (
            "found",
            "crate.upload",
            None,
            Some(Outcome::Correspondence),
            false,
        ),
        (
            "published",
            "hosted.release",
            Some(Operation::HostedPublication),
            Some(Outcome::Applied),
            false,
        ),
        (
            "partial",
            "hosted.release",
            Some(Operation::HostedPublication),
            Some(Outcome::Uncertain),
            false,
        ),
        (
            "returned",
            "crate.upload",
            None,
            Some(Outcome::Returned),
            false,
        ),
        (
            "earlier",
            "git.push",
            None,
            Some(Outcome::Correspondence),
            false,
        ),
        ("verified", "git.push", None, Some(Outcome::Applied), false),
    ];
    for (name, kind, role, end, release) in cases {
        let r = admit_retiring_case(&s, &prior, name, kind, role).await;
        let owned = || version_slot_owners(&lab, &r);
        assert_eq!(owned(), "1");
        if let Some(end) = end {
            Box::pin(exercise_retiring_claim(train, &s, &r, end, &owned)).await;
        }
        if name == "partial" {
            assert_held_version_conflict(train, &lab, false).await;
        }
        let closed = close_retirement_case(train, &s, &r, release).await;
        assert_eq!(closed.version_disposition().released, release, "{name}");
        assert_eq!(owned(), if release { "0" } else { "1" }, "{name}");
        if name == "partial" {
            assert_held_version_conflict(train, &lab, true).await;
        } else if name == "published" {
            assert_frozen_version_conflict(train, &lab, &closed).await;
        }
    }
    host.shutdown().await.unwrap();
}

async fn close_retirement_case(
    train: &TrainHost,
    s: &Session,
    r: &RoundCapture,
    release: bool,
) -> RoundCapture {
    let name = &r.membership.round;
    if name == "verified" {
        return s
            .lock(name, &r.head)
            .await
            .unwrap()
            .append(Entry::Closed {
                closure: Closure::Verified {
                    probes: BTreeMap::new(),
                    read_at_ms: clock(),
                },
            })
            .await
            .unwrap();
    }
    let result = train.retire(name).await.unwrap();
    assert_eq!(
        result.pointer("/version_disposition/released"),
        Some(&json!(release)),
        "{name}: {result}"
    );
    train.status(name).await.unwrap()
}

async fn assert_frozen_version_conflict(train: &TrainHost, lab: &Lab, closed: &RoundCapture) {
    use critx_state::release::{Operation, VersionUse};
    assert!(closed.steps.get("first").unwrap().in_flight.is_empty());
    let name = &closed.membership.round;
    let file = lab.0.join("state/bindings-lab.json");
    let mut updated: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    updated.as_object_mut().unwrap().insert(
        "operations".into(),
        json!({"local-fixture":{"one":"hosted_draft"}}),
    );
    fs::write(file, updated.to_string()).unwrap();

    let closed = train.status(name).await.unwrap();
    let member = closed.membership.steps.get("first").unwrap();
    assert_eq!(member.operation, Some(Operation::HostedPublication));
    assert_eq!(member.version_use, Some(VersionUse::Spends));
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let desc = description(name, "other-one", "other-two", "1").to_string();
    let refused = train
        .start(
            "following-published",
            desc.as_bytes(),
            &pins,
            "lab",
            Some(name),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::CoordinateReserved);
    let message = refused.to_string();
    assert!(
        message.contains("first at local-fixture one: Applied"),
        "{message}"
    );
    assert!(!message.contains("outstanding fences"), "{message}");
}

async fn assert_held_version_conflict(train: &TrainHost, lab: &Lab, closed: bool) {
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let desc = description("partial", "other-one", "other-two", "1").to_string();
    let refused = train
        .start("following-held", desc.as_bytes(), &pins, "lab", None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::CoordinateReserved);
    let message = refused.to_string();
    assert!(
        message.contains("first at local-fixture one") && message.contains("outstanding fences"),
        "{message}"
    );
    let next = if closed {
        "This round is closed; use a new version."
    } else {
        "Resolve these before retiring if you need this version."
    };
    assert!(message.contains(next), "{message}");
    let linked = train
        .start(
            "following-held",
            desc.as_bytes(),
            &pins,
            "lab",
            Some("partial"),
        )
        .await
        .unwrap_err();
    if closed {
        assert!(linked.to_string().contains(next));
    } else {
        assert_eq!(linked.code, Code::InvalidInput);
    }
    assert_eq!(
        train.status("following-held").await.unwrap_err().code,
        Code::RoundMissing
    );
}

fn version_slot_owners(lab: &Lab, r: &RoundCapture) -> String {
    let m = &r.membership;
    let key = canonical_json_bytes(&("release", &m.environment, &m.product, &m.version)).unwrap();
    let slot = format!("@train-slot/{}", Digest::from_bytes(&key));
    lab.sql(&format!("SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id='{slot}' AND digest='{}' AND body=convert_to('{}','UTF8')",r.genesis,m.round))
}

async fn admit_retiring_case(
    s: &Session,
    prior: &RoundCapture,
    name: &str,
    kind: &str,
    role: Option<critx_state::release::Operation>,
) -> RoundCapture {
    let mut m = prior.membership.clone();
    m.round = name.into();
    m.product = name.into();
    m.steps.retain(|k, _| k == "first");
    m.probes.clear();
    m.batches.clear();
    let member = m.steps.get_mut("first").unwrap();
    member.kind = kind.into();
    member.version_use = role
        .as_ref()
        .map(critx_state::release::Operation::version_use);
    member.operation = role;
    member.needs.clear();
    m.registrations.insert(
        kind.into(),
        super::super::targets::registration(kind, Digest::from_bytes(kind.as_bytes())).unwrap(),
    );
    s.state
        .store
        .admit_round(s.access(), m, prior.revision.clone())
        .await
        .unwrap()
}

async fn exercise_retiring_claim(
    train: &TrainHost,
    s: &Session,
    r: &RoundCapture,
    end: Outcome,
    owned: impl Fn() -> String,
) {
    let name = r.membership.round.as_str();
    let lock = s.lock(name, &r.head).await.unwrap();
    let prepared = observation(None, 0, Outcome::Prepared, None);
    let ready = lock
        .append(Entry::Observation { observed: prepared })
        .await
        .unwrap();
    let (sheet, text) = Lab::answer(&ready, &["first"], true, None, clock(), "fixture");
    let answered = s
        .lock(name, &r.head)
        .await
        .unwrap()
        .record_answer(sheet, text)
        .await
        .unwrap();
    let mut lock = s.lock(name, &r.head).await.unwrap();
    let now = lock.now().await.unwrap();
    let effect = Digest::from_bytes(&canonical_json_bytes(&(name, &r.head, "first")).unwrap());
    let c = Claim {
        worker: r.membership.worker.clone(),
        attempt: 1,
        fence: answered.sequence + 1,
        claimed_at_ms: now,
        lease_until_ms: now
            + if end == Outcome::Returned {
                300
            } else {
                60_000
            },
        intent: Intent {
            step: "first".into(),
            effect,
            target: r.membership.steps.get("first").unwrap().target.clone(),
            before: None,
            after: Digest::from_bytes(b"result"),
            request: None,
            sealed: vec![bytes("payload", b"1")],
            coverage: answered.coverage("first", now).cloned(),
        },
    };
    lock.append(Entry::Intent {
        claim: Box::new(c.clone()),
    })
    .await
    .unwrap();
    assert_eq!(
        train.retire(name).await.unwrap_err().code,
        Code::ClaimUnresolved
    );
    assert_eq!(owned(), "1");
    let observed = |outcome| {
        let mut o = observation(Some("first".into()), c.fence, outcome, None);
        o.evidence = vec![bytes("reading", b"stand-in destination")];
        if outcome.satisfies() {
            o.state = Some(c.intent.after.clone());
        }
        if outcome == Outcome::Applied {
            o.correlation = c.intent.effect.to_string();
        }
        if outcome == Outcome::NotApplied {
            o.retry_after_ms = Some(now + 1);
        }
        o
    };
    if name == "earlier" || end == Outcome::Returned {
        s.lock(name, &r.head)
            .await
            .unwrap()
            .append(Entry::Observation {
                observed: observed(Outcome::Uncertain),
            })
            .await
            .unwrap();
    }
    if end == Outcome::Returned {
        past(c.lease_until_ms).await;
        s.lock(name, &r.head)
            .await
            .unwrap()
            .return_claim("first", c.fence, None, bytes("absent", b"read"))
            .await
            .unwrap();
    } else {
        s.lock(name, &r.head)
            .await
            .unwrap()
            .append(Entry::Observation {
                observed: observed(end),
            })
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn following_admissions_race_without_changing_the_predecessor() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let input = |v, name| {
        description("product", &format!("{name}-one"), &format!("{name}-two"), v).to_string()
    };
    let a = input("1", "a");
    let b = input("2", "b");
    let d = input("3", "d");
    train
        .start("A", a.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    let refused = train
        .start("B", b.as_bytes(), &pins, "lab", Some("A"))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::InvalidInput);
    assert!(
        refused
            .to_string()
            .contains("choose a retired round as the predecessor")
    );
    assert_eq!(
        train.status("B").await.unwrap_err().code,
        Code::RoundMissing
    );
    let close = train.retire("A").await.unwrap();
    assert_eq!(
        close.pointer("/version_disposition/released"),
        Some(&json!(true))
    );
    let intervening = train
        .start("C", a.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    assert!(
        train
            .start("B", a.as_bytes(), &pins, "lab", Some("A"))
            .await
            .unwrap_err()
            .to_string()
            .contains("round C")
    );
    assert_eq!(train.status("A").await.unwrap().current_follower, None);
    let (b1, b2) = tokio::join!(
        train.start("B", b.as_bytes(), &pins, "lab", Some("A")),
        train.start("D", d.as_bytes(), &pins, "lab", Some("A"))
    );
    assert_ne!(b1.is_ok(), b2.is_ok());
    let (winner, loser, desc) = if b1.is_ok() {
        ("B", "D", &b)
    } else {
        ("D", "B", &d)
    };
    assert!(train.status(loser).await.is_err());
    let attached = train
        .start(winner, desc.as_bytes(), &pins, "lab", Some("A"))
        .await
        .unwrap();
    assert!(
        train
            .start(winner, desc.as_bytes(), &pins, "lab", None)
            .await
            .is_err()
    );
    assert_eq!(
        attached.membership.follows.as_ref().unwrap().final_head,
        train.status("A").await.unwrap().head
    );
    let after = train.status("A").await.unwrap();
    assert_eq!(after.current_follower.as_deref(), Some(winner));
    assert_eq!(close.get("sequence"), Some(&json!(after.sequence)));
    assert_eq!(lab.sql(&format!("SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id LIKE '@train-slot/%' AND body=convert_to('{loser}','UTF8')")), "0");
    assert_eq!(
        train.status("C").await.unwrap().genesis,
        intervening.genesis
    );
    train.retire("C").await.unwrap();
    let (left, right) = tokio::join!(
        train.start("X", a.as_bytes(), &pins, "lab", None),
        train.start("Y", a.as_bytes(), &pins, "lab", None)
    );
    assert_ne!(left.is_ok(), right.is_ok());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn lifecycle_reservation_is_replayed_and_released_atomically() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let pins = fs::read(lab.0.join("pins")).unwrap();
    let old = description("prior", "old-one", "old-two", "1").to_string();
    let prior = train
        .start("prior", old.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    let replay = train
        .start("prior", old.as_bytes(), &pins, "lab", None)
        .await
        .unwrap();
    assert_eq!(prior.genesis, replay.genesis);
    let s = train.session(Permission::Manage).unwrap();
    let retire = || Entry::Closed {
        closure: Closure::Retired,
    };
    s.lock("prior", &prior.head)
        .await
        .unwrap()
        .append(retire())
        .await
        .unwrap();
    // Exercise the reservation layer directly with two membership rows at the one destination.
    let mut m = prior.membership;
    m.round = "pair".into();
    for kind in ["transfer.create", "transfer.delete"] {
        m.registrations.insert(
            kind.into(),
            super::super::targets::registration(kind, Digest::from_bytes(kind.as_bytes())).unwrap(),
        );
    }
    let first = m.steps.get_mut("first").unwrap();
    first.kind = "transfer.create".into();
    let target = first.target.clone();
    let second = m.steps.get_mut("second").unwrap();
    second.kind = "transfer.delete".into();
    second.target = target;
    let slots = || {
        lab.sql(&format!(
        "SELECT count(*) FROM {SCHEMA}.critx_ledger WHERE id LIKE '@train-slot/%' AND body=convert_to('pair','UTF8')"
    ))
    };
    let r = s
        .state
        .store
        .admit_round(s.access(), m.clone(), prior.revision.clone())
        .await
        .unwrap();
    assert_eq!(slots(), "3"); // round, version, one destination
    let replay = s
        .state
        .store
        .admit_round(s.access(), m, prior.revision)
        .await
        .unwrap();
    assert_eq!(r.genesis, replay.genesis);
    assert!(
        s.lock("pair", &r.head)
            .await
            .unwrap()
            .append_all([retire(), retire()])
            .await
            .is_err()
    );
    let after = train.status("pair").await.unwrap();
    assert_eq!(after.sequence, r.sequence);
    assert_eq!(after.closure, None);
    assert_eq!(slots(), "3");
    s.lock("pair", &r.head)
        .await
        .unwrap()
        .append(retire())
        .await
        .unwrap();
    assert_eq!(slots(), "1"); // the round name remains
    let refused = s
        .lock("pair", &r.head)
        .await
        .unwrap()
        .append(retire())
        .await
        .unwrap_err();
    assert_eq!(Refusal::provider(refused).code, Code::HistoryConflict);
    assert_eq!(slots(), "1");
    host.shutdown().await.unwrap();
}

/// The journal's general route cannot commit a return of a held write, even one the journal
/// would accept from the reconciliation route: an expired claim of the harmless kind, read at its
/// frozen precondition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn the_general_route_cannot_return_a_held_claim() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    harmless(&lab, "guard");
    run(&lab, &start("guard", "guard", "1"), 0);
    lab.record(train, "guard", HARMLESS_ROWS, true, None).await;
    // A worker writes the tag, then sends the upload, whose reply is lost.
    run(&lab, &resume("guard", "5"), 0);
    let r = train.status("guard").await.unwrap();
    let c = r.steps.get("first").unwrap().claim.clone().unwrap();
    let s = train.session(Permission::Manage).unwrap();
    past(c.lease_until_ms + 50).await;
    let held = train.status("guard").await.unwrap();
    assert_eq!(
        held.steps
            .get("first")
            .unwrap()
            .observed
            .as_ref()
            .unwrap()
            .outcome,
        Outcome::Uncertain
    );
    let reading = bytes("reading", b"local file observation");
    let raw = Entry::Returned {
        step: "first".into(),
        fence: c.fence,
        at_ms: c.lease_until_ms + 1,
        state: c.intent.before.clone(),
        evidence: reading.clone(),
    };
    let general = s.lock("guard", &held.head).await.unwrap().append(raw).await;
    assert!(general.is_err(), "the general route committed a return");
    assert_eq!(train.status("guard").await.unwrap().sequence, held.sequence);
    let returned = s
        .lock("guard", &held.head)
        .await
        .unwrap()
        .return_claim("first", c.fence, c.intent.before.clone(), reading)
        .await
        .unwrap();
    assert_eq!(
        returned
            .steps
            .get("first")
            .unwrap()
            .observed
            .as_ref()
            .unwrap()
            .outcome,
        Outcome::Returned
    );
    // Retiring names the returned upload: its earlier request may still arrive.
    let retired = train.retire("guard").await.unwrap();
    assert!(
        late_arrival(&retired, "first").starts_with(UPLOAD_LATE),
        "{retired}"
    );
    host.shutdown().await.unwrap();
    println!(
        "GUARD general_route=refused sequence_unchanged=true reconciliation_route=returned retire_names_returned=first"
    );
}
/// A lookup in a history with a gap is refused; it never reports "not journaled".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn a_lookup_in_a_history_with_a_gap_is_refused() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    fixture(&lab, "lookup");
    run(&lab, &start("lookup", "lookup", "1"), 0);
    let r = train.status("lookup").await.unwrap();
    let (sheet, text) = Lab::answer(&r, ROWS, false, None, clock(), "deny");
    train
        .record_answer("lookup", &r.head, sheet, text.clone())
        .await
        .unwrap();
    let id = serde_json::from_str::<Value>(&text)
        .unwrap()
        .get("id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let digest = Digest::from_bytes(text.as_bytes());
    let found = train.find_answer("lookup", &id, &digest).await.unwrap();
    let sequence = found.by_digest.unwrap();
    // A later answer follows, so the answer's row is inside the history.
    let r = train.status("lookup").await.unwrap();
    let (sheet, later) = Lab::answer(&r, ROWS, true, None, clock(), "allow");
    train
        .record_answer("lookup", &r.head, sheet, later)
        .await
        .unwrap();
    // The row that holds the answer goes missing: a gap in the history.
    lab.sql(&format!(
        "DELETE FROM {SCHEMA}.critx_ledger WHERE id='@train/{}/{sequence}'",
        Digest::from_bytes(b"lookup")
    ));
    let refusal = train.find_answer("lookup", &id, &digest).await.unwrap_err();
    assert_eq!(refusal.code, Code::HistoryConflict);
    host.shutdown().await.unwrap();
    println!("LOOKUP gap=history_conflict");
}
#[tokio::test]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn interrupted_enqueue_stays_fenced_without_a_visible_instance() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    fixture(&lab, "interrupted");
    run(&lab, &start("interrupted", "interrupted", "0"), 0);
    let status = ["status", "interrupted"];
    let before = run(&lab, &status, 0);
    let instance = at(&before, "/result/instance").as_str().unwrap();
    let queue = format!("{SCHEMA}.orchestrator_queue WHERE instance_id='{instance}'");
    assert_eq!(lab.sql(&format!("DELETE FROM {queue} RETURNING 1")), "1");
    run(&lab, &resume("interrupted", "0"), 3);
    assert_eq!(run(&lab, &status, 0), before);
    assert_eq!(lab.sql(&format!("SELECT count(*) FROM {queue}")), "0");
    assert!(!tmp.path().join("state/execution.lock").exists());
    // The marker must identify this admission, not merely occupy the instance key.
    lab.sql(&format!(
        "UPDATE {SCHEMA}.critx_ledger SET digest='{}' WHERE id='@train-instance/{instance}'",
        Digest::from_bytes(b"other genesis")
    ));
    for args in [status.as_slice(), &resume("interrupted", "0")] {
        refused(&lab, args, "history_conflict", "inspect the original round");
    }
    assert_eq!(lab.sql(&format!("SELECT count(*) FROM {queue}")), "0");
}

fn admission(lab: &Lab) {
    fixture(lab, "pending");
    let args = start("pending", "pending", "0");
    let a = child(lab, &args);
    let b = child(lab, &args);
    let mut exits = [
        result(a.wait_with_output().unwrap(), &args).0,
        result(b.wait_with_output().unwrap(), &args).0,
    ];
    exits.sort_unstable();
    assert_eq!(exits, [0, 3]);
    let id = format!("train-{}", Digest::from_bytes(b"pending"));
    assert_eq!(
        lab.sql(&format!(
            "SELECT count(*) FROM {SCHEMA}.orchestrator_queue WHERE instance_id='{id}'"
        )),
        "1"
    );
    lab.sql(&format!(
        "DELETE FROM {SCHEMA}.orchestrator_queue WHERE instance_id='{id}'"
    ));
    let v = run(lab, &start("pending", "pending", "1"), 3);
    assert_eq!(at(&v, "/provider_history"), "pending");
    assert_eq!(at(&v, "/error/code"), "provider_history_pending");
    let msg = at(&v, "/error/message").as_str().unwrap();
    for part in [
        "orchestrator_queue",
        "restore that history",
        "retire this round",
        "never enqueue a replacement",
    ] {
        assert!(msg.contains(part));
    }
    assert_eq!(
        lab.sql(&format!(
            "SELECT count(*) FROM {SCHEMA}.orchestrator_queue WHERE instance_id='{id}'"
        )),
        "0"
    );
    run(lab, &["retire", "pending"], 0);
    refused(
        lab,
        &["status", "missing"],
        "round_missing",
        "if previously admitted",
    );
    refused(
        lab,
        &resume("missing", "0"),
        "round_missing",
        "check round missing",
    );
    let mut d = description("missing", "one", "two", "1");
    // A kind this composition does not install.
    *d.pointer_mut("/steps/0").unwrap() = json!({"id":"read","kind":"release.verify","needs":[],"inputs":[],"outputs":[],"params":{"unit":"guide"}});
    doc(lab, "missing", &d);
    refused(
        lab,
        &start("missing", "missing", "0"),
        "missing_attachment",
        "release.verify",
    );
    refused(
        lab,
        &["status", "missing"],
        "round_missing",
        "check round missing",
    );
}
async fn interrupted(lab: &Lab, train: &TrainHost) {
    doc(
        lab,
        "atlas",
        &description("atlas", "refs/heads/main", "guide-access", "1"),
    );
    run(lab, &start("atlas", "atlas", "0"), 0);
    refused(
        lab,
        &["verify", "atlas"],
        "obligations_outstanding",
        "outstanding",
    );
    lab.record(train, "atlas", ROWS, true, None).await;
    let mut sender = child(lab, &resume("atlas", "90"));
    wait_for(|| lab.0.join("session-dropped").exists());
    let live = run(lab, &resume("atlas", "0"), 0);
    assert!(at(&live, "/result/steps/first/observed").is_null());
    let end = at(&live, "/result/steps/first/claim/lease_until_ms")
        .as_u64()
        .unwrap();
    assert!(clock() < end);
    refused(
        lab,
        &resume("atlas", "1"),
        "worker_busy",
        &format!("PID {}", sender.id()),
    );
    refused(
        lab,
        &["retire", "atlas"],
        "claim_unresolved",
        "send may be in progress",
    );
    assert_eq!(lab.count("refs/heads/main"), 1);
    fs::write(lab.0.join("finish-send"), b"finish").unwrap();
    assert_eq!(sender.wait().unwrap().code(), Some(87));
    fs::write(lab.0.join("lag"), b"lag").unwrap();
    tokio::time::sleep(Duration::from_millis(end.saturating_sub(clock()) + 1)).await;
    let lag = run(lab, &resume("atlas", "0"), 0);
    assert_eq!(
        at(&lag, "/result/steps/first/observed/outcome"),
        "uncertain"
    );
    fs::remove_file(lab.0.join("lag")).unwrap();
    let restored = run(lab, &resume("atlas", "0"), 0);
    assert_eq!(
        at(&restored, "/result/steps/first/observed/outcome"),
        "applied"
    );
    assert!(at(&restored, "/result/steps/second/claim").is_null());
    fs::write(lab.0.join("dest/guide-access"), b"sibling\n1").unwrap();
    fs::write(lab.0.join("release-sibling"), b"ready").unwrap();
    let done = run(lab, &resume("atlas", "100"), 0);
    assert_eq!(
        at(&done, "/result/steps/second/observed/outcome"),
        "correspondence"
    );
    let id = format!("train-{}", Digest::from_bytes(b"atlas"));
    assert_eq!(
        lab.sql(&format!(
            "SELECT count(*) FROM {SCHEMA}.executions WHERE instance_id='{id}'"
        )),
        "1"
    );
    assert_eq!(
        (lab.count("refs/heads/main"), lab.count("guide-access")),
        (1, 0)
    );
    println!(
        "RESTART session_dropped=true live_claim_unresolved=true controller_exit=87 delayed_readback=uncertain settled=applied original_executions=1 sends=1 sibling=correspondence sibling_sends=0"
    );
}
async fn reservations(lab: &Lab, train: &TrainHost) {
    doc(
        lab,
        "partial",
        &description("another", "a-free", "refs/heads/main", "1"),
    );
    refused(
        lab,
        &start("partial", "partial", "0"),
        "coordinate_reserved",
        "atlas",
    );
    doc(
        lab,
        "free",
        &description("another", "a-free", "z-free", "1"),
    );
    run(lab, &start("free", "free", "0"), 0);
    run(lab, &["retire", "free"], 0);
    run(lab, &start("free", "free-again", "0"), 0);
    fs::write(lab.0.join("lag"), b"lag").unwrap();
    refused(
        lab,
        &["verify", "atlas"],
        "destination_unavailable",
        "readback unavailable",
    );
    fs::remove_file(lab.0.join("lag")).unwrap();
    let verified = run(lab, &["verify", "atlas"], 0);
    assert_eq!(
        at(&verified, "/result/probes/readable"),
        &json!(bytes("probe", b"1"))
    );
    assert_eq!(at(&verified, "/result/recorded"), &json!(false));
    // A closed round's verification is the record of what was read then, with its time.
    let again = run(lab, &["verify", "atlas"], 0);
    assert_eq!(at(&again, "/result/recorded"), &json!(true));
    assert_eq!(
        at(&again, "/result/read_at_ms"),
        at(&verified, "/result/read_at_ms")
    );
    refused(
        lab,
        &start("atlas", "repeat", "0"),
        "coordinate_reserved",
        "atlas",
    );
    doc(
        lab,
        "v2",
        &description("atlas", "refs/heads/main", "guide-access", "2"),
    );
    run(lab, &start("v2", "v2", "0"), 0);
    lab.record(train, "v2", ROWS, true, None).await;
    let v = run(lab, &resume("v2", "20"), 0);
    assert_eq!(at(&v, "/result/steps/first/observed/outcome"), "applied");
    run(lab, &["verify", "v2"], 0);
    refused(
        lab,
        &start("v2", "v2-again", "0"),
        "coordinate_reserved",
        "v2",
    );
    assert_eq!(
        fs::read(lab.0.join("dest/refs/heads/main")).unwrap().last(),
        Some(&b'2')
    );
}
/// A key a provider's text might be retained under, naming a person.
const PRIVATE_KEY: &str = "customers/alice/private-notes";
/// What the upload's kind declares for a late arrival.
const UPLOAD_LATE: &str = "a late arrival publishes the sealed version";
/// What a retirement result says a late arrival of `member`'s earlier request does.
fn late_arrival<'a>(retired: &'a Value, member: &str) -> &'a str {
    retired
        .pointer(&format!("/may_still_arrive/{member}"))
        .and_then(Value::as_str)
        .unwrap()
}
fn step<'a>(v: &'a Value, member: &str, field: &str) -> &'a Value {
    at(v, &format!("/result/steps/{member}/{field}"))
}
fn lease_end(v: &Value) -> u64 {
    step(v, "first", "claim/lease_until_ms").as_u64().unwrap()
}
async fn past(end: u64) {
    tokio::time::sleep(Duration::from_millis(end.saturating_sub(clock()) + 1)).await;
}
async fn uncertain_and_retry(lab: &Lab, train: &TrainHost) {
    const HELD: [&str; 5] = ["delayed", "lost", "timeout", "abandoned", "echo"];
    for id in HELD.iter().chain(&["retry"]) {
        fixture(lab, id);
        run(lab, &start(id, id, "0"), 0);
        lab.record(train, id, ROWS, true, None).await;
    }
    let result = run(lab, &resume("retry", "40"), 0);
    assert_eq!(at(&result, "/result/steps/first/claim/attempt"), 2);
    let observer = train.session(Permission::Observe).unwrap();
    let history = observer
        .state
        .store
        .round_history("retry", observer.access())
        .await
        .unwrap();
    let earliest = history
        .iter()
        .find_map(|e| match &e.entry {
            Entry::Observation { observed } if observed.outcome == Outcome::NotApplied => {
                observed.retry_after_ms
            }
            _ => None,
        })
        .unwrap();
    assert!(
        at(&result, "/result/steps/first/claim/claimed_at_ms")
            .as_u64()
            .unwrap()
            >= earliest
    );
    run(lab, &["retire", "retry"], 0);
    run(lab, &start("retry", "retry-again", "0"), 0);
    assert_eq!(lab.count("retry-one"), 2);
    let mut ends = BTreeMap::new();
    for id in HELD {
        let v = run(lab, &resume(id, "2"), 0);
        assert_eq!(step(&v, "first", "observed/outcome"), "uncertain");
        assert!(step(&v, "second", "claim").is_null());
        assert_eq!(lab.count(&format!("{id}-one")), 1);
        ends.insert(id, lease_end(&v));
    }
    println!(
        "RESTART prior_after_accept=uncertain accepted_calls=1 lost_reply_calls=1 timeout_calls=1 typed_refusal_calls=2"
    );
    held_writes_leave(lab, train, &ends).await;
}
/// What lets a held write leave: the destination shows it, the owner answers a row that says it
/// may have arrived, or the round is retired with its version kept. Nothing else.
async fn held_writes_leave(lab: &Lab, train: &TrainHost, ends: &BTreeMap<&str, u64>) {
    // Reconciliation reads a held write only after its lease.
    past(ends.values().copied().max().unwrap()).await;
    // The destination shows the write after all: applied, with one send.
    let v = run(lab, &["status", "delayed"], 0);
    let effect = step(&v, "first", "claim/intent/effect").as_str().unwrap();
    fs::write(lab.0.join("dest/delayed-one"), format!("{effect}\n1")).unwrap();
    let v = run(lab, &resume("delayed", "0"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "applied");
    assert_eq!(lab.count("delayed-one"), 1);
    // A lost reply for a kind whose second send is not harmless: held after the lease, with
    // what a sheet row needs, and nothing sent.
    let v = run(lab, &resume("lost", "0"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "uncertain");
    let held = at(&v, "/result/held/first");
    assert_eq!(held["fence"], step(&v, "first", "claim/fence").clone());
    // What was read after the lost reply: the destination was read and holds nothing.
    assert_eq!(held.pointer("/last_read/read"), Some(&json!("absent")));
    assert!(
        held["second_send"]
            .as_str()
            .unwrap()
            .contains("another deployment version")
    );
    assert_eq!(lab.count("lost-one"), 1);
    // The owner allows the row that says the write may have arrived: one new attempt.
    lab.record(train, "lost", &["first"], true, None).await;
    let v = run(lab, &resume("lost", "30"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "applied");
    assert_eq!(step(&v, "first", "claim/attempt"), 2);
    assert_eq!(step(&v, "second", "observed/outcome"), "applied");
    assert_eq!(lab.count("lost-one"), 2);
    // Retiring a held write keeps its version: the send was invoked.
    let v = run(lab, &resume("abandoned", "0"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "uncertain");
    let retired = run(lab, &["retire", "abandoned"], 0);
    assert!(late_arrival(at(&retired, "/result"), "first").starts_with("a late arrival creates"));
    assert_eq!(at(&retired, "/result/destinations_released"), &json!(true));
    refused(
        lab,
        &start("abandoned", "abandoned-again", "0"),
        "coordinate_reserved",
        "abandoned",
    );
    // Exact bytes without attribution after a send: retirement keeps the version.
    fs::write(lab.0.join("dest/echo-one"), b"someone-else\n1").unwrap();
    let v = run(lab, &resume("echo", "0"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "correspondence");
    run(lab, &["retire", "echo"], 0);
    refused(
        lab,
        &start("echo", "echo-again", "0"),
        "coordinate_reserved",
        "echo",
    );
    // A send whose outcome is unknown stays held, and nothing is sent again.
    let v = run(lab, &resume("timeout", "0"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "uncertain");
    assert_eq!(lab.count("timeout-one"), 1);
    println!(
        "UNCERTAIN delayed=applied delayed_sends=1 lost=held_then_owner_allowed_then_applied lost_calls=2 abandoned=held_retired_version_kept echo=correspondence_retired_version_kept timeout=held timeout_calls=1"
    );
}
/// The journal's general route accepts after uncertain only destination evidence.
async fn journal_routes(train: &TrainHost) {
    let r = train.status("timeout").await.unwrap();
    let c = r.steps.get("first").unwrap().claim.clone().unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let lock = || s.lock("timeout", &r.head);
    let raw = Entry::Returned {
        step: "first".into(),
        fence: c.fence,
        at_ms: c.lease_until_ms,
        state: None,
        evidence: bytes("reading", b"local file observation"),
    };
    assert!(matches!(
        lock().await.unwrap().append(raw).await.map_err(critx_duroxide::Error::from),
        Err(critx_duroxide::Error::Invalid(m)) if m.contains("only through reconciliation")
    ));
    let mut refusal = observation(Some("first".into()), c.fence, Outcome::NotApplied, None);
    refusal.evidence.push(bytes("refused", b"late refusal"));
    refusal.retry_after_ms = Some(c.lease_until_ms + 1);
    assert!(
        lock()
            .await
            .unwrap()
            .append(Entry::Observation { observed: refusal })
            .await
            .is_err()
    );
    let mut empty = observation(Some("first".into()), c.fence, Outcome::Correspondence, None);
    empty.state = Some(c.intent.after.clone());
    empty.evidence.push(bytes("receipt", b""));
    assert!(
        lock()
            .await
            .unwrap()
            .append(Entry::Observation { observed: empty })
            .await
            .is_err()
    );
    // Even the reconciliation route cannot return a write whose second send is not harmless.
    assert!(
        lock()
            .await
            .unwrap()
            .return_claim("first", c.fence, None, bytes("reading", b"read"))
            .await
            .is_err()
    );
    assert_eq!(train.status("timeout").await.unwrap().sequence, r.sequence);
    println!(
        "ROUTES raw_return=refused notapplied_after_uncertain=refused zero_length_evidence=refused return_of_other_kind=refused"
    );
}
/// With the first request on its way and its lease live by the ledger's clock, a controller
/// whose clock is an hour ahead neither reads nor settles it, and cannot retire the round.
async fn live_lease(lab: &Lab, ahead_train: &TrainHost, id: &str) -> Claim {
    wait_long(|| lab.0.join(format!("session-dropped-{id}")).exists());
    let round = ahead_train.status(id).await.unwrap();
    let sent_claim = round.steps.get("first").unwrap().claim.clone().unwrap();
    assert!(round.steps.get("first").unwrap().observed.is_none());
    assert!(ahead() > sent_claim.lease_until_ms && clock() < sent_claim.lease_until_ms);
    let reads = lab.reads(id);
    let round = Box::pin(ahead_train.resume(&round)).await.unwrap();
    assert!(round.steps.get("first").unwrap().observed.is_none());
    assert_eq!(lab.reads(id), reads);
    assert_eq!(
        ahead_train.retire(id).await.unwrap_err().code,
        Code::ClaimUnresolved
    );
    sent_claim
}
/// A request stays on its way past its lease while a second controller, whose clock runs an
/// hour ahead, reconciles. Leases are decided by the ledger's clock.
async fn race(lab: &Arc<Lab>, train: &TrainHost) {
    let other = ReleaseHost::open_with_train(&lab.options(), lab.installed_ahead())
        .await
        .unwrap();
    let ahead_train = other.train();
    for id in ["race-hold", "race-late", "race-early"] {
        if id == "race-hold" {
            fixture(lab, id);
        } else {
            harmless(lab, id);
        }
        run(lab, &start(id, id, "1"), 0);
        let rows = if id == "race-hold" {
            ROWS
        } else {
            HARMLESS_ROWS
        };
        lab.record(train, id, rows, true, None).await;
        let mut sender = child(lab, &resume(id, "120"));
        let sent_claim = Box::pin(live_lease(lab, ahead_train, id)).await;
        past(sent_claim.lease_until_ms + 200).await;
        let current = ahead_train.status(id).await.unwrap();
        let round = Box::pin(ahead_train.resume(&current)).await.unwrap();
        let first = round.steps.get("first").unwrap().observed.clone().unwrap();
        let dest = lab.0.join(format!("dest/{id}-one"));
        let intended = format!("{}\n1", sent_claim.intent.effect);
        let finish = |sender: &mut Child| {
            fs::write(lab.0.join(format!("finish-send-{id}")), b"finish").unwrap();
            assert_eq!(sender.wait().unwrap().code(), Some(87));
            fs::read_to_string(lab.0.join(format!("arrived-{id}"))).unwrap()
        };
        let manage = ahead_train.session(Permission::Manage).unwrap();
        match id {
            "race-hold" => {
                // Not harmless: nothing is sent, the member is held, and retirement keeps
                // the version while the request is still on its way.
                assert_eq!(first.outcome, Outcome::Uncertain);
                assert!(round.held.contains_key("first"));
                assert!(
                    ahead_train
                        .claim(&manage, id, &round.head, "first")
                        .await
                        .unwrap()
                        .is_none()
                );
                let retired = ahead_train.retire(id).await.unwrap();
                assert!(late_arrival(&retired, "first").starts_with("a late arrival creates"));
                refused(
                    lab,
                    &start(id, "race-hold-again", "0"),
                    "coordinate_reserved",
                    id,
                );
                assert_eq!(finish(&mut sender), "written");
                assert_eq!(lab.count(&format!("{id}-one")), 1);
            }
            "race-late" => {
                // Harmless: B returns the write to its intent and sends it again; the earlier
                // request arrives last and is refused without changing the destination.
                assert_eq!(first.outcome, Outcome::Returned);
                let again = ahead_train
                    .claim(&manage, id, &round.head, "first")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(again.attempt, 2);
                ahead_train
                    .observe(&manage, id, &round.head, &again, Some(&|| false))
                    .await
                    .unwrap();
                let seen = run(lab, &["status", id], 0);
                assert_eq!(step(&seen, "first", "observed/outcome"), "applied");
                // Retired now, while the first request is still on its way: it is named.
                let retired = ahead_train.retire(id).await.unwrap();
                assert!(late_arrival(&retired, "first").starts_with(UPLOAD_LATE));
                assert_eq!(finish(&mut sender), "refused");
                assert_eq!(lab.count(&format!("{id}-one")), 2);
            }
            _ => {
                // Harmless: the earlier request arrives after the return and before the next
                // attempt, which then finds the write applied and sends nothing.
                assert_eq!(first.outcome, Outcome::Returned);
                assert_eq!(finish(&mut sender), "written");
                let again = ahead_train
                    .claim(&manage, id, &round.head, "first")
                    .await
                    .unwrap()
                    .unwrap();
                ahead_train
                    .observe(&manage, id, &round.head, &again, Some(&|| false))
                    .await
                    .unwrap();
                let seen = run(lab, &["status", id], 0);
                assert_eq!(step(&seen, "first", "observed/outcome"), "applied");
                assert_eq!(lab.count(&format!("{id}-one")), 1);
            }
        }
        assert_eq!(fs::read_to_string(&dest).unwrap(), intended);
    }
    other.shutdown().await.unwrap();
    println!(
        "RACE live_lease_with_clock_ahead=not_read_not_settled race-hold=held_retired_version_kept race-late=returned_resent_late_arrival_refused race-early=returned_late_arrival_applied_no_resend destination=intended"
    );
}
/// A fresh delivery whose readback before the send fails or shows another state sends nothing.
async fn readback_failures(lab: &Lab, train: &TrainHost) {
    for id in ["rb-error", "rb-other", "rb-wrong"] {
        fixture(lab, id);
        run(lab, &start(id, id, "1"), 0);
        lab.record(train, id, ROWS, true, None).await;
        let r = train.status(id).await.unwrap();
        let s = train.session(Permission::Manage).unwrap();
        let c = train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .unwrap();
        train
            .observe(&s, id, &r.head, &c, Some(&|| false))
            .await
            .unwrap();
        let v = run(lab, &["status", id], 0);
        assert_eq!(step(&v, "first", "observed/outcome"), "not_run");
        assert_eq!(at(&v, "/result/sent"), &json!([]));
        assert_eq!(lab.count(&format!("{id}-one")), 0);
    }
    println!("READBACK error=not_run other_state=not_run wrong_bytes=not_run sends=0");
}
/// The answer expires during a refusal's wait; a fresh allowance for the same bytes and
/// destination lets the member retry under the new coverage.
/// The owner can release a held write conditioned on absence only while its destination shows
/// nothing, and the hand-over sends only if it still does.
async fn release_at_the_absence_precondition(lab: &Lab, train: &TrainHost) {
    let id = "restored";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    let r = train.status(id).await.unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let first = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    train
        .observe(&s, id, &r.head, &first, Some(&|| false))
        .await
        .unwrap();
    let dest = lab.0.join(format!("dest/{id}-one"));
    let releasable = |round: &RoundCapture| round.held.get("first").unwrap().releasable;
    let released = |round: &RoundCapture| round.steps.get("first").unwrap().released;
    // The destination shows other content: not releasable, and an allow releases nothing.
    let held = train.status(id).await.unwrap();
    assert!(!releasable(&held));
    lab.record(train, id, &["first"], true, None).await;
    assert_eq!(released(&train.status(id).await.unwrap()), None);
    // The starting state is restored and read after the lease: releasable, released, claimed.
    fs::remove_file(&dest).unwrap();
    past(first.lease_until_ms + 50).await;
    train.observe(&s, id, &r.head, &first, None).await.unwrap();
    assert!(releasable(&train.status(id).await.unwrap()));
    lab.record(train, id, &["first"], true, None).await;
    let second = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    // The destination changes again before the hand-over: nothing is sent, the earlier claim is
    // back on record, and the row offers no release until the precondition is read again.
    fs::write(&dest, b"someone-else\nY").unwrap();
    train
        .observe(&s, id, &r.head, &second, Some(&|| false))
        .await
        .unwrap();
    let after = train.status(id).await.unwrap();
    assert_eq!(
        after
            .steps
            .get("first")
            .unwrap()
            .claim
            .as_ref()
            .unwrap()
            .fence,
        first.fence
    );
    assert!(!releasable(&after) && released(&after).is_none());
    assert!(
        train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(lab.count(&format!("{id}-one")), 1);
    // Nothing changes this time: exactly one more send.
    fs::remove_file(&dest).unwrap();
    train.observe(&s, id, &r.head, &first, None).await.unwrap();
    lab.record(train, id, &["first"], true, None).await;
    let third = train
        .claim(&s, id, &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    train
        .observe(&s, id, &r.head, &third, Some(&|| false))
        .await
        .unwrap();
    let v = run(lab, &["status", id], 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "applied");
    assert_eq!(lab.count(&format!("{id}-one")), 2);
    println!(
        "RELEASE other_content=not_releasable allow_released_nothing precondition_read=released changed_before_hand_over=not_run sends_then=1 unchanged=applied sends=2"
    );
}
async fn renewal(lab: &Lab, train: &TrainHost) {
    fixture(lab, "renew");
    run(lab, &start("renew", "renew", "1"), 0);
    let end = (clock() + 3000) / 1000 * 1000 + 1;
    lab.record(train, "renew", ROWS, true, Some(end)).await;
    let r = train.status("renew").await.unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let c = train
        .claim(&s, "renew", &r.head, "first")
        .await
        .unwrap()
        .unwrap();
    train
        .observe(&s, "renew", &r.head, &c, Some(&|| false))
        .await
        .unwrap();
    let v = run(lab, &["status", "renew"], 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "not_applied");
    past(end).await;
    lab.record(train, "renew", ROWS, true, None).await;
    let v = run(lab, &resume("renew", "30"), 0);
    assert_eq!(step(&v, "first", "observed/outcome"), "applied");
    assert_eq!(step(&v, "first", "claim/attempt"), 2);
    let renewed = step(&v, "first", "claim/intent/coverage/answer");
    assert_ne!(renewed, &json!(c.intent.coverage.as_ref().unwrap().answer));
    assert_eq!(renewed, at(&v, "/result/answers/first/answer"));
    println!("RENEWAL expired_during_wait=retried_under_new_coverage attempt=2");
}
/// A refusal without the provider's proof, or with a wait that is not after the claim, is held.
async fn refusals_before_admission(lab: &Lab, train: &TrainHost) {
    for id in ["empty-proof", "early-wait"] {
        fixture(lab, id);
        run(lab, &start(id, id, "1"), 0);
        lab.record(train, id, ROWS, true, None).await;
        let r = train.status(id).await.unwrap();
        let s = train.session(Permission::Manage).unwrap();
        let c = train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .unwrap();
        train
            .observe(&s, id, &r.head, &c, Some(&|| false))
            .await
            .unwrap();
        let v = run(lab, &["status", id], 0);
        assert_eq!(step(&v, "first", "observed/outcome"), "uncertain");
        assert!(step(&v, "first", "observed/retry_after_ms").is_null());
        assert_eq!(lab.count(&format!("{id}-one")), 1);
    }
}
async fn consent(lab: &Lab, train: &TrainHost) {
    for id in ["denied", "expired"] {
        fixture(lab, id);
        run(lab, &start(id, id, "1"), 0);
        let end = (clock() + 1800) / 1000 * 1000 + 1;
        lab.record(train, id, ROWS, true, (id == "expired").then_some(end))
            .await;
        let r = train.status(id).await.unwrap();
        let s = train.session(Permission::Manage).unwrap();
        let c = train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .unwrap();
        if id == "denied" {
            lab.record(train, id, &["first"], false, None).await;
        } else {
            tokio::time::sleep(Duration::from_millis(end.saturating_sub(clock()) + 1)).await;
        }
        train
            .observe(&s, id, &r.head, &c, Some(&|| false))
            .await
            .unwrap();
        let v = run(lab, &["status", id], 0);
        assert_eq!(at(&v, "/result/steps/first/observed/outcome"), "not_run");
        assert_eq!(lab.count(&format!("{id}-one")), 0);
    }
    fixture(lab, "attached");
    run(lab, &start("attached", "attached", "0"), 0);
    let args = resume("attached", "20");
    let worker = child(lab, &args);
    wait_for(|| {
        lab.sql(&format!(
            "SELECT count(*) FROM {SCHEMA}.executions WHERE instance_id='train-{}'",
            Digest::from_bytes(b"attached")
        )) == "1"
    });
    lab.record(train, "attached", ROWS, true, None).await;
    let (_, v) = result(worker.wait_with_output().unwrap(), &args);
    assert_eq!(at(&v, "/result/steps/second/observed/outcome"), "applied");
}
/// The recorder's call: answers are ordered by the owner's time and checked by the journal.
async fn answers(lab: &Lab, train: &TrainHost) {
    fixture(lab, "ordered");
    run(lab, &start("ordered", "ordered", "1"), 0);
    let r = train.status("ordered").await.unwrap();
    let given = clock();
    // An allow given now whose append does not commit; a denial given later is journaled.
    let (sheet, older_allow) = Lab::answer(&r, ROWS, true, None, given, "allow");
    let (deny_sheet, deny) = Lab::answer(&r, ROWS, false, None, given + 5, "deny");
    let refusal = |result: Result<RoundCapture, Refusal>| {
        let e = result.unwrap_err();
        (e.code, e.to_string())
    };
    train
        .record_answer("ordered", &r.head, deny_sheet.clone(), deny.clone())
        .await
        .unwrap();
    // A recorder whose append did not return looks its record up, read-only.
    let id_of = |text: &str| {
        serde_json::from_str::<Value>(text)
            .unwrap()
            .get("id")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned()
    };
    let found = train
        .find_answer(
            "ordered",
            &id_of(&deny),
            &Digest::from_bytes(deny.as_bytes()),
        )
        .await
        .unwrap();
    assert!(found.by_identifier.is_some() && found.by_identifier == found.by_digest);
    let absent = train
        .find_answer(
            "ordered",
            &id_of(&older_allow),
            &Digest::from_bytes(older_allow.as_bytes()),
        )
        .await
        .unwrap();
    assert_eq!(absent, AnswerLookup::default());
    missing_history(train, &id_of(&deny), &deny).await;
    // The older allow, sent afterwards with its own identifier, is refused.
    let (code, message) = refusal(
        train
            .record_answer("ordered", &r.head, sheet.clone(), older_allow)
            .await,
    );
    assert_eq!(code, Code::AnswerRefused);
    assert!(message.contains("not later"), "{message}");
    // Resending a record that was journaled is refused by its identifier.
    let (code, message) = refusal(
        train
            .record_answer("ordered", &r.head, deny_sheet, deny)
            .await,
    );
    assert_eq!(code, Code::AnswerRefused);
    assert!(message.contains("already in the journal"), "{message}");
    let (code, _) = refusal(
        train
            .record_answer(
                "ordered",
                &Digest::from_bytes(b"shown earlier"),
                sheet.clone(),
                "{}".into(),
            )
            .await,
    );
    assert_eq!(code, Code::StaleHead);
    let (code, _) = refusal(
        train
            .record_answer("ordered", &r.head, sheet.clone(), "not a record".into())
            .await,
    );
    assert_eq!(code, Code::AnswerRefused);
    let (code, _) = refusal(
        train
            .record_answer("pending", &r.head, sheet.clone(), "{}".into())
            .await,
    );
    assert_eq!(code, Code::StaleHead);
    let pending = train.status("pending").await.unwrap();
    let (code, _) = refusal(
        train
            .record_answer("pending", &pending.head, sheet.clone(), "{}".into())
            .await,
    );
    assert_eq!(code, Code::RoundClosed);
    let (code, _) = refusal(
        train
            .record_answer("never-started", &r.head, sheet, "{}".into())
            .await,
    );
    assert_eq!(code, Code::RoundMissing);
    // Asking again gives a later answer, which covers the rows.
    lab.record(train, "ordered", ROWS, true, None).await;
    let r = train.status("ordered").await.unwrap();
    assert!(r.coverage("first", clock()).is_some());
    assert_eq!(r.owner_time_us.len(), 2);
    println!(
        "ANSWERS older_allow_after_denial=answer_refused duplicate=answer_refused stale_head=stale_head closed=round_closed missing=round_missing asked_again=covered"
    );
}
/// A missing history is not an absent answer.
async fn missing_history(train: &TrainHost, id: &str, text: &str) {
    let refusal = train
        .find_answer("never-started", id, &Digest::from_bytes(text.as_bytes()))
        .await
        .unwrap_err();
    assert_eq!(refusal.code, Code::RoundMissing);
}
/// Each host refusal carries its own code.
fn codes(lab: &Lab) {
    refused(lab, &["status", "x/y"], "invalid_input", "release name");
    let head = "sha256:short";
    refused(
        lab,
        &[
            "rebind",
            "free-again",
            "--from",
            head,
            "--pins",
            "fixed",
            "--change",
            "change",
        ],
        "invalid_input",
        "revision digest",
    );
    let v = run(lab, &["status", "free-again"], 0);
    let sha = at(&v, "/result/membership/description/sha256")
        .as_str()
        .unwrap()
        .to_owned();
    let object = lab.0.join(format!("state/train-object-{sha}"));
    let aside = lab.0.join("description-aside");
    fs::rename(&object, &aside).unwrap();
    refused(
        lab,
        &resume("free-again", "0"),
        "restore_required",
        "restore",
    );
    fs::rename(&aside, &object).unwrap();
    let governance = lab.0.join("state/governance.json");
    fs::rename(&governance, &aside).unwrap();
    refused(
        lab,
        &["status", "free-again"],
        "enrollment_unavailable",
        "governance",
    );
    fs::rename(&aside, &governance).unwrap();
    run(lab, &resume("free-again", "0"), 0);
    // A database that refuses connections at open.
    let database = lab.database();
    lab.admin(&format!(
        "ALTER DATABASE {database} WITH ALLOW_CONNECTIONS false"
    ));
    let (exit, v) = result(
        child(lab, &["status", "free-again"])
            .wait_with_output()
            .unwrap(),
        &["status", "free-again"],
    );
    lab.admin(&format!(
        "ALTER DATABASE {database} WITH ALLOW_CONNECTIONS true"
    ));
    assert_eq!(
        (exit, at(&v, "/error/code")),
        (2, &json!("provider_unavailable"))
    );
    // A journal its own reducer refuses is a history to restore, not operator input.
    fixture(lab, "replay");
    let v = run(lab, &start("replay", "replay", "0"), 0);
    let head = Digest::parse(at(&v, "/result/head").as_str().unwrap()).unwrap();
    let sequence = at(&v, "/result/sequence").as_u64().unwrap() + 1;
    let body = canonical_json_bytes(&critx_duroxide::round::JournalRecord {
        sequence,
        head,
        entry: Entry::Closed {
            closure: Closure::Verified {
                probes: BTreeMap::new(),
                read_at_ms: 0,
            },
        },
    })
    .unwrap();
    let hex = body.iter().fold(String::new(), |mut hex, b| {
        write!(hex, "{b:02x}").unwrap();
        hex
    });
    let id = format!("@train/{}/{sequence}", Digest::from_bytes(b"replay"));
    lab.sql(&format!(
        "INSERT INTO {SCHEMA}.critx_ledger(id,revision,digest,body) VALUES('{id}',{sequence},'{}',decode('{hex}','hex'))",
        Digest::from_bytes(&body)
    ));
    refused(
        lab,
        &["status", "replay"],
        "history_conflict",
        "does not replay",
    );
    lab.sql(&format!(
        "DELETE FROM {SCHEMA}.critx_ledger WHERE id='{id}'"
    ));
    run(lab, &["status", "replay"], 0);
}
async fn preparation(lab: &Lab, train: &TrainHost) {
    fixture(lab, "transient");
    refused(
        lab,
        &start("transient", "transient", "0"),
        "preparation_unavailable",
        "resume",
    );
    let before = run(lab, &["status", "transient"], 0);
    assert!(at(&before, "/result/preparation").is_null());
    fs::write(lab.0.join("available"), b"available").unwrap();
    assert_eq!(
        at(
            &run(lab, &resume("transient", "1"), 0),
            "/result/preparation/outcome"
        ),
        "prepared"
    );
    fixture(lab, "bad-pins");
    refused(
        lab,
        &start("bad-pins", "bad-pins", "0"),
        "preparation_refused",
        "rebind",
    );
    fixture(lab, "repair");
    let v = run(lab, &start("repair", "repair", "4"), 0);
    assert_eq!(at(&v, "/result/steps/read/observed/outcome"), "failed");
    let head = at(&v, "/result/head").as_str().unwrap();
    let args = [
        "rebind", "repair", "--from", head, "--pins", "fixed", "--change", "change",
    ];
    fs::write(lab.0.join("change"), b"unreviewed").unwrap();
    refused(lab, &args, "correction_unreviewed", "matching pins");
    fs::write(lab.0.join("change"), b"reviewed correction").unwrap();
    let v = run(lab, &args, 0);
    assert_eq!(at(&v, "/result/revision/parent"), head);
    refused(lab, &args, "stale_head", "current head");
    lab.record(train, "repair", ROWS, true, None).await;
    run(lab, &resume("repair", "20"), 0);
    run(lab, &["verify", "repair"], 0);
}

/// What the joined journal says for its views and recorders, through the real host on a private
/// ledger: a stale sheet, no release after the last attempt, a read claimed again in the same
/// revision, the round at an entry, the frozen inputs, and the description under the plan's key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn what_the_journal_says_for_views_and_recorders() {
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    Box::pin(stale_sheet_and_last_attempt(&lab, train)).await;
    Box::pin(withheld_delivery(&lab, train)).await;
    Box::pin(adapter_references(&lab, train)).await;
    Box::pin(host_voice(&lab, train)).await;
    Box::pin(acknowledged_hand_over(&lab, train)).await;
    Box::pin(returned_identifier(&lab, train)).await;
    read_again_after_restore(&lab);
    Box::pin(accessors(&lab, train)).await;
    Box::pin(recovered_answer(&lab, train)).await;
    host.shutdown().await.unwrap();
}
/// Claim and deliver `step` of `round` once, as a worker does.
async fn deliver_once(train: &TrainHost, round: &str, step: &str) -> Claim {
    let r = train.status(round).await.unwrap();
    let s = train.session(Permission::Manage).unwrap();
    let c = train
        .claim(&s, round, &r.head, step)
        .await
        .unwrap()
        .unwrap();
    Box::pin(train.observe(&s, round, &r.head, &c, Some(&|| false)))
        .await
        .unwrap();
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh private PostgreSQL database and original credential file"]
async fn settlement_of_an_unselected_row_refuses_the_whole_displayed_sheet() {
    use crate::lifecycle::owner::round::{Ports, release_fixture::shown_answer};
    let tmp = private_tempdir().unwrap();
    let lab = Arc::new(Lab(tmp.path().into()));
    setup(&lab).await;
    let host = ReleaseHost::open_with_train(&lab.options(), lab.installed())
        .await
        .unwrap();
    let train = host.train();
    let id = "stale-settlement";
    fixture(&lab, id);
    run(&lab, &start(id, id, "1"), 0);
    let recorder = ReleaseHost::open_recorder(&lab.options()).await.unwrap();
    let judged = Box::pin(judging(train, id)).await;
    let ports = Ports {
        journal: &recorder,
        binding: &judged,
    };
    let (shown, sheet, text, _) = Box::pin(shown_answer(&ports, id, "first", true, clock()))
        .await
        .unwrap();
    train
        .record_answer(id, &shown.head, sheet, text)
        .await
        .unwrap();
    let (shown, sheet, text, rendered) =
        Box::pin(shown_answer(&ports, id, "second", false, clock()))
            .await
            .unwrap();
    assert!(shown.write_row("first").unwrap().settlement.is_none());
    assert!(sheet.rows.contains_key("first"));
    if let Some(out) = std::env::var_os("CRITX_WHOLE_ROUND_OUT") {
        fs::write(PathBuf::from(out).join("shown.sheet.txt"), rendered).unwrap();
    }

    deliver_once(train, id, "first").await;
    let settled = train.status(id).await.unwrap();
    assert!(settled.write_row("first").unwrap().settlement.is_some());
    assert_eq!(settled.head, shown.head);
    assert_eq!(settled.answer_sequence, shown.answer_sequence);
    let refused = train
        .record_answer(id, &shown.head, sheet, text)
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::StaleHead);
    let after = train.status(id).await.unwrap();
    assert_eq!(after.sequence, settled.sequence);
    assert_eq!(after.answer_sequence, settled.answer_sequence);
    assert_eq!(after.head, shown.head);
    host.shutdown().await.unwrap();
}

/// Allow the held row of `step` on the sheet the recorder shows now.
async fn allow_held(train: &TrainHost, round: &str, step: &str) -> RoundCapture {
    std::thread::sleep(Duration::from_millis(5));
    let r = train.status(round).await.unwrap();
    let (sheet, text) = Lab::answer(&r, &[step], true, None, clock(), "held");
    train
        .record_answer(round, &r.head, sheet, text)
        .await
        .unwrap()
}
/// Items 39 and 5: a sheet shown before a write turned held is refused as stale, and an allow
/// after the last attempt is recorded and releases nothing.
async fn stale_sheet_and_last_attempt(lab: &Lab, train: &TrainHost) {
    let id = "timeout";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    std::thread::sleep(Duration::from_millis(5));
    let shown = train.status(id).await.unwrap();
    let (sheet, text) = Lab::answer(&shown, &["first"], true, None, clock(), "shown");
    // The send's outcome is unknown: the write is held before the shown answer is appended.
    let first = deliver_once(train, id, "first").await;
    let held = train.status(id).await.unwrap();
    assert!(held.held.contains_key("first"));
    let e = train
        .record_answer(id, &shown.head, sheet, text)
        .await
        .unwrap_err();
    assert_eq!(e.code, Code::StaleHead);
    assert!(
        e.to_string()
            .contains("nothing was recorded. Show the current sheet"),
        "{e}"
    );
    assert_eq!(train.status(id).await.unwrap().sequence, held.sequence);
    // Two released attempts, each held again.
    for attempt in [2, 3] {
        let r = allow_held(train, id, "first").await;
        let fence = r.held.get("first").unwrap().fence;
        assert_eq!(r.steps.get("first").unwrap().released, Some(fence));
        let c = deliver_once(train, id, "first").await;
        assert_eq!(c.attempt, attempt);
    }
    let r = train.status(id).await.unwrap();
    let h = &r.held.get("first").unwrap();
    assert!(h.releasable && h.budget_used, "{h:?}");
    // Every hand-over stays on the step with its time; none was acknowledged.
    let handed: Vec<u32> = r
        .steps
        .get("first")
        .unwrap()
        .handed_over
        .values()
        .map(|h| h.attempt)
        .collect();
    assert_eq!(handed, [1, 2, 3]);
    assert!(
        r.steps
            .get("first")
            .unwrap()
            .handed_over
            .values()
            .all(|h| h.at_ms >= first.claimed_at_ms && h.acknowledged_at_ms.is_none())
    );
    // The allow after the last attempt is recorded and releases nothing.
    let r = allow_held(train, id, "first").await;
    assert_eq!(r.steps.get("first").unwrap().released, None);
    assert!(r.coverage("first", clock()).is_some());
    let s = train.session(Permission::Manage).unwrap();
    assert!(
        train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(lab.count(&format!("{id}-one")), 3);
    println!("JOINED stale_sheet=stale_head last_attempt_allow=releases_nothing hand_overs=3");
}
/// Item 41: an acknowledged request that the destination does not show stays acknowledged on
/// the step across a later reading.
async fn acknowledged_hand_over(lab: &Lab, train: &TrainHost) {
    let id = "delayed";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    // The reading after the send is slow: the acknowledgment's time is when the send returned.
    fs::write(lab.0.join(format!("slow-read-{id}")), b"slow").unwrap();
    let c = deliver_once(train, id, "first").await;
    fs::remove_file(lab.0.join(format!("slow-read-{id}"))).unwrap();
    let last = train
        .status(id)
        .await
        .unwrap()
        .held
        .get("first")
        .unwrap()
        .last_read
        .clone();
    assert!(matches!(last, Some(Reading::Absent { .. })), "{last:?}");
    let read_at = match last {
        Some(Reading::Absent { at_ms, .. }) => at_ms,
        _ => 0,
    };
    let r = train.status(id).await.unwrap();
    let ack = r
        .steps
        .get("first")
        .unwrap()
        .handed_over
        .get(&c.fence)
        .unwrap()
        .clone();
    assert!(
        ack.acknowledged_at_ms
            .is_some_and(|t| t >= ack.at_ms && t + 400 <= read_at)
    );
    assert_eq!(ack.identifier.as_deref(), Some(c.intent.effect.as_str()));
    assert_eq!(
        r.held.get("first").unwrap().acknowledged_at_ms,
        ack.acknowledged_at_ms
    );
    // A reconciliation after the lease replaces the observation; the acknowledgment stays.
    past(c.lease_until_ms + 50).await;
    let s = train.session(Permission::Manage).unwrap();
    train.observe(&s, id, &r.head, &c, None).await.unwrap();
    let after = train.status(id).await.unwrap();
    assert!(after.sequence > r.sequence);
    assert_eq!(
        after
            .steps
            .get("first")
            .unwrap()
            .handed_over
            .get(&c.fence)
            .unwrap(),
        &ack
    );
    println!("JOINED acknowledged=kept_across_readings");
}
/// Item 25: a read that ended missing is not retried by the worker on its own, and is read again
/// in the same revision when the operator resumes after restoring its cause.
fn read_again_after_restore(lab: &Lab) {
    let id = "rescan";
    fixture(lab, id);
    let v = run(lab, &start(id, id, "2"), 0);
    assert_eq!(step(&v, "read", "observed/outcome"), "missing");
    assert_eq!(step(&v, "read", "attempts"), 1);
    let head = at(&v, "/result/head").clone();
    fs::write(lab.0.join("list-restored"), b"restored").unwrap();
    // The reply of a resume without waiting already shows what the resume did.
    let v = run(lab, &resume(id, "0"), 0);
    assert_eq!(step(&v, "read", "observed/outcome"), "read");
    assert_eq!(step(&v, "read", "attempts"), 2);
    assert_eq!(at(&v, "/result/head"), &head, "the same revision");
    println!("JOINED missing_read=read_again_same_revision attempts=2");
}
/// Items 47, 11 and 15: the round as it stood at an entry, the exact frozen inputs, and the
/// description retained under the plan's key.
async fn accessors(lab: &Lab, train: &TrainHost) {
    let id = "timeout";
    let now = train.status(id).await.unwrap();
    let earlier = train.capture_at(id, now.answer_sequence).await.unwrap();
    assert_eq!(earlier.sequence, now.answer_sequence);
    assert_eq!(
        serde_json::to_value(train.capture_at(id, now.sequence).await.unwrap()).unwrap(),
        serde_json::to_value(&now).unwrap()
    );
    let e = train.capture_at(id, now.sequence + 1).await.unwrap_err();
    assert_eq!(e.code, Code::InvalidInput);
    // After a later entry, the round at the earlier one is still what it was then.
    std::thread::sleep(Duration::from_millis(5));
    lab.record(train, id, &["second"], false, None).await;
    let later = train.status(id).await.unwrap();
    assert!(later.sequence > now.sequence);
    let then = train.capture_at(id, now.sequence).await.unwrap();
    assert_eq!(
        serde_json::to_value(&then).unwrap(),
        serde_json::to_value(&now).unwrap()
    );
    assert_ne!(
        serde_json::to_value(&then).unwrap(),
        serde_json::to_value(&later).unwrap()
    );
    let pins = train.frozen(id, &now.revision.pins).await.unwrap();
    assert_eq!(
        Bytes::of(now.revision.pins.key.clone(), &pins),
        now.revision.pins
    );
    let bindings = train.frozen(id, &now.membership.bindings).await.unwrap();
    assert_eq!(
        Bytes::of(now.membership.bindings.key.clone(), &bindings),
        now.membership.bindings
    );
    let e = train.frozen(id, &bytes("payload", b"1")).await.unwrap_err();
    assert_eq!(e.code, Code::InvalidInput);
    fixture(lab, "keyed");
    let v = run(lab, &start("keyed", "keyed", "0"), 0);
    assert_eq!(
        at(&v, "/result/membership/description/key"),
        "release/keyed.json"
    );
    println!("JOINED capture_at=entry frozen=exact description_key=plan");
}

/// A released retry whose delivery withheld without a reading records the destination as
/// unreadable, which leaves the earlier claim not releasable; an allow then releases nothing, and only a successful reading of the
/// precondition makes the row releasable again.
async fn withheld_delivery(lab: &Lab, train: &TrainHost) {
    let id = "withheld";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    let first = deliver_once(train, id, "first").await;
    let r = allow_held(train, id, "first").await;
    assert_eq!(r.steps.get("first").unwrap().released, Some(first.fence));
    // The destination cannot be read during the released attempt: the adapter withholds.
    fs::write(lab.0.join("withhold"), b"unavailable").unwrap();
    let second = deliver_once(train, id, "first").await;
    assert_eq!(second.attempt, 2);
    let r = train.status(id).await.unwrap();
    let state = r.steps.get("first").unwrap();
    assert_eq!(state.claim.as_ref().unwrap().fence, first.fence);
    assert_eq!(
        state
            .unsent
            .as_ref()
            .map(|u| u.reason.as_ref().map(|x| x.category)),
        Some(Some(Category::Unavailable))
    );
    let h = r.held.get("first").unwrap();
    assert!(!h.releasable && h.latest_read_failed, "{h:?}");
    // An allow before a successful reading releases nothing.
    let r = allow_held(train, id, "first").await;
    assert_eq!(r.steps.get("first").unwrap().released, None);
    let s = train.session(Permission::Manage).unwrap();
    assert!(
        train
            .claim(&s, id, &r.head, "first")
            .await
            .unwrap()
            .is_none()
    );
    // The destination is read again after the lease and shows the precondition.
    fs::remove_file(lab.0.join("withhold")).unwrap();
    past(first.lease_until_ms + 50).await;
    Box::pin(train.observe(&s, id, &r.head, &first, None))
        .await
        .unwrap();
    let r = train.status(id).await.unwrap();
    assert!(r.held.get("first").unwrap().releasable);
    assert_eq!(r.steps.get("first").unwrap().released, None);
    assert_eq!(lab.count(&format!("{id}-one")), 1);
    println!(
        "JOINED withheld_without_reading=not_releasable allow=releases_nothing read_again=releasable"
    );
}
/// A delivery withheld after a reading in the same return keeps that reading with the reason,
/// and the private reference the adapter returned is kept under the key the host derives from
/// its digest. A receipt carrying a reference that names no byte is refused, so the write stays
/// held.
async fn adapter_references(lab: &Lab, train: &TrainHost) {
    let id = "private";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    deliver_once(train, id, "first").await;
    let v = run(lab, &["status", id], 0);
    let text = v.to_string();
    assert!(
        !text.contains("alice") && !text.contains("private-notes"),
        "{text}"
    );
    let reason = step(&v, "first", "observed/reason");
    assert_eq!(at(reason, "/category"), "owner_not_bound");
    let private = bytes(PRIVATE_KEY, b"the provider said no");
    assert_eq!(
        at(reason, "/private/key"),
        &json!(format!("private/{}", private.sha256.as_str()))
    );
    assert_eq!(step(&v, "first", "observed/reading/read"), "absent");
    let id = "mixed";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    deliver_once(train, id, "first").await;
    let r = train.status(id).await.unwrap();
    assert_eq!(
        r.steps
            .get("first")
            .unwrap()
            .observed
            .as_ref()
            .unwrap()
            .outcome,
        Outcome::Uncertain
    );
    assert!(r.held.contains_key("first"));
    println!(
        "JOINED private_reference=rekeyed withheld_after_reading=reading_kept empty_reference_in_receipt=held"
    );
}
/// An adapter's reading that gives a reason only the host gives is not taken: the delivery
/// records the host's own finding, and nothing is sent.
async fn host_voice(lab: &Lab, train: &TrainHost) {
    let id = "host-voice";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    deliver_once(train, id, "first").await;
    let r = train.status(id).await.unwrap();
    let o = r.steps.get("first").unwrap().observed.clone().unwrap();
    assert_eq!(
        (o.outcome, o.reason.map(|x| x.category)),
        (Outcome::NotRun, Some(Category::PreconditionNotShown))
    );
    assert_eq!(lab.count(&format!("{id}-one")), 0);
    println!("JOINED host_category_from_adapter=refused recorded=precondition_not_shown sends=0");
}
/// The identifier a provider returned to a send stays with the hand-over when the reading right
/// after the send settled the write, and a replay of the journal at that entry shows it.
async fn returned_identifier(lab: &Lab, train: &TrainHost) {
    let id = "deployed";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    lab.record(train, id, ROWS, true, None).await;
    let c = deliver_once(train, id, "first").await;
    let r = train.status(id).await.unwrap();
    let state = r.steps.get("first").unwrap();
    let o = state.observed.clone().unwrap();
    assert_eq!(o.outcome, Outcome::Applied);
    assert_eq!(o.correlation, c.intent.effect.as_str());
    assert_eq!(o.returned.as_deref(), Some("deployment/7f3a"));
    // The applied entry is the round's latest: replayed from the ledger at that entry.
    let replayed = train.capture_at(id, r.sequence).await.unwrap();
    for capture in [&r, &replayed] {
        let h = capture
            .steps
            .get("first")
            .unwrap()
            .handed_over
            .get(&c.fence)
            .unwrap();
        assert_eq!(h.identifier.as_deref(), Some("deployment/7f3a"));
        assert!(h.acknowledged_at_ms.is_some() && !h.refused);
    }
    println!("JOINED returned_identifier=kept_when_applied replay=kept");
}
/// The recorder's journal on the real host whose reply to an answer is lost after the journal
/// took it; the worker claims the released attempt before the recorder looks the answer up.
struct Lossy<'a>(&'a TrainHost);
impl crate::lifecycle::owner::round::RoundJournal for Lossy<'_> {
    async fn capture(
        &self,
        round: &str,
    ) -> Result<RoundCapture, crate::lifecycle::owner::round::JournalError> {
        Ok(self.0.status(round).await?)
    }
    async fn append<G>(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
        guard: impl FnOnce(&RoundCapture) -> Result<G, Refusal>,
    ) -> Result<RoundCapture, crate::lifecycle::owner::round::JournalError> {
        self.0
            .record_checked(round, head, sheet, text, guard)
            .await?;
        let s = self.0.session(Permission::Manage)?;
        let r = self.0.status(round).await?;
        self.0.claim(&s, round, &r.head, "first").await?;
        Err(crate::lifecycle::owner::round::JournalError {
            code: Code::CommitUnknown,
            message: "commit not confirmed; inspect the original round".into(),
        })
    }
    async fn lookup(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> Result<AnswerLookup, crate::lifecycle::owner::round::JournalError> {
        Ok(self.0.find_answer(round, id, record).await?)
    }
    async fn capture_at(
        &self,
        round: &str,
        sequence: u64,
    ) -> Result<RoundCapture, crate::lifecycle::owner::round::JournalError> {
        Ok(self.0.capture_at(round, sequence).await?)
    }
}
impl crate::lifecycle::owner::round::FrozenInputs for Lossy<'_> {
    async fn frozen(
        &self,
        round: &RoundCapture,
        input: &Bytes,
    ) -> Result<Vec<u8>, crate::lifecycle::owner::round::JournalError> {
        Ok(self
            .0
            .captured_input(&round.membership.round, round.sequence, input)
            .await?)
    }
}
/// The judged release the recorder binds to, for the `recorded` round.
struct Judging(crate::lifecycle::owner::Judged);
impl crate::lifecycle::owner::round::BoundObjects for Judging {
    fn prepared(
        &self,
        _: &RoundCapture,
    ) -> std::result::Result<
        crate::lifecycle::owner::round::projection::Basis,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        Ok(
            crate::lifecycle::owner::round::projection::Basis::PreparedWork {
                work: self.0.work.clone(),
                plan: reference(&bytes("plan", b"prepared"), "critx.mission-plan/1"),
            },
        )
    }
    fn bound(
        &self,
        _: &RoundCapture,
        _: &crate::lifecycle::owner::round::projection::Basis,
    ) -> std::result::Result<
        crate::lifecycle::owner::Judged,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        Ok(self.0.clone())
    }
}
impl crate::lifecycle::owner::round::Binding for Judging {
    fn check(
        &self,
        _: &RoundCapture,
        _: &crate::lifecycle::owner::Judged,
        _: &str,
        _: &[u8],
        _: &[u8],
    ) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
    fn guard<'a>(
        &'a self,
        _: &RoundCapture,
        _: &crate::lifecycle::owner::round::Seen,
        _: Option<&BTreeSet<String>>,
    ) -> std::result::Result<impl Sized + use<'a>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
    fn retain(
        &self,
        _: &crate::lifecycle::owner::Judged,
        _: &str,
        _: &[u8],
    ) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
}
/// The judged release of the recorder cases: their frozen description, pins and per-step files.
async fn judging(train: &TrainHost, id: &str) -> Judging {
    let r = train.status(id).await.unwrap();
    let description = train.frozen(id, &r.membership.description).await.unwrap();
    Judging(crate::lifecycle::owner::Judged {
        work: "lab".into(),
        decision_id: "release-decision".into(),
        decision: reference(&bytes("decision.json", b"fulfilled"), "critx.decision/1"),
        candidate: reference(&bytes("candidate.json", b"inventory"), "critx.inventory/1"),
        argument: reference(
            &bytes("argument.json", b"argument"),
            "critx.assurance-case/2",
        ),
        train: None,
        inventory: vec![
            bytes("steps/first/payload", b"1"),
            bytes("steps/second/payload", b"1"),
        ],
        description: Some((r.membership.description.clone(), description)),
        commits: BTreeMap::from([("atlas".to_owned(), "1".repeat(40))]),
    })
}
/// The recorder recovers a lost reply through the real journal and reports what the
/// answer did at its own entry, although the worker used the release right after it.
async fn recovered_answer(lab: &Lab, train: &TrainHost) {
    use crate::lifecycle::owner::{
        AnswerRequest, Channel,
        round::{Moment, Ports, run as answer},
    };
    let id = "recorded";
    fixture(lab, id);
    run(lab, &start(id, id, "1"), 0);
    let judged = Box::pin(judging(train, id)).await;
    let request = |batch: Option<String>| {
        let mut a = AnswerRequest {
            round: id.into(),
            batch,
            allow: Some(true),
            ..Default::default()
        };
        a.channel = Channel::Terminal { line: a.command() };
        a
    };
    let recorder = ReleaseHost::open_recorder(&lab.options()).await.unwrap();
    let shown = async || {
        let ports = Ports {
            journal: &recorder,
            binding: &judged,
        };
        let mut a = request(None);
        a.allow = None;
        let v = Box::pin(answer(
            &ports,
            &a,
            Moment {
                now_ms: clock(),
                id: None,
            },
        ))
        .await
        .unwrap();
        format!(
            "{}-{}",
            at(&v, "/sheet/number"),
            at(&v, "/sheet/check").as_str().unwrap()
        )
    };
    // Allow the delivery batch through the recorder, then the send's outcome is unknown.
    let n = Box::pin(shown()).await;
    let ports = Ports {
        journal: &recorder,
        binding: &judged,
    };
    let v = Box::pin(answer(
        &ports,
        &request(Some(format!("delivery@{n}"))),
        Moment {
            now_ms: clock(),
            id: None,
        },
    ))
    .await
    .unwrap();
    assert_eq!(at(&v, "/recorded"), true, "{v}");
    let first = Box::pin(deliver_once(train, id, "first")).await;
    // Allow the held row; the reply is lost and the worker claims the released attempt.
    std::thread::sleep(Duration::from_millis(5));
    let n = Box::pin(shown()).await;
    let lossy = Lossy(train);
    let ports = Ports {
        journal: &lossy,
        binding: &judged,
    };
    let v = Box::pin(answer(
        &ports,
        &request(Some(format!("held@{n}"))),
        Moment {
            now_ms: clock(),
            id: None,
        },
    ))
    .await
    .unwrap();
    assert_eq!(at(&v, "/recorded"), true, "{v}");
    assert_eq!(
        at(&v, "/held"),
        &json!([{"step":"first","released":true,"reason":""}]),
        "{v}"
    );
    assert!(
        at(&v, "/text")
            .as_str()
            .unwrap()
            .contains("The reply to your answer was lost")
    );
    let r = train.status(id).await.unwrap();
    let state = r.steps.get("first").unwrap();
    assert_eq!(state.released, None);
    assert_eq!(state.attempts, 2);
    assert_ne!(state.claim.as_ref().unwrap().fence, first.fence);
    println!("JOINED recovered_answer=read_at_its_entry released=true worker_used_it=true");
}
