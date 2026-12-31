//! The recorder against the journal's own transitions. The journal here keeps its entries in
//! memory and applies each through `RoundCapture::append`, the transition the enrolled
//! PostgreSQL journal applies under the round's lock; it refuses answers as `TrainHost` maps them.
//! No destination, adapter, agent or model is involved: claims and readings are appended directly
//! to show what a later claim is allowed.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::unused_async_trait_impl,
    clippy::map_unwrap_or,
    clippy::assert_is_empty,
    reason = "J-TEST: fixture setup and journal transitions are assertions in these isolated tests; the in-memory journal mirrors an asynchronous interface"
)]

use super::*;
use crate::native::release::train_host::STALE_WRITES;
use critx_state::{
    release::{Claim, Entry, Intent, Member, Membership, Observation, Revision},
    runtime::ProviderIdentity,
};
use critx_wire::Key;
use std::{
    cell::{Cell, RefCell},
    path::Path,
    pin::pin,
    task::{Context as Task, Poll, Waker},
};

const T0: u64 = 1_800_000_000_000;
const ROUND: &str = "atlas-lab";

fn block<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Task::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// The entry is journaled, but the reply is lost.
    LoseReply,
    /// The append fails before the journal takes it.
    FailBefore,
    /// As `FailBefore`, and the lookup cannot read the history either.
    Unreadable,
}

struct Round {
    capture: RoundCapture,
    history: Vec<(u64, Entry)>,
}
impl Round {
    /// Append one entry as the round's host does.
    fn push(&mut self, entry: Entry) {
        let sequence = self.capture.sequence + 1;
        let head = self.capture.head.clone();
        self.capture.append(sequence, &head, entry.clone()).unwrap();
        self.history.push((sequence, entry));
    }
}
/// When something else happens in the round around an answer's append.
#[derive(Clone, Copy)]
enum Hook {
    /// After the recorder read the round, before the journal takes the answer.
    BeforeAnswer(fn(&mut Round)),
    /// Right after the journal took the answer.
    AfterAnswer(fn(&mut Round)),
}
struct Mem {
    rounds: RefCell<BTreeMap<String, Round>>,
    fault: Cell<Fault>,
    hook: Cell<Option<Hook>>,
    /// Every call of the answer route, taken or not.
    appends: Cell<u32>,
    lookups: Cell<u32>,
    /// The rounds' frozen inputs by checksum, as the release host retains them.
    frozen: RefCell<BTreeMap<String, Vec<u8>>>,
}
fn refused(code: Code, message: &str) -> JournalError {
    JournalError {
        code,
        message: message.into(),
    }
}
fn pins_bytes(commit: &str) -> Vec<u8> {
    canonical_json_bytes(&json!({"atlas": commit})).unwrap()
}
impl Mem {
    fn new() -> Self {
        Self {
            rounds: RefCell::new(BTreeMap::new()),
            fault: Cell::new(Fault::None),
            hook: Cell::new(None),
            appends: Cell::new(0),
            lookups: Cell::new(0),
            frozen: RefCell::new(BTreeMap::new()),
        }
    }
    fn admit(&self, membership: Membership, commit: &str) {
        self.admit_with(membership, commit, |_| bytes("prepared", b"prepared"));
    }
    fn admit_with(
        &self,
        membership: Membership,
        commit: &str,
        prepare: impl FnOnce(&RoundCapture) -> Bytes,
    ) {
        self.admit_pins(membership, pins_bytes(commit), prepare);
    }
    fn admit_pins(
        &self,
        membership: Membership,
        pins: Vec<u8>,
        prepare: impl FnOnce(&RoundCapture) -> Bytes,
    ) {
        let pin_ref = bytes("pins.json", &pins);
        let mut frozen = self.frozen.borrow_mut();
        frozen.insert(pin_ref.sha256.as_str().to_owned(), pins);
        frozen.insert(
            membership.bindings.sha256.as_str().to_owned(),
            membership.environment.as_bytes().to_vec(),
        );
        drop(frozen);
        let entry = Entry::Admission {
            membership: Some(Box::new(membership)),
            revision: Revision {
                pins: pin_ref,
                correction: None,
                parent: None,
            },
        };
        let mut capture = RoundCapture::first(entry.clone()).unwrap();
        let round = capture.membership.round.clone();
        let mut history = vec![(1, entry)];
        let prepared = Entry::Observation {
            observed: Observation {
                step: None,
                fence: 0,
                outcome: Outcome::Prepared,
                state: None,
                correlation: String::new(),
                evidence: vec![prepare(&capture), bytes("verdict", b"approve")],
                reason: None,
                retry_after_ms: None,
                at_ms: None,
                handed_over_at_ms: None,
                acknowledged_at_ms: None,
                returned: None,
                reading: None,
                read_before: None,
            },
        };
        let head = capture.head.clone();
        capture.append(2, &head, prepared.clone()).unwrap();
        history.push((2, prepared));
        self.rounds
            .borrow_mut()
            .insert(round, Round { capture, history });
    }
    fn now(&self, round: &str) -> RoundCapture {
        self.rounds.borrow()[round].capture.clone()
    }
    /// Append any entry as the round's host would; the result says whether the journal took it.
    fn apply(&self, round: &str, entry: Entry) -> critx_state::Result<()> {
        let mut rounds = self.rounds.borrow_mut();
        let r = rounds.get_mut(round).unwrap();
        let sequence = r.capture.sequence + 1;
        let head = r.capture.head.clone();
        r.capture.append(sequence, &head, entry.clone())?;
        r.history.push((sequence, entry));
        Ok(())
    }
    fn answers(&self, round: &str) -> Vec<(Sheet, String)> {
        self.rounds.borrow()[round]
            .history
            .iter()
            .filter_map(|(_, e)| match e {
                Entry::Answer {
                    sheet,
                    authorization,
                } => Some((*sheet.clone(), authorization.clone())),
                _ => None,
            })
            .collect()
    }
}
impl RoundJournal for Mem {
    async fn capture(&self, round: &str) -> Result<RoundCapture, JournalError> {
        self.rounds
            .borrow()
            .get(round)
            .map(|r| r.capture.clone())
            .ok_or_else(|| refused(Code::RoundMissing, "round not found"))
    }
    async fn append<G>(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
        guard: impl FnOnce(&RoundCapture) -> Result<G, Refusal>,
    ) -> Result<RoundCapture, JournalError> {
        self.appends.set(self.appends.get() + 1);
        let fault = self.fault.get();
        if matches!(fault, Fault::FailBefore | Fault::Unreadable) {
            return Err(refused(
                Code::ProviderUnavailable,
                "cannot confirm the journal transition",
            ));
        }
        let mut rounds = self.rounds.borrow_mut();
        let r = rounds
            .get_mut(round)
            .ok_or_else(|| refused(Code::RoundMissing, "round not found"))?;
        if let Some(Hook::BeforeAnswer(f)) = self.hook.get() {
            self.hook.set(None);
            f(r);
        }
        if &r.capture.head != head {
            return Err(refused(
                Code::StaleHead,
                "the round changed after this sheet was shown; nothing was recorded. Show the current sheet and ask again",
            ));
        }
        if r.capture.closure.is_some() {
            return Err(refused(Code::RoundClosed, "round is closed"));
        }
        let _work = guard(&r.capture)?;
        let entry = Entry::Answer {
            sheet: Box::new(sheet),
            authorization: text,
        };
        let sequence = r.capture.sequence + 1;
        let mut next = r.capture.clone();
        match next.append(sequence, head, entry.clone()) {
            Ok(()) => (),
            // As the release host maps it: the head matched, but a write settled or its held
            // fence changed.
            Err(critx_state::Error::StaleHead) => {
                return Err(refused(Code::StaleHead, STALE_WRITES));
            }
            Err(critx_state::Error::RequestConflict) => {
                return Err(refused(
                    Code::AnswerRefused,
                    "this answer's identifier is already in the journal",
                ));
            }
            Err(critx_state::Error::Invalid(m)) => {
                return Err(refused(
                    Code::AnswerRefused,
                    &format!("{m}; nothing was recorded"),
                ));
            }
            Err(e) => return Err(refused(Code::AnswerRefused, &e.to_string())),
        }
        r.capture = next;
        r.history.push((sequence, entry));
        if let Some(Hook::AfterAnswer(f)) = self.hook.get() {
            self.hook.set(None);
            f(r);
        }
        if fault == Fault::LoseReply {
            return Err(refused(Code::CommitUnknown, "commit not confirmed"));
        }
        Ok(r.capture.clone())
    }
    async fn lookup(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> Result<AnswerLookup, JournalError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.fault.get() == Fault::Unreadable {
            return Err(refused(Code::ProviderUnavailable, "history unreadable"));
        }
        let rounds = self.rounds.borrow();
        let r = rounds
            .get(round)
            .ok_or_else(|| refused(Code::RoundMissing, "round not found"))?;
        let mut found = AnswerLookup::default();
        for (sequence, e) in &r.history {
            if let Entry::Answer { authorization, .. } = e {
                if Digest::from_bytes(authorization.as_bytes()) == *record {
                    found.by_digest = Some(*sequence);
                }
                if serde_json::from_str::<Value>(authorization)
                    .ok()
                    .and_then(|v| v.get("id").and_then(Value::as_str).map(|v| v == id))
                    .unwrap_or(false)
                {
                    found.by_identifier = Some(*sequence);
                }
            }
        }
        Ok(found)
    }
    async fn capture_at(&self, round: &str, sequence: u64) -> Result<RoundCapture, JournalError> {
        let rounds = self.rounds.borrow();
        let r = rounds
            .get(round)
            .ok_or_else(|| refused(Code::RoundMissing, "round not found"))?;
        let mut entries = r.history.iter();
        let (_, first) = entries
            .next()
            .ok_or_else(|| refused(Code::RoundMissing, "empty"))?;
        let mut at = RoundCapture::first(first.clone())
            .map_err(|e| refused(Code::HistoryConflict, &e.to_string()))?;
        for (n, e) in entries.take_while(|(n, _)| *n <= sequence) {
            let head = at.head.clone();
            at.append(*n, &head, e.clone())
                .map_err(|e| refused(Code::HistoryConflict, &e.to_string()))?;
        }
        Ok(at)
    }
}
impl FrozenInputs for Mem {
    async fn frozen(&self, _: &RoundCapture, input: &Bytes) -> Result<Vec<u8>, JournalError> {
        self.frozen
            .borrow()
            .get(input.sha256.as_str())
            .cloned()
            .ok_or_else(|| refused(Code::RestoreRequired, "frozen input missing"))
    }
}

/// A binding with a fixed judged decision.
struct Fixed {
    judged: RefCell<Judged>,
    previous: Option<Judged>,
    retained: RefCell<Vec<String>>,
    bodies: BTreeMap<String, BTreeMap<critx_wire::Sha256Hex, Vec<u8>>>,
    operator: Option<environment::Operator>,
}
impl Fixed {
    fn keep(&mut self, work: &str, seal: &Bytes, body: Vec<u8>) {
        self.bodies
            .entry(work.to_owned())
            .or_default()
            .insert(seal.sha256.clone(), body);
    }
}
impl BoundObjects for Fixed {
    fn prepared(&self, _: &RoundCapture) -> Result<Basis> {
        Ok(Basis::PreparedWork {
            work: "atlas".into(),
            plan: reference("plan", b"plan", protocol::Plan::FORMAT),
        })
    }
    fn bound(&self, _: &RoundCapture, basis: &Basis) -> Result<Judged> {
        if let (Basis::Answer { decision, .. }, Some(previous)) = (basis, &self.previous)
            && decision == &previous.decision
        {
            return Ok(previous.clone());
        }
        Ok(self.judged.borrow().clone())
    }
    fn operator(&self) -> Option<&environment::Operator> {
        self.operator.as_ref()
    }
    fn member(&self, member: projection::MemberRef<'_>) -> Result<Vec<u8>> {
        let (work, b) = member.parts();
        self.bodies
            .get(work)
            .and_then(|bodies| bodies.get(&b.sha256))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "restore {} ({} bytes, sha256:{})",
                    b.key, b.byte_len, b.sha256
                )
                .into()
            })
    }
}
impl Binding for Fixed {
    fn check(
        &self,
        r: &RoundCapture,
        _: &Judged,
        _: &str,
        record: &[u8],
        bindings: &[u8],
    ) -> Result<()> {
        // The round's frozen bindings arrive through the journal's accessor.
        assert_eq!(
            Bytes::of(r.membership.bindings.key.clone(), bindings),
            r.membership.bindings
        );
        protocol::decode(
            protocol::ReleaseAuthorizationV2::FORMAT,
            record,
            &critx_wire::Limits::default(),
        )?;
        Ok(())
    }
    fn guard<'a>(
        &'a self,
        _: &RoundCapture,
        _: &Seen,
        _: Option<&BTreeSet<String>>,
    ) -> Result<impl Sized + use<'a>> {
        Ok(())
    }
    fn retain(&self, _: &Judged, id: &str, _: &[u8]) -> Result<()> {
        self.retained.borrow_mut().push(id.into());
        Ok(())
    }
}

fn bytes(key: &str, data: &[u8]) -> Bytes {
    Bytes::of(Key::parse(key).unwrap(), data)
}
fn reference(key: &str, data: &[u8], format: &str) -> RecordRef {
    let b = bytes(key, data);
    RecordRef {
        key: b.key,
        byte_len: b.byte_len,
        sha256: b.sha256,
        format: format.into(),
    }
}
fn description() -> ReleaseDescription {
    ReleaseDescription::read(include_bytes!(
        "../../../../tests/fixtures/release-description/atlas.json"
    ))
    .unwrap()
}
const FILES: &[&str] = &[
    "out/scanned",
    "out/linux.tar",
    "out/windows.zip",
    "out/macos.tar",
    "out/SHA256SUMS",
    "out/atlas.crate",
    "out/site/index.html",
    "out/site/guide.css",
    "steps/tag/tag.json",
    "steps/release/release.json",
    "steps/open-guide/access.json",
];
fn commit() -> String {
    "91bc2e".repeat(6) + "91bc"
}
fn file_body(key: &str) -> Vec<u8> {
    let update = match key {
        "out/scanned" => json!({"ref":"refs/heads/main","old":"a".repeat(40),"new":"b".repeat(40)}),
        "steps/tag/tag.json" => {
            json!({"ref":"refs/tags/v1.4.0","old":null,"new":"c".repeat(40),"peeled":"b".repeat(40)})
        }
        _ => return format!("sealed {key}").into_bytes(),
    };
    canonical_json_bytes(&json!({"format":git_adapter::UPDATE_FORMAT,"updates":[update]})).unwrap()
}
fn inventory(files: &[&str]) -> Vec<Bytes> {
    let mut inventory: Vec<Bytes> = files.iter().map(|k| bytes(k, &file_body(k))).collect();
    inventory.sort_by(|a, b| a.key.cmp(&b.key));
    inventory
}
fn judged() -> Judged {
    let desc = description();
    Judged {
        work: "atlas".into(),
        decision_id: "release-decision".into(),
        decision: reference("decision.json", b"fulfilled", "critx.decision/1"),
        candidate: reference("candidate.json", b"inventory", critx_wire::INVENTORY_FORMAT),
        argument: reference("argument.json", b"argument", "critx.assurance-case/2"),
        train: None,
        inventory: inventory(FILES),
        description: Some((
            bytes("description.json", desc.canonical()),
            desc.canonical().to_vec(),
        )),
        commits: BTreeMap::from([("atlas".into(), commit())]),
    }
}
/// What `train start` freezes for the atlas description under one binding set.
fn membership(round: &str, environment: &str) -> Membership {
    membership_for(round, environment, &description())
}
fn membership_for(round: &str, environment: &str, desc: &ReleaseDescription) -> Membership {
    let v = desc.intent();
    let service = |logical: &str| format!("{environment}.example/{logical}");
    let steps = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let id = s["id"].as_str().unwrap();
            let target = s.get("destination").and_then(Value::as_str).map(|d| {
                let d = &v["destinations"][d];
                Target {
                    service: service(d["target"].as_str().unwrap()),
                    coordinate: d["coordinate"].as_str().unwrap().into(),
                    audience: d["audience"].as_str().unwrap().into(),
                    authority: format!("{environment}-owner-account"),
                }
            });
            (
                id.to_owned(),
                Member {
                    operation: None,
                    version_use: None,
                    kind: s["kind"].as_str().unwrap().into(),
                    needs: desc.needs()[id].clone(),
                    target,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let registrations = steps
        .values()
        .map(|m| {
            (
                m.kind.clone(),
                crate::native::release::targets::registration(
                    &m.kind,
                    Digest::from_bytes(m.kind.as_bytes()),
                )
                .unwrap(),
            )
        })
        .collect();
    let batches = v["batches"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, b)| {
            (
                k.clone(),
                serde_json::from_value(b["steps"].clone()).unwrap(),
            )
        })
        .collect();
    let d = Digest::from_bytes(environment.as_bytes());
    Membership {
        follows: None,
        retirement_policy: None,
        round: round.into(),
        product: "atlas".into(),
        version: "1.4.0".into(),
        environment: environment.into(),
        description: bytes("description.json", desc.canonical()),
        bindings: bytes("bindings.json", environment.as_bytes()),
        statements: BTreeMap::new(),
        registrations,
        steps,
        batches,
        probes: BTreeSet::new(),
        leases: BTreeMap::new(),
        worker: "release-uid-1000".into(),
        provider: ProviderIdentity {
            implementation: "pg".into(),
            version: "1".into(),
            namespace: environment.into(),
            binding: d.clone(),
        },
        history: d,
    }
}

struct Lab {
    mem: Mem,
    binding: Fixed,
}
impl Lab {
    fn new() -> Self {
        let lab = Self {
            mem: Mem::new(),
            binding: Fixed {
                judged: RefCell::new(judged()),
                previous: None,
                retained: RefCell::new(vec![]),
                bodies: BTreeMap::from([(
                    "atlas".into(),
                    FILES
                        .iter()
                        .map(|k| {
                            let body = file_body(k);
                            (critx_wire::sha256_hex(&body), body)
                        })
                        .collect(),
                )]),
                operator: None,
            },
        };
        lab.admit(membership(ROUND, "lab"), &commit());
        lab
    }
    fn admit(&self, m: Membership, commit: &str) {
        self.mem.admit(m, commit);
    }
    fn run(&self, a: &AnswerRequest, now_ms: u64, id: &str) -> Result<Value> {
        block(run(
            &Ports {
                journal: &self.mem,
                binding: &self.binding,
            },
            a,
            Moment {
                now_ms,
                id: Some(id.into()),
            },
        ))
    }
    /// Show the sheet and return what its commands name (`N-CODE`) and its text.
    fn show_round(&self, round: &str, now_ms: u64) -> (String, String) {
        let v = self.run(&ask(round), now_ms, "unused").unwrap();
        assert_eq!(v["recorded"], false);
        (
            format!(
                "{}-{}",
                v["sheet"]["number"].as_u64().unwrap(),
                v["sheet"]["check"].as_str().unwrap()
            ),
            v["text"].as_str().unwrap().to_owned(),
        )
    }
    fn show(&self, now_ms: u64) -> (String, String) {
        self.show_round(ROUND, now_ms)
    }
}
fn ask(round: &str) -> AnswerRequest {
    AnswerRequest {
        round: round.into(),
        channel: Channel::Terminal {
            line: format!("critx-workflow authorize {round}"),
        },
        ..Default::default()
    }
}
fn batch_in(round: &str, b: &str, allow: bool) -> AnswerRequest {
    let mut a = AnswerRequest {
        round: round.into(),
        batch: Some(b.into()),
        allow: Some(allow),
        ..Default::default()
    };
    a.channel = Channel::Terminal { line: a.command() };
    a
}
fn batch(b: &str, allow: bool) -> AnswerRequest {
    batch_in(ROUND, b, allow)
}
fn effects(e: &[&str], allow: bool) -> AnswerRequest {
    let mut a = AnswerRequest {
        round: ROUND.into(),
        effects: e.iter().map(|s| (*s).to_owned()).collect(),
        allow: Some(allow),
        ..Default::default()
    };
    a.channel = Channel::Terminal { line: a.command() };
    a
}

/// A claim of `step` as the round's host appends it at the ledger time `at`, under the coverage
/// current then.
fn claim(r: &RoundCapture, step: &str, at: u64) -> Entry {
    let m = &r.membership.steps[step];
    let coverage = r.coverage(step, at).cloned();
    let sealed = coverage
        .as_ref()
        .map(|c| c.entries.clone())
        .unwrap_or_else(|| vec![bytes("unsealed", b"x")]);
    Entry::Intent {
        claim: Box::new(Claim {
            intent: Intent {
                effect: Digest::from_bytes(
                    &canonical_json_bytes(&(&r.membership.round, &r.head, step)).unwrap(),
                ),
                request: None,
                step: step.into(),
                target: m.target.clone(),
                before: None,
                after: Digest::from_bytes(b"the tag object"),
                sealed,
                coverage,
            },
            attempt: r.steps[step].attempts + 1,
            fence: r.sequence + 1,
            worker: r.membership.worker.clone(),
            claimed_at_ms: at,
            lease_until_ms: at + 10_000,
        }),
    }
}
/// What the host records after a send that may or may not have arrived, with the reading it took.
fn uncertain(r: &RoundCapture, step: &str, reading: Reading) -> Entry {
    let fence = r.steps[step].claim.as_ref().unwrap().fence;
    Entry::Observation {
        observed: Observation {
            step: Some(step.into()),
            fence,
            outcome: Outcome::Uncertain,
            state: None,
            correlation: String::new(),
            evidence: vec![],
            reason: None,
            retry_after_ms: None,
            at_ms: None,
            handed_over_at_ms: None,
            acknowledged_at_ms: None,
            returned: None,
            reading: Some(reading),
            read_before: None,
        },
    }
}
fn absent(at_ms: u64) -> Reading {
    Reading::Absent {
        evidence: bytes("read", b"nothing at refs/tags/v1.4.0"),
        at_ms,
    }
}
fn other(at_ms: u64) -> Reading {
    Reading::Present {
        digest: Digest::from_bytes(b"someone else's tag"),
        evidence: bytes("read", b"refs/tags/v1.4.0 -> other"),
        at_ms,
    }
}
fn text(v: &Value) -> &str {
    v["text"].as_str().unwrap()
}
fn answer_record(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}
/// Allow every row, claim the tag and leave it held after a send that may have arrived, with
/// `reading` as the destination's latest reading. Returns the held claim's fence.
fn held(lab: &Lab, reading: Reading) -> u64 {
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("all@{n}"), true), T0 + 1, "allow-all")
        .unwrap();
    let r = lab.mem.now(ROUND);
    lab.mem.apply(ROUND, claim(&r, "tag", T0 + 2)).unwrap();
    let r = lab.mem.now(ROUND);
    lab.mem.apply(ROUND, uncertain(&r, "tag", reading)).unwrap();
    let r = lab.mem.now(ROUND);
    assert!(r.held.contains_key("tag"));
    r.held["tag"].fence
}
/// Every row of the sheet appears under a group heading in the text.
fn every_row_shown(v: &Value) {
    let sheet = text(v);
    let rows = v["sheet"]["rows"].as_object().unwrap();
    assert!(!rows.is_empty());
    for id in rows.keys() {
        assert_eq!(
            sheet.matches(&format!("\n  {id}: ")).count(),
            1,
            "row {id} is not shown exactly once in\n{sheet}"
        );
        let in_groups = v["sheet"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|g| g["rows"].as_array().unwrap().contains(&json!(id)))
            .count();
        assert_eq!(in_groups, 1, "row {id} is in {in_groups} groups");
    }
}

#[test]
fn the_sheet_states_each_row_once_and_what_its_batch_shares_once() {
    let lab = Lab::new();
    let v = lab.run(&ask(ROUND), T0, "x").unwrap();
    let sheet = text(&v);
    let (n, _) = lab.show(T0);
    assert!(n.starts_with("1-"), "{n}");
    for b in &judged().inventory {
        assert!(
            sheet.contains(&format!(
                "{}  {} bytes  sha256:{}",
                b.key, b.byte_len, b.sha256
            )),
            "{} missing in\n{sheet}",
            b.key
        );
    }
    for line in [
        &format!("Release sheet {n} for round atlas-lab"),
        "Product: atlas 1.4.0, lab (test destinations)",
        "Rests on: work atlas, decision release-decision (sha256:",
        "Batch source (1 row)",
        "Batch packages (7 rows)",
        "Batch manual (2 rows)",
        "  The same for every row of this group:",
        "    Readers: public",
        "    Needs the answer of: lab-owner-account",
        &format!(
            "Sealed record: refs/heads/main: old object {}, new object {}",
            "a".repeat(40),
            "b".repeat(40)
        ),
        "Sealed record: Archive source commit not decoded.",
        "  push: moves the branch refs/heads/main to the checked commit",
        "push: a reviewed fix that adds to the branch without replacing its history",
        &format!("critx-workflow authorize atlas-lab --batch source@{n} --allow"),
        &format!("--batch all@{n} --allow"),
        "nothing that is found at its destination is sent again. A write whose arrival is not known comes back to you as a held row and is sent once more only if you allow that row; the one exception is the upload of a package version",
        "a published version cannot be replaced, and deleting it is possible only under the registry's own narrow conditions, so treat it as permanent",
        "Expiry:",
    ] {
        assert!(sheet.contains(line), "{line} missing in\n{sheet}");
    }
    // Stated once per group, not per row.
    assert_eq!(sheet.matches("Needs the answer of:").count(), 3, "{sheet}");
    assert!(!sheet.contains("Incomplete sheet"), "{sheet}");
    assert_eq!(sheet.matches("Readers: public").count(), 3);
    assert!(!sheet.contains("Answers to"));
    assert!(!sheet.contains("nothing already sent goes twice"));
    assert!(!sheet.contains("never be replaced or deleted"));
    assert_eq!(sheet.matches("A denial stops").count(), 1);
    every_row_shown(&v);
    // The packages batch spans two accounts: each of its rows says its own.
    let packages =
        &sheet[sheet.find("Batch packages").unwrap()..sheet.find("Batch source").unwrap()];
    assert!(
        packages.contains("    Account: lab.example/assets"),
        "{packages}"
    );
    assert!(!packages.contains("  The same for every row of this group:\n    Account:"));
    // Showing records nothing.
    assert!(lab.mem.answers(ROUND).is_empty());
    assert_eq!(lab.mem.appends.get(), 0);
}

#[test]
fn every_row_is_shown_in_one_group_and_reserved_group_names_are_refused() {
    // A write in no suggested batch is shown, and answered, under `other`.
    let lab = Lab::new();
    {
        let mut rounds = lab.mem.rounds.borrow_mut();
        let r = &mut rounds.get_mut(ROUND).unwrap().capture;
        r.membership
            .batches
            .get_mut("manual")
            .unwrap()
            .remove("open-guide");
    }
    let v = lab.run(&ask(ROUND), T0, "x").unwrap();
    every_row_shown(&v);
    let sheet = text(&v);
    assert!(
        sheet.contains("Rows in no suggested batch, answered as other (1 row)"),
        "{sheet}"
    );
    let (n, _) = lab.show(T0);
    let got = lab
        .run(&batch(&format!("other@{n}"), true), T0 + 1, "other")
        .unwrap();
    assert_eq!(got["covers"], json!(["open-guide"]));
    // A description batch named like one of the sheet's own groups is refused, nothing shown.
    for reserved in ["held", "all", "other"] {
        let lab = Lab::new();
        {
            let mut rounds = lab.mem.rounds.borrow_mut();
            let b = &mut rounds.get_mut(ROUND).unwrap().capture.membership.batches;
            let rows = b.remove("manual").unwrap();
            b.insert(reserved.into(), rows);
        }
        let e = lab.run(&ask(ROUND), T0, "x").unwrap_err().to_string();
        assert!(
            e.contains(&format!("names a batch {reserved}")) && e.contains("Nothing is shown"),
            "{e}"
        );
        let e = lab
            .run(&effects(&["deploy@1-00000000"], true), T0, "x")
            .unwrap_err();
        assert!(e.to_string().contains(reserved));
        assert!(lab.mem.answers(ROUND).is_empty());
    }
}

#[test]
fn an_old_command_records_nothing_after_the_decision_or_files_change() {
    let lab = Lab::new();
    let (old, _) = lab.show(T0);
    // A new fulfilled decision changes the sheet's checksum and so its check code.
    lab.binding.judged.borrow_mut().decision =
        reference("decision-2.json", b"fulfilled again", "critx.decision/1");
    lab.binding.judged.borrow_mut().decision_id = "release-decision-2".into();
    let v = lab
        .run(&batch(&format!("source@{old}"), true), T0 + 1, "a1")
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert_eq!(v["exit"], 2);
    let (new, _) = lab.show(T0 + 1);
    assert_ne!(new, old);
    assert!(new.starts_with("1-"), "no answer was recorded yet: {new}");
    assert!(text(&v).starts_with(&format!(
        "Sheet {old} is not the current list for round atlas-lab; nothing was recorded."
    )));
    assert!(text(&v).contains("decision release-decision-2"));
    assert!(lab.mem.answers(ROUND).is_empty());
    assert_eq!(lab.mem.appends.get(), 0);
    // Different sealed files change it too.
    let mut files = FILES.to_vec();
    files.push("out/site/extra.js");
    lab.binding.judged.borrow_mut().inventory = inventory(&files);
    let v = lab
        .run(&batch(&format!("manual@{new}"), true), T0 + 2, "a2")
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert!(text(&v).contains("out/site/extra.js"));
    // The current command records, against exactly the sheet it names.
    let (now, _) = lab.show(T0 + 3);
    let v = lab
        .run(&batch(&format!("manual@{now}"), true), T0 + 3, "a3")
        .unwrap();
    assert_eq!(v["recorded"], true, "{}", text(&v));
    let [(sheet, record)] = lab.mem.answers(ROUND).try_into().unwrap();
    assert_eq!(
        format!(
            "{}-{}",
            sheet.number,
            check_code(&sheet, &lab.mem.now(ROUND)).unwrap()
        ),
        now
    );
    assert_eq!(
        answer_record(&record)["sheet"]["sha256"].as_str().unwrap(),
        sheet
            .digest()
            .unwrap()
            .as_str()
            .trim_start_matches("sha256:")
    );
    // After an answer the unchanged list keeps its number; a changed one takes the next.
    assert_eq!(lab.show(T0 + 4).0, now);
    lab.binding.judged.borrow_mut().inventory = inventory(FILES);
    assert!(lab.show(T0 + 5).0.starts_with("2-"));
    // A command without the check code is refused before anything is read.
    let e = lab.run(&batch("source@1", true), T0 + 6, "a4").unwrap_err();
    assert!(e.to_string().contains("SHEET-CODE"), "{e}");
}

#[test]
fn an_answer_is_for_the_revisions_the_round_will_send_and_names_its_decision() {
    // The round is pinned to one commit; the judged decision is for another.
    let mut lab = Lab::new();
    lab.admit(membership("atlas-a", "lab"), &"a".repeat(40));
    let e = lab.run(&ask("atlas-a"), T0, "x").unwrap_err().to_string();
    assert!(
        e.contains(&format!(
            "round atlas-a was prepared for atlas at {}",
            "a".repeat(40)
        )) && e.contains(&format!(
            "the judged decision release-decision of work atlas is for atlas at {}",
            commit()
        )),
        "{e}"
    );
    let e = lab
        .run(&batch_in("atlas-a", "source@1-00000000", true), T0, "x")
        .unwrap_err();
    assert!(e.to_string().contains("was prepared for atlas at"));
    assert!(lab.mem.answers("atlas-a").is_empty());
    // Another work on the same description, at the same commit: the sheet names it, and the
    // command shown for the first work records nothing.
    let (old, sheet) = lab.show(T0);
    assert!(sheet.contains("Rests on: work atlas, decision release-decision"));
    let fork = lab.binding.bodies["atlas"].clone();
    lab.binding.bodies.insert("atlas-fork".into(), fork);
    {
        let mut j = lab.binding.judged.borrow_mut();
        j.work = "atlas-fork".into();
        j.decision_id = "fork-decision".into();
        j.decision = reference("fork.json", b"another work", "critx.decision/1");
    }
    let v = lab
        .run(&batch(&format!("source@{old}"), true), T0 + 1, "x")
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert!(text(&v).contains("Rests on: work atlas-fork, decision fork-decision"));
    assert!(lab.mem.answers(ROUND).is_empty());
}

#[test]
fn a_denial_covers_its_rows_only_and_a_replayed_allow_does_not_restore_them() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    let v = lab
        .run(&batch(&format!("all@{n}"), true), T0 + 1, "allow-all")
        .unwrap();
    assert_eq!(v["covers"].as_array().unwrap().len(), 10);
    let (allowed_sheet, allowed) = lab.mem.answers(ROUND).pop().unwrap();
    let v = lab
        .run(&batch(&format!("source@{n}"), false), T0 + 2, "deny-source")
        .unwrap();
    assert_eq!(v["recorded"], true);
    assert!(text(&v).contains("push: denied."));
    let r = lab.mem.now(ROUND);
    assert!(r.coverage("push", T0 + 3).is_none());
    assert!(!r.answers["push"].allow);
    for other in ["tag", "send-cli", "deploy", "open-guide"] {
        assert!(r.coverage(other, T0 + 3).is_some(), "{other}");
    }
    let (_, sheet) = lab.show(T0 + 3);
    assert!(sheet.contains("Denied on sheet 1."), "{sheet}");
    assert!(lab.mem.apply(ROUND, claim(&r, "push", T0 + 3)).is_err());
    let head = r.head.clone();
    let replay = block(
        lab.mem
            .append(ROUND, &head, allowed_sheet, allowed, |_| Ok(())),
    );
    assert_eq!(replay.unwrap_err().code, Code::AnswerRefused);
    assert!(lab.mem.now(ROUND).coverage("push", T0 + 4).is_none());
    let v = lab
        .run(&batch(&format!("source@{n}"), true), T0 + 5, "allow-source")
        .unwrap();
    assert_eq!(v["recorded"], true);
    let r = lab.mem.now(ROUND);
    assert!(r.coverage("push", T0 + 6).is_some());
    lab.mem.apply(ROUND, claim(&r, "push", T0 + 6)).unwrap();
    assert_eq!(lab.mem.answers(ROUND).len(), 3);
}

#[test]
fn a_duplicate_answer_identifier_is_looked_up_and_asked_again() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), true), T0 + 1, "same")
        .unwrap();
    let v = lab
        .run(&batch(&format!("manual@{n}"), true), T0 + 2, "same")
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert_eq!(v["collision"], 3);
    assert!(text(&v).contains("the identifier same already names a different answer"));
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    assert_eq!((lab.mem.appends.get(), lab.mem.lookups.get()), (2, 1));
    assert!(lab.mem.now(ROUND).coverage("deploy", T0 + 3).is_none());
}

#[test]
fn an_answer_in_one_environment_never_covers_the_other() {
    let lab = Lab::new();
    lab.admit(membership("atlas-prod", "production"), &commit());
    let (lab_n, _) = lab.show_round(ROUND, T0);
    let (prod_n, prod_sheet) = lab.show_round("atlas-prod", T0);
    assert!(prod_sheet.contains("production (real destinations)"));
    assert_ne!(lab_n, prod_n);
    lab.run(
        &batch_in(ROUND, &format!("all@{lab_n}"), true),
        T0 + 1,
        "lab",
    )
    .unwrap();
    lab.run(
        &batch_in("atlas-prod", &format!("all@{prod_n}"), true),
        T0 + 1,
        "prod",
    )
    .unwrap();
    for (from, to) in [(ROUND, "atlas-prod"), ("atlas-prod", ROUND)] {
        let (sheet, record) = lab.mem.answers(from).pop().unwrap();
        let mut moved = sheet.clone();
        moved.round = to.into();
        moved.head = lab.mem.now(to).head;
        let head = moved.head.clone();
        let before = lab.mem.answers(to).len();
        for s in [sheet, moved] {
            let refused = block(lab.mem.append(to, &head, s, record.clone(), |_| Ok(())));
            assert_eq!(refused.unwrap_err().code, Code::AnswerRefused);
        }
        assert_eq!(lab.mem.answers(to).len(), before);
    }
    lab.admit(membership("atlas-prod-2", "production"), &commit());
    let r = lab.mem.now("atlas-prod-2");
    assert!(r.coverage("push", T0 + 2).is_none());
    assert!(
        lab.mem
            .apply("atlas-prod-2", claim(&r, "push", T0 + 2))
            .is_err()
    );
    // The lab's command names nothing in another round.
    let v = lab
        .run(
            &batch_in("atlas-prod-2", &format!("all@{lab_n}"), true),
            T0 + 3,
            "x",
        )
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert!(lab.mem.answers("atlas-prod-2").is_empty());
}

#[test]
fn a_releasable_held_write_is_released_once_by_naming_it_either_way() {
    for by_effect in [false, true] {
        let lab = Lab::new();
        let fence = held(&lab, absent(T0 + 3));
        let (n, sheet) = lab.show(T0 + 4);
        assert!(n.starts_with("2-"), "{n}");
        if !by_effect && let Some(path) = std::env::var_os("CRITX_SHEET_EXAMPLE") {
            std::fs::write(path, &sheet).unwrap();
        }
        for line in [
            "Writes that may or may not have arrived; no other group covers them (1 row)",
            "This write may or may not have arrived. A second send can create the tag again if someone deleted it in between.",
            "shows the state before this write (nothing at the coordinate). The write can be sent once more if you allow this row.",
            &format!("--effect tag@{n} --allow"),
            &format!("--batch held@{n} --allow"),
            "Allowed fixes: none; a held write is sent again only as it is.",
        ] {
            assert!(sheet.contains(line), "{line} missing in\n{sheet}");
        }
        // What the journal is given for the held row is its claim and whether it can be
        // released, not the reading.
        let current = lab.run(&ask(ROUND), T0 + 4, "x").unwrap();
        assert_eq!(
            current["sheet"]["rows"]["tag"]["held"],
            json!({"fence": fence, "last_read": null, "unreadable_at_ms": null, "second_send": lab.mem.now(ROUND).held["tag"].second_send, "releasable": true})
        );
        let a = if by_effect {
            effects(&[&format!("tag@{n}")], true)
        } else {
            batch(&format!("held@{n}"), true)
        };
        let v = lab.run(&a, T0 + 5, "release").unwrap();
        assert_eq!(v["released"], json!(["tag"]), "{}", text(&v));
        assert_eq!(
            v["held"],
            json!([{"step":"tag","released":true,"reason":""}])
        );
        assert!(text(&v).contains("tag: one new attempt is released"));
        let r = lab.mem.now(ROUND);
        assert_eq!(r.steps["tag"].released, Some(fence));
        lab.mem.apply(ROUND, claim(&r, "tag", T0 + 6)).unwrap();
        let r = lab.mem.now(ROUND);
        lab.mem
            .apply(ROUND, uncertain(&r, "tag", absent(T0 + 7)))
            .unwrap();
        let r = lab.mem.now(ROUND);
        assert!(r.held["tag"].releasable);
        assert!(lab.mem.apply(ROUND, claim(&r, "tag", T0 + 8)).is_err());
    }
}

fn push_held_with_a_bundle() -> (Lab, Bytes) {
    let mut lab = Lab::new();
    let key = "out/scanned/objects.bundle";
    let original = bytes(key, b"original bundle");
    let update = file_body("out/scanned");
    let update_ref = bytes("out/scanned/update.json", &update);
    lab.binding.keep("atlas", &update_ref, update);
    lab.binding
        .keep("atlas", &original, b"original bundle".to_vec());
    {
        let mut j = lab.binding.judged.borrow_mut();
        j.inventory.retain(|b| b.key.as_str() != "out/scanned");
        j.inventory.extend([original.clone(), update_ref]);
    }
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), true), T0 + 1, "allow-push")
        .unwrap();
    let r = lab.mem.now(ROUND);
    lab.mem.apply(ROUND, claim(&r, "push", T0 + 2)).unwrap();
    lab.mem
        .apply(
            ROUND,
            uncertain(&lab.mem.now(ROUND), "push", absent(T0 + 3)),
        )
        .unwrap();
    (lab, original)
}

fn change_held_bundle(lab: &mut Lab, original: &Bytes) -> RecordRef {
    lab.binding.previous = Some(lab.binding.judged.borrow().clone());
    let replacement = bytes(original.key.as_str(), b"other bundle");
    lab.binding
        .keep("atlas", &replacement, b"other bundle".to_vec());
    let decision = reference("decision.json", b"amended", "critx.decision/1");
    {
        let mut j = lab.binding.judged.borrow_mut();
        j.decision.clone_from(&decision);
        j.candidate = reference(
            "candidate.json",
            b"amended inventory",
            critx_wire::INVENTORY_FORMAT,
        );
        *j.inventory.iter_mut().find(|b| **b == *original).unwrap() = replacement;
    }
    decision
}

#[test]
fn a_release_against_a_changed_bundle_is_refused_before_recording() {
    let (mut lab, original) = push_held_with_a_bundle();
    change_held_bundle(&mut lab, &original);
    let (n, sheet) = lab.show(T0 + 4);
    let refused = lab
        .run(&batch(&format!("held@{n}"), true), T0 + 5, "release-push")
        .unwrap_err()
        .to_string();
    for message in [&sheet, &refused] {
        assert!(
            message.contains(original.key.as_str())
                && message.contains("same prepared plan and pins"),
            "{message}"
        );
    }
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    assert_eq!(lab.mem.now(ROUND).steps["push"].released, None);
}

#[test]
fn an_already_released_push_cannot_be_claimed_with_a_different_bundle() {
    let (mut lab, original) = push_held_with_a_bundle();
    let decision = change_held_bundle(&mut lab, &original);
    let v = block(seen(
        &Ports {
            journal: &lab.mem,
            binding: &lab.binding,
        },
        ROUND,
    ))
    .unwrap();
    let cx = Context {
        v: &v,
        now_ms: T0 + 5,
        channel: Channel::Request,
    };
    let a = batch(
        &format!("held@{}", sheet_ref(&v.sheet, &v.r).unwrap()),
        true,
    );
    // Replay the answer a journal could have accepted before the recorder refused mismatched bytes.
    let text = record(
        &a,
        &cx,
        Answered {
            rows: &BTreeSet::from(["push".into()]),
            clause: HELD,
            allow: true,
            id: "legacy-release",
        },
        T0 + 5,
    )
    .unwrap();
    lab.mem
        .apply(
            ROUND,
            Entry::Answer {
                sheet: Box::new(v.sheet),
                authorization: text,
            },
        )
        .unwrap();
    let r = lab.mem.now(ROUND);
    let held = r.steps["push"].claim.as_ref().unwrap();
    assert_eq!(r.steps["push"].released, Some(held.fence));
    let coverage = r.coverage("push", T0 + 6).unwrap();
    assert_eq!(coverage.decision, decision.sha256.to_artifact_digest());
    assert!(coverage.entries.contains(&original));
    let Entry::Intent { mut claim } = claim(&r, "push", T0 + 6) else {
        unreachable!()
    };
    claim.intent.check(&r, T0 + 6).unwrap();
    claim.intent.sealed = sealed(steps(&v.desc)["push"], "push", &v.j.inventory);
    assert!(matches!(
        claim.intent.check(&r, T0 + 6),
        Err(critx_state::Error::Denied)
    ));
    assert!(matches!(
        lab.mem.apply(ROUND, Entry::Intent { claim }),
        Err(critx_state::Error::Denied)
    ));
    assert_eq!(lab.mem.now(ROUND).steps["push"].claim.as_ref(), Some(held));
}

#[test]
fn a_delivery_keeps_its_coordinate_and_every_ordered_file() {
    let lab = Lab::new();
    held(&lab, absent(T0 + 3));
    let r = lab.mem.now(ROUND);
    let mut claim = r.steps["tag"].claim.as_ref().unwrap().intent.clone();
    claim
        .sealed
        .push(bytes("steps/tag/objects.bundle", b"objects"));
    let target = claim.target.as_ref();
    let compare = |files: &[Bytes]| delivery_difference("tag", &claim, target, files);
    assert!(compare(&claim.sealed).is_none());
    let mut files = claim.sealed.clone();
    files.reverse();
    assert!(compare(&files).is_some());
    files.clone_from(&claim.sealed);
    let missing = files.pop().unwrap();
    assert!(compare(&files).unwrap().contains(missing.key.as_str()));
    files.push(missing);
    files.push(bytes("extra", b"additional member"));
    assert!(compare(&files).unwrap().contains("extra"));
    let mut other = target.unwrap().clone();
    other.coordinate = "another-coordinate".into();
    let reason = delivery_difference("tag", &claim, Some(&other), &claim.sealed).unwrap();
    assert!(reason.contains(&other.coordinate) && reason.contains(&target.unwrap().coordinate));
}

#[test]
fn a_reading_with_the_same_finding_keeps_the_old_command_valid() {
    let lab = Lab::new();
    let fence = held(&lab, absent(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    let r = lab.mem.now(ROUND);
    lab.mem
        .apply(ROUND, uncertain(&r, "tag", absent(T0 + 10)))
        .unwrap();
    assert_ne!(lab.mem.now(ROUND).held["tag"], r.held["tag"]);
    assert_eq!(lab.show(T0 + 11).0, n);
    let v = lab
        .run(&batch(&format!("held@{n}"), true), T0 + 11, "release")
        .unwrap();
    assert_eq!(v["recorded"], true, "{}", text(&v));
    assert_eq!(lab.mem.now(ROUND).steps["tag"].released, Some(fence));
}

#[test]
fn a_reading_that_changes_what_can_be_released_makes_the_old_command_record_nothing() {
    for (reading, said) in [
        (
            Reading::Unreadable { at_ms: T0 + 10 },
            "could not be read at",
        ),
        (other(T0 + 10), "shows other content"),
    ] {
        let lab = Lab::new();
        held(&lab, absent(T0 + 3));
        let (n, sheet) = lab.show(T0 + 4);
        assert!(sheet.contains("can be sent once more"));
        let r = lab.mem.now(ROUND);
        lab.mem.apply(ROUND, uncertain(&r, "tag", reading)).unwrap();
        let v = lab
            .run(&batch(&format!("held@{n}"), true), T0 + 11, "allow")
            .unwrap();
        assert_eq!(v["recorded"], false, "{}", text(&v));
        assert!(text(&v).contains(said), "{}", text(&v));
        assert_eq!(lab.mem.answers(ROUND).len(), 1);
        let r = lab.mem.now(ROUND);
        assert_eq!(r.steps["tag"].released, None);
        assert!(lab.mem.apply(ROUND, claim(&r, "tag", T0 + 12)).is_err());
    }
}

#[test]
fn a_failed_latest_reading_is_shown_as_unreadable_with_the_last_successful_one() {
    let lab = Lab::new();
    held(&lab, absent(T0 + 3));
    let r = lab.mem.now(ROUND);
    lab.mem
        .apply(
            ROUND,
            uncertain(&r, "tag", Reading::Unreadable { at_ms: T0 + 9 }),
        )
        .unwrap();
    let (_, sheet) = lab.show(T0 + 10);
    assert!(
        sheet.contains(&format!(
            "The destination could not be read at {} (last read successfully: at {} it showed nothing at the coordinate).",
            utc_ms(T0 + 9),
            utc_ms(T0 + 3)
        )),
        "{sheet}"
    );
    assert!(!sheet.contains("shows the state before this write"));
}

#[test]
fn an_allow_for_a_held_row_that_is_not_releasable_says_why_it_releases_nothing() {
    let lab = Lab::new();
    held(&lab, other(T0 + 3));
    let (n, sheet) = lab.show(T0 + 4);
    for line in [
        "The destination shows other content",
        "it stays held until the destination shows the intended state, a correction replaces it, or the round is retired.",
        "There is nothing this row can release now.",
    ] {
        assert!(sheet.contains(line), "{line} missing in\n{sheet}");
    }
    let v = lab
        .run(&effects(&[&format!("tag@{n}")], true), T0 + 5, "allow")
        .unwrap();
    assert_eq!(v["recorded"], true);
    assert_eq!(v["held"][0]["step"], "tag");
    assert_eq!(v["held"][0]["released"], false);
    let why = v["held"][0]["reason"].as_str().unwrap();
    assert!(
        why.starts_with("The destination shows other content"),
        "{why}"
    );
    assert!(text(&v).contains(&format!("tag: recorded; releases nothing, because {why}")));
    let r = lab.mem.now(ROUND);
    assert_eq!(r.steps["tag"].released, None);
    assert!(lab.mem.apply(ROUND, claim(&r, "tag", T0 + 6)).is_err());
}

#[test]
fn a_later_denial_voids_a_release_and_no_other_batch_releases_a_held_write() {
    let lab = Lab::new();
    let fence = held(&lab, absent(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    for (at, name) in [(T0 + 5, "packages"), (T0 + 6, "all")] {
        let v = lab
            .run(&batch(&format!("{name}@{n}"), true), at, name)
            .unwrap();
        assert_eq!(v["recorded"], true);
        assert!(!v["covers"].as_array().unwrap().contains(&json!("tag")));
        assert_eq!(v["held"], json!([]));
    }
    let r = lab.mem.now(ROUND);
    assert_eq!(r.steps["tag"].released, None);
    assert!(lab.mem.apply(ROUND, claim(&r, "tag", T0 + 6)).is_err());
    lab.run(&batch(&format!("held@{n}"), true), T0 + 7, "release")
        .unwrap();
    assert_eq!(lab.mem.now(ROUND).steps["tag"].released, Some(fence));
    let v = lab
        .run(&batch(&format!("held@{n}"), false), T0 + 8, "deny")
        .unwrap();
    assert_eq!(v["recorded"], true);
    assert_eq!(
        v["held"],
        json!([{"step":"tag","released":false,"reason":"you denied it; a release you gave it earlier is withdrawn"}])
    );
    let r = lab.mem.now(ROUND);
    assert_eq!(r.steps["tag"].released, None);
    assert!(lab.mem.apply(ROUND, claim(&r, "tag", T0 + 9)).is_err());
}

#[test]
fn corrections_are_refused_with_any_held_selection() {
    let lab = Lab::new();
    held(&lab, absent(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    for mut a in [
        batch(&format!("held@{n}"), true),
        effects(&[&format!("tag@{n}"), &format!("push@{n}")], true),
    ] {
        a.corrections = Some("listed".into());
        let e = lab.run(&a, T0 + 5, "x").unwrap_err();
        assert!(
            e.to_string().contains("a held write has no allowed fixes"),
            "{e}"
        );
    }
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
}

#[test]
fn an_answer_spoken_before_a_later_denial_is_refused_whole() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), false), T0 + 20, "deny")
        .unwrap();
    let mut spoken = batch(&format!("all@{n}"), true);
    spoken.channel = Channel::Conversation {
        words: "Allow everything on sheet 1.".into(),
        said_at: utc_ms(T0 + 10),
    };
    let v = lab.run(&spoken, T0 + 30, "spoken").unwrap();
    assert_eq!(v["recorded"], false);
    assert!(
        text(&v).contains("not later than the current answer"),
        "{}",
        text(&v)
    );
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    let r = lab.mem.now(ROUND);
    assert!(r.coverage("tag", T0 + 31).is_none());
    assert!(r.coverage("push", T0 + 31).is_none());
}

#[test]
fn an_append_that_did_not_return_is_settled_by_its_exact_text_and_never_sent_again() {
    // Journaled, reply lost, for a held row that released nothing: the same result as a reply.
    let lab = Lab::new();
    held(&lab, other(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    let normal = {
        let twin = Lab::new();
        held(&twin, other(T0 + 3));
        twin.run(&effects(&[&format!("tag@{n}")], true), T0 + 5, "lost")
            .unwrap()
    };
    let (appends, lookups) = (lab.mem.appends.get(), lab.mem.lookups.get());
    lab.mem.fault.set(Fault::LoseReply);
    let v = lab
        .run(&effects(&[&format!("tag@{n}")], true), T0 + 5, "lost")
        .unwrap();
    assert_eq!(
        (
            lab.mem.appends.get() - appends,
            lab.mem.lookups.get() - lookups
        ),
        (1, 1)
    );
    assert_eq!(v["recorded"], true);
    assert_eq!(v["sequence"], 6);
    assert_eq!(v["held"], normal["held"]);
    assert!(text(&v).contains(
        "The reply to your answer was lost; the journal holds its exact text as entry 6"
    ));
    let reason = normal["held"][0]["reason"].as_str().unwrap();
    assert!(text(&v).contains(&format!(
        "tag: recorded; releases nothing, because {reason}"
    )));
    assert_eq!(lab.mem.answers(ROUND).len(), 2);
    // Not journaled: one attempt, one lookup, the current sheet; nothing sent again.
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.mem.fault.set(Fault::FailBefore);
    let v = lab
        .run(&batch(&format!("source@{n}"), true), T0 + 1, "never")
        .unwrap();
    assert_eq!((lab.mem.appends.get(), lab.mem.lookups.get()), (1, 1));
    assert_eq!(v["recorded"], false);
    assert!(text(&v).contains("holds no record of it"));
    assert!(text(&v).contains(&format!("Release sheet {n} for round atlas-lab")));
    assert!(lab.mem.answers(ROUND).is_empty());
    // Another text under the same identifier: a collision, never a confirmation.
    lab.mem.fault.set(Fault::None);
    lab.run(&batch(&format!("manual@{n}"), true), T0 + 2, "taken")
        .unwrap();
    let (n, _) = lab.show(T0 + 2);
    lab.mem.fault.set(Fault::FailBefore);
    let v = lab
        .run(&batch(&format!("source@{n}"), true), T0 + 3, "taken")
        .unwrap();
    assert_eq!((lab.mem.appends.get(), lab.mem.lookups.get()), (3, 2));
    assert_eq!(v["recorded"], false);
    assert!(v["collision"].is_u64());
    assert!(text(&v).contains("already names a different answer"));
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    // The history cannot be read: nothing is concluded, and nothing is sent again.
    lab.mem.fault.set(Fault::Unreadable);
    let e = lab
        .run(&batch(&format!("source@{n}"), true), T0 + 4, "unknown")
        .unwrap_err();
    assert_eq!((lab.mem.appends.get(), lab.mem.lookups.get()), (4, 3));
    assert!(
        e.to_string()
            .contains("Whether your answer was recorded cannot be told now")
    );
}

#[test]
fn effects_select_rows_of_different_batches() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    let v = lab
        .run(
            &effects(&[&format!("push@{n}"), &format!("deploy@{n}")], true),
            T0 + 1,
            "two",
        )
        .unwrap();
    assert_eq!(v["covers"], json!(["deploy", "push"]));
    let (_, record) = lab.mem.answers(ROUND).pop().unwrap();
    let record = answer_record(&record);
    let steps: Vec<_> = record["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["step"].as_str().unwrap())
        .collect();
    assert_eq!(steps, ["deploy", "push"]);
    assert_eq!(record["members"][0]["entries"].as_array().unwrap().len(), 2);
    let r = lab.mem.now(ROUND);
    assert!(r.coverage("push", T0 + 2).is_some() && r.coverage("deploy", T0 + 2).is_some());
    assert!(r.coverage("tag", T0 + 2).is_none() && r.coverage("open-guide", T0 + 2).is_none());
    let e = lab
        .run(
            &effects(&[&format!("push@{n}"), "deploy@2-00000000"], true),
            T0 + 3,
            "mixed",
        )
        .unwrap_err();
    assert!(e.to_string().contains("same sheet"));
    let e = lab
        .run(&effects(&[&format!("nowhere@{n}")], true), T0 + 3, "absent")
        .unwrap_err();
    assert!(e.to_string().contains("shows no row nowhere"));
}

#[test]
fn listed_corrections_need_a_clause_on_the_selected_rows() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    let mut a = batch(&format!("manual@{n}"), true);
    a.corrections = Some("listed".into());
    let e = lab.run(&a, T0 + 1, "manual").unwrap_err();
    assert!(e.to_string().contains("list no allowed fixes"), "{e}");
    assert!(lab.mem.answers(ROUND).is_empty());
    let mut a = batch(&format!("source@{n}"), true);
    a.corrections = Some("listed".into());
    a.channel = Channel::Terminal { line: a.command() };
    lab.run(&a, T0 + 2, "source").unwrap();
    let (_, record) = lab.mem.answers(ROUND).pop().unwrap();
    assert_eq!(
        answer_record(&record)["corrections"],
        json!({"clause":"source","matches":[{"audience":"public","change":"reviewed_forward_fix","destination":"main","step":"push","version":"1.4.0"}]})
    );
    assert_eq!(
        answer_record(&record)["instruction"],
        format!(
            "critx-workflow authorize atlas-lab --batch source@{n} --corrections listed --allow"
        )
    );
}

#[test]
fn an_answer_that_expires_before_the_claim_covers_nothing_then() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    let mut a = batch(&format!("source@{n}"), true);
    a.expires = Some(utc_ms(T0 + 60_000));
    lab.run(&a, T0 + 1, "expiring").unwrap();
    let (_, sheet) = lab.show(T0 + 2);
    assert!(sheet.contains(&format!(
        "Allowed on sheet 1 until {}.",
        utc_ms(T0 + 60_000)
    )));
    let r = lab.mem.now(ROUND);
    assert!(r.coverage("push", T0 + 59_999).is_some());
    let mut early = r.clone();
    early
        .append(r.sequence + 1, &r.head, claim(&r, "push", T0 + 59_999))
        .unwrap();
    assert!(
        lab.mem
            .apply(ROUND, claim(&r, "push", T0 + 60_001))
            .is_err()
    );
    let later = lab.run(&ask(ROUND), T0 + 60_001, "x").unwrap();
    assert!(text(&later).contains("no longer covers it"));
    let mut late = batch(&format!("manual@{n}"), true);
    late.expires = Some(utc_ms(T0));
    assert!(lab.run(&late, T0 + 3, "late").is_err());
}

#[test]
fn the_conversation_channel_records_the_words_and_their_time() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    let words = "Allow packages on sheet 1 for atlas-lab.\nKeep the destinations and version.";
    let mut a = batch(&format!("packages@{n}"), true);
    a.channel = Channel::Conversation {
        words: words.into(),
        said_at: "2027-01-15T07:59:00.500Z".into(),
    };
    let v = lab.run(&a, T0 + 1, "spoken").unwrap();
    assert_eq!(v["recorded"], true);
    assert!(text(&v).contains("Given in conversation at 2027-01-15T07:59:00.500Z"));
    let (_, record) = lab.mem.answers(ROUND).pop().unwrap();
    let record = answer_record(&record);
    assert_eq!(record["channel"], "conversation");
    assert_eq!(record["instruction"], words);
    assert_eq!(record["said_at"], "2027-01-15T07:59:00.5Z");
    assert_eq!(lab.binding.retained.borrow().as_slice(), ["spoken"]);
    let mut future = batch(&format!("manual@{n}"), true);
    future.channel = Channel::Conversation {
        words: "Allow manual.".into(),
        said_at: utc_ms(T0 + 100_000),
    };
    assert!(lab.run(&future, T0 + 2, "future").is_err());
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
}

#[test]
fn every_recorded_answer_binds_the_judged_release_and_the_round() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), true), T0 + 1, "bound")
        .unwrap();
    let (sheet, record) = lab.mem.answers(ROUND).pop().unwrap();
    let record = answer_record(&record);
    let j = judged();
    let r = lab.mem.now(ROUND);
    assert_eq!(record["format"], "critx.release-authorization/2");
    assert_eq!(record["work_id"], "atlas");
    assert_eq!(record["decision"], json!(j.decision));
    assert_eq!(record["candidate"], json!(j.candidate));
    assert_eq!(record["argument"], json!(j.argument));
    assert_eq!(record["environment"]["kind"], "lab");
    assert_eq!(
        record["environment"]["binding"],
        json!(r.membership.bindings)
    );
    assert_eq!(record["authority"], "lab-owner-account");
    assert_eq!(record["channel"], "terminal");
    assert_eq!(record["corrections"], "none");
    assert_eq!(
        record["sheet"]["sha256"].as_str().unwrap(),
        sheet
            .digest()
            .unwrap()
            .as_str()
            .trim_start_matches("sha256:")
    );
    assert_eq!(r.sheet, Some((1, sheet.digest().unwrap())));
}

/// Add a step and the files its decision judges to the atlas fixture.
fn extended_lab(step: &Value, destination: (&str, &Value), files: &[&str]) -> Lab {
    let mut desc: Value = serde_json::from_slice(include_bytes!(
        "../../../../tests/fixtures/release-description/atlas.json"
    ))
    .unwrap();
    desc["destinations"][destination.0] = destination.1.clone();
    // The build declares what the new step reads.
    for input in step["inputs"].as_array().unwrap() {
        if input.as_str().unwrap() != "out/scanned" {
            let build = desc["steps"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["id"] == "build")
                .unwrap();
            build["outputs"].as_array_mut().unwrap().push(input.clone());
        }
    }
    desc["steps"].as_array_mut().unwrap().push(step.clone());
    let desc = ReleaseDescription::read(&canonical_json_bytes(&desc).unwrap()).unwrap();
    let mut lab = Lab::new();
    let m = membership_for(ROUND, "lab", &desc);
    let description = m.description.clone();
    lab.admit(m, &commit());
    let mut j = judged();
    for key in files {
        let body = file_body(key);
        let seal = bytes(key, &body);
        lab.binding.keep(&j.work, &seal, body);
        j.inventory.push(seal);
    }
    j.description = Some((description, desc.canonical().to_vec()));
    *lab.binding.judged.borrow_mut() = j;
    lab
}

fn extended(step: &Value, destination: (&str, &Value), files: &[&str]) -> (Seen, String) {
    let lab = extended_lab(step, destination, files);
    let j = lab.binding.judged.borrow().clone();
    let desc = ReleaseDescription::read(&j.description.as_ref().unwrap().1).unwrap();
    let r = lab.mem.now(ROUND);
    let (_, projected) = block(projection::project(&lab.mem, &lab.binding, ROUND, None)).unwrap();
    let (sheet, delivered) = current(&r, &j, &projected.rows).unwrap();
    let groups = groups(&r, &sheet).unwrap();
    let v = Seen {
        r,
        j,
        desc,
        complete: projected.complete().map_err(str::to_owned),
        provenance: json!({}),
        basis: projected.basis.unwrap(),
        sheet,
        delivered,
        release_refusals: BTreeMap::new(),
        groups,
        hosted: BTreeMap::new(),
        cleanup: BTreeMap::new(),
        sealed_rows: BTreeMap::new(),
    };
    let text = render(&Context {
        v: &v,
        now_ms: T0,
        channel: Channel::Request,
    })
    .unwrap();
    (v, text)
}

#[test]
fn a_publisher_that_does_not_check_files_is_shown_as_observe_only() {
    let (_, text) = extended(
        &json!({"id":"docs","kind":"ci.dispatch","needs":["push"],"inputs":["out/scanned"],"outputs":[],"params":{"source":"atlas"},"destination":"docs-run","authority":"publisher"}),
        (
            "docs-run",
            &json!({"target":"git","coordinate":"workflows/docs.yml","audience":"public"}),
        ),
        &[],
    );
    let row = &text[text.find("  docs: starts a workflow run").unwrap()..];
    assert!(row.contains(OBSERVE), "{text}");
    assert_eq!(text.matches("Observe only").count(), 1);
}

#[test]
fn an_image_row_shows_its_manifest_digest() {
    let (_, text) = extended(
        &json!({"id":"image","kind":"image.push","needs":["tag"],"inputs":["out/image"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"image","authority":"publisher"}),
        (
            "image",
            &json!({"target":"registry","coordinate":"atlas-cli/image/1.4.0","audience":"public"}),
        ),
        &["out/image/manifest.json", "out/image/blobs/layer"],
    );
    let m = bytes("out/image/manifest.json", b"sealed out/image/manifest.json");
    assert!(
        text.contains(&format!("    Image manifest digest: sha256:{}", m.sha256)),
        "{text}"
    );
}

#[test]
fn a_row_without_a_sealed_send_does_not_block_an_allow_or_denial() {
    let empty = Lab::new();
    empty
        .binding
        .judged
        .borrow_mut()
        .inventory
        .retain(|b| b.key.as_str() != "out/scanned");
    let image = |files: &[&str]| {
        extended_lab(
            &json!({"id":"image","kind":"image.push","needs":["tag"],"inputs":["out/image"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"image","authority":"publisher"}),
            (
                "image",
                &json!({"target":"registry","coordinate":"atlas-cli/image/1.4.0","audience":"public"}),
            ),
            files,
        )
    };
    for (lab, skipped, fact) in [
        (empty, "push", "seals nothing for this step"),
        (
            image(&["out/image/blobs/layer"]),
            "image",
            "does not seal exactly one image manifest",
        ),
        (
            image(&["out/image/a/manifest.json", "out/image/b/manifest.json"]),
            "image",
            "does not seal exactly one image manifest",
        ),
    ] {
        let (n, sheet) = lab.show(T0);
        assert!(
            sheet.contains(fact) && sheet.contains("Decide the release again"),
            "{sheet}"
        );
        assert!(
            !sheet.contains("Incomplete sheet") && !sheet.contains("restore "),
            "{sheet}"
        );
        let err = lab
            .run(&effects(&[&format!("{skipped}@{n}")], true), T0, "row-only")
            .unwrap_err();
        assert!(err.to_string().contains(fact), "{err}");
        for (now, allow, answer) in [(T0 + 1, true, "allow"), (T0 + 2, false, "deny")] {
            let v = lab
                .run(&batch(&format!("all@{n}"), allow), now, answer)
                .unwrap();
            assert_eq!(v["recorded"], true, "{}", text(&v));
            assert_eq!(v["answer"], answer);
            assert!(text(&v).contains(&format!("{skipped} is not covered")));
            let r = lab.mem.now(ROUND);
            assert!(!r.answers.contains_key(skipped));
            assert!(r.answers.values().all(|c| c.allow == allow));
            let (sheet, _) = lab.mem.answers(ROUND).pop().unwrap();
            assert!(
                sheet
                    .rows
                    .keys()
                    .filter(|id| id.as_str() != skipped)
                    .all(|id| r.answers.contains_key(id))
            );
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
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
}

/// A workspace whose work `product` has a promoted release plan binding the atlas description at
/// `description.json`, and a fulfilled, journaled decision judging `FILES`.
fn released_work() -> (tempfile::TempDir, RepositoryRoot, RecordRef, String) {
    use crate::lifecycle::{
        Work, journal, plan, prepare_checkouts,
        store::{Bodies, bind},
    };
    use protocol::{Decision, Plan, Record, State, Status};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("workspace");
    let atlas = dir.join("atlas");
    std::fs::create_dir_all(atlas.join("src")).unwrap();
    std::fs::create_dir_all(atlas.join("docs")).unwrap();
    std::fs::write(
        atlas.join("Cargo.toml"),
        "[package]\nname='atlas-cli'\nversion='1.4.0'\nedition='2024'\n",
    )
    .unwrap();
    std::fs::write(atlas.join("src/lib.rs"), "").unwrap();
    std::fs::write(atlas.join("docs/index"), "guide").unwrap();
    std::fs::write(
        atlas.join("critx-guidelines.lock"),
        include_bytes!("../../../../../../critx-guidelines.lock"),
    )
    .unwrap();
    std::fs::write(
        atlas.join("Cargo.lock"),
        "version=4\n[[package]]\nname='atlas-cli'\nversion='1.4.0'\n",
    )
    .unwrap();
    git(&atlas, &["init", "-q", "--template="]);
    git(&atlas, &["add", "."]);
    git(&atlas, &["commit", "-qm", "Pin inputs"]);
    git(&atlas, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let commit = crate::lifecycle::git::head(&atlas).unwrap();
    std::fs::write(
        dir.join("critx-guidelines.lock"),
        include_bytes!("../../../../../../critx-guidelines.lock"),
    )
    .unwrap();
    std::fs::write(dir.join("chapter.md"), "chapter").unwrap();
    std::fs::write(dir.join("description.json"), description().canonical()).unwrap();
    let mut source: Value = serde_json::from_slice(include_bytes!(
        "../../../../tests/fixtures/lifecycle/release.json"
    ))
    .unwrap();
    source["description"] = json!("description.json");
    source["observed_commits"] = json!({"atlas": &commit});
    source["cells"] = json!([]);
    std::fs::write(
        dir.join("source.json"),
        canonical_json_bytes(&source).unwrap(),
    )
    .unwrap();
    let root = RepositoryRoot::open_absolute(&dir).unwrap();
    let release = |s: &str| Work {
        profile: Some("release".into()),
        source: Some(s.into()),
        ..Default::default()
    };
    prepare_checkouts(&root, release("source.json"), None, None).unwrap();
    plan::promote(&root, &release("product"), None).unwrap();
    let w = Store::open(&root, "product", false).unwrap();
    let (k, p) = w.latest_plan().unwrap();
    let inventory = inventory(FILES);
    let candidate =
        critx_wire::inventory_bytes(&inventory, &critx_wire::Limits::default()).unwrap();
    let mut del = Bodies::from([
        (Key::parse("chapter.md").unwrap(), b"chapter".to_vec()),
        (Key::parse("candidate.json").unwrap(), candidate),
        (
            Key::parse("argument.json").unwrap(),
            br#"{"format":"critx.assurance-case/2"}"#.to_vec(),
        ),
        (k.clone(), w.read(&k).unwrap()),
    ]);
    // The judged delivery holds every sealed file it lists.
    for f in FILES {
        del.insert(Key::parse(f).unwrap(), file_body(f));
    }
    let snapshot = w.view(&del).unwrap();
    del.insert(snapshot.key.clone(), w.read(&snapshot.key).unwrap());
    let pending = Decision {
        work_id: w.work.clone(),
        id: "release-decision".into(),
        revision: std::num::NonZeroU64::MIN,
        plan: w.saved(&k, Plan::FORMAT).unwrap(),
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
        observed_commits: p.observed_commits,
    };
    let b1 = protocol::encode(&Record::Decision(Box::new(pending.clone()))).unwrap();
    let k1 = w.stage("decision", "release-decision", 1).unwrap();
    w.write(&k1, &b1, false).unwrap();
    let r1 = bind(k1, &b1, Decision::FORMAT);
    journal::record(&w, &r1, &[], None).unwrap();
    // The owner's successor, as an authenticated host records it.
    let input = b"fixture owner acceptance";
    let blob = w.blob(input).unwrap();
    let mut fulfilled = pending;
    fulfilled.results.get_mut("AC-1").unwrap().status = Status::AcceptedByOwner;
    fulfilled.state = State::Fulfilled;
    fulfilled.revision = std::num::NonZeroU64::new(2).unwrap();
    fulfilled.predecessor = Some(r1);
    fulfilled.owner_input = Some(Bytes::of(blob, input));
    let b = protocol::encode(&Record::Decision(Box::new(fulfilled))).unwrap();
    let key = w.stage("decision", "release-decision", 2).unwrap();
    w.write(&key, &b, false).unwrap();
    let r = bind(key, &b, Decision::FORMAT);
    journal::record(&w, &r, &[], None).unwrap();
    (tmp, root, r, commit)
}

#[test]
fn the_command_binds_the_fulfilled_promoted_decision_and_its_round() {
    use crate::native::release::train_host::{Authority, PreparationError};
    let (tmp, root, decision, commit) = released_work();
    let mem = Mem::new();
    let plan = current_plan(&root, "product").unwrap();
    let prepare = |r: &RoundCapture| {
        let body = canonical_json_bytes(&crate::native::release::resolver::PreparedRecord {
            format: crate::native::release::resolver::PREPARED_FORMAT.into(),
            round: r.membership.round.clone(),
            head: r.head.clone(),
            description: r.membership.description.clone(),
            pins: r.revision.pins.clone(),
            work: Some("product".into()),
            plan: Some(plan.clone()),
            deployments: BTreeMap::new(),
            branches: BTreeMap::new(),
        })
        .unwrap();
        let b = bytes("prepared.json", &body);
        std::fs::write(tmp.path().join("prepared").join(b.sha256.as_str()), body).unwrap();
        b
    };
    std::fs::create_dir(tmp.path().join("prepared")).unwrap();
    mem.admit_with(membership(ROUND, "lab"), &commit, prepare);
    // The round's frozen bindings and pins are read through the journal's accessor.
    let _ = &tmp;
    let binding = WorkBinding {
        root: &root,
        work: None,
        operator: Some(serde_json::from_value(json!({"format":environment::FORMAT,"staging":tmp.path(),"transports":{"format":git_adapter::BINDING_FORMAT,"programs":{},"hosts":{},"sources":{},"scratch":tmp.path(),"evidence":tmp.path()}})).unwrap()),
    };
    let go = |a: &AnswerRequest, now: u64, id: &str| {
        block(run(
            &Ports {
                journal: &mem,
                binding: &binding,
            },
            a,
            Moment {
                now_ms: now,
                id: Some(id.into()),
            },
        ))
    };
    let shown = go(&ask(ROUND), T0, "x").unwrap();
    assert!(text(&shown).contains("Rests on: work product, decision release-decision"));
    assert!(text(&shown).contains("Source commit not stated."));
    let n = format!(
        "{}-{}",
        shown["sheet"]["number"],
        shown["sheet"]["check"].as_str().unwrap()
    );
    let v = go(&batch(&format!("packages@{n}"), true), T0 + 1, "bound").unwrap();
    assert_eq!(v["recorded"], true, "{}", text(&v));
    let (_, record) = mem.answers(ROUND).pop().unwrap();
    let parsed = answer_record(&record);
    assert_eq!(parsed["decision"], json!(decision));
    assert_eq!(parsed["work_id"], "product");
    let w = Store::open(&root, "product", false).unwrap();
    let kept = w.list("authorization").unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(w.read(&kept[0]).unwrap(), record.as_bytes());
    drop(w);
    let seen = crate::lifecycle::application::current(&root, None).unwrap();
    assert!(
        seen.records
            .iter()
            .any(|r| r.format == protocol::ReleaseAuthorizationV2::FORMAT && r.id == "bound"),
        "{:?}",
        seen.records
    );
    let basis = Basis::from(mem.now(ROUND).latest_basis().unwrap());
    let j = binding.bound(&mem.now(ROUND), &basis).unwrap();
    let mut other = parsed.clone();
    other["candidate"]["key"] = json!("other-inventory.json");
    assert!(
        binding
            .check(
                &mem.now(ROUND),
                &j,
                "bound",
                &canonical_json_bytes(&other).unwrap(),
                b"lab"
            )
            .is_err()
    );
    let mut forged = parsed.clone();
    forged["id"] = json!("forged");
    forged["members"][0]["entries"][0]["sha256"] = json!("0".repeat(64));
    let forged = canonical_json_bytes(&forged).unwrap();
    assert!(
        binding
            .check(&mem.now(ROUND), &j, "forged", &forged, b"lab")
            .is_err()
    );
    // A round pinned to another commit of the same description is refused, naming both.
    let other = "b".repeat(40);
    mem.admit_with(membership("atlas-b", "lab"), &other, prepare);
    let e = go(&ask("atlas-b"), T0, "y").unwrap_err().to_string();
    assert!(
        e.contains(&format!("prepared for atlas at {other}"))
            && e.contains(&format!("is for atlas at {commit}")),
        "{e}"
    );
    // --work-id naming a work that does not bind this description is refused.
    let named = WorkBinding {
        root: &root,
        work: Some("absent"),
        operator: None,
    };
    assert!(named.bound(&mem.now(ROUND), &basis).is_err());
    // The round's authority accepts only the decision the answer names, for this round, while
    // the prepared revision is current; it has no critic to attach here.
    let plan = {
        let w = Store::open(&root, "product", false).unwrap();
        let (k, _) = w.latest_plan().unwrap();
        w.saved(&k, protocol::Plan::FORMAT).unwrap()
    };
    let source = |plan: &RecordRef, journal| AuthoritySource {
        root: root.clone(),
        work: "product".into(),
        plan: plan.clone(),
        journal,
    };
    let authority = RoundAuthority::new(source(&plan, None), None);
    let r = mem.now(ROUND);
    // What preparation produced: this round's revision, prepared from this plan revision.
    let prepared_for = |plan: &RecordRef| {
        let record = crate::native::release::resolver::PreparedRecord {
            format: crate::native::release::resolver::PREPARED_FORMAT.into(),
            round: r.membership.round.clone(),
            head: r.head.clone(),
            description: r.membership.description.clone(),
            pins: r.revision.pins.clone(),
            work: Some("product".into()),
            plan: Some(plan.clone()),
            deployments: BTreeMap::new(),
            branches: BTreeMap::new(),
        };
        let body = canonical_json_bytes(&record).unwrap();
        (bytes("prepared.json", &body), body)
    };
    let (prepared, body) = prepared_for(&plan);
    let covered = r.answers["tag"].clone();
    let pins = pins_bytes(&commit);
    assert!(authority.check(&r, &covered, &pins).is_ok());
    // The round's pins differ from the decision's revisions: withheld.
    assert!(authority.check(&r, &covered, &pins_bytes(&other)).is_err());
    let mut elsewhere = covered.clone();
    elsewhere.decision = Digest::from_bytes(b"another decision");
    assert!(authority.check(&r, &elsewhere, &pins).is_err());
    let mut other_round = covered.clone();
    other_round.round = "atlas-b".into();
    assert!(authority.check(&r, &other_round, &pins).is_err());
    assert!(matches!(
        authority.critic(&r, &prepared, &body),
        Err(PreparationError::Unavailable)
    ));
    // The critic's approval is compared with what was prepared: bytes that are not a prepared
    // record of this round, or one prepared from another plan revision, attach nothing and need
    // a new revision.
    assert!(matches!(
        authority.critic(&r, &bytes("prepared", b"prepared"), b"prepared"),
        Err(PreparationError::Correction)
    ));
    let (elsewhere, other_body) = prepared_for(&reference(
        "plan.json",
        b"another plan",
        protocol::Plan::FORMAT,
    ));
    assert!(matches!(
        authority.critic(&r, &elsewhere, &other_body),
        Err(PreparationError::Correction)
    ));
    // The plan binds the description under its own key: a round is started with it.
    let desc = description();
    let key = authority
        .description_key(desc.canonical())
        .unwrap()
        .unwrap();
    assert_eq!(
        Some(&Bytes::of(key, desc.canonical())),
        binding
            .bound(&r, &basis)
            .unwrap()
            .description
            .as_ref()
            .map(|(b, _)| b)
    );
    assert!(authority.description_key(b"{}").is_err());
    // An approval of another revision of the same work is not attached.
    let journal_dir = tempfile::tempdir().unwrap();
    let journal = || {
        Some(
            critx_state::store::FileStore::open_objects(
                journal_dir.path(),
                "product",
                critx_state::store::StoreKind::Mission,
            )
            .unwrap(),
        )
    };
    {
        use crate::lifecycle::{journal, store::bind};
        let w = Store::open(&root, "product", false).unwrap();
        let (k, p) = w.latest_plan().unwrap();
        let earlier = p.predecessor.clone().unwrap();
        assert_ne!(earlier, w.saved(&k, protocol::Plan::FORMAT).unwrap());
        let body = canonical_json_bytes(&json!({"format":protocol::CriticVerdict::FORMAT,"work_id":"product","id":"v-earlier","revision":1,"plan":earlier,"critic_run":reference("run.json", b"run", protocol::Run::FORMAT),"verdict":"approve","findings":[]})).unwrap();
        let key = w.stage("verdict", "v-earlier", 1).unwrap();
        w.write(&key, &body, false).unwrap();
        journal::record(
            &w,
            &bind(key, &body, protocol::CriticVerdict::FORMAT),
            &[],
            None,
        )
        .unwrap();
    }
    let attach = RoundAuthority::new(source(&plan, journal()), None);
    assert!(matches!(
        attach.critic(&r, &prepared, &body),
        Err(PreparationError::Unavailable)
    ));
    // The plan changes between the dispatch and the reading: nothing is attached.
    let refreeze: CriticDispatch = Box::new(|root, _| {
        crate::lifecycle::prepare_checkouts(
            root,
            crate::lifecycle::Work {
                profile: Some("release".into()),
                source: Some("source.json".into()),
                ..Default::default()
            },
            None,
            None,
        )
        .map(|_| ())
    });
    let moved = RoundAuthority::new(source(&plan, journal()), Some(refreeze));
    assert!(matches!(
        moved.critic(&r, &prepared, &body),
        Err(PreparationError::Correction)
    ));
    // Once the plan moved, the attachment withholds every answer.
    assert!(authority.check(&r, &covered, &pins).is_err());
}

/// The push becomes a held write between the recorder's reading and its append.
fn push_turns_held(r: &mut Round) {
    let e = claim(&r.capture, "push", T0 + 3);
    r.push(e);
    let e = uncertain(&r.capture, "push", absent(T0 + 4));
    r.push(e);
}

#[test]
fn naming_a_delivered_and_a_proposed_row_refuses_the_whole_answer() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), true), T0 + 1, "source")
        .unwrap();
    lab.mem
        .apply(ROUND, claim(&lab.mem.now(ROUND), "push", T0 + 2))
        .unwrap();
    let r = lab.mem.now(ROUND);
    let c = r.steps["push"].claim.as_ref().unwrap();
    let Entry::Observation { mut observed } = uncertain(&r, "push", absent(T0 + 3)) else {
        unreachable!()
    };
    observed.outcome = Outcome::Correspondence;
    observed.state = Some(c.intent.after.clone());
    observed.evidence.push(bytes("reading.json", b"found"));
    observed.reading = None;
    lab.mem
        .apply(ROUND, Entry::Observation { observed })
        .unwrap();
    let (n, sheet) = lab.show(T0 + 5);
    assert!(sheet.contains("Found in place; this reading does not establish who put it there."));
    let mixed = effects(&[&format!("tag@{n}"), &format!("push@{n}")], false);
    assert!(
        lab.run(&mixed, T0 + 6, "mixed")
            .unwrap_err()
            .to_string()
            .contains("already delivered")
    );
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
}
/// The worker claims the released retry of the tag right after the answer was taken.
fn tag_retry_claimed(r: &mut Round) {
    let e = claim(&r.capture, "tag", T0 + 6);
    r.push(e);
}

#[test]
fn a_finding_that_changes_between_showing_and_answering_changes_the_check_code() {
    let lab = Lab::new();
    held(&lab, other(T0 + 3));
    let (n, sheet) = lab.show(T0 + 4);
    assert!(sheet.contains("The destination shows other content"));
    // Still not releasable, but now a failed reading is on record: another code.
    let r = lab.mem.now(ROUND);
    lab.mem
        .apply(
            ROUND,
            uncertain(&r, "tag", Reading::Unreadable { at_ms: T0 + 9 }),
        )
        .unwrap();
    let (now, sheet) = lab.show(T0 + 10);
    assert_ne!(now, n);
    assert_eq!(now.split('-').next(), n.split('-').next(), "same number");
    // The journal says the failed reading is the latest.
    assert!(
        sheet.contains(&format!(
            "The destination could not be read at {} (last read successfully: at {} it showed content",
            utc_ms(T0 + 9),
            utc_ms(T0 + 3)
        )),
        "{sheet}"
    );
    let v = lab
        .run(&batch(&format!("held@{n}"), true), T0 + 11, "old")
        .unwrap();
    assert_eq!(v["recorded"], false);
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    // Other content with another digest is another finding too.
    let lab = Lab::new();
    held(&lab, other(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    let r = lab.mem.now(ROUND);
    let third = Reading::Present {
        digest: Digest::from_bytes(b"a third tag"),
        evidence: bytes("read", b"refs/tags/v1.4.0 -> third"),
        at_ms: T0 + 9,
    };
    lab.mem.apply(ROUND, uncertain(&r, "tag", third)).unwrap();
    assert_ne!(lab.show(T0 + 10).0, n);
    // The same other content read again keeps the code.
    let lab = Lab::new();
    held(&lab, other(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    let r = lab.mem.now(ROUND);
    lab.mem
        .apply(ROUND, uncertain(&r, "tag", other(T0 + 9)))
        .unwrap();
    assert_eq!(lab.show(T0 + 10).0, n);
}

#[test]
fn a_row_that_turned_held_before_the_append_is_refused_as_stale_and_the_current_sheet_shown() {
    let lab = Lab::new();
    let (n, _) = lab.show(T0);
    lab.run(&batch(&format!("source@{n}"), true), T0 + 1, "first")
        .unwrap();
    let (n, sheet) = lab.show(T0 + 2);
    assert!(!sheet.contains("Writes that may or may not have arrived"));
    lab.mem.hook.set(Some(Hook::BeforeAnswer(push_turns_held)));
    let mut a = batch(&format!("source@{n}"), true);
    a.corrections = Some("listed".into());
    a.channel = Channel::Terminal { line: a.command() };
    let v = lab.run(&a, T0 + 5, "fix").unwrap();
    // The journal refuses the sheet as stale: nothing is recorded, the current sheet is shown
    // with the push as a held row, and no lookup was needed.
    assert_eq!(v["recorded"], false, "{}", text(&v));
    assert_eq!(v["stale"], true);
    assert!(
        text(&v).starts_with(&format!("Nothing was recorded: {STALE_WRITES}. ")),
        "{}",
        text(&v)
    );
    assert!(text(&v).contains("Writes that may or may not have arrived"));
    assert_eq!(lab.mem.lookups.get(), 0);
    assert_eq!(lab.mem.answers(ROUND).len(), 1);
    let r = lab.mem.now(ROUND);
    assert!(r.held.contains_key("push"));
    assert!(lab.mem.apply(ROUND, claim(&r, "push", T0 + 6)).is_err());
}

#[test]
fn a_recovered_answer_reports_what_it_did_at_its_own_entry() {
    let lab = Lab::new();
    let fence = held(&lab, absent(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    lab.mem.fault.set(Fault::LoseReply);
    lab.mem.hook.set(Some(Hook::AfterAnswer(tag_retry_claimed)));
    let v = lab
        .run(&batch(&format!("held@{n}"), true), T0 + 5, "release")
        .unwrap();
    assert_eq!(v["recorded"], true, "{}", text(&v));
    assert_eq!(v["sequence"], 6);
    assert_eq!(
        v["held"],
        json!([{"step":"tag","released":true,"reason":""}])
    );
    assert!(text(&v).contains("tag: one new attempt is released"));
    assert!(text(&v).contains("The reply to your answer was lost"));
    // The worker has already used the release; the journal's end no longer shows it.
    let r = lab.mem.now(ROUND);
    assert_eq!(r.steps["tag"].released, None);
    assert_eq!(r.steps["tag"].attempts, 2);
    assert_ne!(r.steps["tag"].claim.as_ref().unwrap().fence, fence);
}

#[test]
fn a_released_retry_whose_reading_before_the_send_fails_is_shown_as_unreadable() {
    let lab = Lab::new();
    held(&lab, absent(T0 + 3));
    let (n, _) = lab.show(T0 + 4);
    lab.run(&batch(&format!("held@{n}"), true), T0 + 5, "release")
        .unwrap();
    let r = lab.mem.now(ROUND);
    lab.mem.apply(ROUND, claim(&r, "tag", T0 + 6)).unwrap();
    // The retry's reading before the send fails: nothing was sent, the earlier claim is back.
    let r = lab.mem.now(ROUND);
    let fence = r.steps["tag"].claim.as_ref().unwrap().fence;
    lab.mem
        .apply(
            ROUND,
            Entry::Observation {
                observed: Observation {
                    step: Some("tag".into()),
                    fence,
                    outcome: Outcome::NotRun,
                    state: None,
                    correlation: String::new(),
                    evidence: vec![],
                    reason: Some(critx_state::release::Reason::of(
                        critx_state::release::Category::PreconditionNotShown,
                    )),
                    retry_after_ms: None,
                    at_ms: None,
                    handed_over_at_ms: None,
                    acknowledged_at_ms: None,
                    returned: None,
                    reading: Some(Reading::Unreadable { at_ms: T0 + 7 }),
                    read_before: None,
                },
            },
        )
        .unwrap();
    let r = lab.mem.now(ROUND);
    // The restored observation still carries the earlier, successful reading.
    assert!(matches!(
        r.steps["tag"].observed.as_ref().unwrap().reading,
        Some(Reading::Absent { .. })
    ));
    let (_, sheet) = lab.show(T0 + 8);
    assert!(
        sheet.contains(&format!(
            "The destination could not be read at {} (last read successfully: at {} it showed nothing at the coordinate). The write cannot be sent again until a reading succeeds.",
            utc_ms(T0 + 7),
            utc_ms(T0 + 3)
        )),
        "{sheet}"
    );
    assert!(!sheet.contains("not the state before this write"));
}

#[test]
fn cleanup_status_follows_the_creation_receipt_and_settled_readers() {
    let hosted = json!({"format":github_adapter::HOSTED_FORMAT,"repository":"lab/atlas",
        "commit":commit(),"workflow_sha256":"a".repeat(64),"inventory_sha256":"b".repeat(64),
        "expires":"2027-12-31T00:00:00Z","transfer":"transfer-1"});
    let ci = json!({"format":github_adapter::CI_DISPATCH_FORMAT,"repository":"lab/atlas",
        "commit":commit(),"workflow_sha256":"a".repeat(64),"workflow":".github/workflows/ci.yml",
        "ref":"refs/heads/ci/all/test","inputs":{"bundle":"101/102","expires":"2027-12-31T00:00:00Z"}});
    let mut unrelated = ci.clone();
    unrelated["inputs"]["bundle"] = json!("999/102");
    for (record_body, applied_creation, reader_kind) in [
        (&hosted, false, "hosted.release"),
        (&hosted, true, "hosted.release"),
        (&ci, true, "ci.dispatch"),
        (&unrelated, true, "ci.dispatch"),
    ] {
        let mut m = membership(ROUND, "lab");
        m.steps.clear();
        m.batches.clear();
        let draft = Target {
            service: "lab-github".into(),
            coordinate: "transfer-1".into(),
            authority: "lab-owner-account".into(),
            audience: "collaborators".into(),
        };
        let body = canonical_json_bytes(record_body).unwrap();
        let dispatch = bytes("dispatch.json", &body);
        let mut rows = BTreeMap::new();
        for (id, kind, coord, needs) in [
            ("create", "transfer.create", "transfer-1", &[][..]),
            ("publish", reader_kind, "v1.4.0", &["create"][..]),
            (
                "cleanup",
                "transfer.delete",
                "transfer-1",
                &["create", "publish"][..],
            ),
        ] {
            let target = Target {
                coordinate: coord.into(),
                ..draft.clone()
            };
            m.steps.insert(
                id.into(),
                Member {
                    operation: None,
                    version_use: None,
                    kind: kind.into(),
                    target: Some(target.clone()),
                    needs: needs.iter().map(|n| (*n).into()).collect(),
                },
            );
            m.registrations.insert(
                kind.into(),
                crate::native::release::targets::registration(
                    kind,
                    Digest::from_bytes(kind.as_bytes()),
                )
                .unwrap(),
            );
            rows.insert(
                id.into(),
                SheetRow {
                    target,
                    held: None,
                    entries: vec![if id == "publish" {
                        dispatch.clone()
                    } else {
                        bytes("draft.json", b"sealed draft")
                    }],
                },
            );
        }
        let mem = Mem::new();
        mem.admit(m, &commit());
        let r = mem.now(ROUND);
        let mut j = judged();
        j.work = "reader-work".into();
        let sheet = Sheet {
            round: ROUND.into(),
            head: r.head.clone(),
            number: 1,
            decision: j.decision.clone(),
            rows,
        };
        let basis = Basis::from(&critx_state::release::DecisionBasis {
            work_id: j.work.clone(),
            decision: j.decision.clone(),
            candidate: j.candidate.clone(),
        });
        let v = Seen {
            r,
            j,
            desc: description(),
            complete: Ok(()),
            provenance: json!({}),
            basis,
            sheet,
            delivered: BTreeMap::new(),
            release_refusals: BTreeMap::new(),
            groups: Vec::new(),
            hosted: BTreeMap::new(),
            cleanup: BTreeMap::new(),
            sealed_rows: BTreeMap::new(),
        };
        let cx = Context {
            v: &v,
            now_ms: T0,
            channel: Channel::Request,
        };
        let authorization = record(
            &batch("all@1-test", true),
            &cx,
            Answered {
                rows: &v.sheet.rows.keys().cloned().collect(),
                clause: "all",
                allow: true,
                id: "allow-cleanup-test",
            },
            T0,
        )
        .unwrap();
        mem.apply(
            ROUND,
            Entry::Answer {
                sheet: Box::new(v.sheet.clone()),
                authorization,
            },
        )
        .unwrap();
        let append_claim = |id, at| mem.apply(ROUND, claim(&mem.now(ROUND), id, at)).unwrap();
        let settle = |id: &str, outcome: Outcome, at, proof| {
            let r = mem.now(ROUND);
            let c = r.steps[id].claim.as_ref().unwrap();
            let acknowledged = id == "create" && outcome == Outcome::Applied;
            mem.apply(
                ROUND,
                Entry::Observation {
                    observed: Observation {
                        step: Some(id.into()),
                        fence: c.fence,
                        at_ms: Some(at),
                        outcome,
                        state: outcome.satisfies().then(|| c.intent.after.clone()),
                        correlation: c.intent.effect.to_string(),
                        evidence: vec![proof],
                        reason: (outcome == Outcome::NotRun).then(|| {
                            critx_state::release::Reason::of(
                                critx_state::release::Category::PreconditionNotShown,
                            )
                        }),
                        retry_after_ms: (outcome == Outcome::NotApplied).then_some(at + 1),
                        handed_over_at_ms: (id == "create" && outcome.satisfies()).then_some(at),
                        acknowledged_at_ms: acknowledged.then_some(at),
                        returned: acknowledged.then(|| "101".into()),
                        reading: (outcome == Outcome::NotRun)
                            .then_some(Reading::Unreadable { at_ms: at }),
                        read_before: None,
                    },
                },
            )
            .unwrap();
        };
        let host = git_adapter::Host {
            host: "github.lab".into(),
            repository: "lab/atlas".into(),
            git: String::new(),
        };
        let status = |r: &RoundCapture, tables: &BTreeMap<String, Value>| {
            cleanup_status(
                r,
                "cleanup",
                &draft,
                tables,
                |_| Ok(&host),
                |_, _| Ok(body.clone()),
            )
        };
        let empty = BTreeMap::new();
        let assert_wait = |r: &RoundCapture| {
            assert_eq!(
                status(r, &empty).as_deref(),
                Some("Wait for create to settle before removing the transfer.")
            );
        };
        append_claim("create", T0 + 1);
        assert_wait(&mem.now(ROUND));
        if applied_creation && reader_kind == "hosted.release" {
            settle(
                "create",
                Outcome::NotRun,
                T0 + 2,
                bytes("unreadable", b"no reading"),
            );
            assert_wait(&mem.now(ROUND));
            append_claim("create", T0 + 3);
            settle(
                "create",
                Outcome::NotApplied,
                T0 + 4,
                bytes("refusal", b"not admitted"),
            );
            assert_wait(&mem.now(ROUND));
            append_claim("create", T0 + 5);
        } else if !applied_creation {
            let r = mem.now(ROUND);
            mem.apply(ROUND, uncertain(&r, "create", absent(T0 + 2)))
                .unwrap();
            let mut r = mem.now(ROUND);
            assert_wait(&r);
            r.steps.get_mut("create").unwrap().released = Some(r.held["create"].fence);
            assert_wait(&r);
        }
        settle(
            "create",
            if applied_creation {
                Outcome::Applied
            } else {
                Outcome::Correspondence
            },
            T0 + 6,
            bytes("draft-reading", br#"{"release":101}"#),
        );
        if applied_creation {
            let mut binding = Lab::new().binding;
            let tmp = tempfile::tempdir().unwrap();
            binding.operator = Some(serde_json::from_value(json!({"format":environment::FORMAT,"staging":tmp.path(),"transports":{"format":git_adapter::BINDING_FORMAT,"programs":{},"hosts":{"lab-github":host},"sources":{},"scratch":tmp.path(),"evidence":tmp.path()}})).unwrap());
            let r = mem.now(ROUND);
            let reader_work = &r
                .answer_basis(&r.answers["publish"].answer)
                .unwrap()
                .work_id;
            assert_eq!(reader_work, "reader-work");
            binding.keep(reader_work, &dispatch, body.clone());
            let statuses = cleanup_statuses(&r, &v.sheet, &empty, &binding);
            if record_body == &unrelated {
                assert!(!statuses.contains_key("cleanup"), "{statuses:?}");
                continue;
            }
            assert_eq!(
                statuses["cleanup"],
                "Wait for publish to settle before removing the transfer."
            );
        }
        append_claim("publish", T0 + 7);
        let r = mem.now(ROUND);
        let c = r.steps["publish"].claim.as_ref().unwrap();
        let table =
            json!({"runs":[],"unlisted":[{"attempt":c.fence,"correlation":"publish-correlation"}]});
        let proof = bytes("run-reading", &canonical_json_bytes(&table).unwrap());
        mem.apply(
            ROUND,
            uncertain(
                &r,
                "publish",
                Reading::Present {
                    evidence: proof.clone(),
                    digest: c.intent.after.clone(),
                    at_ms: T0 + 8,
                },
            ),
        )
        .unwrap();
        let tables = BTreeMap::from([("publish".into(), table)]);
        if !applied_creation {
            settle("publish", Outcome::Applied, T0 + 9, proof);
            let status = status(&mem.now(ROUND), &tables).unwrap();
            assert!(status.starts_with("This round cannot delete the draft: its creation has no applied receipt identifier."));
            continue;
        }
        assert_eq!(
            status(&mem.now(ROUND), &tables).as_deref(),
            Some("Wait for publish to settle before removing the transfer.")
        );
        settle("publish", Outcome::Correspondence, T0 + 9, proof);
        let waiting = status(&mem.now(ROUND), &tables).unwrap();
        assert!(waiting.starts_with("Waiting for a fresh run reading: publish attempt 1, correlation publish-correlation, was not listed."), "{waiting}");
        if reader_kind == "ci.dispatch" {
            assert!(waiting.ends_with("This CI dispatch has no deadline the round can rely on; only listing its run and seeing it end can clear this wait."), "{waiting}");
            assert!(
                !waiting.contains("Earliest cleanup") && !waiting.contains("No answer is needed"),
                "{waiting}"
            );
        } else {
            assert!(
                waiting.ends_with("Earliest cleanup: 2027-12-31T00:05:00Z. No answer is needed."),
                "{waiting}"
            );
        }
        let completed = BTreeMap::from([(
            "publish".into(),
            json!({"runs":[{"id":123,"status":"completed"}],"unlisted":[]}),
        )]);
        assert_eq!(status(&mem.now(ROUND), &completed), None);
        append_claim("cleanup", T0 + 10);
        settle(
            "cleanup",
            Outcome::Applied,
            T0 + 11,
            bytes("deleted", b"draft absent"),
        );
    }
}

#[cfg(feature = "archive")]
#[test]
fn full_publication_sheet_binds_the_original_inventory_and_image_blobs() {
    let inv = include_bytes!("../../../../tests/fixtures/release-targets/contract/inventory.json");
    let inv_seal = bytes("steps/full/inventory.json", inv);
    let h = json!({"format":github_adapter::HOSTED_FORMAT,"repository":"example/project","commit":"592253e3786803d6d47f3347141a0e17a4434a03",
        "transfer":"transfer-1","expires":"2099-01-01T00:00:00Z","workflow_sha256":"a".repeat(64),"inventory_sha256":inv_seal.sha256,
        "registry":{"service":"registry.example","owner":"package-owner"}});
    let record = canonical_json_bytes(&h).unwrap();
    let img = "regen-1.0.0-image.oci.tar";
    let image = std::process::Command::new("tar")
        .args([
            "-xzOf",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/release-targets/contract-payloads.tar.gz"
            ),
            &format!("./{img}"),
        ])
        .output()
        .unwrap();
    assert!(image.status.success());
    let (mut v, _) = extended(
        &json!({"id":"full","kind":"hosted.release","needs":["tag"],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"publication","authority":"publisher"}),
        (
            "publication",
            &json!({"target":"provider","coordinate":"v1.0.0","audience":"public"}),
        ),
        &[],
    );
    let row = v.sheet.rows.get_mut("full").unwrap();
    let mut bodies = super::super::Bodies::new();
    row.entries.clear();
    for (key, body) in [
        ("steps/full/publication.json", record),
        ("steps/full/inventory.json", inv.to_vec()),
        (img, image.stdout),
    ] {
        let seal = bytes(key, &body);
        bodies.insert(seal.key.clone(), body);
        row.entries.push(seal);
    }
    row.entries.sort_by(|a, b| a.key.cmp(&b.key));
    let read = |b: &Bytes| -> Result<_> { Ok(bodies[&b.key].clone()) };
    let Payload::Publication(record, inventory, reference) =
        projection::payload(&row.entries, "hosted.release", &row.target, read).unwrap()
    else {
        unreachable!()
    };
    let publication = publication(row, &record, &inventory, &reference, read).unwrap();
    v.sealed_rows.insert("full".into(), publication);
    let sheet = render(&Context {
        v: &v,
        now_ms: T0,
        channel: Channel::Request,
    })
    .unwrap();
    let inventory: Value = serde_json::from_slice(inv).unwrap();
    for child in inventory["children"].as_array().unwrap() {
        let id = child["id"].as_str().unwrap();
        assert!(sheet.contains(&format!("    {id}: ")), "{id}: {sheet}");
        if let Some(key) = child["file"].as_str() {
            let f = inventory["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["key"] == key)
                .unwrap();
            assert!(sheet.contains(&format!(
                "file {key}  {} bytes  sha256:{}",
                f["length"],
                f["sha256"].as_str().unwrap()
            )));
        }
    }
    for field in [
        "example/project at 592253e3786803d6d47f3347141a0e17a4434a03",
        "package-owner",
        "public",
        "registry.example/regen-b/1.0.0 (permanent version)",
        "2099-01-01T00:00:00Z",
        "ghcr.io/critx-ai/regen:v1.0.0",
        "1c38a66b603cd8eb264b26259439b90f66b6201bbb19954b5106fe73b66af4ba",
        "9ef8a7aecbed59b865041e0e36afd8484648e274f68c4a37c013cb9b0676f8d9",
        "retention as the bound workflow sets it; the observed expiry is shown once the run is read",
        "rebuild must match",
        "any signed-in GitHub user",
        "(unpublished); readers: repository collaborators until publication",
        "\n        Inventory: sha256:",
    ] {
        assert!(sheet.contains(field), "{field}: {sheet}");
    }
}

#[test]
fn proposed_ref_objects_are_not_either_repository_pin() {
    let mut lab = Lab::new();
    let mut m = membership(ROUND, "lab");
    let mut desc = description().intent().clone();
    desc["sources"] = json!(["atlas", "other"]);
    let desc = ReleaseDescription::read(&canonical_json_bytes(&desc).unwrap()).unwrap();
    m.description = bytes("description.json", desc.canonical());
    let pins = BTreeMap::from([
        ("atlas".to_owned(), "1".repeat(40)),
        ("other".to_owned(), "2".repeat(40)),
    ]);
    let obj = "3".repeat(40);
    let peeled = "4".repeat(40);
    let body = canonical_json_bytes(&json!({"format":git_adapter::UPDATE_FORMAT,"updates":[{"ref":"refs/tags/v1.4.0","new":obj,"old":null,"peeled":peeled}]})).unwrap();
    let one = bytes("steps/tag/one", &body);
    let two = bytes("steps/tag/two", &body);
    {
        let mut j = lab.binding.judged.borrow_mut();
        j.commits.clone_from(&pins);
        j.description = Some((m.description.clone(), desc.canonical().to_vec()));
        j.inventory
            .retain(|b| b.key.as_str() != "steps/tag/tag.json");
        j.inventory.push(one.clone());
    }
    lab.mem
        .admit_pins(m, canonical_json_bytes(&pins).unwrap(), |_| {
            bytes("prepared", b"prepared")
        });
    let row = |lab: &Lab, complete| {
        let (_, mut p) = block(projection::project(&lab.mem, &lab.binding, ROUND, None)).unwrap();
        assert_eq!(p.complete().is_ok(), complete, "{p:?}");
        p.rows.remove("tag").unwrap()
    };
    let restore = format!(
        "restore {} ({} bytes, sha256:{})",
        one.key, one.byte_len, one.sha256
    );
    let missing = row(&lab, false).payload.unwrap_err();
    assert!(missing.starts_with(&restore), "{missing}");
    lab.binding.keep("atlas", &one, body.clone());
    let tag = row(&lab, true);
    let unbound = bytes("elsewhere.json", b"retained outside the prefix");
    lab.binding
        .keep("atlas", &unbound, b"retained outside the prefix".to_vec());
    assert!(
        tag.read(&lab.binding, &unbound)
            .unwrap_err()
            .to_string()
            .contains("not bound to this row")
    );
    let tmp = tempfile::tempdir().unwrap();
    let root = RepositoryRoot::open_absolute(tmp.path()).unwrap();
    let production = WorkBinding {
        root: &root,
        work: None,
        operator: None,
    };
    let error = |b: &WorkBinding<'_>| tag.read(b, &one).unwrap_err().to_string();
    let missing = error(&production);
    assert!(missing.starts_with(&restore), "{missing}");
    let dir = tmp.path().join(".critx/work/atlas/blobs");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(one.sha256.as_str());
    std::fs::write(&path, b"wrong bytes").unwrap();
    assert_eq!(error(&production), restore);
    std::fs::write(path, &body).unwrap();
    assert_eq!(tag.read(&production, &one).unwrap(), body);
    let Payload::Git(update) = tag.payload.unwrap() else {
        unreachable!()
    };
    assert_eq!(update.updates[0].new.as_deref(), Some(obj.as_str()));
    assert_eq!(update.updates[0].peeled.as_deref(), Some(peeled.as_str()));
    let (_, sheet) = lab.show(T0);
    assert!(
        sheet.contains(&peeled) && pins.values().all(|pin| !sheet.contains(pin)),
        "{sheet}"
    );
    lab.binding.judged.borrow_mut().inventory.push(two.clone());
    lab.binding.keep("atlas", &two, body);
    let ambiguous = row(&lab, false).payload.unwrap_err();
    assert!(ambiguous.starts_with("seal exactly one"), "{ambiguous}");
    assert!(
        ambiguous.contains(one.key.as_str()) && ambiguous.contains(two.key.as_str()),
        "{ambiguous}"
    );
}

#[test]
fn incomplete_hosted_records_name_the_reference_and_record_no_answer() {
    let mut lab = Lab::new();
    let mut m = membership(ROUND, "lab");
    let kind = "hosted.release";
    let mut desc = description().intent().clone();
    desc["steps"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == "release")
        .unwrap()["kind"] = json!(kind);
    let desc = ReleaseDescription::read(&canonical_json_bytes(&desc).unwrap()).unwrap();
    m.description = bytes("description.json", desc.canonical());
    lab.binding.judged.borrow_mut().description =
        Some((m.description.clone(), desc.canonical().to_vec()));
    m.steps.get_mut("release").unwrap().kind = kind.into();
    m.registrations.insert(
        kind.into(),
        crate::native::release::targets::registration(kind, Digest::from_bytes(kind.as_bytes()))
            .unwrap(),
    );
    lab.admit(m, &commit());
    let body = canonical_json_bytes(&json!({"format":github_adapter::HOSTED_FORMAT,"repository":"lab/atlas","commit":commit(),"workflow_sha256":"a".repeat(64),"inventory_sha256":"b".repeat(64),"expires":"2027-12-31T00:00:00Z","transfer":"transfer-1"})).unwrap();
    let one = bytes("steps/release/release.json", &body);
    let two = bytes("steps/release/second.json", &body);
    *lab.binding
        .judged
        .borrow_mut()
        .inventory
        .iter_mut()
        .find(|b| b.key == one.key)
        .unwrap() = one.clone();
    let refused = |lab: &Lab, reference: &Bytes, reason: &str| {
        let (code, sheet) = lab.show(T0);
        assert!(
            sheet.contains("Incomplete sheet") && sheet.contains(reason),
            "{sheet}"
        );
        let error = lab
            .run(&batch(&format!("source@{code}"), true), T0, "incomplete")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(reason) && error.contains(reference.sha256.as_str()),
            "{error}"
        );
        assert!(lab.mem.answers(ROUND).is_empty());
        assert_eq!(lab.mem.appends.get(), 0);
    };
    let restore = format!(
        "restore {} ({} bytes, sha256:{})",
        one.key, one.byte_len, one.sha256
    );
    refused(&lab, &one, &restore);
    lab.binding.keep("atlas", &one, b"wrong bytes".to_vec());
    refused(&lab, &one, &restore);
    lab.binding.keep("atlas", &one, body.clone());
    let inventory = bytes("steps/release/inventory.json", b"{}");
    lab.binding.keep("atlas", &inventory, b"{}".to_vec());
    lab.binding
        .judged
        .borrow_mut()
        .inventory
        .push(inventory.clone());
    refused(
        &lab,
        &inventory,
        "the exact inventory file differs from its seal",
    );
    lab.binding.keep("atlas", &two, body);
    lab.binding.judged.borrow_mut().inventory.push(two);
    refused(
        &lab,
        &one,
        &format!("seal exactly one {}", github_adapter::HOSTED_FORMAT),
    );
}
