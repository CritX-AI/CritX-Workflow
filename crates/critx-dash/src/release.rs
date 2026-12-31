//! One release round as a single journal capture shows it, in words for a person who was not at
//! the keyboard. Reading a capture changes nothing and grants nothing. Covers the DD-13 view.
//!
//! The view says what the capture holds and promises nothing beyond it. It shows the journal's
//! typed reasons in its own words, a statement the operator declared in the round's bindings, and
//! text a kind declares; it never shows a message a provider supplied, and an identifier only in a
//! fixed bounded form, checked again here as a second line.
use critx_state::release::{
    Category, Claim, Closure, Coverage, HandOver, Held, Member, Observation, Operation, Outcome,
    Reading, Reason, Replaced, RoundCapture, STATEMENT_BYTES, StepCapture,
};
use critx_wire::Digest;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Claims of one write in one round, including attempts that sent nothing.
pub const ATTEMPTS: u32 = critx_state::release::ATTEMPTS;

/// The view's words for each reason category of the journal.
const fn category_words(c: Category) -> &'static str {
    match c {
        Category::PreparationRefused => {
            "The host refused the preparation: review a correction and rebind with new pins."
        }
        Category::PreconditionNotShown => {
            "Before the send the destination did not show the state this write was conditioned on, so nothing was sent."
        }
        Category::Unreconciled => "The host has not confirmed the full result of this request.",
        Category::DispatchChecksFailed => {
            "The checks at the hand-over no longer passed, so nothing was sent."
        }
        Category::LeaseOrAnswerEnded => {
            "The lease ended, or the owner's answer stopped covering this step, before the send; nothing was sent."
        }
        Category::RefusedBeforeAdmission => "The provider refused the request before taking it.",
        Category::OwnerNotBound => {
            "Before the send the bound owner was found not to own this package or coordinate, so nothing was sent."
        }
        Category::ProviderNotAtRegistry => {
            "Before the send a package this one depends on was not at the registry yet, so nothing was sent."
        }
        Category::PreparationFailed => {
            "Preparing what this step sends or reads failed on this machine."
        }
        Category::Unavailable => "Something this step needs was not available.",
    }
}
/// What the view says where a reason references retained private text.
pub const MESSAGE_KEPT: &str =
    "The provider's message is kept in private evidence; it is not shown here.";
/// What the view says where an identifier is recorded in a form it does not show.
pub const IDENTIFIER_KEPT: &str = "An identifier is recorded, not shown here.";

/// What the execution ledger shows for one frozen check of the round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    Completed,
    Failed,
    /// No attempt was admitted.
    NotRun,
    /// Running, uncertain, cancelled or skipped.
    Unsettled,
}
/// One frozen check of the round on its target, with what ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckResult {
    pub target: String,
    pub outcome: CheckOutcome,
}

/// What one member of the round shows in this capture. Failed, refused, missing, not run and held
/// are distinct states, never folded into one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    /// No claim yet, and nothing it needs is unsettled.
    NotStarted,
    /// No claim yet, because a step it needs is not done.
    Waiting,
    /// A claim without an observation: its request may be on its way.
    Claimed,
    /// The attempt did not start; nothing was sent.
    NotRun,
    /// The provider refused before taking the request, with a wait.
    NotApplied,
    /// A write that was sent and may or may not have arrived; for a read, no result yet.
    Held,
    /// An upload whose earlier request may still arrive, free for a new attempt.
    Returned,
    Applied,
    Correspondence,
    /// The journal's `read`: a step without a destination whose result was read.
    Read,
    Failed,
    Refused,
    Missing,
}
impl StepState {
    /// The label a screen shows for this state.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotStarted => "Not started",
            Self::Waiting => "Waiting",
            Self::Claimed => "Claimed",
            Self::NotRun => "Not run",
            Self::NotApplied => "Not applied",
            Self::Held => "Held",
            Self::Returned => "Returned",
            Self::Applied => "Applied",
            Self::Correspondence => "Found in place",
            Self::Read => "Done",
            Self::Failed => "Failed",
            Self::Refused => "Refused",
            Self::Missing => "Missing",
        }
    }
    const fn done(self) -> bool {
        matches!(self, Self::Applied | Self::Correspondence | Self::Read)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundState {
    Open,
    /// The declared probes read the destinations and every obligation was met.
    Verified,
    /// Closed without verification; the destinations are released.
    Retired,
    /// The attached history holds no such round. Nothing about it is known.
    Missing,
}

/// Who can take the next action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    /// The release owner, through the release sheet.
    Owner,
    /// The person who runs the release commands.
    Operator,
    /// The round's own worker, without a further answer.
    Round,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Next {
    pub who: Who,
    pub words: String,
}

/// What can still happen to a held write in this round, and if nothing, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Release {
    /// The round is retired or verified: nothing more is attempted.
    Closed,
    /// The write has used all its attempts in this round.
    AttemptsUsed,
    /// The journal holds the owner's release of one new attempt, not yet used.
    Released,
    /// The latest reading, in the journal's order, shows the state before the write.
    CanAllow,
    /// The reading permits a retry, but the live decision cannot cover the sealed write.
    DecisionMismatch,
    /// The release sheet cannot take an answer.
    SheetUnavailable,
    /// The destination shows something other than the state before the write.
    OtherContent,
    /// The latest reading failed, or no reading succeeded since the send.
    NotReadable,
}

/// What a reading at the destination showed, relative to the write's frozen precondition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shows {
    /// The state the write was conditioned on: the expected old content, or nothing.
    StateBefore,
    /// The content this write puts there.
    Intended,
    /// Content other than either.
    Other,
    /// Nothing at the coordinate, where the write expected old content.
    Nothing,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadingView {
    pub shows: Shows,
    pub digest: Option<String>,
    pub at: String,
    pub evidence: String,
    pub words: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeldView {
    /// The claim whose send may have arrived.
    pub fence: u64,
    pub last_read: Option<ReadingView>,
    pub unreadable_at: Option<String>,
    /// The journal's flag: the latest reading, in the journal's order, failed.
    pub latest_read_failed: bool,
    /// When the provider acknowledged the held claim's request, if it did.
    pub acknowledged_at: Option<String>,
    pub release: Release,
    pub attempts: u32,
    pub second_send: String,
    /// In order: arrival, what the destination showed, what can still happen, what a second
    /// send can cause, attempts, and the owner's answer to the row.
    pub words: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimView {
    pub attempt: u32,
    pub fence: u64,
    pub claimed_at: String,
    pub lease_until: String,
}

/// An identifier recorded with an observation, shown only in its bounded form.
#[derive(Debug, Clone, Serialize)]
pub struct Identifier {
    pub shown: Option<String>,
    /// Something is recorded; `shown` is empty when it is not in the bounded form.
    pub recorded: bool,
}

/// One attempt whose request was handed to an adapter, as the step keeps it.
#[derive(Debug, Clone, Serialize)]
pub struct HandOverView {
    pub attempt: u32,
    pub at: String,
    pub acknowledged_at: Option<String>,
    pub identifier: Identifier,
    /// The destination refused the request before admission: it did not arrive.
    pub refused: bool,
    pub words: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Receipt {
    pub state: Option<String>,
    pub identifier: Identifier,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Destination {
    pub service: String,
    pub coordinate: String,
    pub audience: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnswerView {
    pub allow: bool,
    pub sheet: u64,
    pub expires: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Blocker {
    pub step: String,
    pub state: StepState,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepView {
    pub id: String,
    pub kind: String,
    pub needs: Vec<String>,
    pub destination: Option<Destination>,
    pub state: StepState,
    pub label: &'static str,
    /// What this capture shows for the step, in plain words.
    pub words: String,
    /// The host's own reason for the outcome, in plain words.
    pub reason: Option<String>,
    /// The observation holds a message that is not one of the host's reasons; it is not shown.
    pub message_kept: bool,
    pub next: Option<Next>,
    pub attempts: u32,
    pub claim: Option<ClaimView>,
    pub receipt: Option<Receipt>,
    /// Membership in the delivered section of the owner sheet, when attached.
    pub delivered: bool,
    pub wait_until: Option<String>,
    pub held: Option<HeldView>,
    /// Every attempt of this write whose request was handed over, oldest first.
    pub handed_over: Vec<HandOverView>,
    pub waiting_for: Vec<Blocker>,
    /// For a write whose earlier request may still arrive: what a late arrival does.
    pub may_still_arrive: Option<String>,
    /// For a result kept across a correction: the revision whose attempt it cites.
    pub carried_from: Option<String>,
    pub answer: Option<AnswerView>,
    /// Full sheet detail when the host can read the bound decision and files.
    pub delivery: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchView {
    pub name: String,
    pub steps: Vec<String>,
    pub pending: bool,
    /// What the batch is waiting for, or that it is done.
    pub words: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostedAttempt {
    pub step: String,
    pub attempt: u32,
    pub fence: u64,
    pub state: StepState,
    /// The provider's identifier of the run, in its bounded form.
    pub job: Identifier,
    pub coordinate: String,
    pub words: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Deviation {
    pub step: Option<String>,
    pub state: StepState,
    pub reason: Option<String>,
    pub words: String,
}

/// An attempt a correction replaced, as the capture keeps it.
#[derive(Debug, Clone, Serialize)]
pub struct ReplacedView {
    pub step: String,
    pub attempt: u32,
    pub state: StepState,
    /// The revision the attempt belonged to.
    pub revision: String,
    pub reason: Option<String>,
    pub at: Option<String>,
    pub words: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Correction {
    /// The revision this one replaced.
    pub replaces: String,
    pub change: String,
    pub head: String,
    pub words: String,
    /// The attempts the corrections of this round replaced, oldest first.
    pub replaced: Vec<ReplacedView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TargetChecks {
    pub target: String,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub not_run: usize,
    pub unsettled: usize,
}

/// The round's checks as a separate capture of the execution ledger, with its own identity.
#[derive(Debug, Clone, Serialize)]
pub struct Checks {
    /// The execution ledger's sequence of this capture; not the round's journal sequence.
    pub sequence: u64,
    pub captured_at: String,
    /// Which capture these are, in one sentence.
    pub as_of: String,
    pub total: usize,
    pub targets: Vec<TargetChecks>,
    pub words: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    /// Counts only; the names are in `done_steps`.
    pub done: Vec<String>,
    pub done_steps: Vec<String>,
    pub held: Vec<String>,
    pub next: Vec<Next>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseView {
    pub round: String,
    pub product: String,
    pub version: String,
    pub environment: String,
    /// The journal sequence this view was captured at.
    pub sequence: u64,
    /// When the round's journal was captured, by the reader's clock, when the reader knows it.
    pub captured_at: Option<String>,
    pub head: String,
    pub state: RoundState,
    pub status: String,
    pub preparation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lineage: Vec<String>,
    pub correction: Option<Correction>,
    pub steps: Vec<StepView>,
    pub counts: BTreeMap<StepState, usize>,
    pub batches: Vec<BatchView>,
    pub hosted: Vec<HostedAttempt>,
    /// Why the selected round's bound delivery details could not be attached.
    pub delivery_unavailable: Option<String>,
    pub deviations: Vec<Deviation>,
    /// Retired: each write whose earlier request may still arrive, with what that arrival does.
    pub may_still_arrive: BTreeMap<String, String>,
    pub destinations_released: bool,
    /// A separate capture; the summary never counts across it and the round's capture.
    pub checks: Option<Checks>,
    pub summary: Summary,
}

impl ReleaseView {
    /// Use the owner's delivered rows and ordinary groups, including `other`.
    pub fn with_sheet_partition<'a>(
        &mut self,
        delivered: impl Fn(&str) -> bool,
        groups: impl IntoIterator<Item = (&'a str, &'a BTreeSet<String>)>,
    ) {
        self.batches = groups
            .into_iter()
            .map(|(name, ids)| {
                let steps = self
                    .steps
                    .iter()
                    .filter(|s| ids.contains(&s.id))
                    .collect::<Vec<_>>();
                batch(name, &steps, self.state != RoundState::Open)
            })
            .collect();
        for step in &mut self.steps {
            step.delivered = delivered(&step.id);
            if let Some(next) = &mut step.next
                && next.who == Who::Owner
                && step.state == StepState::NotStarted
                && let Some(b) = self.batches.iter().find(|b| b.steps.contains(&step.id))
            {
                next.words = format!("The owner answers batch {} on the release sheet.", b.name);
            }
        }
        self.summary = summary(self);
    }

    /// The attached sheet does not take answers; keep journal readings and other actions visible.
    pub fn withhold_answers(&mut self, reason: &str) {
        if self.state != RoundState::Open {
            return;
        }
        for step in &mut self.steps {
            if step.next.as_ref().is_some_and(|n| n.who == Who::Owner) {
                step.next = None;
            }
            if let Some(h) = &mut step.held
                && h.release == Release::CanAllow
            {
                h.release = Release::SheetUnavailable;
                if let Some(action) = h.words.get_mut(2) {
                    reason.clone_into(action);
                }
            }
        }
        for b in &mut self.batches {
            b.pending = false;
            reason.clone_into(&mut b.words);
        }
        self.summary = summary(self);
        self.summary.next.insert(
            0,
            Next {
                who: Who::Operator,
                words: reason.into(),
            },
        );
    }

    /// The round claims none of the `proposed` writes: where the round would attempt one, say why
    /// it does not. A claimed write still says what its reading does.
    pub fn withhold_attempts(&mut self, proposed: impl Fn(&str) -> bool, reason: &str) {
        if self.state != RoundState::Open {
            return;
        }
        self.status = format!("Open: proposed writes cannot be attempted. {reason}");
        for step in &mut self.steps {
            if proposed(&step.id)
                && (matches!(
                    step.state,
                    StepState::NotStarted | StepState::NotApplied | StepState::Returned
                ) || step
                    .held
                    .as_ref()
                    .is_some_and(|h| h.release == Release::Released))
                && let Some(next) = &mut step.next
                && next.who == Who::Round
            {
                reason.clone_into(&mut next.words);
            }
        }
        self.summary = summary(self);
    }

    /// The sheet could not be read at all. Retain the journal-only delivery statements.
    pub fn unavailable_delivery(&mut self, reason: &str) {
        self.delivery_unavailable = Some(reason.into());
        self.withhold_answers(reason);
    }

    /// Attach live decision limitations without changing what the journal's readings found.
    pub fn withhold_releases(&mut self, reasons: &BTreeMap<String, String>) {
        if reasons.is_empty() || self.state != RoundState::Open {
            return;
        }
        for step in &mut self.steps {
            if let Some(reason) = reasons.get(&step.id)
                && let Some(h) = &mut step.held
            {
                if h.release != Release::Released {
                    h.release = Release::DecisionMismatch;
                    h.words.truncate(2);
                }
                h.words.push(reason.clone());
                step.next = Some(Next {
                    who: Who::Operator,
                    words: reason.clone(),
                });
            }
        }
        self.summary = summary(self);
    }
}

/// A ledger time as a person reads it.
#[must_use]
pub fn utc(ms: u64) -> String {
    critx_wire::format_utc_millis(i128::from(ms)).map_or_else(
        || format!("{ms} ms after 1970"),
        |text| {
            let text = text.trim_end_matches('Z').replacen('T', " ", 1);
            let text = text.strip_suffix(".000").unwrap_or(&text);
            format!("{text} UTC")
        },
    )
}
fn short(d: &Digest) -> String {
    let hex = d.as_str().trim_start_matches("sha256:");
    format!("sha256:{}", hex.get(..12).unwrap_or(hex))
}
/// The first letter of a declared sentence in upper case, ending with a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let mut out: String = chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().collect());
    out.extend(chars);
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}
/// A typed reason in plain words: the category's words, then the operator's declared statement
/// when the round froze one by that name; and whether a reference to private text is recorded.
/// A statement is shown only as one line of bounded length: a second line behind the journal.
fn typed(statements: &BTreeMap<String, String>, reason: Option<&Reason>) -> (Option<String>, bool) {
    let Some(reason) = reason else {
        return (None, false);
    };
    let mut words = category_words(reason.category).to_owned();
    if let Some(text) = reason
        .statement
        .as_ref()
        .and_then(|name| statements.get(name))
        .filter(|t| t.len() <= STATEMENT_BYTES && !t.chars().any(char::is_control))
    {
        words.push_str(" The operator's statement: ");
        words.push_str(&sentence(text));
    }
    (Some(words), reason.private.is_some())
}
/// An observation's reason in plain words, and whether private text is referenced.
fn reason(r: &RoundCapture, o: &Observation) -> (Option<String>, bool) {
    typed(&r.membership.statements, o.reason.as_ref())
}
/// An identifier is shown only as a content digest (`sha256:` and 64 lowercase hexadecimal
/// digits) or as a token of 1 to 128 letters, digits, `.`, `_`, `-` and `/` that starts with a
/// letter or digit. The journal refuses anything else; this is the view's own second line.
fn identifier(text: &str) -> Identifier {
    let digest = text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    let token = (1..=128).contains(&text.len())
        && text
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    Identifier {
        shown: (digest || token).then(|| text.to_owned()),
        recorded: !text.is_empty(),
    }
}

/// The view of a round the attached history does not hold. It is not an empty round.
#[must_use]
pub fn missing(round: &str) -> ReleaseView {
    ReleaseView {
        round: round.into(),
        product: String::new(),
        version: String::new(),
        environment: String::new(),
        sequence: 0,
        captured_at: None,
        head: String::new(),
        state: RoundState::Missing,
        status: format!(
            "Round {round} is not in the attached history. It was never started there, or its history has to be restored before anything about it can be shown."
        ),
        preparation: String::new(),
        lineage: Vec::new(),
        correction: None,
        steps: vec![],
        counts: BTreeMap::new(),
        batches: vec![],
        delivery_unavailable: None,
        hosted: vec![],
        deviations: vec![],
        may_still_arrive: BTreeMap::new(),
        destinations_released: false,
        checks: None,
        summary: Summary {
            done: vec![],
            done_steps: vec![],
            held: vec![],
            next: vec![Next {
                who: Who::Operator,
                words: "The operator checks the round name, or restores the round's history."
                    .into(),
            }],
        },
    }
}

/// Add the round's checks, read from the execution ledger after the round's journal, as a
/// separate capture: `sequence` is that ledger's, `captured_at_ms` the reader's clock when it was
/// read. The summary of the round is not changed by them.
pub fn attach_checks(
    v: &mut ReleaseView,
    results: &[CheckResult],
    sequence: u64,
    captured_at_ms: u64,
) {
    v.checks = Some(checks(results, sequence, captured_at_ms));
}

struct Ctx<'a> {
    r: &'a RoundCapture,
    batches: BTreeMap<&'a str, Vec<&'a str>>,
}

fn ordered_steps(ctx: &Ctx<'_>, states: &BTreeMap<&str, StepState>) -> Vec<StepView> {
    let r = ctx.r;
    let mut steps = Vec::with_capacity(r.membership.steps.len());
    let mut needs = BTreeMap::new();
    let mut dependents = BTreeMap::<_, Vec<_>>::new();
    let mut ready = BTreeSet::new();
    for (id, member) in &r.membership.steps {
        needs.insert(id, member.needs.len());
        if member.needs.is_empty() {
            ready.insert(id);
        }
        for need in &member.needs {
            dependents.entry(need).or_default().push(id);
        }
    }
    while let Some(id) = ready.pop_first() {
        if let Some(member) = r.membership.steps.get(id) {
            steps.push(ctx.step(id, member, states));
        }
        for dependent in dependents.remove(id).into_iter().flatten() {
            if let Some(n) = needs.get_mut(dependent) {
                *n -= 1;
                if *n == 0 {
                    ready.insert(dependent);
                }
            }
        }
    }
    steps
}

/// Project one capture of the round's journal. Checks come from another capture and are added
/// with [`attach_checks`]; without them the view says that check results are not attached.
#[must_use]
pub fn view(r: &RoundCapture) -> ReleaseView {
    let mut batches = BTreeMap::<&str, Vec<&str>>::new();
    for (name, steps) in &r.membership.batches {
        for s in steps {
            batches.entry(s.as_str()).or_default().push(name.as_str());
        }
    }
    let ctx = Ctx { r, batches };
    let base: BTreeMap<&str, StepState> = r
        .membership
        .steps
        .keys()
        .map(|id| (id.as_str(), base_state(r.steps.get(id))))
        .collect();
    // Done-ness comes from the capture alone, so one pass decides which unstarted steps wait.
    let states: BTreeMap<&str, StepState> = r
        .membership
        .steps
        .iter()
        .map(|(id, m)| {
            let s = base
                .get(id.as_str())
                .copied()
                .unwrap_or(StepState::NotStarted);
            let blocked = m
                .needs
                .iter()
                .any(|n| !base.get(n.as_str()).is_some_and(|b| b.done()));
            (
                id.as_str(),
                if s == StepState::NotStarted && blocked {
                    StepState::Waiting
                } else {
                    s
                },
            )
        })
        .collect();
    let steps = ordered_steps(&ctx, &states);
    let mut counts = BTreeMap::new();
    for s in &steps {
        *counts.entry(s.state).or_default() += 1;
    }
    let (state, said) = round_state(r);
    let may_still_arrive = if r.closure == Some(Closure::Retired) {
        steps
            .iter()
            .filter_map(|s| Some((s.id.clone(), s.may_still_arrive.clone()?)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let mut v = ReleaseView {
        round: r.membership.round.clone(),
        product: r.membership.product.clone(),
        version: r.membership.version.clone(),
        environment: r.membership.environment.clone(),
        sequence: r.sequence,
        captured_at: None,
        head: r.head.to_string(),
        state,
        status: said,
        preparation: preparation(r, r.preparation.as_ref()),
        lineage: r.lineage(),
        correction: correction(r, &steps),
        batches: ctx.batches(&steps),
        hosted: hosted(r, &steps),
        delivery_unavailable: None,
        deviations: deviations(r, &steps),
        destinations_released: state == RoundState::Retired,
        may_still_arrive,
        counts,
        checks: None,
        summary: Summary {
            done: vec![],
            done_steps: vec![],
            held: vec![],
            next: vec![],
        },
        steps,
    };
    v.summary = summary(&v);
    v
}

fn base_state(s: Option<&StepCapture>) -> StepState {
    let Some(s) = s else {
        return StepState::NotStarted;
    };
    match (&s.claim, &s.observed) {
        (None, _) => StepState::NotStarted,
        (Some(_), None) => StepState::Claimed,
        (Some(_), Some(o)) => outcome_state(o.outcome),
    }
}

fn round_state(r: &RoundCapture) -> (RoundState, String) {
    match &r.closure {
        None => (
            RoundState::Open,
            "Open: the round is not closed; steps that are not done can still be attempted under the owner's answers.".into(),
        ),
        Some(Closure::Verified { read_at_ms, .. }) => (
            RoundState::Verified,
            format!(
                "Verified complete: every step is done, and the declared probes read the destinations at {}. That is what they showed then; a later change at a destination is not covered. Nothing more is attempted in this round.",
                utc(*read_at_ms)
            ),
        ),
        Some(Closure::Retired) => (
            RoundState::Retired,
            format!("Retired: nothing more is attempted in this round and its destinations are released. {}", r.version_disposition().reason),
        ),
    }
}

fn preparation(r: &RoundCapture, p: Option<&Observation>) -> String {
    match p {
        None => "Not prepared yet: nothing is sent before the revision is prepared.".into(),
        Some(o) if o.outcome == Outcome::Prepared => "Prepared.".into(),
        Some(o) => {
            let (shown, kept) = reason(r, o);
            let mut w = vec!["Preparation was refused: nothing is sent.".to_owned()];
            w.extend(shown);
            if kept {
                w.push(MESSAGE_KEPT.into());
            }
            w.join(" ")
        }
    }
}

fn correction(r: &RoundCapture, steps: &[StepView]) -> Option<Correction> {
    let parent = r.revision.parent.as_ref()?;
    let change = r
        .revision
        .correction
        .as_ref()
        .map_or_else(String::new, |c| c.key.to_string());
    let order: BTreeMap<_, _> = steps.iter().enumerate().map(|(i, s)| (&s.id, i)).collect();
    let mut previous: Vec<_> = r.replaced.iter().collect();
    previous.sort_by_key(|x| (x.sequence, order.get(&x.step)));
    let replaced: Vec<_> = previous.into_iter().map(|x| replaced(r, x)).collect();
    let mut words = format!(
        "Corrected: this revision ({}) replaces {} with the reviewed change {change}. Applied and found-in-place results were kept; the other steps were reset.",
        short(&r.head),
        short(parent)
    );
    if !replaced.is_empty() {
        words.push_str(" What the corrections replaced is kept below.");
    }
    Some(Correction {
        replaces: parent.to_string(),
        head: r.head.to_string(),
        words,
        change,
        replaced,
    })
}

fn outcome_state(o: Outcome) -> StepState {
    match o {
        Outcome::NotRun | Outcome::Prepared => StepState::NotRun,
        Outcome::NotApplied => StepState::NotApplied,
        Outcome::Uncertain => StepState::Held,
        Outcome::Returned => StepState::Returned,
        Outcome::Applied => StepState::Applied,
        Outcome::Correspondence => StepState::Correspondence,
        Outcome::Read => StepState::Read,
        Outcome::Failed => StepState::Failed,
        Outcome::Refused => StepState::Refused,
        Outcome::Missing => StepState::Missing,
    }
}

fn replaced(r: &RoundCapture, x: &Replaced) -> ReplacedView {
    let state = outcome_state(x.outcome);
    let (why, kept) = typed(&r.membership.statements, x.reason.as_ref());
    let at = x.at_ms.map(utc);
    let mut words = vec![format!(
        "{}, attempt {} in revision {}: {}{}, replaced by a correction.",
        x.step,
        x.claim.attempt,
        short(&x.head),
        state.label().to_lowercase(),
        at.as_ref().map_or_else(String::new, |t| format!(" at {t}"))
    )];
    words.extend(why.clone());
    if kept {
        words.push(MESSAGE_KEPT.into());
    }
    ReplacedView {
        step: x.step.clone(),
        attempt: x.claim.attempt,
        state,
        revision: x.head.to_string(),
        reason: why,
        at,
        words: words.join(" "),
    }
}

fn handed_over(h: &HandOver, job: Option<&str>) -> HandOverView {
    let at = utc(h.at_ms);
    let acknowledged_at = h.acknowledged_at_ms.map(utc);
    let identifier = identifier(h.identifier.as_deref().unwrap_or_default());
    let acknowledged = acknowledged_at.as_ref().map_or_else(String::new, |t| {
        let named = identifier
            .shown
            .as_ref()
            .filter(|id| Some(id.as_str()) != job)
            .map_or_else(String::new, |id| format!(" as {id}"));
        format!("; the destination acknowledged the request at {t}{named}")
    });
    let refused = if h.refused {
        "; the destination refused it before admission, so it did not arrive"
    } else {
        ""
    };
    let words = format!(
        "Attempt {} was handed over at {at}{acknowledged}{refused}.",
        h.attempt
    );
    HandOverView {
        attempt: h.attempt,
        at,
        acknowledged_at,
        identifier,
        refused: h.refused,
        words,
    }
}

fn reading(read: &Reading, before: Option<&Digest>, after: Option<&Digest>) -> ReadingView {
    let (shows, digest, at, evidence) = match read {
        Reading::Present {
            digest,
            evidence,
            at_ms,
        } => (
            if Some(digest) == before {
                Shows::StateBefore
            } else if Some(digest) == after {
                Shows::Intended
            } else {
                Shows::Other
            },
            Some(digest),
            *at_ms,
            evidence.sha256.to_string(),
        ),
        Reading::Absent { evidence, at_ms } => (
            if before.is_none() {
                Shows::StateBefore
            } else {
                Shows::Nothing
            },
            None,
            *at_ms,
            evidence.sha256.to_string(),
        ),
        Reading::Unreadable { at_ms } => (Shows::Other, None, *at_ms, String::new()),
    };
    let words = match (shows, digest) {
        (Shows::StateBefore, Some(d)) => {
            format!("the state before this write (digest {})", short(d))
        }
        (Shows::StateBefore, None) => {
            "nothing at the coordinate, the state before this write".into()
        }
        (Shows::Intended, Some(d)) => {
            format!("the content this write puts there (digest {})", short(d))
        }
        (Shows::Other, Some(d)) => format!("other content (digest {})", short(d)),
        _ => "nothing at the coordinate".into(),
    };
    ReadingView {
        shows,
        digest: digest.map(ToString::to_string),
        at: utc(at),
        evidence,
        words,
    }
}

struct Facts<'a> {
    state: StepState,
    attempts: u32,
    lease_until_ms: Option<u64>,
    wait_until_ms: Option<u64>,
    waiting_for: &'a [Blocker],
    held: Option<&'a HeldView>,
    late: Option<&'a str>,
}

fn receipt(
    row: Option<&critx_state::release::WriteRow<'_>>,
    observed: Option<&Observation>,
) -> Option<Receipt> {
    let o = row.map_or_else(
        || observed.filter(|o| o.outcome.satisfies()),
        |w| w.settlement,
    )?;
    Some(Receipt {
        state: o.state.as_ref().map(ToString::to_string),
        identifier: identifier(&o.correlation),
        evidence: o.evidence.iter().map(|b| b.sha256.to_string()).collect(),
    })
}

impl Ctx<'_> {
    fn step(&self, id: &str, m: &Member, states: &BTreeMap<&str, StepState>) -> StepView {
        let s = self.r.steps.get(id);
        let claim = s.and_then(|s| s.claim.as_ref());
        let observed = s.and_then(|s| s.observed.as_ref());
        let write = self.r.write_row(id);
        let state = states.get(id).copied().unwrap_or(StepState::NotStarted);
        let waiting_for: Vec<Blocker> = if state == StepState::Waiting {
            m.needs
                .iter()
                .filter_map(|n| {
                    let st = states
                        .get(n.as_str())
                        .copied()
                        .unwrap_or(StepState::NotStarted);
                    (!st.done()).then(|| Blocker {
                        step: n.clone(),
                        state: st,
                    })
                })
                .collect()
        } else {
            vec![]
        };
        let answer = self.r.answers.get(id).map(|c| AnswerView {
            allow: c.allow,
            sheet: c.sheet_number,
            expires: c.expires_ms.map(utc),
        });
        let late = self.late(id, m, s);
        let held = match (s, self.r.held.get(id)) {
            (Some(s), Some(h)) if state == StepState::Held => Some(held_view(
                h,
                s,
                claim,
                self.r.answers.get(id),
                self.r.closure.is_some(),
                late.as_deref(),
            )),
            _ => None,
        };
        let (words, next) = self.words(
            m,
            id,
            &Facts {
                state,
                attempts: s.map_or(0, |s| s.attempts),
                lease_until_ms: claim.map(|c| c.lease_until_ms),
                wait_until_ms: s.and_then(|s| s.wait_until_ms),
                waiting_for: &waiting_for,
                held: held.as_ref(),
                late: late.as_deref(),
            },
        );
        let (reason, message_kept) = observed.map_or((None, false), |o| reason(self.r, o));
        StepView {
            id: id.into(),
            kind: m.kind.clone(),
            needs: m.needs.iter().cloned().collect(),
            destination: write.as_ref().map(|w| w.target).map(|t| Destination {
                service: t.service.clone(),
                coordinate: t.coordinate.clone(),
                audience: t.audience.clone(),
            }),
            state,
            label: state.label(),
            words,
            reason,
            message_kept,
            // A closed round attempts nothing more: no step offers a next action.
            next: next.filter(|_| self.r.closure.is_none()),
            attempts: s.map_or(0, |s| s.attempts),
            claim: claim.map(|c| ClaimView {
                attempt: c.attempt,
                fence: c.fence,
                claimed_at: utc(c.claimed_at_ms),
                lease_until: utc(c.lease_until_ms),
            }),
            receipt: receipt(write.as_ref(), observed),
            delivered: write.as_ref().is_some_and(|w| w.settlement.is_some()),
            wait_until: s.and_then(|s| s.wait_until_ms).map(utc),
            held,
            handed_over: s.map_or_else(Vec::new, |s| {
                let job = observed
                    .filter(|_| hosted_publication(m))
                    .map(|o| o.correlation.as_str());
                s.handed_over
                    .values()
                    .map(|h| handed_over(h, job))
                    .collect()
            }),
            waiting_for,
            may_still_arrive: late,
            carried_from: write
                .as_ref()
                .filter(|w| w.settlement.is_some() && w.head != &self.r.head)
                .map(|w| w.head.to_string()),
            answer,
            delivery: None,
        }
    }

    /// What a late arrival of an earlier request of this write does, from the kind's declaration.
    fn late(&self, id: &str, m: &Member, s: Option<&StepCapture>) -> Option<String> {
        s.filter(|s| !s.in_flight.is_empty())?;
        let declared = self
            .r
            .membership
            .registrations
            .get(&m.kind)
            .map(|k| k.late_arrival.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("a late arrival of {id} has no declared consequence"));
        Some(sentence(&declared))
    }

    fn words(&self, m: &Member, id: &str, f: &Facts<'_>) -> (String, Option<Next>) {
        let write = m.target.is_some();
        let next = |who, words: String| Some(Next { who, words });
        let rebind = || {
            next(
                Who::Operator,
                "The operator can review a correction and rebind the round with new pins.".into(),
            )
        };
        match f.state {
            StepState::NotStarted if write && !self.allowed(id) => (
                "Not started: no claim or allowing answer is recorded for this write in this revision.".into(),
                next(
                    Who::Owner,
                    format!(
                        "The owner answers {} on the release sheet.",
                        self.batch_names(id)
                    ),
                ),
            ),
            StepState::NotStarted => (
                "Not started: nothing it needs is outstanding.".into(),
                next(
                    Who::Round,
                    if write {
                        "It is attempted only when the round runs; the attempt then still needs its checks and a current answer."
                    } else {
                        "It is attempted only when the round runs; the attempt then still needs its checks."
                    }
                    .into(),
                ),
            ),
            StepState::Waiting => {
                let list = f
                    .waiting_for
                    .iter()
                    .map(|b| format!("{} ({})", b.step, b.state.label().to_lowercase()))
                    .collect::<Vec<_>>()
                    .join(", ");
                (format!("Waiting: held back until {list} is done."), None)
            }
            StepState::Claimed => (
                format!(
                    "Claimed for attempt {}: its request may be on its way.",
                    f.attempts
                ),
                next(
                    Who::Round,
                    format!(
                        "Until a result is recorded the request may be on its way; when the round runs after the lease ends at {}, it reads the destination before anything else.",
                        f.lease_until_ms.map_or_else(String::new, utc)
                    ),
                ),
            ),
            StepState::NotRun => not_run(write, f.attempts, &self.r.membership.round),
            StepState::NotApplied => not_applied(f.wait_until_ms),
            StepState::Held if hosted_publication(m) => (
                "Held: publication is not confirmed for every child. The release sheet shows the child results when available.".into(),
                f.held.and_then(held_next),
            ),
            StepState::Held if write => (
                "Held: this write may or may not have arrived.".into(),
                f.held.and_then(held_next),
            ),
            StepState::Held => (
                "Not settled: no result of this read is recorded yet.".into(),
                next(
                    Who::Round,
                    "It is read again only when the round runs.".into(),
                ),
            ),
            StepState::Returned => returned(f.late),
            StepState::Applied => (
                "Applied by this round.".into(),
                None,
            ),
            StepState::Correspondence if self.r.steps.get(id).is_some_and(|s| s.claim.as_ref().is_some_and(|c| s.handed_over.contains_key(&c.fence))) => (
                "Found in place: a hand-over was recorded, but the reading does not establish who wrote the content.".into(),
                None,
            ),
            StepState::Correspondence => (
                "Found in place: this round claimed an attempt, but its sending was not recorded. The round may have written the content.".into(),
                None,
            ),
            StepState::Read => ("Done: its result was read.".into(), None),
            StepState::Failed if !write => (
                "Failed: it ran and did not succeed.".into(),
                Some(read_again(f.attempts, &self.r.membership.round)),
            ),
            StepState::Failed => ("Failed: it ran and did not succeed.".into(), rebind()),
            StepState::Refused => ("Refused: it was not accepted.".into(), rebind()),
            StepState::Missing if !write => (
                "Missing: what it reads was not found.".into(),
                Some(read_again(f.attempts, &self.r.membership.round)),
            ),
            StepState::Missing => (
                "Missing: what it reads was not found.".into(),
                rebind(),
            ),
        }
    }

    /// An allowing answer for this row is recorded at the current revision. Whether it is still
    /// in force (its expiry) is decided by the round at the hand-over, not here.
    fn allowed(&self, id: &str) -> bool {
        self.r
            .answers
            .get(id)
            .is_some_and(|c| c.allow && c.head == self.r.head)
    }
    fn batch_names(&self, id: &str) -> String {
        match self.batches.get(id).map(Vec::as_slice) {
            Some([one]) => format!("batch {one}"),
            Some(many) if !many.is_empty() => format!("one of the batches {}", many.join(", ")),
            _ => format!("the row {id}"),
        }
    }

    fn batches(&self, steps: &[StepView]) -> Vec<BatchView> {
        let closed = self.r.closure.is_some();
        self.r
            .membership
            .batches
            .iter()
            .filter_map(|(name, members)| {
                let open: Vec<&StepView> = steps
                    .iter()
                    .filter(|s| members.contains(&s.id) && !s.state.done() && s.held.is_none())
                    .collect();
                (!open.is_empty()).then(|| batch(name, &open, closed))
            })
            .collect()
    }
}

fn batch(name: &str, steps: &[&StepView], closed: bool) -> BatchView {
    let unanswered = steps.iter().filter(|s| s.answer.is_none()).count();
    let denied: Vec<&str> = steps
        .iter()
        .filter(|s| s.answer.as_ref().is_some_and(|a| !a.allow))
        .map(|s| s.id.as_str())
        .collect();
    let words = if closed {
        "The round is closed: nothing more is attempted for this batch.".into()
    } else if unanswered == steps.len() {
        "Waiting for the owner's answer.".into()
    } else if denied.is_empty() {
        let mut words = allowed_words(steps);
        if unanswered > 0 {
            words.push(format!(
                "{unanswered} of its rows still wait for the owner's answer."
            ));
        }
        words.join(" ")
    } else {
        format!(
            "The owner's deny is recorded for {}: nothing it covers is sent without a new answer.",
            denied.join(", ")
        )
    };
    BatchView {
        name: name.into(),
        steps: steps.iter().map(|s| s.id.clone()).collect(),
        pending: !closed,
        words,
    }
}

fn not_applied(wait_until_ms: Option<u64>) -> (String, Option<Next>) {
    (
        "Not applied: the provider refused the request before taking it, so nothing arrived."
            .into(),
        Some(Next {
            who: Who::Round,
            words: format!(
                "The provider asked for no attempt before {}; no attempt is made before then, and a later attempt still needs its checks and a current answer.",
                wait_until_ms.map_or_else(String::new, utc)
            ),
        }),
    )
}

fn returned(late: Option<&str>) -> (String, Option<Next>) {
    (
        format!(
            "Returned: after the lease ended the destination still showed the state before this upload, so the upload may be sent in a new attempt. {}",
            late.unwrap_or_default()
        ),
        Some(Next {
            who: Who::Round,
            words: "A new attempt is made only when the round runs, and still needs its checks and a current answer.".into(),
        }),
    )
}

fn not_run(write: bool, attempts: u32, round: &str) -> (String, Option<Next>) {
    (
        if write {
            "Not run: the attempt did not start, so nothing was sent.".into()
        } else {
            "Not run: it did not start.".into()
        },
        Some(Next {
            who: Who::Operator,
            words: if attempts >= ATTEMPTS {
                format!(
                    "All {ATTEMPTS} attempts are used: no further attempt is possible in this round. The operator can review a correction and rebind the round with new pins."
                )
            } else {
                format!(
                    "Nothing more is attempted for this step until the round runs again, and a new attempt then still needs its checks and a current answer. If no worker is running, the operator resumes the round (train resume {round}) once the cause is resolved. {attempts} of {ATTEMPTS} attempts are used."
                )
            },
        }),
    )
}

/// A read that ended failed or missing can be read again in the same revision once its cause
/// is restored, within its attempts.
fn read_again(attempts: u32, round: &str) -> Next {
    Next {
        who: Who::Operator,
        words: if attempts >= ATTEMPTS {
            format!(
                "All {ATTEMPTS} attempts are used: no further attempt is possible in this round. The operator can review a correction and rebind the round with new pins."
            )
        } else {
            format!(
                "The operator restores what it needs and resumes the round (train resume {round}); the read is then attempted again in this revision. {attempts} of {ATTEMPTS} attempts are used."
            )
        },
    }
}

fn allowed_words(open: &[&StepView]) -> Vec<String> {
    let sheets: BTreeSet<String> = open
        .iter()
        .filter_map(|s| Some(s.answer.as_ref()?.sheet.to_string()))
        .collect();
    let expiry: BTreeSet<&str> = open
        .iter()
        .filter_map(|s| s.answer.as_ref()?.expires.as_deref())
        .collect();
    let mut first = format!(
        "The owner's allow is recorded on sheet {}",
        sheets.into_iter().collect::<Vec<_>>().join(", ")
    );
    if !expiry.is_empty() {
        first = format!(
            "{first}, with expiry {}",
            expiry.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    let mut w = vec![format!("{first}.")];
    let mut blocked = BTreeSet::new();
    let mut held = vec![];
    for s in open {
        for b in &s.waiting_for {
            blocked.insert(format!("{} ({})", b.step, b.state.label().to_lowercase()));
        }
        if s.state == StepState::Held {
            held.push(s.id.as_str());
        }
    }
    if !blocked.is_empty() {
        w.push(format!(
            "Its rows wait for {}.",
            blocked.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if !held.is_empty() {
        w.push(format!("Held: {}.", held.join(", ")));
    }
    w
}

/// What can still happen to a held write, in order: a closed round, a used-up budget, a
/// recorded release, then what the latest reading allows, from the journal's flags alone.
fn release_state(h: &Held, s: &StepCapture, closed: bool) -> Release {
    if closed {
        Release::Closed
    } else if h.budget_used || s.attempts >= ATTEMPTS {
        Release::AttemptsUsed
    } else if s.released == Some(h.fence) {
        Release::Released
    } else if h.releasable {
        Release::CanAllow
    } else if h.latest_read_failed || h.last_read.is_none() {
        Release::NotReadable
    } else {
        Release::OtherContent
    }
}

fn reading_words(h: &Held, last: Option<&ReadingView>, unreadable_at: Option<&String>) -> String {
    let readable = !h.latest_read_failed && last.is_some();
    match last {
        Some(l) if h.releasable => {
            let w = format!(
                "The destination was read at {} and shows {}.",
                l.at, l.words
            );
            unreadable_at.map_or_else(
                || w.clone(),
                |t| format!("{w} An earlier reading at {t} failed."),
            )
        }
        Some(l) if readable => {
            let w = format!(
                "The destination shows {} since {}. The write cannot be sent again as it is: it stays held until the destination shows the intended state, a correction replaces it, or the round is retired.",
                l.words, l.at
            );
            unreadable_at.map_or_else(
                || w.clone(),
                |t| format!("{w} An earlier reading at {t} failed."),
            )
        }
        l => {
            let last = l.map_or_else(
                || "it has not been read successfully since the send".to_owned(),
                |l| format!("last read at {}: {}", l.at, l.words),
            );
            match unreadable_at {
                Some(t) => format!(
                    "The destination could not be read at {t} ({last}). The write cannot be sent again until a reading succeeds."
                ),
                None => format!(
                    "The destination has not been read since the send ({last}). The write cannot be sent again until a reading succeeds."
                ),
            }
        }
    }
}

fn held_view(
    h: &Held,
    s: &StepCapture,
    claim: Option<&Claim>,
    answer: Option<&Coverage>,
    closed: bool,
    late: Option<&str>,
) -> HeldView {
    let before = claim.and_then(|c| c.intent.before.as_ref());
    let after = claim.map(|c| &c.intent.after);
    let last = h.last_read.as_ref().map(|r| reading(r, before, after));
    let unreadable_at = h.unreadable_at_ms.map(utc);
    let acknowledged_at = h.acknowledged_at_ms.map(utc);
    let release = release_state(h, s, closed);
    let mut words = vec!["This write may or may not have arrived.".to_owned()];
    if release == Release::Closed {
        // The reading is kept as a fact; nothing is offered on a closed round.
        let seen = last.as_ref().map_or_else(
            || "No successful reading is recorded for this write.".to_owned(),
            |l| format!("The destination was last read at {}: {}.", l.at, l.words),
        );
        words.push(seen);
        words.push(format!(
            "The round is closed: this write stays unsettled and nothing more is attempted. {}",
            late.unwrap_or_default()
        ));
    } else {
        words.push(reading_words(h, last.as_ref(), unreadable_at.as_ref()));
        match release {
            Release::CanAllow => {
                words.push("The write can be sent once more if you allow it.".into());
            }
            Release::AttemptsUsed => words.push(format!(
                "All {ATTEMPTS} attempts are used: no further attempt is possible in this round."
            )),
            _ => {}
        }
        words.push(sentence(&h.second_send));
    }
    if let Some(a) = owner_answer(h, s, claim, answer, release) {
        words.push(a);
    }
    HeldView {
        fence: h.fence,
        last_read: last,
        unreadable_at,
        latest_read_failed: h.latest_read_failed,
        acknowledged_at,
        release,
        attempts: s.attempts,
        second_send: sentence(&h.second_send),
        words,
    }
}

/// The owner's answer to the row since the held claim, as far as the capture holds it. It names
/// no cause the capture does not keep.
fn owner_answer(
    h: &Held,
    s: &StepCapture,
    claim: Option<&Claim>,
    answer: Option<&Coverage>,
    release: Release,
) -> Option<String> {
    let a = answer?;
    let claimed = claim.and_then(|c| c.intent.coverage.as_ref());
    // Only an answer to the row later than the one the held claim was made under.
    if claimed.is_some_and(|c| c.sheet == a.sheet) {
        return None;
    }
    let sheet = a.sheet_number;
    if !a.allow {
        return Some(format!(
            "The owner's deny on sheet {sheet} is recorded for this row."
        ));
    }
    let used = claim.filter(|c| s.attempts > c.attempt);
    // Why the later attempt sent nothing, as the step keeps it.
    let why = s
        .unsent
        .as_ref()
        .and_then(|u| typed(&BTreeMap::new(), u.reason.as_ref()).0)
        .unwrap_or_else(|| "The capture does not keep why.".to_owned());
    Some(match (release, used) {
        (Release::Released, _) => format!(
            "The owner's allow on sheet {sheet} is recorded, and the journal holds it as the release of one more attempt, not yet used."
        ),
        (Release::AttemptsUsed, _) => format!(
            "The owner's allow on sheet {sheet} is recorded; it releases nothing, because no attempt is left in this round."
        ),
        (Release::Closed, _) => format!("The owner's allow on sheet {sheet} is recorded."),
        (_, Some(c)) => {
            let wait = s.wait_until_ms.map_or_else(String::new, |t| {
                format!(
                    " A provider's wait until {} is recorded for this step.",
                    utc(t)
                )
            });
            format!(
                "After the owner's allow on sheet {sheet} a later attempt (attempt {}) was claimed and sent nothing. {why}{wait} The earlier attempt ({}) is shown again; its request may still arrive. The journal holds no release now.",
                s.attempts, c.attempt
            )
        }
        _ if h.releasable => format!(
            "The owner's allow on sheet {sheet} is recorded; the journal holds no release now."
        ),
        _ => format!(
            "The owner's allow on sheet {sheet} is recorded; the journal holds no release now, and none is given while the latest reading does not show the state before this write."
        ),
    })
}

fn held_next(h: &HeldView) -> Option<Next> {
    let (who, words) = match h.release {
        Release::Closed | Release::DecisionMismatch | Release::SheetUnavailable => return None,
        Release::Released => (
            Who::Round,
            "One more attempt is released. It is sent only if, when the round runs, the answer is current and the destination still shows the state before this write.",
        ),
        Release::CanAllow => (
            Who::Owner,
            "The owner can allow this row on the release sheet; the attempt that follows is sent only if the destination still shows the state before this write at the hand-over.",
        ),
        Release::OtherContent => (
            Who::Operator,
            "The operator finds out what changed at the destination, then reviews a correction or retires the round.",
        ),
        Release::NotReadable => (
            Who::Operator,
            "The operator restores access to the destination so that the round can read it.",
        ),
        Release::AttemptsUsed => (
            Who::Operator,
            "The operator can review a correction and rebind the round with new pins, or retire the round.",
        ),
    };
    Some(Next {
        who,
        words: words.into(),
    })
}

fn hosted_publication(m: &Member) -> bool {
    m.kind == "hosted.release" && m.operation != Some(Operation::HostedRehearsal)
}

fn hosted(r: &RoundCapture, steps: &[StepView]) -> Vec<HostedAttempt> {
    steps
        .iter()
        .filter(|s| {
            r.membership
                .steps
                .get(&s.id)
                .is_some_and(hosted_publication)
        })
        .filter_map(|s| {
            let c = r.steps.get(&s.id)?.claim.as_ref()?;
            let job = r
                .steps
                .get(&s.id)
                .and_then(|x| x.observed.as_ref())
                .map_or_else(|| identifier(""), |o| identifier(&o.correlation));
            let named = match (&job.shown, job.recorded) {
                (Some(j), _) => format!("job {j}"),
                (None, true) => IDENTIFIER_KEPT.trim_end_matches('.').to_lowercase(),
                (None, false) => "no job identifier is recorded".into(),
            };
            Some(HostedAttempt {
                step: s.id.clone(),
                attempt: c.attempt,
                fence: c.fence,
                state: s.state,
                coordinate: c
                    .intent
                    .target
                    .as_ref()
                    .map_or_else(String::new, |t| t.coordinate.clone()),
                words: format!(
                    "Hosted publication, attempt {}: {}; {named}.",
                    c.attempt,
                    s.label.to_lowercase()
                ),
                job,
            })
        })
        .collect()
}

/// A step's words with the host's reason, or the note that a provider's message is kept.
fn with_reason(s: &StepView) -> String {
    let mut w = vec![format!("{} {}", s.id, s.words.to_lowercase())];
    w.extend(s.reason.clone());
    if s.message_kept {
        w.push(MESSAGE_KEPT.into());
    }
    w.join(" ")
}

fn deviations(r: &RoundCapture, steps: &[StepView]) -> Vec<Deviation> {
    let mut out: Vec<Deviation> = r
        .preparation
        .iter()
        .filter(|p| p.outcome == Outcome::Refused)
        .map(|p| Deviation {
            step: None,
            state: StepState::Refused,
            reason: reason(r, p).0,
            words: preparation(r, Some(p)),
        })
        .collect();
    out.extend(
        steps
            .iter()
            .filter(|s| {
                matches!(
                    s.state,
                    StepState::Failed | StepState::Refused | StepState::Missing
                )
            })
            .map(|s| Deviation {
                step: Some(s.id.clone()),
                state: s.state,
                reason: s.reason.clone(),
                words: with_reason(s),
            }),
    );
    // Attempts a correction replaced that did not succeed stay deviations of the round.
    out.extend(
        r.replaced
            .iter()
            .filter(|x| !x.outcome.satisfies())
            .map(|x| {
                let v = replaced(r, x);
                Deviation {
                    step: Some(v.step),
                    state: v.state,
                    reason: v.reason,
                    words: v.words,
                }
            }),
    );
    out
}

fn checks(cells: &[CheckResult], sequence: u64, captured_at_ms: u64) -> Checks {
    let mut targets = BTreeMap::<&str, TargetChecks>::new();
    for c in cells {
        let t = targets
            .entry(c.target.as_str())
            .or_insert_with(|| TargetChecks {
                target: c.target.clone(),
                total: 0,
                completed: 0,
                failed: 0,
                not_run: 0,
                unsettled: 0,
            });
        t.total += 1;
        match c.outcome {
            CheckOutcome::NotRun => t.not_run += 1,
            CheckOutcome::Completed => t.completed += 1,
            CheckOutcome::Failed => t.failed += 1,
            CheckOutcome::Unsettled => t.unsettled += 1,
        }
    }
    let targets: Vec<TargetChecks> = targets.into_values().collect();
    let completed: usize = targets.iter().map(|t| t.completed).sum();
    let mut words = vec![format!(
        "{completed} of {} frozen checks completed.",
        cells.len()
    )];
    for t in &targets {
        let mut parts = vec![format!(
            "{}: {} of {} completed",
            t.target, t.completed, t.total
        )];
        for (n, what) in [
            (t.failed, "failed"),
            (t.not_run, "not run"),
            (t.unsettled, "still running or unsettled"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        words.push(format!("{}.", parts.join(", ")));
    }
    let captured_at = utc(captured_at_ms);
    Checks {
        sequence,
        as_of: format!(
            "Checks as of {captured_at}, execution ledger sequence {sequence}: a separate capture, read after the steps, so a check may have settled after the steps were read."
        ),
        captured_at,
        total: cells.len(),
        targets,
        words,
    }
}

fn summary(v: &ReleaseView) -> Summary {
    let done: Vec<String> = v
        .steps
        .iter()
        .filter(|s| s.state.done())
        .map(|s| s.id.clone())
        .collect();
    let mut held = vec![];
    for s in &v.steps {
        match s.state {
            StepState::Held if s.held.is_some() => {
                held.push(format!("{}: the write is not settled.", s.id));
            }
            StepState::NotRun | StepState::Failed | StepState::Refused | StepState::Missing => {
                held.push(with_reason(s));
            }
            _ => {}
        }
    }
    held.extend(held_back(&v.steps));
    Summary {
        done: vec![format!(
            "{} of {} steps are done.",
            done.len(),
            v.steps.len()
        )],
        done_steps: done,
        held,
        next: next_actions(v),
    }
}

/// Steps held back by a need that will not settle by itself, grouped by that need.
fn held_back(steps: &[StepView]) -> Vec<String> {
    let mut blocked = BTreeMap::<String, Vec<&str>>::new();
    for s in steps {
        for b in &s.waiting_for {
            if !matches!(
                b.state,
                StepState::NotStarted | StepState::Waiting | StepState::Claimed
            ) {
                blocked
                    .entry(format!("{} ({})", b.step, b.state.label().to_lowercase()))
                    .or_default()
                    .push(s.id.as_str());
            }
        }
    }
    blocked
        .into_iter()
        .map(|(by, steps)| format!("Held back by {by}: {}.", steps.join(", ")))
        .collect()
}

/// Every distinct next action of the open round, with who takes it.
fn next_actions(v: &ReleaseView) -> Vec<Next> {
    if v.state != RoundState::Open {
        return vec![];
    }
    let mut next = BTreeSet::new();
    for s in &v.steps {
        if let Some(n) = &s.next {
            if s.state == StepState::NotStarted
                && n.who == Who::Owner
                && v.batches.iter().any(|b| b.steps.contains(&s.id))
            {
                continue;
            }
            // In the round's summary each step's next action names its step.
            next.insert(Next {
                who: n.who,
                words: format!("{}: {}", s.id, n.words),
            });
        }
    }
    let mut waiting = Vec::new();
    for b in v.batches.iter().filter(|b| b.pending) {
        if v.steps
            .iter()
            .any(|s| b.steps.contains(&s.id) && !s.state.done() && s.answer.is_none())
        {
            waiting.push(b.name.as_str());
        }
        if v.steps.iter().any(|s| {
            b.steps.contains(&s.id)
                && !s.state.done()
                && s.answer.as_ref().is_some_and(|a| !a.allow)
        }) {
            next.insert(Next {
                who: Who::Round,
                words: format!("{}: {}", b.name, b.words),
            });
        }
    }
    if !waiting.is_empty() {
        next.insert(Next {
            who: Who::Owner,
            words: format!(
                "Answer {}. Show the sheet: critx-workflow authorize {}.",
                waiting.join(", "),
                v.round
            ),
        });
    }
    next.into_iter().collect()
}

#[cfg(test)]
mod tests;
