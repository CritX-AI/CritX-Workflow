//! The owner's release sheet for one round, and the recorder of the person's answer to it.
//!
//! A sheet is built from one capture of the round's journal, the round's frozen pins and the work
//! whose fulfilled decision the answer rests on: every row that changes something outside this
//! machine, each shown in exactly one group, with its files in full. Its number and checksum are
//! the journal's (`Sheet`, `Sheet::digest`). The checksum covers everything an answer covers; the
//! first eight hexadecimal digits are the sheet's check code, and every answer command names the
//! number and that code. To record, the recorder builds the current sheet again and records only
//! when number and code match what the person typed. Nothing is kept on disk to remember a sheet.
//!
//! The recorder writes one `critx.release-authorization/2` with the foundation's own encoder,
//! bound to the work's fulfilled promoted decision, and appends it through the journal's answer
//! route. It sends nothing. Coverage, denial, expiry and the release of a held write are derived by
//! the round from the journal alone.
use super::{AnswerRequest, Channel, Judged};
use crate::lifecycle::store::{RetainedFailure, Store, WorkBusy};
use crate::{
    RepositoryRoot,
    native::release::{
        OperatorOptions, Recorder, ReleaseHost,
        targets::{environment, git_adapter, github_adapter},
        train_host::{AnswerLookup, Code, Refusal},
    },
    release_description::ReleaseDescription,
};
use critx_protocol as protocol;
use critx_state::release::{Held, Outcome, Reading, RoundCapture, Sheet, SheetRow, Target};
use critx_wire::{Bytes, Digest, RecordRef, canonical_json_bytes};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

pub(crate) mod projection;
use projection::{Basis, Payload, RowFacts};

type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

/// Kinds whose publisher does not check the files it sends against the sealed inventory.
const OBSERVE_ONLY: &[&str] = &["ci.dispatch"];
/// The rows of held writes, answered on their own.
pub(crate) const HELD: &str = "held";
/// Every row of the sheet except the held ones.
pub(crate) const ALL: &str = "all";
/// The rows that no suggested batch lists.
pub(crate) const OTHER: &str = "other";
/// Group names the recorder adds; a description may not use them.
const RESERVED: [&str; 3] = [HELD, ALL, OTHER];
const STOP: &str = "A denial stops what has not been handed over yet.";
const OBSERVE: &str = "Observe only: you will see what arrived at each destination, but this publisher may send different files.";

/// A refusal of the round's journal, by its class and what it says to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JournalError {
    pub code: Code,
    pub message: String,
}
impl From<Refusal> for JournalError {
    fn from(r: Refusal) -> Self {
        Self {
            code: r.code,
            message: r.to_string(),
        }
    }
}

pub(crate) trait FrozenInputs {
    async fn frozen(&self, round: &RoundCapture, input: &Bytes) -> Result<Vec<u8>, JournalError>;
}
/// The round's journal as the recorder uses it: one capture, the answer route and the read-only
/// lookup of an answer by its identifier and by the digest of its exact text.
pub(crate) trait RoundJournal: FrozenInputs {
    async fn capture(&self, round: &str) -> Result<RoundCapture, JournalError>;
    async fn append<G>(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
        guard: impl FnOnce(&RoundCapture) -> Result<G, Refusal>,
    ) -> Result<RoundCapture, JournalError>;
    async fn lookup(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> Result<AnswerLookup, JournalError>;
    /// The round as it stood right after the entry at `sequence`, replayed from its history.
    async fn capture_at(&self, round: &str, sequence: u64) -> Result<RoundCapture, JournalError>;
}
impl RoundJournal for Recorder {
    async fn capture(&self, round: &str) -> Result<RoundCapture, JournalError> {
        Ok(self.status(round).await?)
    }
    async fn append<G>(
        &self,
        round: &str,
        head: &Digest,
        sheet: Sheet,
        text: String,
        guard: impl FnOnce(&RoundCapture) -> Result<G, Refusal>,
    ) -> Result<RoundCapture, JournalError> {
        Ok(self.record_checked(round, head, sheet, text, guard).await?)
    }
    async fn lookup(
        &self,
        round: &str,
        id: &str,
        record: &Digest,
    ) -> Result<AnswerLookup, JournalError> {
        Ok(self.find_answer(round, id, record).await?)
    }
    async fn capture_at(&self, round: &str, sequence: u64) -> Result<RoundCapture, JournalError> {
        Ok(Recorder::capture_at(self, round, sequence).await?)
    }
}
impl FrozenInputs for Recorder {
    async fn frozen(&self, round: &RoundCapture, input: &Bytes) -> Result<Vec<u8>, JournalError> {
        Ok(self
            .captured_input(&round.membership.round, round.sequence, input)
            .await?)
    }
}

pub(crate) trait BoundObjects {
    fn bound(&self, round: &RoundCapture, basis: &Basis) -> Result<Judged>;
    fn prepared(&self, r: &RoundCapture) -> Result<Basis> {
        projection::prepared(r, self.operator())
    }
    /// Only for explaining why a live held write cannot be released. Never a source of coverage.
    fn changed_plan(&self, _basis: &Basis) -> Result<Option<Basis>> {
        Ok(None)
    }
    fn member(&self, member: projection::MemberRef<'_>) -> Result<Vec<u8>> {
        let (work, b) = member.parts();
        Err(format!("restore {} ({}) of {work}", b.key, b.sha256).into())
    }
    /// The exact bytes of evidence an adapter retained, checked against its reference, when the
    /// recorder can read the adapters' evidence: a held hosted publication's row names its open
    /// children from the table its last reading retained.
    fn evidence(&self, reference: projection::EvidenceRef<'_>) -> Option<Vec<u8>> {
        let _ = reference;
        None
    }
    fn operator(&self) -> Option<&environment::Operator> {
        None
    }
}
/// Where an answer's decision comes from, and the checks an answer's exact text must pass before
/// the journal sees it. The round's frozen inputs are read through the round's journal.
pub(crate) trait Binding: BoundObjects {
    /// Validate the record against the judged delivery and the round's frozen bindings, whose
    /// exact bytes are `bindings`.
    fn check(
        &self,
        r: &RoundCapture,
        judged: &Judged,
        id: &str,
        record: &[u8],
        bindings: &[u8],
    ) -> Result<()>;
    /// Pin the current work decision until the journal has finished the append.
    fn guard<'a>(
        &'a self,
        locked: &RoundCapture,
        shown: &Seen,
        release: Option<&BTreeSet<String>>,
    ) -> Result<impl Sized + use<'a, Self>>;
    /// Keep a copy beside the work's records once the journal holds it.
    fn retain(&self, judged: &Judged, id: &str, record: &[u8]) -> Result<()>;
}

/// The work store of a workspace: the binding the command uses.
pub(crate) struct WorkBinding<'a> {
    pub root: &'a RepositoryRoot,
    pub work: Option<&'a str>,
    pub(crate) operator: Option<environment::Operator>,
}
impl BoundObjects for WorkBinding<'_> {
    fn bound(&self, r: &RoundCapture, basis: &Basis) -> Result<Judged> {
        projection::work_delivery(self.root, self.work, r, basis)
    }
    fn changed_plan(&self, basis: &Basis) -> Result<Option<Basis>> {
        plan_change(basis, |work| current_plan(self.root, work))
    }
    fn member(&self, member: projection::MemberRef<'_>) -> Result<Vec<u8>> {
        let (work, b) = member.parts();
        crate::lifecycle::store::retained_member(self.root, work, b)
    }
    fn evidence(&self, evidence: projection::EvidenceRef<'_>) -> Option<Vec<u8>> {
        let reference = evidence.reference();
        let body = std::fs::read(
            self.operator()?
                .transports
                .evidence
                .join(reference.sha256.as_str()),
        )
        .ok()?;
        (Bytes::of(reference.key.clone(), &body) == *reference).then_some(body)
    }
    fn operator(&self) -> Option<&environment::Operator> {
        self.operator.as_ref()
    }
}

struct ObservedWork<'a> {
    binding: &'a WorkBinding<'a>,
    store: Store<'a>,
}

const WORK_BUSY: &str = "Release sheet details are unavailable while a Workflow command is running on this work. Check again when it finishes.";

/// The frozen pins of every admission a capture's rows were covered under, read from the
/// round's journal in advance, so that a projection over them waits for no journal read.
struct FrozenPins(Vec<(Bytes, Result<Vec<u8>, JournalError>)>);
impl FrozenPins {
    async fn read(journal: &impl FrozenInputs, r: &RoundCapture) -> Self {
        let heads = r
            .membership
            .steps
            .keys()
            .filter_map(|id| r.write_row(id))
            .map(|row| row.head);
        let mut pins: Vec<(Bytes, _)> = Vec::new();
        for head in std::iter::once(&r.head).chain(heads) {
            if let Some(rev) = r.admission(head)
                && !pins.iter().any(|(b, _)| *b == rev.pins)
            {
                let data = journal.frozen(r, &rev.pins).await;
                pins.push((rev.pins.clone(), data));
            }
        }
        Self(pins)
    }
}
impl FrozenInputs for FrozenPins {
    fn frozen(
        &self,
        _round: &RoundCapture,
        input: &Bytes,
    ) -> impl Future<Output = Result<Vec<u8>, JournalError>> {
        std::future::ready(self.0.iter().find(|(b, _)| b == input).map_or_else(
            || {
                Err(JournalError {
                    code: Code::RestoreRequired,
                    message: format!("restore {} ({})", input.key, input.sha256),
                })
            },
            |(_, data)| data.clone(),
        ))
    }
}

impl BoundObjects for ObservedWork<'_> {
    fn bound(&self, round: &RoundCapture, basis: &Basis) -> Result<Judged> {
        let desc = &round.membership.description;
        if basis.work() == self.store.work {
            projection::delivery(&self.store, basis, desc)
        } else {
            let work = Store::observe(self.store.root, basis.work())?.ok_or(WORK_BUSY)?;
            projection::delivery(&work, basis, desc)
        }
    }

    fn changed_plan(&self, basis: &Basis) -> Result<Option<Basis>> {
        plan_change(basis, |_| saved_plan(&self.store))
    }

    fn member(&self, member: projection::MemberRef<'_>) -> Result<Vec<u8>> {
        self.binding.member(member)
    }

    fn evidence(&self, evidence: projection::EvidenceRef<'_>) -> Option<Vec<u8>> {
        self.binding.evidence(evidence)
    }

    fn operator(&self) -> Option<&environment::Operator> {
        self.binding.operator()
    }
}

fn plan_change(
    basis: &Basis,
    current: impl FnOnce(&str) -> Result<RecordRef>,
) -> Result<Option<Basis>> {
    let Basis::PreparedWork { work, plan } = basis else {
        return Ok(None);
    };
    let latest = current(work)?;
    Ok((latest != *plan).then(|| Basis::PreparedWork {
        work: work.clone(),
        plan: latest,
    }))
}

fn saved_plan(store: &Store<'_>) -> Result<RecordRef> {
    let (key, _) = store.latest_plan()?;
    store.saved(&key, protocol::Plan::FORMAT)
}
impl<'root> Binding for WorkBinding<'root> {
    fn check(
        &self,
        r: &RoundCapture,
        judged: &Judged,
        id: &str,
        record: &[u8],
        bindings: &[u8],
    ) -> Result<()> {
        // Recording still checks the current delivery and checkouts; replay never does.
        let current = super::judged(
            self.root,
            &judged.work,
            self.root,
            &self.root.canonical_path().join("out"),
        )?;
        super::check_answer(
            self.root,
            &current,
            id,
            record,
            &[(r.membership.bindings.clone(), bindings.to_vec())],
        )
    }
    fn guard<'a>(
        &'a self,
        locked: &RoundCapture,
        shown: &Seen,
        release: Option<&BTreeSet<String>>,
    ) -> Result<impl Sized + use<'a, 'root>> {
        let w = Store::open(self.root, &shown.j.work, false)?;
        let plan = saved_plan(&w)?;
        let changed_plan =
            matches!(&shown.basis, Basis::PreparedWork { plan: prepared, .. } if prepared != &plan);
        if changed_plan {
            return Err("The work now uses a different plan. Retire the round.".into());
        }
        let (decision, _) = super::fulfilled(&w, &plan.key)?
            .ok_or("Decide the release on the prepared plan and pins, or retire the round.")?;
        if let Some(rows) = release {
            let current = projection::delivery(
                &w,
                &Basis::Correction {
                    work: w.work.clone(),
                    decision: decision.clone(),
                },
                &locked.membership.description,
            )
            .map_err(|why| why.to_string());
            let differences = held_differences(
                locked,
                &shown.desc,
                current.as_ref().map_err(String::as_str),
                false,
            );
            if let Some(reason) = rows.iter().find_map(|id| differences.get(id)) {
                return Err(reason.clone().into());
            }
        }
        if decision != shown.j.decision {
            return Err(
                "The work's decision changed. Show the current sheet before answering.".into(),
            );
        }
        Ok(w)
    }
    fn retain(&self, judged: &Judged, id: &str, record: &[u8]) -> Result<()> {
        super::retain_answer(self.root, judged, id, record)
    }
}

/// One of the round's frozen inputs, read through the round's journal.
async fn frozen_input<J: FrozenInputs>(
    journal: &J,
    r: &RoundCapture,
    input: &Bytes,
) -> Result<Vec<u8>> {
    let data = journal
        .frozen(r, input)
        .await
        .map_err(|e| format!("{}: {}", code(e.code), e.message))?;
    if Bytes::of(input.key.clone(), &data) != *input {
        return Err(format!("restore {} ({})", input.key, input.sha256).into());
    }
    Ok(data)
}

/// The judged decision must be for the revisions the round will send: compared one by one with
/// the round's frozen pins. The decision states no destination binding; the description it binds
/// is compared by the binding itself.
fn same_release(r: &RoundCapture, j: &Judged, pins: &BTreeMap<String, String>) -> Result<()> {
    r.check_following_decision(&j.decision)?;
    let decision = format!("the judged decision {} of work {}", j.decision_id, j.work);
    for (source, pin) in pins {
        match j.commits.get(source) {
            Some(c) if c == pin => (),
            Some(c) => {
                return Err(format!(
                    "round {} was prepared for {source} at {pin}; {decision} is for {source} at {c}. Nothing is shown or recorded: answer the round with the decision for the revisions it will send, or start a round for the decided revisions",
                    r.membership.round
                )
                .into());
            }
            None => {
                return Err(format!(
                    "round {} was prepared for {source} at {pin}; {decision} names no revision of {source}. Nothing is shown or recorded",
                    r.membership.round
                )
                .into());
            }
        }
    }
    if let Some((source, c)) = j.commits.iter().find(|(s, _)| !pins.contains_key(*s)) {
        return Err(format!(
            "{decision} is for {source} at {c}, which round {} does not send. Nothing is shown or recorded",
            r.membership.round
        )
        .into());
    }
    Ok(())
}

fn steps(desc: &ReleaseDescription) -> BTreeMap<&str, &Value> {
    desc.intent()
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s.get("id")?.as_str()?, s)))
        .collect()
}

/// The judged inventory's members a step sends: each declared input selects the member with
/// exactly that key or every member under it; a step without inputs selects the members under
/// `steps/ID/`. The round's resolver must seal exactly these.
pub(crate) fn sealed(step: &Value, id: &str, inventory: &[Bytes]) -> Vec<Bytes> {
    let inputs: Vec<String> = step
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let selectors = if inputs.is_empty() {
        vec![format!("steps/{id}")]
    } else {
        inputs
    };
    let mut out: Vec<Bytes> = inventory
        .iter()
        .filter(|b| {
            selectors.iter().any(|s| {
                b.key.as_str() == s
                    || b.key
                        .as_str()
                        .strip_prefix(s.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.dedup_by(|a, b| a.key == b.key);
    out
}

fn delivery_difference(
    id: &str,
    old: &critx_state::release::Intent,
    proposed: Option<&Target>,
    entries: &[Bytes],
) -> Option<String> {
    let coordinate = old.target.as_ref().map_or("unknown", |t| &t.coordinate);
    if old.target.as_ref() != proposed {
        return Some(format!(
            "{id} at {coordinate}: claim target {:?}, proposed target {proposed:?}.",
            old.target
        ));
    }
    let file = |entry: Option<&Bytes>| {
        entry.map_or_else(
            || "no file".into(),
            |b| format!("{} ({} bytes, sha256:{})", b.key, b.byte_len, b.sha256),
        )
    };
    (0..old.sealed.len().max(entries.len())).find_map(|i| {
        let (before, after) = (old.sealed.get(i), entries.get(i));
        (before != after).then(|| {
            format!(
                "{id} at {coordinate}: the claim sealed {}; the current decision judges {}.",
                file(before),
                file(after)
            )
        })
    })
}

const KEEP_DELIVERED: &str = "Keep the delivered bytes. A changed delivery is a different write in a following round. Use train retire OLD, then train start with --round NEW --follows OLD.";

fn unavailable_comparison(round: &RoundCapture, why: &(dyn std::error::Error + 'static)) -> String {
    let mut message = String::from("Cannot read the proposed delivery.");
    for id in round.membership.steps.keys() {
        if let Some(row) = round.write_row(id).filter(|row| row.settlement.is_some()) {
            let _ = write!(
                message,
                " {id} at {}: proposed files unknown;",
                row.target.coordinate
            );
            if let Some(claim) = row.claim {
                for b in &claim.intent.sealed {
                    let _ = write!(
                        message,
                        " claim sealed {} ({} bytes, sha256:{});",
                        b.key, b.byte_len, b.sha256
                    );
                }
            }
        }
    }
    let failure = why.downcast_ref::<RetainedFailure>();
    if let Some(RetainedFailure::Restore { reference: b, .. }) = failure {
        let _ = write!(
            message,
            " Restore {} ({} bytes, sha256:{}) from the proposed decision's retained files.",
            b.key, b.byte_len, b.sha256
        );
    } else if matches!(failure, Some(RetainedFailure::Read(_))) {
        message.push_str(
            " The proposed decision's retained files could not be read. Make them readable and try again.",
        );
    } else {
        message.push_str(" Restore the records bound by the reviewed decision and try again.");
    }
    message
}

pub(crate) fn keep_delivered(
    r: &RoundCapture,
    desc: &ReleaseDescription,
    j: &Judged,
) -> Result<()> {
    compare_delivered(r, desc, j, |_| Ok(()))
}

fn compare_delivered(
    r: &RoundCapture,
    desc: &ReleaseDescription,
    j: &Judged,
    verify: impl Fn(&[Bytes]) -> Result<()>,
) -> Result<()> {
    let steps = steps(desc);
    for (id, member) in &r.membership.steps {
        let Some(row) = r.write_row(id).filter(|w| w.settlement.is_some()) else {
            continue;
        };
        let claim = row.claim.ok_or_else(|| {
            format!(
                "{id} at {}: no retained claim for comparison. {KEEP_DELIVERED}",
                row.target.coordinate
            )
        })?;
        let step = steps.get(id.as_str()).ok_or_else(|| {
            format!(
                "{id} at {}: the proposed decision has no such step. {KEEP_DELIVERED}",
                row.target.coordinate
            )
        })?;
        if let Some(reason) = delivery_difference(
            id,
            &claim.intent,
            member.target.as_ref(),
            &sealed(step, id, &j.inventory),
        ) {
            return Err(format!("{reason} {KEEP_DELIVERED}").into());
        }
        verify(&claim.intent.sealed)?;
    }
    Ok(())
}

/// The image manifest among an image row's sealed files: the member whose key ends with
/// `manifest.json`. Its checksum is the image's manifest digest.
fn manifest(entries: &[Bytes]) -> Option<&Bytes> {
    let mut found = entries
        .iter()
        .filter(|b| b.key.as_str().ends_with("manifest.json"));
    match (found.next(), found.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

const NO_FILES: &str = "The decided candidate seals nothing for this step. Decide the release again with what it sends.";
const NO_MANIFEST: &str = "The decided candidate does not seal exactly one image manifest for this step. Decide the release again with what it sends.";

fn row_limitation(kind: &str, row: &SheetRow) -> Option<&'static str> {
    if row.entries.is_empty() {
        Some(NO_FILES)
    } else if kind == "image.push" && manifest(&row.entries).is_none() {
        Some(NO_MANIFEST)
    } else {
        None
    }
}

/// The current sheet: the journal's `Sheet` of this capture. A held row carries the claim and
/// whether it is releasable, not the reading's time or evidence, so a new reading with the same
/// finding leaves the sheet, its checksum and its number as they were. The number is the last one
/// recorded while the list is unchanged, otherwise the next.
fn current(
    r: &RoundCapture,
    j: &Judged,
    facts: &BTreeMap<String, RowFacts>,
) -> Result<(Sheet, BTreeMap<String, SheetRow>)> {
    let mut delivered = BTreeMap::new();
    let mut rows = BTreeMap::new();
    for (id, f) in facts {
        let section = if f.settlement.is_some() {
            &mut delivered
        } else {
            &mut rows
        };
        let held = r.held.get(id).map(|h| Held {
            fence: h.fence,
            last_read: None,
            unreadable_at_ms: None,
            second_send: h.second_send.clone(),
            releasable: h.releasable,
            latest_read_failed: false,
            acknowledged_at_ms: None,
            budget_used: false,
        });
        section.insert(
            id.clone(),
            SheetRow {
                target: f.target.clone(),
                entries: f.entries().to_vec(),
                held,
            },
        );
    }
    let mut s = Sheet {
        round: r.membership.round.clone(),
        head: r.head.clone(),
        number: 1,
        decision: j.decision.clone(),
        rows,
    };
    if let Some((n, d)) = &r.sheet {
        s.number = *n;
        if s.digest()? != *d {
            s.number = n.checked_add(1).ok_or("sheet number overflow")?;
        }
    }
    Ok((s, delivered))
}

/// What a held row says about its destination, in substance: whether it can be released, what the
/// last successful reading found (nothing at the coordinate, or content with its digest), whether
/// a failed reading is on record and whether it is the latest, whether the destination
/// acknowledged the request, and whether the write has an attempt left. A reading's time and
/// evidence reference are left out, so a reading with the same finding changes nothing.
fn finding(h: &Held) -> Value {
    let last = match &h.last_read {
        Some(Reading::Present { digest, .. }) => json!({"present": digest}),
        Some(Reading::Absent { .. }) => json!("absent"),
        Some(Reading::Unreadable { .. }) | None => Value::Null,
    };
    json!({
        "releasable": h.releasable,
        "last_read": last,
        "failed_read_on_record": h.unreadable_at_ms.is_some(),
        "latest_read_failed": h.latest_read_failed,
        "acknowledged": h.acknowledged_at_ms.is_some(),
        "budget_used": h.budget_used,
    })
}

/// The check code every answer command names: the first eight hexadecimal digits of the SHA-256
/// of the canonical JSON `{"held": {STEP: finding, ...}, "sheet": SHEET_DIGEST}`, where
/// `SHEET_DIGEST` is the journal's `Sheet::digest` and each finding comes from the round's held
/// entry for a held row of the sheet. The journal's sheet type carries a held row's claim and
/// whether it can be released, not its finding, so the finding enters the code here.
fn check_code(s: &Sheet, r: &RoundCapture) -> Result<String> {
    let held: BTreeMap<&str, Value> = s
        .rows
        .iter()
        .filter(|(_, row)| row.held.is_some())
        .map(|(id, _)| (id.as_str(), r.held.get(id).map_or(Value::Null, finding)))
        .collect();
    let bytes = canonical_json_bytes(&json!({"held": held, "sheet": s.digest()?}))?;
    Ok(critx_wire::sha256_hex(&bytes)
        .as_str()
        .get(..8)
        .ok_or("check code")?
        .to_owned())
}

/// What an answer command names: `N-CODE`.
fn sheet_ref(s: &Sheet, r: &RoundCapture) -> Result<String> {
    Ok(format!("{}-{}", s.number, check_code(s, r)?))
}

/// The groups the sheet shows, each row in exactly one: the suggested batches without held rows,
/// `other` for rows no batch lists, `held` for writes that may or may not have arrived.
///
/// # Errors
/// A description that uses a group name the recorder adds, or lists a row in two batches.
fn groups(r: &RoundCapture, s: &Sheet) -> Result<Vec<(String, BTreeSet<String>)>> {
    if let Some(name) = r
        .membership
        .batches
        .keys()
        .find(|n| RESERVED.contains(&n.as_str()))
    {
        return Err(format!(
            "the release description names a batch {name}, which the sheet uses for its own group ({}); rename that batch in the description. Nothing is shown or recorded",
            RESERVED.join(", ")
        )
        .into());
    }
    let held: BTreeSet<String> = s
        .rows
        .iter()
        .filter(|(_, row)| row.held.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    let mut seen = BTreeMap::new();
    let mut out = vec![];
    for (name, steps) in &r.membership.batches {
        let rows: BTreeSet<String> = steps
            .iter()
            .filter(|id| s.rows.contains_key(*id) && !held.contains(*id))
            .cloned()
            .collect();
        for id in &rows {
            if let Some(first) = seen.insert(id.clone(), name.clone()) {
                return Err(format!(
                    "row {id} is in batches {first} and {name}; a row is answered in one group. Nothing is shown or recorded"
                )
                .into());
            }
        }
        if !rows.is_empty() {
            out.push((name.clone(), rows));
        }
    }
    let rest: BTreeSet<String> = s
        .rows
        .keys()
        .filter(|k| !held.contains(*k) && !seen.contains_key(*k))
        .cloned()
        .collect();
    if !rest.is_empty() {
        out.push((OTHER.into(), rest));
    }
    if !held.is_empty() {
        out.push((HELD.into(), held));
    }
    Ok(out)
}

fn utc_ms(ms: u64) -> String {
    let text = critx_wire::format_utc_millis(i128::from(ms)).unwrap_or_else(|| ms.to_string());
    match text.trim_end_matches('Z').split_once('.') {
        Some((seconds, fraction)) => {
            let fraction = fraction.trim_end_matches('0');
            if fraction.is_empty() {
                format!("{seconds}Z")
            } else {
                format!("{seconds}.{fraction}Z")
            }
        }
        None => text,
    }
}

/// What one row changes, in plain words.
fn change(kind: &str, t: &Target) -> String {
    let c = &t.coordinate;
    match kind {
        "git.push" => format!("moves the branch {c} to the checked commit"),
        "git.tag" => format!("creates the tag {c} at the checked commit"),
        "history.replace" => format!("replaces the published history of {c}"),
        "ref.delete" => format!("deletes {c}"),
        "repo.create" => format!("creates the repository {c}"),
        "visibility.set" => format!("changes who can see {c}"),
        "ci.dispatch" => format!("starts a workflow run for {c}"),
        "hosted.release" => format!("starts the hosted publication run for {c}"),
        "transfer.create" => format!("creates an unpublished transfer draft at {c}"),
        "transfer.upload" => {
            format!(
                "uploads the sealed file at {c} into the transfer draft named by the creation reading"
            )
        }
        "transfer.delete" => format!(
            "deletes the unpublished draft at {c} by the identifier in its creation receipt; without that identifier this round cannot delete it"
        ),
        "github.release" => format!("creates the release {c}"),
        "asset.upload" => format!("uploads {c} to the release"),
        "image.push" => format!("pushes the image {c}"),
        "crate.upload" => format!(
            "publishes {c} to the package registry; a published version cannot be replaced, and deleting it is possible only under the registry's own narrow conditions, so treat it as permanent"
        ),
        "worker.deploy" => format!("deploys a new version of {c}"),
        "access.set" => format!("changes who can open {c}"),
        other => format!("writes {c} ({other})"),
    }
}

fn fix(change: &str) -> &'static str {
    match change {
        "reviewed_forward_fix" => {
            "a reviewed fix that adds to the branch without replacing its history"
        }
        "tag_corrected_revision" => "tagging the corrected revision once",
        "rebuild_unpublished" => "rebuilding files that are not yet published, at this version",
        _ => "a listed fix",
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// How an answer was given, as its result says it.
fn given(c: &Channel) -> String {
    match c {
        Channel::Terminal { line } => format!("Given in the terminal: {line}"),
        Channel::Conversation { said_at, .. } => format!(
            "Given in conversation at {said_at}; the person's words are recorded exactly as passed."
        ),
        Channel::Request => "Given as a request; not recorded.".into(),
    }
}
fn fresh_id() -> Result<String> {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).map_err(|e| format!("answer identifier source unavailable: {e}"))?;
    Ok(format!(
        "answer-{}",
        critx_wire::sha256_hex(&b)
            .as_str()
            .get(..24)
            .ok_or("identifier length")?
    ))
}

/// A UTC time as the person gave it, in the protocol's shortest form.
fn utc_text(text: &str, what: &str) -> Result<(String, i128)> {
    let micros = critx_wire::parse_utc_micros(text, what).map_err(|e| {
        format!("{what}: give a UTC time such as 2026-12-03T14:05:00Z, not {text} ({e})")
    })?;
    let shortest = if text.contains('.') && text.ends_with("0Z") {
        let (head, fraction) = text
            .trim_end_matches('Z')
            .split_once('.')
            .ok_or("invalid time")?;
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            format!("{head}Z")
        } else {
            format!("{head}.{fraction}Z")
        }
    } else {
        text.to_owned()
    };
    Ok((shortest, micros))
}

/// How the answer was given: the channel, the instruction and, for a conversation, when.
fn given_fields(
    a: &AnswerRequest,
    fields: &mut serde_json::Map<String, Value>,
    now_ms: u64,
) -> Result<()> {
    let answered = i128::from(now_ms) * 1000;
    match &a.channel {
        Channel::Terminal { line } => {
            fields.insert("channel".into(), json!("terminal"));
            fields.insert("instruction".into(), json!(line));
        }
        Channel::Conversation { words, said_at } => {
            if words.trim().is_empty() {
                return Err(
                    "the person's message is empty; pass their exact words on standard input"
                        .into(),
                );
            }
            let (said, micros) = utc_text(said_at, "--said-at")?;
            if micros > answered {
                return Err(format!(
                    "--said-at {said} is later than now ({}); give the time the person said it",
                    utc_ms(now_ms)
                )
                .into());
            }
            fields.insert("channel".into(), json!("conversation"));
            fields.insert("instruction".into(), json!(words));
            fields.insert("said_at".into(), json!(said));
        }
        Channel::Request => return Err("a request cannot record an answer".into()),
    }
    if let Some(end) = &a.expires {
        let (end, micros) = utc_text(end, "--expires")?;
        if micros <= answered {
            return Err(format!(
                "--expires {end} is not later than now ({}); nothing was recorded",
                utc_ms(now_ms)
            )
            .into());
        }
        fields.insert("expires".into(), json!(end));
    }
    Ok(())
}

/// The state a held write was conditioned on: its claim's precondition (`None` is absence).
fn precondition<'a>(r: &'a RoundCapture, id: &str) -> Option<&'a Digest> {
    r.steps
        .get(id)
        .and_then(|s| s.claim.as_ref())
        .and_then(|c| c.intent.before.as_ref())
}

/// What the sheet says about a write that may or may not have arrived, from the round's held
/// entry alone, in the three cases the round's interface gives: it can be released; its latest
/// reading failed (the journal's flag); or its last successful reading shows other content. A row
/// whose write has used all its attempts offers nothing. Which of two readings came last is the
/// journal's flag, never decided by their times.
fn held_lines(h: &Held, before: Option<&Digest>, answerable: bool) -> Vec<String> {
    let mut first = format!(
        "This write may or may not have arrived. {}.",
        capital(&h.second_send)
    );
    if let Some(t) = h.acknowledged_at_ms {
        let _ = write!(
            first,
            " The destination acknowledged this request at {}.",
            utc_ms(t)
        );
    }
    let mut lines = vec![first];
    let seen = |read: &Reading| match read {
        Reading::Present { digest, at_ms, .. } => {
            format!("at {} it showed content {digest}", utc_ms(*at_ms))
        }
        Reading::Absent { at_ms, .. } => {
            format!("at {} it showed nothing at the coordinate", utc_ms(*at_ms))
        }
        Reading::Unreadable { at_ms } => format!("at {} it could not be read", utc_ms(*at_ms)),
    };
    let used = format!(
        "All {} attempts of this write are used: it cannot be sent again in this round.",
        critx_state::release::ATTEMPTS
    );
    if h.releasable {
        let (state, when) = match &h.last_read {
            Some(Reading::Present { digest, at_ms, .. }) => (format!("({digest})"), utc_ms(*at_ms)),
            Some(Reading::Absent { at_ms, .. }) => {
                ("(nothing at the coordinate)".to_owned(), utc_ms(*at_ms))
            }
            _ => (String::new(), "the last reading".to_owned()),
        };
        if h.budget_used {
            lines.push(format!(
                "The destination was read at {when} and shows the state before this write {state}. {used}"
            ));
        } else if !answerable {
            lines.push(format!("The destination was read at {when} and shows the state before this write {state}. A later reading can still settle it."));
            return lines;
        } else {
            lines.push(format!(
                "The destination was read at {when} and shows the state before this write {state}. The write can be sent once more if you allow this row. Allowing it permits exactly one new attempt and nothing else."
            ));
            return lines;
        }
    } else if h.latest_read_failed || h.last_read.is_none() {
        let last = h
            .last_read
            .as_ref()
            .map_or_else(|| "never".to_owned(), seen);
        lines.push(match h.unreadable_at_ms {
            Some(t) => format!(
                "The destination could not be read at {} (last read successfully: {last}). The write cannot be sent again until a reading succeeds.",
                utc_ms(t)
            ),
            None => format!(
                "The destination has not been read successfully (last read: {last}). The write cannot be sent again until a reading succeeds."
            ),
        });
    } else {
        let other = match &h.last_read {
            Some(Reading::Present { digest, at_ms, .. }) => {
                format!(
                    "shows other content (digest {digest}) since {}",
                    utc_ms(*at_ms)
                )
            }
            Some(Reading::Absent { at_ms, .. }) if before.is_some() => format!(
                "shows nothing at the coordinate since {}, not the state before this write",
                utc_ms(*at_ms)
            ),
            _ => "does not show the state before this write".to_owned(),
        };
        let mut line = format!(
            "The destination {other}. The write cannot be sent again as it is; it stays held until the destination shows the intended state, a correction replaces it, or the round is retired."
        );
        if let Some(t) = h.unreadable_at_ms {
            let _ = write!(line, " An earlier reading at {} failed.", utc_ms(t));
        }
        lines.push(line);
    }
    if h.budget_used && !h.releasable {
        lines.push(used);
    }
    lines.push("There is nothing this row can release now.".into());
    lines
}

/// What a held hosted publication's last reading shows, child by child, in the person's words:
/// which children are at their destination with the expected bytes, which are open, which hold
/// other bytes, the attempts whose run is not listed, and what allowing the row dispatches.
fn hosted_lines(table: &Value, h: &Held, answerable: bool) -> Vec<String> {
    let rows = table
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let named = |read: &str| -> Vec<String> {
        rows.iter()
            .filter(|r| r.get("read").and_then(Value::as_str) == Some(read))
            .filter_map(|r| r.get("child").and_then(Value::as_str))
            .map(str::to_owned)
            .collect()
    };
    let (found, open, other) = (named("found"), named("absent"), named("other"));
    let children = rows.len();
    let commit = table.get("commit").and_then(Value::as_str).unwrap_or("");
    let draft = rows
        .iter()
        .find(|r| r.get("child").and_then(Value::as_str) == Some("release-draft"))
        .filter(|r| r.get("read").and_then(Value::as_str) == Some("found"))
        .and_then(|r| r.get("release"))
        .map(Value::to_string);
    let mut lines = vec![format!(
        "The listed publication runs at commit {commit} have ended. {} of {children} children are at their destination with the expected bytes{}; {} {} open{}.",
        found.len(),
        if found.is_empty() {
            String::new()
        } else {
            format!(" ({})", found.join(", "))
        },
        open.len(),
        if open.len() == 1 { "is" } else { "are" },
        if open.is_empty() {
            String::new()
        } else {
            format!(" ({})", open.join(", "))
        },
    )];
    for u in table
        .get("unlisted")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        lines.push(format!(
            "No run with correlation {} is listed at commit {commit}. A run may still appear if the provider accepted that attempt; it can only write the same sealed bytes.",
            u.get("correlation").and_then(Value::as_str).unwrap_or("")
        ));
    }
    if !other.is_empty() {
        lines.push(format!(
            "{} {} other bytes at {} destination. This publication cannot be dispatched again as it is; it stays held until a person has resolved that, a correction replaces it, or the round is retired.",
            other.join(", "),
            if other.len() == 1 { "holds" } else { "hold" },
            if other.len() == 1 { "its" } else { "their" },
        ));
    } else if answerable && h.releasable && !h.budget_used && !open.is_empty() {
        lines.push(format!(
            "Allowing this row dispatches one more run on the same commit and inventory that writes only the {} open {}{}.",
            open.len(),
            if open.len() == 1 { "child" } else { "children" },
            draft.map_or_else(String::new, |d| format!(" and names the existing draft {d}")),
        ));
    }
    lines
}

/// Everything the sheet, the recorder and its result need, from one capture.
pub(crate) struct Seen {
    r: RoundCapture,
    j: Judged,
    desc: ReleaseDescription,
    complete: Result<(), String>,
    provenance: Value,
    basis: Basis,
    sheet: Sheet,
    delivered: BTreeMap<String, SheetRow>,
    release_refusals: BTreeMap<String, String>,
    groups: Vec<(String, BTreeSet<String>)>,
    /// The last recorded dispatch readings, including those of held publications.
    hosted: BTreeMap<String, Value>,
    cleanup: BTreeMap<String, String>,
    sealed_rows: BTreeMap<String, (String, Vec<String>)>,
}

fn transfer_row(
    r: &RoundCapture,
    id: &str,
    kind: &str,
    row: &SheetRow,
    draft: &github_adapter::Transfer,
) -> (String, Vec<String>) {
    let mut details = vec![format!(
        "Unpublished draft: {} at {}",
        draft.repository, draft.tag
    )];
    draft_text(&mut details, &draft.title, &draft.body);
    let open = if kind == "transfer.create" {
        Some(id)
    } else {
        r.membership
            .steps
            .get(id)
            .and_then(|m| {
                m.needs.iter().find(|k| {
                    r.membership.steps.get(*k).is_some_and(|p| {
                        p.kind == "transfer.create" && p.target.as_ref() == Some(&row.target)
                    })
                })
            })
            .map(String::as_str)
    };
    if let Some(step) = open
        && let Some(o) = r.steps.get(step).and_then(|s| s.observed.as_ref())
    {
        if o.outcome == Outcome::Applied
            && let Some(returned) = github_adapter::receipt(r, step)
        {
            details.push(format!("Original draft identifier from {step}: {returned}"));
        } else if o.outcome == Outcome::Correspondence
            && r.steps
                .get(step)
                .is_some_and(|s| s.arrivals().next().is_some())
        {
            details.push(format!("Publication uses the identifier read for {}/{}. Without a creation receipt this draft remains; removing it requires a separate journalled repair.", draft.repository, draft.tag));
        } else {
            details.push("No applied creation receipt with a provider identifier. This round cannot delete the draft.".into());
        }
    }
    (
        format!("Sealed draft fields for {}/{}", draft.repository, draft.tag),
        details,
    )
}

fn draft_text(lines: &mut Vec<String>, title: &str, body: &str) {
    for (label, text) in [("Title", title), ("Body", body)] {
        lines.push(format!("  {label}:"));
        lines.extend(text.split('\n').map(|s| format!("    {s}")));
    }
}

/// Child rows come from the hosted write's own selected bytes, including on a successor sheet.
fn publication(
    row: &SheetRow,
    record: &github_adapter::Hosted,
    inventory: &github_adapter::inventory::Inventory,
    inv: &Bytes,
    read: impl Fn(&Bytes) -> Result<Vec<u8>>,
) -> Result<(String, Vec<String>)> {
    let mut children = publication_children(row, record, inventory, read)?;
    let mut copy = format!(
        "Same-run sealed copy: any signed-in GitHub user for a public repository, otherwise users with repository read access; retention as the bound workflow sets it; the observed expiry is shown once the run is read; inventory.json  {} bytes  sha256:{}",
        inv.byte_len, inv.sha256
    );
    for f in inventory.files.values() {
        let _ = write!(copy, "; {}  {} bytes  sha256:{}", f.key, f.length, f.sha256);
    }
    children.push(copy);
    Ok((
        format!("The job runs at {} at {}", record.repository, record.commit),
        children,
    ))
}

fn publication_children(
    row: &SheetRow,
    record: &github_adapter::Hosted,
    inventory: &github_adapter::inventory::Inventory,
    read: impl Fn(&Bytes) -> Result<Vec<u8>>,
) -> Result<Vec<String>> {
    use github_adapter::inventory::Child;
    let entries = &row.entries;
    let mut children = Vec::new();
    for child in &inventory.children {
        let dest = match child {
            Child::ReleaseDraft { tag, .. } => format!("{}/{tag} (unpublished)", record.repository),
            Child::ReleaseAsset { file, .. } => format!(
                "{}/v{}/{file} (release asset)",
                record.repository, inventory.version
            ),
            Child::ReleasePublish { .. } => format!(
                "{}/v{} (public release)",
                record.repository, inventory.version
            ),
            Child::Image {
                file,
                reference,
                manifest_digest,
                ..
            } => {
                let f = inventory
                    .files
                    .get(file)
                    .ok_or("missing OCI inventory file")?;
                let layout = entries
                    .iter()
                    .find(|b| {
                        b.key.as_str().rsplit('/').next() == Some(file.as_str())
                            && b.byte_len == f.length
                            && b.sha256.as_str() == f.sha256
                    })
                    .ok_or("seal the judged OCI layout with the hosted row")?;
                let body = read(layout)?;
                let blobs = crate::native::release::targets::oci_adapter::sealed_blobs(
                    &body,
                    manifest_digest,
                )?;
                format!(
                    "{reference} (movable tag), manifest {manifest_digest}, blobs {}",
                    blobs
                        .iter()
                        .map(Digest::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Child::Crate { name, version, .. } => {
                let a = record
                    .registry
                    .as_ref()
                    .ok_or("bind the crate publisher's registry account")?;
                format!(
                    "{}/{name}/{version} (permanent version), owner {}",
                    a.service, a.owner
                )
            }
        };
        let mut line = format!(
            "{}: {dest}; readers: {}; dispatch expires {}",
            child.id(),
            if matches!(child, Child::ReleaseDraft { .. }) {
                "repository collaborators until publication"
            } else {
                &row.target.audience
            },
            record.expires
        );
        if let Some(f) = child.file().and_then(|k| inventory.files.get(k)) {
            let _ = write!(
                line,
                "; file {}  {} bytes  sha256:{}",
                f.key, f.length, f.sha256
            );
            if f.reproducible {
                line.push_str("; rebuild must match");
            }
        }
        if matches!(
            child,
            Child::ReleasePublish { .. } | Child::ReleaseAsset { .. } | Child::Image { .. }
        ) {
            line.push_str("; removing the publication cannot recall downloaded copies");
        }
        children.push(line);
        if let Child::ReleaseDraft { title, notes, .. } = child {
            draft_text(&mut children, title, notes);
            children.push("    ".into());
            children.push(format!("    Inventory: sha256:{}", record.inventory_sha256));
        }
    }
    Ok(children)
}

fn artifact_readers(visibility: &str) -> &'static str {
    if visibility == "public" {
        "any signed-in GitHub user (public repository)"
    } else {
        "signed-in users with repository read access"
    }
}

fn cleanup_status<'a>(
    round: &RoundCapture,
    step: &str,
    target: &Target,
    hosted: &BTreeMap<String, Value>,
    host: impl Fn(&str) -> Result<&'a git_adapter::Host, String>,
    read: impl Fn(&str, &Bytes) -> Result<Vec<u8>, String>,
) -> Option<String> {
    let (_, id) = match github_adapter::deletion_receipt(round, step, target) {
        Ok(receipt) => receipt,
        Err(blocked) => return Some(blocked),
    };
    let mut waits = Vec::new();
    let mut earliest = None;
    let mut needs_listing = false;
    let mut needs_reading = false;
    let checked = github_adapter::transfer_readers(
        round,
        target,
        id,
        host,
        read,
        |claim, _, _, _, after| {
            let reader = &claim.intent.step;
            let Some(table) = hosted.get(reader) else {
                needs_reading = true;
                return Ok(());
            };
            if let Some(run) = table
                .get("runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|r| r.get("status").and_then(Value::as_str) != Some("completed"))
                && let Some(id) = run.get("id").and_then(Value::as_u64)
            {
                return Err(format!(
                    "Wait for run {id} of {reader} to end before removing the transfer."
                ));
            }
            for u in table
                .get("unlisted")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (Some(fence), Some(correlation)) = (
                    u.get("attempt").and_then(Value::as_u64),
                    u.get("correlation").and_then(Value::as_str),
                ) else {
                    needs_reading = true;
                    continue;
                };
                let number = u.get("attempt_number").and_then(Value::as_u64).or_else(|| {
                    github_adapter::attempt_number(round, reader, fence).map(u64::from)
                });
                let label =
                    number.map_or_else(|| format!("fence {fence}"), |n| format!("attempt {n}"));
                waits.push(format!(
                    "{reader} {label}, correlation {correlation}, was not listed."
                ));
                if let Some(after) = after {
                    earliest = earliest.max(Some(after));
                } else {
                    waits.push("This CI dispatch has no deadline the round can rely on; only listing its run and seeing it end can clear this wait.".into());
                    needs_listing = true;
                }
            }
            Ok(())
        },
    );
    if let Err(blocked) = checked {
        return Some(blocked);
    }
    if waits.is_empty() {
        return None;
    }
    if !needs_listing
        && !needs_reading
        && let Some(ms) = earliest
    {
        waits.push(format!("Earliest cleanup: {}.", utc_ms(ms)));
        if round.coverage(step, ms).is_none() {
            waits.push("The current answer does not cover cleanup at that time.".into());
        } else {
            waits.push("No answer is needed.".into());
        }
    }
    Some(format!(
        "Waiting for a fresh run reading: {}",
        waits.join(" ")
    ))
}

fn cleanup_statuses<B: BoundObjects>(
    r: &RoundCapture,
    sheet: &Sheet,
    hosted: &BTreeMap<String, Value>,
    binding: &B,
) -> BTreeMap<String, String> {
    let operator = binding.operator();
    let sealed_dir = operator.map(|o| o.staging.join("sealed"));
    sheet
        .rows
        .iter()
        .filter_map(|(id, row)| {
            let s = r.steps.get(id)?;
            if r.membership.steps.get(id)?.kind != "transfer.delete"
                || !r.answers.get(id).is_some_and(|c| c.allow)
                || r.held.contains_key(id)
                || s.observed.as_ref().is_some_and(|o| o.outcome.satisfies())
            {
                return None;
            }
            let status = cleanup_status(
                r,
                id,
                &row.target,
                hosted,
                |service| {
                    operator
                        .and_then(|o| o.transports.hosts.get(service))
                        .ok_or_else(|| {
                            format!("Restore the host binding for {service} to check cleanup.")
                        })
                },
                |step, reference| {
                    if r.steps.get(step).and_then(|s| s.claim.as_ref()).is_none() {
                        return projection::answered_member(binding, r, step, reference)
                            .map_err(|e| e.to_string());
                    }
                    let dir = sealed_dir.as_ref().ok_or_else(|| {
                        format!("restore {} ({})", reference.key, reference.sha256)
                    })?;
                    crate::native::release::resolver::retained(dir, reference)
                },
            )?;
            Some((id.clone(), status))
        })
        .collect()
}

fn held_differences(
    r: &RoundCapture,
    desc: &ReleaseDescription,
    judged: Result<&Judged, &str>,
    changed_plan: bool,
) -> BTreeMap<String, String> {
    let steps = steps(desc);
    r.held.iter().filter(|(_, h)| h.releasable && !h.budget_used).filter_map(|(id, _)| {
        let row = r.write_row(id)?;
        let claim = row.claim?;
        let why = match judged {
            Ok(j) => delivery_difference(id, &claim.intent, Some(row.target), &sealed(steps.get(id.as_str())?, id, &j.inventory))
                .or_else(|| changed_plan.then(|| format!("{id}: the work no longer uses the prepared plan.")))?,
            Err(reason) => format!("{id} at {}: cannot compare the current delivery to the retained claim: {reason}.", row.target.coordinate),
        };
        let remedy = if changed_plan {
            "The work now uses a different plan. Retire the round."
        } else {
            "Decide the release again on the same prepared plan and pins with the bytes the claim sealed, or retire the round."
        };
        Some((id.clone(), format!("{why} Nothing can be sent for this row. {remedy}")))
    }).collect()
}

async fn seen<J: RoundJournal, B: Binding>(p: &Ports<'_, J, B>, round: &str) -> Result<Seen> {
    let (r, facts) = projection::project(p.journal, p.binding, round, None).await?;
    present(r, facts, p.binding)
}

fn row_detail(
    r: &RoundCapture,
    id: &str,
    kind: &str,
    row: &SheetRow,
    f: &RowFacts,
    binding: &impl BoundObjects,
) -> Result<(String, Vec<String>)> {
    Ok(match &f.payload {
        Ok(Payload::Publication(record, inventory, inv)) => {
            publication(row, record, inventory, inv, |b| f.read(binding, b))?
        }
        Ok(Payload::Draft(draft)) => transfer_row(r, id, kind, row, draft),
        Ok(Payload::Upload(file)) => (
            format!("Sealed file {} at sha256:{}", file.key, file.sha256),
            vec![],
        ),
        Ok(Payload::Git(update)) => (
            update
                .updates
                .iter()
                .map(|u| {
                    let old = u.old.as_deref().unwrap_or("absent");
                    let new = u.new.as_deref().unwrap_or("absent");
                    let mut s = format!("{}: old object {old}, new object {new}", u.reference);
                    if let Some(peeled) = &u.peeled {
                        let _ = write!(s, ", peeled commit {peeled}");
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join("; "),
            vec![],
        ),
        Ok(Payload::Dispatch(d)) => (
            format!("The job runs at {} at {}", d.repository, d.commit),
            d.occurrence
                .iter()
                .map(|name| format!("Requested occurrence: {name}"))
                .collect(),
        ),
        Ok(Payload::ImageManifest(digest)) => (
            format!("Image manifest {digest}; source commit not stated."),
            vec![],
        ),
        Ok(Payload::NoSourceCommit) => ("Source commit not stated.".into(), vec![]),
        Ok(Payload::CrateArchive) => ("Archive source commit not decoded.".into(), vec![]),
        Ok(Payload::Unanswerable(reason)) => ((*reason).into(), vec![]),
        Err(e) => (format!("Unavailable: {e}"), vec![]),
    })
}

fn present(
    r: RoundCapture,
    facts: projection::Projection,
    binding: &impl BoundObjects,
) -> Result<Seen> {
    let complete = facts.complete().map_err(str::to_owned);
    let j = facts.current?;
    let (_, bytes) = j
        .description
        .as_ref()
        .ok_or("the promoted plan binds no release description")?;
    let desc = ReleaseDescription::read(bytes)?;
    let (sheet, delivered) = current(&r, &j, &facts.rows)?;
    let mut complete =
        complete.and_then(|()| keep_delivered(&r, &desc, &j).map_err(|e| e.to_string()));
    let basis = facts.basis?;
    let mut release_refusals = BTreeMap::new();
    if r.held.values().any(|h| h.releasable && !h.budget_used) {
        if let Some(other) = binding.changed_plan(&basis)? {
            let other = binding.bound(&r, &other).map_err(|e| e.to_string());
            release_refusals =
                held_differences(&r, &desc, other.as_ref().map_err(String::as_str), true);
            if let Some(reason) = release_refusals.values().next() {
                complete = Err(reason.clone());
            }
        } else {
            release_refusals = held_differences(&r, &desc, Ok(&j), false);
        }
    }
    let groups = groups(&r, &sheet)?;
    let mut sealed_rows = BTreeMap::new();
    let mut hosted = BTreeMap::new();
    let mut origins = BTreeMap::new();
    for (id, f) in &facts.rows {
        origins.insert(
            id,
            json!({"head":f.head,"decision":f.decision,"settlement":f.settlement}),
        );
        let kind = r.membership.steps.get(id).map_or("", |s| s.kind.as_str());
        let row = sheet
            .rows
            .get(id)
            .or_else(|| delivered.get(id))
            .ok_or("missing projected row")?;
        let mut detail = row_detail(&r, id, kind, row, f, binding)?;
        match &f.reading {
            Ok(Some(table)) => {
                if f.settlement.is_some() {
                    for child in table["rows"].as_array().into_iter().flatten() {
                        if let (Some(id), Some(read)) =
                            (child["child"].as_str(), child["read"].as_str())
                        {
                            detail.1.push(format!("Reading for {id}: {read}."));
                        }
                    }
                }
                hosted.insert(id.clone(), table.clone());
            }
            Err(e) => detail.1.push(e.clone()),
            Ok(None) => (),
        }
        sealed_rows.insert(id.clone(), detail);
    }
    let cleanup = cleanup_statuses(&r, &sheet, &hosted, binding);
    Ok(Seen {
        r,
        j,
        desc,
        complete,
        provenance: json!({"sequence":facts.sequence,"rows":origins}),
        basis,
        sheet,
        delivered,
        release_refusals,
        groups,
        hosted,
        cleanup,
        sealed_rows,
    })
}

/// Attach only the details selected by this observed journal prefix. No answer route is used.
pub(crate) async fn dashboard_details(
    view: &mut critx_dash::release::ReleaseView,
    r: RoundCapture,
    journal: &impl FrozenInputs,
    binding: &WorkBinding<'_>,
) -> Result<()> {
    let basis = binding.prepared(&r)?;
    // Every journal read comes first: the work is held only while its files are read.
    let frozen = FrozenPins::read(journal, &r).await;
    let Some(store) = Store::observe(binding.root, basis.work())? else {
        view.unavailable_delivery(WORK_BUSY);
        return Ok(());
    };
    let binding = ObservedWork { binding, store };
    let facts = projection::project_basis(&frozen, &binding, &r, Ok(basis)).await;
    let v = present(r, facts, &binding)?;
    drop(binding);
    let cx = Context {
        v: &v,
        now_ms: v.r.latest_ms,
        channel: Channel::Request,
    };
    view.withhold_releases(&v.release_refusals);
    view.with_sheet_partition(
        |id| v.delivered.contains_key(id),
        v.groups
            .iter()
            .filter(|(name, _)| name != HELD)
            .map(|(name, rows)| (name.as_str(), rows)),
    );
    if let Err(reason) = &v.complete
        && v.release_refusals.values().any(|r| r == reason)
    {
        view.withhold_attempts(|id| v.sheet.rows.contains_key(id), reason);
    }
    // The round's claim check refuses every proposed write while delivered bytes would change.
    if let Err(reason) = keep_delivered(&v.r, &v.desc, &v.j) {
        view.withhold_attempts(|id| v.sheet.rows.contains_key(id), &reason.to_string());
    }
    if let Err(reason) = &v.complete {
        view.withhold_answers(&format!(
            "Incomplete sheet; nothing can be answered: {reason}"
        ));
    }
    for step in &mut view.steps {
        if let Some(row) = v
            .delivered
            .get(&step.id)
            .or_else(|| v.sheet.rows.get(&step.id))
        {
            let mut text = String::new();
            cx.row_with_status(
                &mut text,
                &step.id,
                row,
                &BTreeMap::new(),
                v.complete
                    .is_err()
                    .then_some("Cannot be answered on this incomplete sheet."),
            );
            if let Some(reason) = v.release_refusals.get(&step.id) {
                let _ = writeln!(text, "{reason}");
            }
            step.delivery = Some(text);
        }
    }
    Ok(())
}

/// One view of a sheet for the person: what was seen, when and through which channel.
struct Context<'a> {
    v: &'a Seen,
    now_ms: u64,
    channel: Channel,
}

/// A row's fields that a group states once when all its rows share them.
const SHARED: [&str; 4] = ["Account", "Readers", "Needs the answer of", "Sealed record"];

fn field_label(name: &str, delivered: bool) -> &str {
    if delivered && name == "Needs the answer of" {
        "Authority of the original answer"
    } else {
        name
    }
}

impl Context<'_> {
    fn step(&self, id: &str) -> Option<&Value> {
        self.v
            .desc
            .intent()
            .get("steps")
            .and_then(Value::as_array)?
            .iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
    }
    fn kind(&self, id: &str) -> &str {
        self.v.r.membership.steps.get(id).map_or(
            "",
            crate::native::release::targets::MemberReader::reader_kind,
        )
    }
    fn revision(&self, id: &str) -> String {
        self.v
            .sealed_rows
            .get(id)
            .map_or_else(|| "Record unavailable.".into(), |f| f.0.clone())
    }
    fn destination(&self, id: &str) -> Option<&str> {
        self.step(id)?.get("destination")?.as_str()
    }
    /// A row's value of one of the shared fields.
    fn field(&self, id: &str, row: &SheetRow, name: &str) -> String {
        match name {
            "Account" => row.target.service.clone(),
            "Readers" => row.target.audience.clone(),
            "Needs the answer of" => row.target.authority.clone(),
            _ => self.revision(id),
        }
    }
    /// The fields every row of a group shares, by name.
    fn shared(&self, rows: &BTreeSet<String>) -> BTreeMap<&'static str, String> {
        let mut out = BTreeMap::new();
        let row = |id: &str| {
            self.v
                .sheet
                .rows
                .get(id)
                .or_else(|| self.v.delivered.get(id))
        };
        for name in SHARED {
            if name == "Sealed record" {
                continue;
            }
            let values: BTreeSet<String> = rows
                .iter()
                .filter_map(|id| Some(self.field(id, row(id)?, name)))
                .collect();
            if let (Some(one), 1) = (values.first(), values.len()) {
                out.insert(name, one.clone());
            }
        }
        out
    }
    /// Corrections the description lists for these rows: (step, change).
    fn corrections(&self, rows: &BTreeSet<String>) -> Vec<(String, String)> {
        let mut out = BTreeSet::new();
        for batch in self
            .v
            .desc
            .intent()
            .get("batches")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|b| b.values())
        {
            for c in batch
                .get("corrections")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(step), Some(change)) = (
                    c.get("step").and_then(Value::as_str),
                    c.get("change").and_then(Value::as_str),
                ) && rows.contains(step)
                {
                    out.insert((step.to_owned(), change.to_owned()));
                }
            }
        }
        out.into_iter().collect()
    }
    fn group(&self, name: &str) -> Option<&BTreeSet<String>> {
        self.v
            .groups
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, rows)| rows)
    }
    fn group_of(&self, id: &str) -> Option<&str> {
        self.v
            .groups
            .iter()
            .find(|(_, rows)| rows.contains(id))
            .map(|(n, _)| n.as_str())
    }
    fn status(&self, id: &str, held: bool) -> String {
        let r = &self.v.r;
        if let Some(w) = r.write_row(id)
            && let Some(o) = w.settlement
        {
            let mut line = if o.outcome == Outcome::Applied {
                "Applied by this round.".to_owned()
            } else {
                "Found in place; this reading does not establish who put it there.".to_owned()
            };
            if let Some(d) = w.decision {
                let _ = write!(
                    line,
                    " Decision {} (sha256:{}).",
                    d.decision.key, d.decision.sha256
                );
            }
            let _ = write!(line, " Round head {}.", w.head);
            if let Some(t) = o.at_ms {
                let _ = write!(line, " Reading at {}.", utc_ms(t));
            }
            for b in &o.evidence {
                let _ = write!(
                    line,
                    " Evidence: {} ({} bytes, sha256:{}).",
                    b.key, b.byte_len, b.sha256
                );
            }
            return line;
        }
        if held {
            return "Held: see below.".into();
        }
        if r.coverage(id, self.now_ms).is_some()
            && let Some(wait) = self.v.cleanup.get(id)
        {
            return wait.clone();
        }
        match r.answers.get(id) {
            Some(c) if !c.allow => format!("Denied on sheet {}.", c.sheet_number),
            Some(c) if r.coverage(id, self.now_ms).is_some() => format!(
                "Allowed on sheet {}{}.",
                c.sheet_number,
                c.expires_ms
                    .map_or_else(String::new, |t| format!(" until {}", utc_ms(t)))
            ),
            Some(c) => format!(
                "Your allow on sheet {} no longer covers it (expired or for an earlier revision); it waits for your answer.",
                c.sheet_number
            ),
            None => "Waiting for your answer.".into(),
        }
    }

    /// One row: what changes, where, its files in full, and what the group does not state.
    fn row(&self, out: &mut String, id: &str, row: &SheetRow, shared: &BTreeMap<&str, String>) {
        self.row_with_status(out, id, row, shared, None);
    }

    fn row_with_status(
        &self,
        out: &mut String,
        id: &str,
        row: &SheetRow,
        shared: &BTreeMap<&str, String>,
        status: Option<&str>,
    ) {
        let kind = self.kind(id);
        let t = &row.target;
        let _ = writeln!(out, "  {id}: {}", change(kind, t));
        let delivered = self.v.delivered.contains_key(id);
        if delivered {
            let _ = writeln!(out, "    Status: {}", self.status(id, false));
        }
        let _ = writeln!(
            out,
            "    Destination: {}{}",
            t.coordinate,
            self.destination(id)
                .map_or_else(String::new, |d| format!(" ({d})"))
        );
        for name in SHARED.iter().filter(|n| !shared.contains_key(**n)) {
            let _ = writeln!(
                out,
                "    {}: {}",
                field_label(name, delivered),
                self.field(id, row, name)
            );
        }
        if let Some((_, children)) = self.v.sealed_rows.get(id) {
            for child in children {
                let _ = writeln!(out, "    {child}");
            }
        }
        if let Some(table) = self.v.hosted.get(id) {
            for a in table
                .get("sealed_artifacts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(run), Some(artifact), Some(expires), Some(visibility)) = (
                    a["run"].as_u64(),
                    a["id"].as_u64(),
                    a["expires_at"].as_str(),
                    a["visibility"].as_str(),
                ) {
                    let _ = writeln!(
                        out,
                        "    Run {run}, sealed artifact {artifact}: {}; expires {expires}.",
                        artifact_readers(visibility)
                    );
                }
            }
        }
        if kind == "transfer.delete" {
            let _ = writeln!(
                out,
                "    A partial publication or running job keeps the transfer. A handed-over publication without a listed run keeps it until five minutes after its sealed deadline. A CI dispatch carrying the transfer has no deadline the round can rely on: an unlisted attempt keeps it until its run is listed and has ended. Cleanup reads the runs again before sending."
            );
        }
        let image_manifest = (kind == "image.push").then(|| manifest(&row.entries));
        if let Some(Some(m)) = image_manifest {
            let _ = writeln!(out, "    Image manifest digest: sha256:{}", m.sha256);
        }
        if row.entries.is_empty() {
            let _ = writeln!(out, "    Files: none sealed.");
        } else {
            let _ = writeln!(out, "    Files:");
            for b in &row.entries {
                let _ = writeln!(
                    out,
                    "      {}  {} bytes  sha256:{}",
                    b.key, b.byte_len, b.sha256
                );
            }
        }
        if OBSERVE_ONLY.contains(&kind) {
            let _ = writeln!(out, "    {OBSERVE}");
        }
        if delivered {
            return;
        }
        if let Some(status) = status.or_else(|| {
            (row.entries.is_empty() || matches!(image_manifest, Some(None)))
                .then_some("Cannot be answered.")
        }) {
            let _ = writeln!(out, "    Status: {status}");
        } else {
            let _ = writeln!(out, "    Status: {}", self.status(id, row.held.is_some()));
        }
    }
    /// A group's head: its name, size and what all its rows share.
    fn head(
        &self,
        out: &mut String,
        title: &str,
        rows: &BTreeSet<String>,
    ) -> BTreeMap<&str, String> {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{title} ({} row{})",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" }
        );
        let shared = self.shared(rows);
        if !shared.is_empty() {
            let delivered = rows
                .first()
                .is_some_and(|id| self.v.delivered.contains_key(id));
            let _ = writeln!(out, "  The same for every row of this group:");
            for name in SHARED {
                if let Some(v) = shared.get(name) {
                    let _ = writeln!(out, "    {}: {v}", field_label(name, delivered));
                }
            }
        }
        shared
    }
}

/// One suggested batch of the sheet, with what an allow and a denial do.
fn render_batch(
    cx: &Context<'_>,
    out: &mut String,
    sheet_ref: &str,
    name: &str,
    rows: &BTreeSet<String>,
) {
    let s = &cx.v.sheet;
    let title = if name == OTHER {
        format!("Rows in no suggested batch, answered as {OTHER}")
    } else {
        format!("Batch {name}")
    };
    let shared = cx.head(out, &title, rows);
    for id in rows {
        if let Some(row) = s.rows.get(id) {
            cx.row(out, id, row, &shared);
        }
    }
    let fixes = cx.corrections(rows);
    if fixes.is_empty() {
        let _ = writeln!(out, "  Allowed fixes: none.");
    } else {
        let _ = writeln!(
            out,
            "  Allowed fixes, only if you add --corrections listed, at the same version and destinations:"
        );
        for (step, c) in &fixes {
            let _ = writeln!(out, "    {step}: {}", fix(c));
        }
    }
    let _ = writeln!(
        out,
        "  If you allow: these rows are sent when their turn comes, without another question."
    );
    let _ = writeln!(
        out,
        "  If you deny: none of them is handed over from then on; anything already handed over may still arrive."
    );
    let _ = writeln!(
        out,
        "  To answer: critx-workflow authorize {} --batch {name}@{sheet_ref} --allow   (or --deny)",
        cx.v.r.membership.round
    );
}

/// The rows of writes that may or may not have arrived, each with what the journal holds now,
/// and the two ways to answer them.
fn render_held(cx: &Context<'_>, out: &mut String, sheet_ref: &str, rows: &BTreeSet<String>) {
    let r = &cx.v.r;
    let round = &r.membership.round;
    let shared = cx.head(
        out,
        "Writes that may or may not have arrived; no other group covers them",
        rows,
    );
    for id in rows {
        let Some(row) = cx.v.sheet.rows.get(id) else {
            continue;
        };
        cx.row(out, id, row, &shared);
        if let Some(reason) = cx.v.release_refusals.get(id) {
            let _ = writeln!(out, "    {reason}");
            continue;
        }
        if let Some(h) = r.held.get(id) {
            render_held_reading(cx, out, id, h);
        }
        let _ = writeln!(
            out,
            "    To answer this row alone: critx-workflow authorize {round} --effect {id}@{sheet_ref} --allow   (or --deny)"
        );
    }
    let _ = writeln!(
        out,
        "  Allowed fixes: none; a held write is sent again only as it is."
    );
    if !cx.v.release_refusals.is_empty() {
        let _ = writeln!(
            out,
            "A held row whose sealed delivery no longer matches cannot be released. An allow that includes it records nothing."
        );
        return;
    }
    let _ = writeln!(
        out,
        "  If you allow: each row above that can be sent once more is released for exactly one new attempt; the others are recorded and release nothing, and the answer says why."
    );
    let _ = writeln!(
        out,
        "  If you deny: none of them is sent again; a release you gave earlier is withdrawn."
    );
    let _ = writeln!(
        out,
        "  To answer all of them: critx-workflow authorize {round} --batch {HELD}@{sheet_ref} --allow   (or --deny)"
    );
}

fn render_held_reading(cx: &Context<'_>, out: &mut String, id: &str, held: &Held) {
    let answerable = cx.v.complete.is_ok();
    for line in held_lines(held, precondition(&cx.v.r, id), answerable) {
        let _ = writeln!(out, "    {line}");
    }
    if cx.kind(id) == "hosted.release"
        && let Some(table) = cx.v.hosted.get(id)
    {
        for line in hosted_lines(table, held, answerable) {
            let _ = writeln!(out, "    {line}");
        }
    }
}

fn render_incomplete(cx: &Context<'_>, out: &mut String, reason: &str) {
    let v = cx.v;
    let _ = writeln!(
        out,
        "Incomplete sheet: {reason}\nNo answers can be recorded on this sheet."
    );
    for (name, rows) in &v.groups {
        let shared = cx.head(out, name, rows);
        for id in rows {
            let Some(row) = v.sheet.rows.get(id) else {
                continue;
            };
            cx.row_with_status(
                out,
                id,
                row,
                &shared,
                Some("Cannot be answered on this incomplete sheet."),
            );
            if let Some(h) = v.r.held.get(id) {
                render_held_reading(cx, out, id, h);
                if v.r
                    .steps
                    .get(id)
                    .is_some_and(|step| step.released == Some(h.fence))
                {
                    let _ = writeln!(
                        out,
                        "    The journal holds an unused release for this attempt."
                    );
                }
            }
            if let Some(why) = v.release_refusals.get(id) {
                let _ = writeln!(out, "    {why}");
            }
        }
    }
}

fn render(cx: &Context<'_>) -> Result<String> {
    let v = cx.v;
    let m = &v.r.membership;
    let s = &v.sheet;
    let sheet_ref = sheet_ref(s, &v.r)?;
    let mut out = String::new();
    let place = if m.environment == "production" {
        "production (real destinations)"
    } else {
        "lab (test destinations)"
    };
    let _ = writeln!(out, "Release sheet {sheet_ref} for round {}", m.round);
    let _ = writeln!(out, "Product: {} {}, {place}", m.product, m.version);
    for line in v.r.lineage() {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(
        out,
        "Rests on: work {}, decision {} (sha256:{})",
        v.j.work, v.j.decision_id, v.j.decision.sha256
    );
    if let Err(reason) = &v.complete {
        let _ = writeln!(out, "Sheet checksum {}.", s.digest()?);
        render_incomplete(cx, &mut out, reason);
    } else {
        let _ = writeln!(
            out,
            "Sheet checksum {}. Every answer below names {sheet_ref}: the sheet number and a check code taken from this checksum and from what each held row below says about its destination. If anything on this sheet changes, they change, and an answer naming the old ones records nothing.",
            s.digest()?
        );
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "You are asked to allow or deny the changes below. Each one changes something outside this machine. Answering sends nothing by itself: the rows you allow then run without another question, each recorded and checked at its destination on its own. {STOP}"
        );
        let _ = writeln!(out, "What you can answer");
        for (name, rows) in v.groups.iter().filter(|(n, _)| n != HELD) {
            render_batch(cx, &mut out, &sheet_ref, name, rows);
        }
        if let Some(rows) = cx.group(HELD) {
            render_held(cx, &mut out, &sheet_ref, rows);
        }
        let _ = writeln!(out);
        if v.groups.iter().any(|(name, _)| name != HELD) {
            let _ = writeln!(
                out,
                "To answer every proposed row at once: critx-workflow authorize {} --batch {ALL}@{sheet_ref} --allow   (or --deny)",
                m.round
            );
        } else {
            let _ = writeln!(out, "No proposed writes to answer.");
        }
        let _ = writeln!(
            out,
            "To answer single rows: --effect STEP@{sheet_ref} once per row, in place of --batch."
        );
        let _ = writeln!(
            out,
            "Expiry: an answer covers its rows until a later answer replaces it, unless you add --expires TIME (UTC, for example 2026-12-31T18:00:00Z); after that time nothing it covers is handed over."
        );
        let _ = writeln!(
            out,
            "If something fails after you answered, nothing that depends on it goes out, and nothing that is found at its destination is sent again. A write whose arrival is not known comes back to you as a held row and is sent once more only if you allow that row; the one exception is the upload of a package version, which is sent again without asking, because the registry refuses a second arrival without change. Anything outside the listed fixes comes back to you on a new sheet."
        );
    }
    if !v.delivered.is_empty() {
        let shared = cx.head(
            &mut out,
            "Already delivered (not part of your answer)",
            &v.delivered.keys().cloned().collect(),
        );
        for (id, row) in &v.delivered {
            cx.row(&mut out, id, row, &shared);
        }
    }
    if !v.r.replaced.is_empty() {
        let _ = writeln!(
            out,
            "\nAttempts replaced by a correction (not part of your answer)"
        );
        for attempt in &v.r.replaced {
            let _ = writeln!(
                out,
                "  {}: attempt {}, round head {}, outcome {:?}.",
                attempt.step, attempt.claim.attempt, attempt.head, attempt.outcome
            );
        }
    }
    Ok(out)
}

fn sheet_value(cx: &Context<'_>) -> Result<Value> {
    let s = &cx.v.sheet;
    Ok(json!({
        "round": s.round,
        "number": s.number,
        "check": check_code(s, &cx.v.r)?,
        "sha256": s.digest()?,
        "work": cx.v.j.work,
        "decision": {"id": cx.v.j.decision_id, "record": cx.v.j.decision},
        "environment": cx.v.r.membership.environment,
        "complete": cx.v.complete.is_ok(),
        "provenance": cx.v.provenance,
        "basis": cx.v.basis,
        "groups": cx.v.groups.iter().map(|(n, rows)| json!({"name": n, "rows": rows})).collect::<Vec<_>>(),
        "rows": s.rows,
        "delivered": cx.v.delivered,
        "replaced": cx.v.r.replaced.iter().map(|a| json!({"step": a.step, "attempt": a.claim.attempt, "head": a.head, "outcome": a.outcome})).collect::<Vec<_>>(),
        "sealed_records": cx.v.sealed_rows,
        "release_refusals": cx.v.release_refusals,
    }))
}

/// A selected group or row and the sheet it names: `NAME@N-CODE`.
fn reference(text: &str, what: &str) -> Result<(String, u64, String)> {
    let usage =
        || format!("write {what}@SHEET-CODE as the sheet prints it, for example source@1-ebd2bde0");
    let (name, sheet) = text.rsplit_once('@').ok_or_else(usage)?;
    let (number, code) = sheet.split_once('-').ok_or_else(usage)?;
    let number = number
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(usage)?;
    if name.is_empty()
        || code.len() != 8
        || !code
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(usage().into());
    }
    Ok((name.to_owned(), number, code.to_owned()))
}

/// The sheet every reference of the answer names: one number and check code.
fn named_sheet(a: &AnswerRequest) -> Result<(u64, String)> {
    let refs: Vec<(String, u64, String)> = match (&a.batch, a.effects.as_slice()) {
        (Some(_), [_, ..]) => {
            return Err("select rows with --batch or with --effect, not both".into());
        }
        (None, []) => {
            return Err(
                "select what you answer with --batch NAME@SHEET-CODE or --effect STEP@SHEET-CODE"
                    .into(),
            );
        }
        (Some(b), []) => vec![reference(b, "NAME")?],
        (None, effects) => effects
            .iter()
            .map(|e| reference(e, "STEP"))
            .collect::<Result<_>>()?,
    };
    let mut sheets = refs.into_iter().map(|(_, n, c)| (n, c));
    let first = sheets.next().ok_or("select at least one row")?;
    if sheets.any(|s| s != first) {
        return Err("name the same sheet, number and check code, for every --effect".into());
    }
    Ok(first)
}

/// What an answer selects on the sheet: its rows, the clause name for listed fixes, notes for the
/// person, and whether it selects a held row.
struct Selected {
    rows: BTreeSet<String>,
    clause: String,
    notes: Vec<String>,
    held: bool,
}

/// The rows an answer selects, through the groups the sheet shows.
fn selection(a: &AnswerRequest, cx: &Context<'_>) -> Result<Selected> {
    let s = &cx.v.sheet;
    let mut notes = vec![];
    let limitation = |id: &str| {
        s.rows
            .get(id)
            .map(|row| row_limitation(cx.kind(id), row))
            .ok_or("missing sheet row")
    };
    let (rows, clause) = if let Some(b) = &a.batch {
        let (name, _, _) = reference(b, "NAME")?;
        let listed: BTreeSet<String> = if name == ALL {
            cx.v.groups
                .iter()
                .filter(|(n, _)| n != HELD)
                .flat_map(|(_, rows)| rows.iter().cloned())
                .collect()
        } else {
            cx.group(&name).cloned().ok_or_else(|| {
                format!(
                    "sheet {} shows no group {name}; its groups are {}, {ALL}",
                    s.number,
                    cx.v.groups
                        .iter()
                        .map(|(n, _)| n.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?
        };
        if name != HELD
            && let Some(members) = cx.v.r.membership.batches.get(&name)
        {
            for id in members.iter().filter(|id| cx.group_of(id) == Some(HELD)) {
                notes.push(format!(
                    "{id} is a write that may or may not have arrived; this batch does not cover it. Answer it under the held group."
                ));
            }
        }
        let mut rows = BTreeSet::new();
        for id in listed {
            if let Some(reason) = limitation(&id)? {
                notes.push(format!("{id} is not covered by this answer. {reason}"));
            } else {
                rows.insert(id);
            }
        }
        (rows, name)
    } else {
        let mut rows = BTreeSet::new();
        for e in &a.effects {
            let (id, _, _) = reference(e, "STEP")?;
            if cx.v.delivered.contains_key(&id) {
                return Err(format!(
                    "{id} was already delivered and is not part of an answer; nothing was recorded"
                )
                .into());
            }
            if cx.group_of(&id).is_none() {
                return Err(
                    format!("sheet {} shows no row {id}; nothing was recorded", s.number).into(),
                );
            }
            if let Some(reason) = limitation(&id)? {
                return Err(format!("{id} cannot be answered. {reason}").into());
            }
            rows.insert(id);
        }
        (rows, "rows".to_owned())
    };
    if rows.is_empty() {
        return Err("this selection covers no row that can be answered".into());
    }
    let held = rows.iter().any(|id| cx.group_of(id) == Some(HELD));
    Ok(Selected {
        rows,
        clause,
        notes,
        held,
    })
}

/// The journal and the decision binding one answer goes through.
pub(crate) struct Ports<'a, J, B> {
    pub journal: &'a J,
    pub binding: &'a B,
}

/// One answer on the current sheet.
#[derive(Clone, Copy)]
struct Answered<'a> {
    rows: &'a BTreeSet<String>,
    clause: &'a str,
    allow: bool,
    id: &'a str,
}

/// What the recorder needs that a test chooses: the time and the answer identifier.
pub(crate) struct Moment {
    pub now_ms: u64,
    pub id: Option<String>,
}

/// Show the current sheet of a round, or record the person's answer to it.
pub(crate) async fn run<J: RoundJournal, B: Binding>(
    ports: &Ports<'_, J, B>,
    a: &AnswerRequest,
    moment: Moment,
) -> Result<Value> {
    let v = seen(ports, &a.round).await?;
    let cx = Context {
        v: &v,
        now_ms: moment.now_ms,
        channel: a.channel.clone(),
    };
    let Some(allow) = a.allow else {
        return show(&cx, None);
    };
    if let Err(missing) = &v.complete {
        return Err(format!("Incomplete sheet; nothing was recorded: {missing}").into());
    }
    if v.r.closure.is_some() {
        return Err(format!(
            "round {} is closed; nothing was recorded and nothing can be answered on it",
            v.r.membership.round
        )
        .into());
    }
    let (number, code_named) = named_sheet(a)?;
    if number != v.sheet.number || code_named != check_code(&v.sheet, &v.r)? {
        return show(
            &cx,
            Some(&format!(
                "Sheet {number}-{code_named} is not the current list for round {}; nothing was recorded. This is the current sheet; answer it by its number and check code.",
                v.r.membership.round
            )),
        );
    }
    let picked = selection(a, &cx)?;
    if allow && let Some(reason) = picked.rows.iter().find_map(|id| v.release_refusals.get(id)) {
        return Err(format!("{reason} No release was granted; nothing was recorded.").into());
    }
    if picked.held && a.corrections.is_some() {
        return Err(
            "a held write has no allowed fixes, so --corrections cannot be given with a held row; nothing was recorded. Answer the held rows without --corrections."
                .into(),
        );
    }
    let id = match moment.id.clone() {
        Some(id) => id,
        None => fresh_id()?,
    };
    let answered = Answered {
        rows: &picked.rows,
        clause: &picked.clause,
        allow,
        id: &id,
    };
    let text = record(a, &cx, answered, moment.now_ms)?;
    let bindings = frozen_input(ports.journal, &v.r, &v.r.membership.bindings).await?;
    ports
        .binding
        .check(&v.r, &v.j, &id, text.as_bytes(), &bindings)
        .map_err(|e| {
            format!("the judged release does not support this answer, so nothing was recorded: {e}")
        })?;
    let digest = Digest::from_bytes(text.as_bytes());
    let appended = ports
        .journal
        .append(&a.round, &v.r.head, v.sheet.clone(), text.clone(), |locked| {
            ports.binding.guard(locked, &v, (allow && picked.held).then_some(&picked.rows))
                .map_err(|why| Refusal::new(Code::InvalidInput, format!("The judged release does not support this answer; nothing was recorded. {why}")))
        })
        .await;
    let mut notes = picked.notes;
    let after = match appended {
        Ok(after) => after,
        Err(e) if e.code == Code::StaleHead => {
            return stale(ports, a, moment.now_ms, &e.message).await;
        }
        Err(e)
            if matches!(
                e.code,
                Code::RoundClosed | Code::InvalidInput | Code::RoundMissing
            ) =>
        {
            return Err(format!("{}: {}", code(e.code), e.message).into());
        }
        Err(e) => {
            // The append did not return a result that settles it: look the exact text up.
            let found = ports.journal.lookup(&a.round, &id, &digest).await;
            return lost(ports, a, (&cx, answered), &digest, &e, found).await;
        }
    };
    if let Err(e) = ports.binding.retain(&v.j, &id, text.as_bytes()) {
        notes.push(format!(
            "The journal holds your answer; its copy beside the work's records was not written ({e})."
        ));
    }
    let sequence = after.answer_sequence;
    outcome(&cx, &after, answered, &digest, sequence, &notes)
}

fn code(c: Code) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{c:?}"))
}

fn show(cx: &Context<'_>, before: Option<&str>) -> Result<Value> {
    let mut text = before.map_or_else(String::new, |b| format!("{b}\n\n"));
    text.push_str(&render(cx)?);
    let mut v = json!({"recorded":false,"sheet":sheet_value(cx)?,"text":text});
    if before.is_some()
        && let Some(o) = v.as_object_mut()
    {
        o.insert("stale".into(), json!(true));
        o.insert("exit".into(), json!(2));
    }
    Ok(v)
}

/// The sheet changed between showing and answering: nothing was recorded; show the new one.
async fn stale<J: RoundJournal, B: Binding>(
    p: &Ports<'_, J, B>,
    a: &AnswerRequest,
    now_ms: u64,
    why: &str,
) -> Result<Value> {
    let v = seen(p, &a.round).await?;
    let cx = Context {
        v: &v,
        now_ms,
        channel: a.channel.clone(),
    };
    show(
        &cx,
        Some(&format!(
            "Nothing was recorded: {why}. This is the current sheet; answer it by its number and check code."
        )),
    )
}

/// The append did not return. Say only what the lookup establishes; never resend the record.
async fn lost<J: RoundJournal, B: Binding>(
    p: &Ports<'_, J, B>,
    a: &AnswerRequest,
    (cx, answered): (&Context<'_>, Answered<'_>),
    digest: &Digest,
    failure: &JournalError,
    found: Result<AnswerLookup, JournalError>,
) -> Result<Value> {
    let id = answered.id;
    match found {
        Ok(AnswerLookup {
            by_digest: Some(sequence),
            ..
        }) => {
            // What the recorded answer did is read at its own entry, as for a normal reply: a
            // later entry (a claim that used a release) does not change what the answer did.
            let note = format!(
                "The reply to your answer was lost; the journal holds its exact text as entry {sequence}, so it was not sent again."
            );
            match p.journal.capture_at(&a.round, sequence).await {
                Ok(at) => outcome(cx, &at, answered, digest, sequence, &[note]),
                Err(e) => {
                    let text = format!(
                        "Recorded: your answer is entry {sequence} of round {} (identifier {id}). {note} What it did row by row cannot be read at that entry here ({}); run critx-workflow authorize {} to see each row now.\n{STOP}\n",
                        a.round, e.message, a.round
                    );
                    Ok(json!({"recorded":true,"sequence":sequence,"id":id,"record_sha256":digest,"rows":null,"text":text}))
                }
            }
        }
        Ok(AnswerLookup {
            by_identifier: Some(sequence),
            by_digest: None,
        }) => {
            let text = format!(
                "Your answer was not recorded: the identifier {id} already names a different answer (entry {sequence}). Answer again; a new identifier is used."
            );
            Ok(json!({"recorded":false,"collision":sequence,"id":id,"exit":2,"text":text}))
        }
        Ok(_) => {
            let why = format!(
                "the journal did not take your answer ({}) and holds no record of it",
                failure.message
            );
            stale(p, a, cx.now_ms, &why).await
        }
        Err(e) => Err(format!(
            "Whether your answer was recorded cannot be told now: the answer's append did not return ({}) and looking it up failed ({}: {}). Do not answer again until the round's history can be read; then run critx-workflow authorize {} to see the current sheet.",
            failure.message,
            code(e.code),
            e.message,
            a.round
        )
        .into()),
    }
}

/// The correction terms the answer opts into: none, or the clause the sheet shows for its rows.
fn terms(a: &AnswerRequest, cx: &Context<'_>, ans: Answered<'_>) -> Result<Value> {
    match a.corrections.as_deref() {
        None => Ok(json!("none")),
        Some("listed") => {
            let fixes = cx.corrections(ans.rows);
            if fixes.is_empty() {
                return Err(
                    "the rows you selected list no allowed fixes, so --corrections listed has nothing to opt into; nothing was recorded. Answer without --corrections listed."
                        .into(),
                );
            }
            let mut matches = vec![];
            for (step, change) in fixes {
                let row =
                    cx.v.sheet
                        .rows
                        .get(&step)
                        .ok_or("selected row missing from the sheet")?;
                matches.push((
                    change,
                    step.clone(),
                    cx.v.r.membership.version.clone(),
                    cx.destination(&step).unwrap_or(&step).to_owned(),
                    row.target.audience.clone(),
                ));
            }
            matches.sort();
            Ok(
                json!({"clause":ans.clause,"matches":matches.iter().map(|(change,step,version,destination,audience)|json!({"change":change,"step":step,"version":version,"destination":destination,"audience":audience})).collect::<Vec<_>>()}),
            )
        }
        Some(other) => Err(format!(
            "--corrections takes only `listed`, not {other}; nothing was recorded"
        )
        .into()),
    }
}

/// The exact text of the answer, written by the foundation's encoder.
fn record(a: &AnswerRequest, cx: &Context<'_>, ans: Answered<'_>, now_ms: u64) -> Result<String> {
    let membership = &cx.v.r.membership;
    let sheet = &cx.v.sheet;
    let mut authorities = BTreeSet::new();
    let mut members = vec![];
    for step in ans.rows {
        let row = sheet
            .rows
            .get(step)
            .ok_or("selected row missing from the sheet")?;
        authorities.insert(row.target.authority.clone());
        members.push(json!({"step":step,"entries":row.entries}));
    }
    let mut named = authorities.iter();
    let (Some(authority), None) = (named.next(), named.next()) else {
        return Err(format!(
            "the selected rows need the answers of different authorities ({}); answer the rows of each separately",
            authorities.into_iter().collect::<Vec<_>>().join(", ")
        )
        .into());
    };
    let description = &membership.description;
    let mut value = json!({
        "format": protocol::ReleaseAuthorizationV2::FORMAT,
        "work_id": cx.v.j.work,
        "id": ans.id,
        "revision": 1,
        "round": membership.round,
        "description": RecordRef {
            key: description.key.clone(),
            byte_len: description.byte_len,
            sha256: description.sha256.clone(),
            format: ReleaseDescription::FORMAT.into(),
        },
        "environment": {"kind": membership.environment, "binding": membership.bindings},
        "sheet": {"number": sheet.number, "sha256": sheet.digest()?.as_str().trim_start_matches("sha256:")},
        "members": members,
        "corrections": terms(a, cx, ans)?,
        "authority": authority,
        "answered_at": utc_ms(now_ms),
        "answer": if ans.allow { "allow" } else { "deny" },
        "decision": cx.v.j.decision,
        "candidate": cx.v.j.candidate,
        "argument": cx.v.j.argument,
    });
    let fields = value.as_object_mut().ok_or("record")?;
    if let Some(train) = &cx.v.j.train {
        fields.insert("train".into(), json!(train));
    }
    given_fields(a, fields, now_ms)?;
    let typed = protocol::decode(
        protocol::ReleaseAuthorizationV2::FORMAT,
        &canonical_json_bytes(&value)?,
        &critx_wire::Limits::default(),
    )?;
    Ok(String::from_utf8(protocol::encode(&typed)?)?)
}

/// What an answer did to one held row: released one new attempt, or why not.
fn held_result(after: &RoundCapture, step: &str, shown: &Held, allow: bool) -> (bool, String) {
    if !allow {
        return (
            false,
            "you denied it; a release you gave it earlier is withdrawn".into(),
        );
    }
    if after.steps.get(step).and_then(|s| s.released) == Some(shown.fence) {
        return (true, String::new());
    }
    let why = after.held.get(step).map_or_else(
        || "the journal no longer holds this write as it did".to_owned(),
        |h| {
            if h.budget_used {
                format!(
                    "all {} attempts of this write are used, so no attempt is left to release",
                    critx_state::release::ATTEMPTS
                )
            } else if h.releasable {
                "the journal did not release it".to_owned()
            } else {
                held_lines(h, precondition(after, step), true)
                    .get(1)
                    .cloned()
                    .unwrap_or_default()
            }
        },
    );
    (false, why)
}

/// What the recorded answer did, row by row, from the round as it stood right after the
/// answer's own entry.
fn outcome(
    cx: &Context<'_>,
    after: &RoundCapture,
    ans: Answered<'_>,
    digest: &Digest,
    sequence: u64,
    notes: &[String],
) -> Result<Value> {
    let Answered {
        rows, allow, id, ..
    } = ans;
    let sheet = &cx.v.sheet;
    let m = &after.membership;
    let mut text = format!(
        "Recorded: your {} for {} row{} of sheet {} in round {} (journal entry {sequence}, identifier {id}). Nothing was sent by answering.\n",
        if allow { "allow" } else { "denial" },
        rows.len(),
        if rows.len() == 1 { "" } else { "s" },
        sheet_ref(sheet, &cx.v.r)?,
        m.round
    );
    let mut released = vec![];
    let mut not_released = vec![];
    let mut held = vec![];
    let mut covered = vec![];
    // The journal refuses a sheet that does not show as held a write it holds, so every selected
    // row was shown as the journal held it when the answer was recorded.
    for step in rows {
        let row = sheet
            .rows
            .get(step)
            .ok_or("selected row missing from the sheet")?;
        if let Some(shown) = &row.held {
            let (yes, why) = held_result(after, step, shown, allow);
            if yes {
                let _ = writeln!(
                    text,
                    "  {step}: one new attempt is released, of the same write. Nothing else is allowed by this."
                );
                released.push(step.clone());
            } else {
                let _ = writeln!(text, "  {step}: recorded; releases nothing, because {why}");
                not_released.push(json!({"step":step,"reason":why}));
            }
            held.push(json!({"step":step,"released":yes,"reason":why}));
            continue;
        }
        covered.push(step.clone());
        if !allow {
            let _ = writeln!(
                text,
                "  {step}: denied. It is not handed over from now on; anything already handed over may still arrive."
            );
            continue;
        }
        let until = after
            .answers
            .get(step)
            .and_then(|c| c.expires_ms)
            .map_or_else(String::new, |t| format!(" until {}", utc_ms(t)));
        let _ = writeln!(
            text,
            "  {step}: allowed{until}. It is sent when its turn comes, without another question."
        );
    }
    for n in notes {
        let _ = writeln!(text, "  {n}");
    }
    let _ = writeln!(text, "{}", given(&cx.channel));
    let _ = writeln!(text, "{STOP}");
    Ok(json!({
        "recorded": true,
        "round": m.round,
        "sheet": {"number": sheet.number, "check": check_code(sheet, &cx.v.r)?, "sha256": sheet.digest()?},
        "sequence": sequence,
        "id": id,
        "record_sha256": digest,
        "answer": if allow { "allow" } else { "deny" },
        "covers": covered,
        "held": held,
        "released": released,
        "not_released": not_released,
        "notes": notes,
        "text": text,
    }))
}

/// A host's way to dispatch the admitted critic for a work with its live attachments.
pub type CriticDispatch = Box<dyn Fn(&RepositoryRoot, &str) -> Result<()> + Send + Sync>;

/// The round's recorder and critic attachment, bound to one work and the exact plan revision the
/// round was prepared from. Start, resume and rebind ask it for the critic's verdict through
/// `Authority::critic`: the admitted critic's approving verdict on exactly that revision is
/// attached, or the critic is dispatched first when the host supplied a dispatcher. Its `check`
/// can only withhold a journaled allowance.
pub struct RoundAuthority {
    root: RepositoryRoot,
    work: String,
    plan: RecordRef,
    journal: Option<critx_state::store::FileStore>,
    dispatch: Option<CriticDispatch>,
}
impl std::fmt::Debug for RoundAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoundAuthority")
            .field("work", &self.work)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}
/// Where a round's authority attachment reads: the work and its exact prepared plan revision,
/// and the admitted critic's journal. The round's frozen pins come from the round's host.
#[derive(Debug)]
pub struct AuthoritySource {
    pub root: RepositoryRoot,
    pub work: String,
    pub plan: RecordRef,
    pub journal: Option<critx_state::store::FileStore>,
}
impl RoundAuthority {
    #[must_use]
    pub fn new(source: AuthoritySource, dispatch: Option<CriticDispatch>) -> Self {
        Self {
            root: source.root,
            work: source.work,
            plan: source.plan,
            journal: source.journal,
            dispatch,
        }
    }
    fn approval(&self) -> Result<Option<RecordRef>> {
        super::super::critic::exact_approval(
            &self.root,
            &self.work,
            self.journal.as_ref(),
            Some(&self.plan),
        )
        .map(|(_, v)| v)
    }
    /// Withhold unless the answer is for this round and names the work's current fulfilled
    /// decision on the prepared revision, whose source revisions are the round's pins (`pins`,
    /// the exact frozen bytes the round's host read).
    fn bound(
        &self,
        round: &RoundCapture,
        coverage: &critx_state::release::Coverage,
        pins: &[u8],
    ) -> Result<()> {
        if coverage.round != round.membership.round || coverage.head != round.head {
            return Err("the answer is for another round or revision".into());
        }
        let w = Store::open(&self.root, &self.work, false)?;
        let (key, _) = w.latest_plan()?;
        if w.saved(&key, protocol::Plan::FORMAT)? != self.plan {
            return Err("the work's plan is no longer the prepared revision".into());
        }
        let (decision, d) =
            super::fulfilled(&w, &key)?.ok_or("the work has no fulfilled decision")?;
        if decision.sha256.to_artifact_digest() != coverage.decision {
            return Err("the answer names another decision than the work's fulfilled one".into());
        }
        let pins: BTreeMap<String, String> = serde_json::from_slice(pins)?;
        if d.observed_commits.unwrap_or_default() != pins {
            return Err("the decision's source revisions differ from the round's pins".into());
        }
        Ok(())
    }
    /// The plan this attachment is bound to, while it is the work's current plan, with its
    /// bodies.
    fn plan_bodies(&self) -> Result<(protocol::Plan, super::super::store::Bodies)> {
        use super::super::plan;
        let w = Store::open(&self.root, &self.work, false)?;
        let (key, p) = w.latest_plan()?;
        if w.saved(&key, protocol::Plan::FORMAT)? != self.plan {
            return Err("the work's plan is no longer the prepared revision".into());
        }
        let base = plan::baseline(&w, &key)?;
        Ok((p, base))
    }
}
impl crate::native::release::train_host::Authority for RoundAuthority {
    /// The prepared artifact's exact bytes are given: a `critx.release-prepared/1` record of this
    /// round's revision that names the plan revision it was prepared from. The approval attached
    /// is the admitted critic's on exactly that revision, which must be the one this attachment
    /// is bound to.
    fn critic(
        &self,
        round: &RoundCapture,
        prepared: &Bytes,
        body: &[u8],
    ) -> Result<Bytes, crate::native::release::train_host::PreparationError> {
        use crate::native::release::{resolver::PreparedRecord, train_host::PreparationError};
        if Bytes::of(prepared.key.clone(), body) != *prepared {
            return Err(PreparationError::Unavailable);
        }
        // What was prepared, for which round and revision, from which plan revision.
        match PreparedRecord::read(body) {
            Ok(p)
                if p.round == round.membership.round
                    && p.head == round.head
                    && p.plan.as_ref() == Some(&self.plan) => {}
            _ => return Err(PreparationError::Correction),
        }
        let found = match self.approval() {
            Ok(None) if self.journal.is_some() => match &self.dispatch {
                Some(dispatch) => dispatch(&self.root, &self.work).and_then(|()| self.approval()),
                None => Ok(None),
            },
            other => other,
        };
        match found {
            Ok(Some(v)) => Ok(Bytes {
                key: v.key,
                byte_len: v.byte_len,
                sha256: v.sha256,
            }),
            // Nothing to attach yet, or no admitted critic here: restore it and resume.
            Ok(None) => Err(PreparationError::Unavailable),
            Err(e) if e.to_string() == "no admitted critic journal attached" => {
                Err(PreparationError::Unavailable)
            }
            // A verdict that does not approve this revision, or a plan that changed: only a
            // reviewed new revision helps.
            Err(_) => Err(PreparationError::Correction),
        }
    }
    fn check(
        &self,
        round: &RoundCapture,
        coverage: &critx_state::release::Coverage,
        pins: &[u8],
    ) -> Result<(), String> {
        self.bound(round, coverage, pins).map_err(|e| e.to_string())
    }
    /// The key under which the bound plan binds exactly these description bytes.
    fn description_key(&self, description: &[u8]) -> Result<Option<critx_wire::Key>, String> {
        let (p, base) = self.plan_bodies().map_err(|e| e.to_string())?;
        match super::super::train::bound_description(&p, &base).map_err(|e| e.to_string())? {
            Some((subject, _)) if Bytes::of(subject.key.clone(), description) == *subject => {
                Ok(Some(subject.key.clone()))
            }
            Some((subject, _)) => Err(format!(
                "the prepared plan binds another release description at {}",
                subject.key
            )),
            None => Err("the prepared plan binds no release description".into()),
        }
    }
}

/// The exact revision of the work's current plan, as the round's authority and resolver bind it.
/// # Errors
/// The work or its plan cannot be read.
pub(crate) fn current_plan(root: &RepositoryRoot, work: &str) -> Result<RecordRef> {
    saved_plan(&Store::open(root, work, false)?)
}

/// The format of a reviewed correction's change record, as `train rebind --change` takes it.
pub const CORRECTION_FORMAT: &str = "critx.release-correction/1";

/// A correction is reviewed when its change record names the fulfilled decision on the work's
/// current promoted plan and the successor pins are exactly that decision's source revisions:
/// the reviewed change was planned, judged and decided like the original.
/// # Errors
/// Names what differs.
pub(crate) fn reviewed_correction(
    root: &RepositoryRoot,
    work: &str,
    r: &RoundCapture,
    pins: &[u8],
    change: &[u8],
) -> Result<(), Refusal> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Change {
        format: String,
        work: String,
        decision: RecordRef,
    }
    let c: Change = serde_json::from_slice(change)
        .map_err(|_parse| Refusal::unreviewed("the change is not a valid correction record"))?;
    if c.format != CORRECTION_FORMAT || c.work != work {
        return Err(Refusal::unreviewed(&format!(
            "supply a {CORRECTION_FORMAT} record of work {work}"
        )));
    }
    let unavailable =
        |_private| Refusal::unreviewed("the work's current reviewed decision could not be read");
    let w = Store::open(root, work, false).map_err(|why| {
        if why.is::<WorkBusy>() {
            Refusal::new(Code::WorkBusy, why.to_string())
        } else {
            unavailable(why)
        }
    })?;
    let (key, _) = w.latest_plan().map_err(unavailable)?;
    let (decision, d) = super::fulfilled(&w, &key).map_err(unavailable)?.ok_or_else(|| {
        Refusal::unreviewed("the work's current plan has no fulfilled decision; decide the corrected plan first")
    })?;
    if decision != c.decision {
        return Err(Refusal::unreviewed(
            "the change names another decision than the work's fulfilled one",
        ));
    }
    let pins: BTreeMap<String, String> = serde_json::from_slice(pins)
        .map_err(|_parse| Refusal::unreviewed("the successor pins are not valid"))?;
    if d.observed_commits.unwrap_or_default() != pins {
        return Err(Refusal::unreviewed(
            "the successor pins are not the decided revisions",
        ));
    }
    let judged = projection::delivery(
        &w,
        &Basis::Correction {
            work: c.work,
            decision,
        },
        &r.membership.description,
    )
    .map_err(|why| {
        if let Some(unbound) = why.downcast_ref::<projection::UnboundDescription>() {
            return Refusal::unreviewed(&unbound.to_string());
        }
        Refusal::new(Code::RebindRefused, unavailable_comparison(r, why.as_ref()))
    })?;
    let desc = judged
        .description
        .as_ref()
        .and_then(|(_, bytes)| ReleaseDescription::read(bytes).ok())
        .ok_or_else(|| Refusal::unreviewed("the proposed release description could not be read"))?;
    compare_delivered(r, &desc, &judged, |matched| {
        for b in matched {
            crate::lifecycle::store::retained_member(w.root, &w.work, b)
                .map_err(|why| unavailable_comparison(r, why.as_ref()))?;
        }
        Ok(())
    })
    .map_err(|reason| Refusal::new(Code::RebindRefused, reason.to_string()))
}

/// The terminal and conversation channels: open the enrolled round, then show or record.
pub(super) fn terminal(root: &RepositoryRoot, a: &AnswerRequest) -> Result<Value> {
    let (state, database) = a.enrollment.clone().ok_or(
        "select the release enrollment with --state-dir and --database-url-file, or CRITX_RELEASE_STATE_DIR and CRITX_RELEASE_DATABASE_URL_FILE",
    )?;
    let operator = environment::Operator::enrolled(&state).ok();
    let binding = WorkBinding {
        root,
        work: a.work.as_deref(),
        operator,
    };
    let now_ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let options = OperatorOptions {
            root: state.clone(),
            credential_file: database,
        };
        let host = ReleaseHost::open_recorder(&options)
            .await
            .map_err(|e| format!("{e}; {}", ReleaseHost::restore_hint(&options)))?;
        let ports = Ports {
            journal: &host,
            binding: &binding,
        };
        Box::pin(run(&ports, a, Moment { now_ms, id: None })).await
    })
}

#[cfg(test)]
pub(crate) mod release_fixture;
#[cfg(test)]
mod tests;
