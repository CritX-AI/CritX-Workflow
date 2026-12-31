//! The train host's claim, delivery and reconciliation over the round's own journal
//! (`critx_state::release::RoundCapture`), without PostgreSQL. Claims follow `TrainHost::claim`;
//! every delivery and reconciliation is decided by the train host's own code,
//! `TrainHost::settle_claim`, over an in-memory ledger that holds the round, so that the Git and
//! hosted adapters are tested through the host itself. The test states each write's
//! precondition, intended state and sealed bytes, as the resolver would. Owner answers are recorded
//! through the journal's own answer rules (`Entry::Answer`), which the train host's recorder
//! appends.
//!
//! Every adapter call is counted here, independently of the adapter, and a fault can replace what
//! one send returns: the reply is lost after the request was handed over, or the request is
//! dropped before it reached the destination.
use super::targets::{Adapter, Moment, Parameters, Readback, Sent, registration};
use critx_state::{
    release::{
        Claim, Entry, Intent, Member, Membership, Observation, Outcome, Revision, RoundCapture,
        Sheet, SheetRow, StepCapture, Target,
    },
    runtime::ProviderIdentity,
};
use critx_wire::{Bytes, Digest, Key, RecordRef, canonical_json_bytes};
use critx_workflow::native::release::train_host::{Ledger, Refusal, TrainHost};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Seek,
    path::PathBuf,
    sync::{Arc, Mutex},
};

const MAX_SENDS: u32 = 3;
const LEASE_MS: u64 = 10_000;

/// What one send of a wrapped adapter does instead of returning the adapter's own result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The request is handed over; its reply is lost.
    LostReply,
    /// The request never reaches the destination; the caller sees an error.
    Dropped,
}

/// An adapter with its send results replaceable and every call counted.
/// Something that happens at the destination after the delivery's reading and before the send.
pub type Meanwhile = Box<dyn FnOnce() + Send>;

pub struct Counted {
    inner: Arc<dyn Adapter>,
    faults: Mutex<Vec<Fault>>,
    meanwhile: Mutex<Option<Meanwhile>>,
    sends: Mutex<usize>,
    reads: Mutex<usize>,
    prepares: Mutex<usize>,
    releases: Mutex<usize>,
}
impl std::fmt::Debug for Counted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Counted").finish_non_exhaustive()
    }
}
impl Counted {
    pub fn new(inner: Arc<dyn Adapter>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            faults: Mutex::new(Vec::new()),
            meanwhile: Mutex::new(None),
            sends: Mutex::new(0),
            reads: Mutex::new(0),
            prepares: Mutex::new(0),
            releases: Mutex::new(0),
        })
    }
    pub fn fault(&self, fault: Fault) {
        self.faults.lock().unwrap().push(fault);
    }
    /// Run `change` once, after the next reading and before the next send.
    pub fn meanwhile(&self, change: Meanwhile) {
        *self.meanwhile.lock().unwrap() = Some(change);
    }
    /// How often the host handed a request to this adapter.
    pub fn sends(&self) -> usize {
        *self.sends.lock().unwrap()
    }
    pub fn reads(&self) -> usize {
        *self.reads.lock().unwrap()
    }
    /// How often the host asked this adapter to prepare a request, and to release one.
    pub fn prepared_and_released(&self) -> (usize, usize) {
        (
            *self.prepares.lock().unwrap(),
            *self.releases.lock().unwrap(),
        )
    }
}
impl Adapter for Counted {
    fn identity(&self) -> Digest {
        self.inner.identity()
    }
    fn observe(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        moment: &Moment,
    ) -> Result<Readback, String> {
        *self.reads.lock().unwrap() += 1;
        self.inner.observe(round, params, claim, moment)
    }
    fn prepare(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        reading: &Bytes,
        sealed: &mut [File],
    ) -> Result<(), String> {
        *self.prepares.lock().unwrap() += 1;
        self.inner.prepare(round, params, claim, reading, sealed)
    }
    fn within_deadline(&self, round: &RoundCapture, claim: &Claim, at: u64) -> bool {
        self.inner.within_deadline(round, claim, at)
    }
    fn release(&self, round: &RoundCapture, claim: &Claim) {
        *self.releases.lock().unwrap() += 1;
        self.inner.release(round, claim);
    }
    fn send(
        &self,
        round: &RoundCapture,
        params: &Parameters,
        claim: &Claim,
        sealed: &mut [File],
    ) -> Result<Sent, String> {
        if let Some(change) = self.meanwhile.lock().unwrap().take() {
            change();
        }
        *self.sends.lock().unwrap() += 1;
        let fault = {
            let mut faults = self.faults.lock().unwrap();
            (!faults.is_empty()).then(|| faults.remove(0))
        };
        match fault {
            None => self.inner.send(round, params, claim, sealed),
            Some(Fault::LostReply) => {
                let _reply = self.inner.send(round, params, claim, sealed);
                Err("the reply was lost".into())
            }
            Some(Fault::Dropped) => Err("the request was dropped".into()),
        }
    }
}

/// One step of a test round.
#[derive(Debug)]
pub struct Step {
    pub id: &'static str,
    pub kind: &'static str,
    pub needs: &'static [&'static str],
    pub target: Option<Target>,
    pub params: Parameters,
}
pub fn source(kind: &str, source: &str) -> Parameters {
    serde_json::from_value(json!({"kind":kind,"params":{"source":source}})).unwrap()
}
pub fn target(service: &str, coordinate: &str) -> Target {
    Target {
        service: service.into(),
        coordinate: coordinate.into(),
        audience: "lab".into(),
        authority: "lab-owner".into(),
    }
}

/// What the resolver would return for a step: precondition, intended state and sealed bytes.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub before: Option<Digest>,
    pub after: Digest,
    pub sealed: Vec<(Bytes, PathBuf)>,
}

/// A round of the journal and the host's view of it.
pub struct Round {
    pub r: RoundCapture,
    /// The ledger's time, in milliseconds; tests move it.
    pub now: u64,
    /// How long a delivery's reading takes, in the ledger's time: the hand-over takes the time
    /// again afterwards, as the train host does.
    pub reading_ms: u64,
    params: BTreeMap<String, Parameters>,
    prepared: BTreeMap<String, Prepared>,
    adapters: BTreeMap<String, Arc<dyn Adapter>>,
    answers: u64,
    /// Every entry the journal took, in its order.
    journal: Vec<Entry>,
}
impl std::fmt::Debug for Round {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Round")
            .field("round", &self.r.membership.round)
            .field("sequence", &self.r.sequence)
            .finish_non_exhaustive()
    }
}

fn bytes(key: &str, body: &[u8]) -> Bytes {
    Bytes::of(Key::parse(key).unwrap(), body)
}
fn reference(b: &Bytes, format: &str) -> RecordRef {
    RecordRef {
        key: b.key.clone(),
        sha256: b.sha256.clone(),
        byte_len: b.byte_len,
        format: format.into(),
    }
}
fn observation(step: &str, fence: u64, outcome: Outcome) -> Observation {
    Observation {
        step: Some(step.into()),
        fence,
        outcome,
        state: None,
        correlation: String::new(),
        evidence: vec![],
        reason: None,
        retry_after_ms: None,
        at_ms: None,
        handed_over_at_ms: None,
        acknowledged_at_ms: None,
        returned: None,
        reading: None,
        read_before: None,
    }
}

impl Round {
    /// Admit a round with these steps, registered with the given adapters by kind, and record its
    /// preparation.
    pub fn new(
        name: &str,
        steps: Vec<Step>,
        adapters: BTreeMap<String, Arc<dyn Adapter>>,
        pins: Bytes,
    ) -> Self {
        Self::new_linked(name, steps, adapters, pins, None)
    }
    pub fn new_linked(
        name: &str,
        steps: Vec<Step>,
        adapters: BTreeMap<String, Arc<dyn Adapter>>,
        pins: Bytes,
        prior: Option<RoundCapture>,
    ) -> Self {
        let registrations = steps
            .iter()
            .map(|s| {
                let adapter = adapters.get(s.kind).unwrap();
                (
                    s.kind.to_owned(),
                    registration(s.kind, adapter.identity()).unwrap(),
                )
            })
            .collect();
        let members = steps
            .iter()
            .map(|s| {
                (
                    s.id.to_owned(),
                    Member {
                        operation: None,
                        version_use: None,
                        kind: s.kind.into(),
                        needs: s.needs.iter().map(|n| (*n).to_owned()).collect(),
                        target: s.target.clone(),
                    },
                )
            })
            .collect();
        let d = Digest::from_bytes(b"lab");
        let membership = Membership {
            follows: prior.as_ref().map(|a| critx_state::release::Predecessor {
                round: a.membership.round.clone(),
                final_head: a.head.clone(),
                closed_sequence: a.sequence,
            }),
            retirement_policy: None,
            round: name.into(),
            product: "atlas".into(),
            version: "1.4.0".into(),
            environment: "lab".into(),
            description: bytes("description.json", b"lab description"),
            bindings: bytes("bindings.json", b"lab bindings"),
            statements: BTreeMap::new(),
            registrations,
            steps: members,
            batches: BTreeMap::new(),
            probes: BTreeSet::new(),
            leases: BTreeMap::new(),
            worker: "lab-worker".into(),
            provider: ProviderIdentity {
                implementation: "lab".into(),
                version: "1".into(),
                namespace: "lab".into(),
                binding: d.clone(),
            },
            history: d,
        };
        let admission = Entry::Admission {
            revision: Revision {
                pins,
                correction: None,
                parent: None,
            },
            membership: Some(Box::new(membership)),
        };
        let mut r = RoundCapture::first(admission.clone()).unwrap();
        let mut prepared = observation("", 0, Outcome::Prepared);
        prepared.step = None;
        prepared.evidence = vec![bytes("prepared", b"prepared")];
        let prepared = Entry::Observation { observed: prepared };
        r.append(2, &r.head.clone(), prepared.clone()).unwrap();
        r.predecessor = prior.map(Arc::new);
        Self {
            r,
            // 2026-12-02T00:00:00Z
            now: 1_796_169_600_000,
            reading_ms: 0,
            params: steps
                .into_iter()
                .map(|s| (s.id.to_owned(), s.params))
                .collect(),
            prepared: BTreeMap::new(),
            adapters,
            answers: 0,
            journal: vec![admission, prepared],
        }
    }
    /// A controller that restarts: the round rebuilt from the journal's stored entries, and
    /// `kind` served by a new adapter that knows only what the journal holds.
    pub fn restart(&mut self, kind: &str, adapter: Arc<dyn Adapter>) {
        let stored = |e: &Entry| -> Entry {
            serde_json::from_slice(&canonical_json_bytes(e).unwrap()).unwrap()
        };
        let (first, rest) = self.journal.split_first().unwrap();
        let mut r = RoundCapture::first(stored(first)).unwrap();
        for e in rest {
            let head = r.head.clone();
            r.append(r.sequence + 1, &head, stored(e)).unwrap();
        }
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::to_value(&self.r).unwrap()
        );
        self.r = r;
        self.replace_adapter(kind, adapter);
    }
    /// The sealed members are kept in the order of their keys, which the owner's answer requires.
    /// Install another adapter for `kind`, as a restarted controller would: it knows only what the
    /// journal holds.
    pub fn replace_adapter(&mut self, kind: &str, adapter: Arc<dyn Adapter>) {
        self.adapters.insert(kind.to_owned(), adapter);
    }
    pub fn retired(mut self) -> RoundCapture {
        self.append(Entry::Closed {
            closure: critx_state::release::Closure::Retired,
        })
        .unwrap();
        self.r
    }
    pub fn prepare(&mut self, step: &str, mut prepared: Prepared) {
        prepared.sealed.sort_by(|(a, _), (b, _)| a.key.cmp(&b.key));
        self.prepared.insert(step.into(), prepared);
    }
    fn append(&mut self, entry: Entry) -> Result<(), String> {
        let head = self.r.head.clone();
        self.r
            .append(self.r.sequence + 1, &head, entry.clone())
            .map_err(|e| e.to_string())?;
        self.journal.push(entry);
        Ok(())
    }
    pub fn step(&self, id: &str) -> &StepCapture {
        self.r.steps.get(id).unwrap()
    }
    pub fn outcome(&self, id: &str) -> Option<Outcome> {
        self.step(id).observed.as_ref().map(|o| o.outcome)
    }
    /// Move the ledger's time past the lease of every claim on record.
    pub fn past_leases(&mut self) {
        let end = self
            .r
            .steps
            .values()
            .filter_map(|s| s.claim.as_ref().map(|c| c.lease_until_ms))
            .max()
            .unwrap_or(self.now);
        self.now = self.now.max(end + 1);
    }

    /// The owner's answer to `rows` of the sheet shown now, recorded through the journal's
    /// answer rules. A held row is shown with the journal's held entry, as the recorder shows it.
    pub fn answer(&mut self, rows: &[&str], allow: bool) {
        self.answer_until(rows, allow, None);
    }
    /// An answer that expires at `expires_ms`, the ledger's time.
    pub fn answer_until(&mut self, rows: &[&str], allow: bool, expires_ms: Option<u64>) {
        self.answers += 1;
        let entries = |id: &str| -> Vec<Bytes> {
            self.prepared.get(id).map_or_else(Vec::new, |p| {
                p.sealed.iter().map(|(b, _)| b.clone()).collect()
            })
        };
        let decision = bytes("decision", self.r.head.as_str().as_bytes());
        let sheet = Sheet {
            round: self.r.membership.round.clone(),
            head: self.r.head.clone(),
            number: self.r.sheet.as_ref().map_or(1, |(n, _)| n + 1),
            decision: reference(&decision, "critx.decision/1"),
            rows: self
                .r
                .membership
                .steps
                .iter()
                .filter_map(|(id, m)| {
                    Some((
                        id.clone(),
                        SheetRow {
                            target: m.target.clone()?,
                            entries: entries(id),
                            held: self.r.held.get(id).cloned(),
                        },
                    ))
                })
                .collect(),
        };
        let members: Vec<_> = sheet
            .rows
            .keys()
            .filter(|id| rows.contains(&id.as_str()))
            .map(|id| json!({"step":id,"entries":entries(id)}))
            .collect();
        let candidate = bytes("candidate", b"candidate");
        let authorization = json!({"format":"critx.release-authorization/2","id":format!("lab-answer-{}",self.answers),
            "work_id":"lab","revision":1,"round":self.r.membership.round,
            "description":reference(&self.r.membership.description,"critx.release-description/1"),
            "environment":{"kind":"lab","binding":self.r.membership.bindings},
            "sheet":{"number":sheet.number,"sha256":sheet.digest().unwrap().as_str().trim_start_matches("sha256:")},
            "members":members,"corrections":"none","authority":"lab-owner","instruction":"lab fixture","channel":"terminal",
            "answered_at":format!("2026-12-01T00:{:02}:{:02}Z",self.answers / 60,self.answers % 60),
            "answer":if allow {"allow"} else {"deny"},"decision":sheet.decision,
            "candidate":reference(&candidate,"critx.inventory/1"),"argument":reference(&candidate,"critx.assurance-case/2")});
        let mut authorization = authorization;
        if let Some(end) = expires_ms {
            // The shortest UTC text of the time, as the protocol requires.
            let text = critx_wire::format_utc_millis(i128::from(end)).unwrap();
            let text = match text.trim_end_matches('Z').split_once('.') {
                Some((seconds, fraction)) if fraction.trim_end_matches('0').is_empty() => {
                    format!("{seconds}Z")
                }
                Some((seconds, fraction)) => {
                    format!("{seconds}.{}Z", fraction.trim_end_matches('0'))
                }
                None => text,
            };
            authorization
                .as_object_mut()
                .unwrap()
                .insert("expires".into(), json!(text));
        }
        self.append(Entry::Answer {
            sheet: Box::new(sheet),
            authorization: authorization.to_string(),
        })
        .unwrap();
    }

    /// The intent the train host builds for `step` at the ledger's time `now` (`TrainHost::input`).
    fn input(&self, step: &str, now: u64) -> Result<Intent, String> {
        input(&self.r, &self.prepared, step, now)
    }
    /// `TrainHost::claim`: an eligible step within its budget whose intent is the same write.
    pub fn claim(&mut self, step: &str) -> Option<Claim> {
        let m = self.r.membership.steps.get(step)?.clone();
        if !critx_runners::engine::release::eligible(&self.r, step, &m, self.now) {
            return None;
        }
        let s = self.step(step);
        if s.attempts >= MAX_SENDS {
            return None;
        }
        let intent = self.input(step, self.now).ok()?;
        if !s.retry_matches(&intent) {
            return None;
        }
        let claim = Claim {
            intent,
            attempt: s.attempts + 1,
            fence: self.r.sequence + 1,
            worker: self.r.membership.worker.clone(),
            claimed_at_ms: self.now,
            lease_until_ms: self.now + LEASE_MS,
        };
        self.append(Entry::Intent {
            claim: Box::new(claim.clone()),
        })
        .ok()?;
        Some(claim)
    }
    fn adapter(&self, step: &str) -> Arc<dyn Adapter> {
        let kind = &self.r.membership.steps.get(step).unwrap().kind;
        self.adapters.get(kind).unwrap().clone()
    }
    /// A claim's own delivery: read, and send only on the frozen precondition.
    pub fn deliver(&mut self, claim: &Claim) {
        self.observe(claim, true);
    }
    /// Reconciliation of every unresolved claim; a live lease is left alone.
    pub fn reconcile(&mut self) {
        let claims: Vec<Claim> = self
            .r
            .steps
            .values()
            .filter(|s| s.unresolved())
            .filter_map(|s| s.claim.clone())
            .collect();
        for c in claims {
            self.observe(&c, false);
        }
    }
    /// A worker's pass: claim and deliver every eligible step until none is left.
    pub fn work(&mut self) {
        loop {
            let ids: Vec<String> = self.r.membership.steps.keys().cloned().collect();
            let mut progressed = false;
            for id in ids {
                if let Some(c) = self.claim(&id) {
                    self.deliver(&c);
                    progressed = true;
                }
            }
            if !progressed {
                return;
            }
        }
    }

    /// `TrainHost::observe`: the train host's own decision, `TrainHost::settle_claim`, over an
    /// in-memory ledger holding this round.
    fn observe(&mut self, claim: &Claim, delivering: bool) {
        let adapter = self.adapter(&claim.intent.step);
        let params = self.params.get(&claim.intent.step).unwrap().clone();
        let prepared = self.prepared.clone();
        let attach = |_: &RoundCapture| -> Result<(&dyn Adapter, Parameters), Refusal> {
            Ok((adapter.as_ref(), params.clone()))
        };
        let checks = |r: &RoundCapture, now: u64| files(r, &prepared, claim, now);
        let ledger = Mem {
            capture: self.r.clone(),
            round: self,
            read: false,
        };
        let settled = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(TrainHost::settle_claim(
                ledger,
                claim,
                &attach,
                delivering.then_some(
                    &checks as &(dyn Fn(&RoundCapture, u64) -> Result<Vec<File>, String> + Sync),
                ),
            ));
        settled.unwrap();
    }
}

/// The round's lock as `TrainHost::settle_claim` uses it, over this in-memory journal. The
/// ledger's time is the round's `now`; the first reading of a settlement takes `reading_ms`, so
/// that the hand-over takes a later time, as on PostgreSQL.
struct Mem<'a> {
    capture: RoundCapture,
    round: &'a mut Round,
    read: bool,
}
impl Ledger for Mem<'_> {
    fn capture(&self) -> &RoundCapture {
        &self.capture
    }
    fn now(&mut self) -> impl Future<Output = Result<u64, Refusal>> + Send {
        let now = self.round.now;
        if !self.read {
            self.read = true;
            self.round.now += self.round.reading_ms;
        }
        std::future::ready(Ok(now))
    }
    fn return_claim(
        self,
        step: &str,
        fence: u64,
        state: Option<Digest>,
        evidence: Bytes,
    ) -> impl Future<Output = Result<RoundCapture, Refusal>> + Send {
        let at_ms = self.round.now;
        let appended = self.round.append(Entry::Returned {
            step: step.into(),
            fence,
            at_ms,
            state,
            evidence,
        });
        std::future::ready(
            appended
                .map(|()| self.round.r.clone())
                .map_err(Refusal::refused_transition),
        )
    }
    fn append(self, entry: Entry) -> impl Future<Output = Result<RoundCapture, Refusal>> + Send {
        std::future::ready(
            self.round
                .append(entry)
                .map(|()| self.round.r.clone())
                .map_err(Refusal::refused_transition),
        )
    }
}

/// The intent the train host builds for `step` at the ledger's time `now` (`TrainHost::input`).
fn input(
    r: &RoundCapture,
    prepared: &BTreeMap<String, Prepared>,
    step: &str,
    now: u64,
) -> Result<Intent, String> {
    let m = r.membership.steps.get(step).ok_or("unknown step")?;
    let coverage = if m.target.is_some() {
        Some(
            r.coverage(step, now)
                .ok_or("no current allowance for this member")?
                .clone(),
        )
    } else {
        None
    };
    let p = prepared.get(step).ok_or("unprepared step")?;
    let intent = Intent {
        effect: Digest::from_bytes(
            &canonical_json_bytes(&(&r.membership.round, &r.head, step)).unwrap(),
        ),
        request: None,
        step: step.into(),
        target: m.target.clone(),
        before: p.before.clone(),
        after: p.after.clone(),
        sealed: p.sealed.iter().map(|(b, _)| b.clone()).collect(),
        coverage,
    };
    intent.check(r, now).map_err(|e| e.to_string())?;
    Ok(intent)
}
/// The sealed files of a claim, opened afresh and checked as `TrainHost::dispatch_files` does, at
/// the time the reading started.
fn files(
    r: &RoundCapture,
    prepared: &BTreeMap<String, Prepared>,
    claim: &Claim,
    now: u64,
) -> Result<Vec<File>, String> {
    if input(r, prepared, &claim.intent.step, now)? != claim.intent {
        return Err("the live answer, target, precondition or inventory changed".into());
    }
    let p = prepared.get(&claim.intent.step).ok_or("unprepared")?;
    let mut files = Vec::new();
    for (b, path) in &p.sealed {
        let mut f = File::open(path).map_err(|e| e.to_string())?;
        if Digest::from_reader(&mut f).map_err(|e| e.to_string())? != b.sha256.to_artifact_digest()
        {
            return Err("restore sealed member".into());
        }
        f.rewind().map_err(|e| e.to_string())?;
        files.push(f);
    }
    Ok(files)
}

/// Write sealed bytes to a file of the lab and return its reference and path.
pub fn seal(dir: &std::path::Path, key: &str, body: &[u8]) -> (Bytes, PathBuf) {
    let b = bytes(key, body);
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(b.sha256.as_str());
    fs::write(&path, body).unwrap();
    (b, path)
}
