//! Record an already-authenticated owner's instruction, never infer one from a file.
use super::*;
use critx_state::{
    governance::{Capability, Governance},
    records::{Action, Scope},
};
use protocol::{
    Decision, Plan, Record, ReleaseAuthorization, ReleaseAuthorizationV2, State, Status, ViewId,
};
use std::num::NonZeroU64;

/// The owning host supplies a live scoped capability independently of the source bytes.
#[derive(Debug)]
pub struct NativeOwner<'a> {
    /// Operator-attached durable mission store, outside the subject checkout.
    pub mission: &'a critx_state::store::FileStore,
    pub trust: &'a critx_state::governance::HostTrust,
    pub capability: &'a Capability,
    pub now: u64,
}
impl NativeOwner<'_> {
    fn verify(
        &self,
        work: &Store,
        actor: &str,
        action: Action,
        source: &[u8],
        decision: &RecordRef,
    ) -> Result<()> {
        let scope = Scope {
            mission: work.work.clone(),
            resource: decision.sha256.as_str().into(),
            action,
            destination: Some(actor.into()),
            artifact: Some(critx_wire::Digest::from_bytes(source)),
        };
        if self.capability.principal() != actor {
            return Err("authenticated principal is not the instructed owner".into());
        }
        use critx_state::store::StateStore;
        if self.mission.root().starts_with(work.root.canonical_path()) {
            return Err("mission custody must be outside the checkout".into());
        }
        let head = self.mission.head()?.ok_or("missing durable mission")?;
        let mission: critx_state::records::Mission =
            critx_state::records::decode(&self.mission.read(&head)?)?;
        if mission.id != work.work {
            return Err("not this work's durable mission".into());
        }
        let governance = Governance::from_committed(mission, self.trust.clone(), self.now)?;
        governance.recheck(self.capability, &scope, self.now)?;
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acceptance {
    owner: String,
    decision: RecordRef,
    answers: BTreeMap<String, bool>,
}
fn decision(work: &Store, p: &Plan, expected: &RecordRef) -> Result<(RecordRef, Decision)> {
    let plan = work.saved(&work.stage("plan", &p.id, p.revision.get())?, Plan::FORMAT)?;
    plan::baseline(work, &plan.key)?;
    for k in work.list("decision")? {
        if k != expected.key {
            continue;
        }
        let bytes = work.read(&k)?;
        if bind(k, &bytes, Decision::FORMAT) == *expected
            && let Record::Decision(d) =
                protocol::decode(Decision::FORMAT, &bytes, &Limits::default())?
            && d.work_id == work.work
            && d.plan == plan
        {
            return Ok((expected.clone(), *d));
        }
    }
    Err("decision does not bind the current plan".into())
}
fn delivery(work: &Store, r: &RecordRef, d: &Decision) -> Result<Bodies> {
    let mut b = work.load_view(&d.snapshot)?;
    b.insert(d.snapshot.key.clone(), work.read(&d.snapshot.key)?);
    b.insert(r.key.clone(), work.read(&r.key)?);
    Ok(b)
}
fn validate(work: &Store, plan: &Key, key: &Key, fmt: &str, del: &mut Bodies) -> Result<()> {
    let baseline = plan::baseline(work, plan)?;
    let mut views = protocol::BindingViews::default();
    views
        .sets
        .insert(ViewId::Baseline(plan.clone()), store::artifacts(&baseline)?);
    // Only successors of this decision can fork it. Earlier failed decisions on
    // different deliveries retain their own snapshots and must not share this view.
    let current = protocol::decode(
        fmt,
        del.get(key).ok_or("missing proposed record")?,
        &Limits::default(),
    )?;
    let decided_id = match current {
        Record::Decision(d) => d.id,
        Record::ReleaseAuthorizationV2(a) => {
            decision(work, &work.latest_plan()?.1, &a.decision)?.1.id
        }
        _ => return Err("expected decision or authorization".into()),
    };
    let mut attempts = BTreeMap::new();
    for k in work.list("decision")? {
        let data = work.read(&k)?;
        let Record::Decision(d) = protocol::decode(Decision::FORMAT, &data, &Limits::default())?
        else {
            return Err("expected decision".into());
        };
        if &d.plan.key != plan || d.id != decided_id {
            continue;
        }
        views
            .other_decisions
            .push(bind(k.clone(), &data, Decision::FORMAT));
        del.entry(k).or_insert(data);
        for rr in d
            .results
            .values()
            .flat_map(|row| &row.support)
            .filter(|rr| rr.format == protocol::Run::FORMAT)
        {
            let view = ViewId::Attempt(rr.key.clone());
            if attempts.contains_key(&view) {
                continue;
            }
            let Record::Run(run) = protocol::decode(
                protocol::Run::FORMAT,
                del.get(&rr.key).ok_or("missing judged run")?,
                &Limits::default(),
            )?
            else {
                return Err("expected judged run".into());
            };
            let manifest = serde_json::from_value(parse(
                &work.read(&work.key(&format!("attempts/{}.json", store::id(&run.id)?))?)?,
            )?)?;
            attempts.insert(view, work.load_view(&manifest)?);
            let mut input = work.load_view(&run.inputs)?;
            input.insert(run.inputs.key.clone(), work.read(&run.inputs.key)?);
            attempts.insert(ViewId::AttemptInputs(rr.key.clone()), input);
        }
    }
    for (id, b) in &attempts {
        views.sets.insert(id.clone(), store::artifacts(b)?);
    }
    views.sets.insert(ViewId::Delivery, store::artifacts(del)?);
    protocol::validate(fmt, (ViewId::Delivery, key), &views, &Limits::default())?;
    Ok(())
}
/// Append the one owner successor to the exact pending decision and retain the native answer.
pub fn accept(
    root: &RepositoryRoot,
    id: &str,
    source: &[u8],
    native: Option<&NativeOwner<'_>>,
) -> Result<Value> {
    let w = Store::open(root, id, false)?;
    let (key, p) = w.latest_plan()?;
    let a: Acceptance = serde_json::from_value(parse(source)?)?;
    if !journal::contains(&w, &a.decision, &[], None)? {
        return Err("decision not journaled by Workflow".into());
    }
    let (r, mut d) = decision(&w, &p, &a.decision)?;
    if d.state != State::AwaitingAcceptance || d.revision != NonZeroU64::MIN {
        return Err("only a pending decision takes an owner successor".into());
    }
    if a.decision != r || a.owner != p.domain_owner {
        return Err("owner or decision binding mismatch".into());
    }
    native
        .ok_or("authenticated owner input unavailable in this build")?
        .verify(&w, &a.owner, Action::DomainAccept, source, &r)?;
    let pending = d
        .results
        .iter()
        .filter(|(_, v)| v.status == Status::Pending)
        .map(|(k, _)| k)
        .collect::<BTreeSet<_>>();
    if pending != a.answers.keys().collect() {
        return Err("answer precisely the pending criteria".into());
    }
    let mut del = delivery(&w, &r, &d)?;
    for (id, yes) in &a.answers {
        d.results.get_mut(id).ok_or("unknown criterion")?.status = if *yes {
            Status::AcceptedByOwner
        } else {
            Status::RejectedByOwner
        };
    }
    let input = w.blob(source)?;
    del.insert(input.clone(), source.to_vec());
    d.owner_input = Some(Bytes::of(input, source));
    d.predecessor = Some(r);
    d.revision = NonZeroU64::new(2).ok_or("revision zero")?;
    d.state = if a.answers.values().all(|yes| *yes) {
        State::Fulfilled
    } else {
        State::Rejected
    };
    d.reason = "native owner answers on the frozen delivery".into();
    let dest = w.stage("decision", &d.id, 2)?;
    let record = Record::Decision(Box::new(d));
    let bytes = protocol::encode(&record)?;
    del.insert(dest.clone(), bytes.clone());
    validate(&w, &key, &dest, Decision::FORMAT, &mut del)?;
    let session = native.ok_or("no owner session")?;
    session.mission.put_immutable(&format!("instructions/{}.json",critx_wire::sha256_hex(source)), &canonical_json_bytes(&json!({"work_id":id,"actor":session.capability.principal(),"capability":session.capability.binding(),"instruction_sha256":critx_wire::sha256_hex(source),"record":Bytes::of(dest.clone(),&bytes)}))?)?;
    journal::record(
        &w,
        &bind(dest.clone(), &bytes, Decision::FORMAT),
        &[],
        Some(session.mission),
    )?;
    w.write(&dest, &bytes, false)?;
    Ok(json!(record))
}

fn checked_train(
    work: &Store<'_>,
    mission: &critx_state::store::FileStore,
    judged: &Decision,
    delivery: &Bodies,
    release: &protocol::Release,
    checkouts: &RepositoryRoot,
    out: &Path,
) -> Result<Option<RecordRef>> {
    let Some(key) = &release.train else {
        return Ok(None);
    };
    // A saved check cannot attest to the files about to leave the coordinator.
    let current = |key: &Key| -> Result<&[u8]> {
        let bytes = work.read(key)?;
        delivery
            .get(key)
            .filter(|b| **b == bytes)
            .map(Vec::as_slice)
            .ok_or_else(|| format!("{key}: current output differs from the judged release").into())
    };
    let train = current(key)?;
    current(&release.candidate)?;
    current(&release.argument)?;
    train::checked(work, mission, judged, delivery, train, checkouts, out).map(Some)
}

type Release = (Bodies, RecordRef, RecordRef, Option<RecordRef>);

/// The decision and checkout checks every answer shares: the judged delivery, its inventory and
/// argument, and the train rederived from the host-selected checkouts.
pub(super) fn judged_release(
    w: &Store<'_>,
    reference: &RecordRef,
    judged: &Decision,
    release: &protocol::Release,
    mission: &critx_state::store::FileStore,
    (checkouts, out): (&RepositoryRoot, &Path),
) -> Result<Release> {
    let mut del = delivery(w, reference, judged)?;
    let train = checked_train(w, mission, judged, &del, release, checkouts, out)?;
    let candidate = bind(
        release.candidate.clone(),
        del.get(&release.candidate)
            .ok_or("missing judged candidate")?,
        critx_wire::INVENTORY_FORMAT,
    );
    let argument = bind(
        release.argument.clone(),
        del.get(&release.argument)
            .ok_or("missing judged argument")?,
        "critx.assurance-case/2",
    );
    if let Some(old) = &judged.predecessor {
        del.insert(old.key.clone(), w.read(&old.key)?);
    }
    if let Some(b) = &judged.owner_input {
        del.insert(b.key.clone(), w.read(&b.key)?);
    }
    Ok((del, candidate, argument, train))
}

/// The fulfilled decision on a promoted release revision that an owner's answer is bound to, with
/// what that decision judged. Built only by [`judged`] from the work's own records.
#[derive(Debug, Clone)]
pub struct Judged {
    pub work: String,
    /// The decision's own identifier, as the sheet names it.
    pub decision_id: String,
    pub decision: RecordRef,
    pub candidate: RecordRef,
    pub argument: RecordRef,
    pub train: Option<RecordRef>,
    /// The judged candidate inventory: every file that may leave, by key, size and checksum.
    pub inventory: Vec<Bytes>,
    /// The release description the promoted plan binds as a subject, and its exact bytes.
    pub description: Option<(Bytes, Vec<u8>)>,
    /// The source revisions the decision observed, by source name.
    pub commits: BTreeMap<String, String>,
}

/// The latest fulfilled, journaled decision on the plan saved at `key`, by revision.
pub(super) fn fulfilled(w: &Store<'_>, key: &Key) -> Result<Option<(RecordRef, Decision)>> {
    let plan_ref = w.saved(key, Plan::FORMAT)?;
    let mut found: Option<(RecordRef, Decision)> = None;
    for k in w.list("decision")? {
        let bytes = w.read(&k)?;
        let Record::Decision(d) = protocol::decode(Decision::FORMAT, &bytes, &Limits::default())?
        else {
            continue;
        };
        if d.plan != plan_ref || d.work_id != w.work || d.state != State::Fulfilled {
            continue;
        }
        let r = bind(k, &bytes, Decision::FORMAT);
        if !journal::published(w, &r)? {
            continue;
        }
        if found.as_ref().is_none_or(|(_, f)| d.revision > f.revision) {
            found = Some((r, *d));
        }
    }
    Ok(found)
}

/// The latest fulfilled, journaled decision on the work's promoted release revision.
/// It binds the current plan, its delivery and inventory are
/// the judged ones, and a planned train is rederived from `checkouts` and must equal the judged
/// train byte for byte.
///
/// # Errors
/// Refuses a work without a promoted release plan or a fulfilled decision on it, and any
/// difference between the judged and the current delivery or checkouts.
pub fn judged(
    root: &RepositoryRoot,
    id: &str,
    checkouts: &RepositoryRoot,
    out: &Path,
) -> Result<Judged> {
    judged_delivery(root, id, checkouts, out).map(|(j, _)| j)
}

/// [`judged`] with the judged delivery's bodies: every file the judged inventory lists, by key,
/// as the decision judged them. A release round's resolver seals a step's files from these.
/// # Errors
/// As [`judged`].
pub(crate) fn judged_delivery(
    root: &RepositoryRoot,
    id: &str,
    checkouts: &RepositoryRoot,
    out: &Path,
) -> Result<(Judged, Bodies)> {
    let w = Store::open(root, id, false)?;
    let (key, plan) = w.latest_plan()?;
    let release = plan
        .release
        .as_ref()
        .ok_or("this work has no release plan; promote a release plan first")?;
    if plan.context.release_type != protocol::ReleaseType::Release || plan.predecessor.is_none() {
        return Err(
            "an answer needs a promoted release plan: run work release --promote first".into(),
        );
    }
    let (reference, _) = fulfilled(&w, &key)?.ok_or(
        "no fulfilled decision on the promoted release revision; decide it before asking for an answer",
    )?;
    let (reference, judged) = decision(&w, &plan, &reference)?;
    let mission = journal::local(&w)?;
    let (del, candidate, argument, train) =
        judged_release(&w, &reference, &judged, release, &mission, (checkouts, out))?;
    let inventory = critx_wire::read_inventory(
        del.get(&candidate.key).ok_or("missing judged candidate")?,
        &Limits::default(),
    )?;
    let base = plan::baseline(&w, &key)?;
    let description = train::bound_description(&plan, &base)?
        .map(|(b, _)| -> Result<_> {
            Ok((
                b.clone(),
                base.get(&b.key)
                    .ok_or("missing frozen description")?
                    .clone(),
            ))
        })
        .transpose()?;
    Ok((
        Judged {
            work: w.work.clone(),
            decision_id: judged.id.clone(),
            decision: reference,
            candidate,
            argument,
            train,
            inventory,
            description,
            commits: judged.observed_commits.unwrap_or_default(),
        },
        del,
    ))
}

/// Validate the exact text of a `critx.release-authorization/2` against the judged delivery, as a
/// recorded decision is validated: its decision, inventory, argument and train, the description
/// as a subject of the promoted plan, and every entry as a member of the judged inventory.
///
/// `frozen` supplies the round's frozen inputs the record binds outside the work (its
/// environment's operator bindings), each with its exact bytes.
///
/// # Errors
/// Refuses a record whose bindings the judged delivery does not support.
#[cfg(all(feature = "durable-release", unix))]
pub fn check_answer(
    root: &RepositoryRoot,
    j: &Judged,
    id: &str,
    record: &[u8],
    frozen: &[(Bytes, Vec<u8>)],
) -> Result<()> {
    let w = Store::open(root, &j.work, false)?;
    let (key, plan) = w.latest_plan()?;
    let (reference, d) = decision(&w, &plan, &j.decision)?;
    let mut del = delivery(&w, &reference, &d)?;
    if let Some(old) = &d.predecessor {
        del.insert(old.key.clone(), w.read(&old.key)?);
    }
    if let Some(b) = &d.owner_input {
        del.insert(b.key.clone(), w.read(&b.key)?);
    }
    for (b, bytes) in frozen {
        if Bytes::of(b.key.clone(), bytes) != *b {
            return Err(format!("{}: the round's frozen bytes differ", b.key).into());
        }
        del.insert(b.key.clone(), bytes.clone());
    }
    let dest = w.stage("authorization", id, 1)?;
    del.insert(dest.clone(), record.to_vec());
    validate(&w, &key, &dest, ReleaseAuthorizationV2::FORMAT, &mut del)
}

/// Keep a copy of an answer the round's journal holds beside the work's other records, where the
/// workspace view reads it. The journal's entry is the record that counts.
///
/// # Errors
/// Refuses a work store that cannot be written.
#[cfg(all(feature = "durable-release", unix))]
pub fn retain_answer(root: &RepositoryRoot, j: &Judged, id: &str, record: &[u8]) -> Result<()> {
    let w = Store::open(root, &j.work, false)?;
    let dest = w.stage("authorization", id, 1)?;
    journal::record(
        &w,
        &bind(dest.clone(), record, ReleaseAuthorizationV2::FORMAT),
        &[],
        None,
    )?;
    w.write(&dest, record, false)
}

/// How an answer reached the recorder. Every recorded answer says which.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Channel {
    /// A request from a transport such as MCP, or from an embedding program: it never records.
    #[default]
    Request,
    /// The person typed the command; `line` is what they typed.
    Terminal { line: String },
    /// The person told an agent after the agent showed the sheet; their exact words and the time
    /// they said them.
    Conversation { words: String, said_at: String },
}

/// One request to show a release sheet or to answer it.
#[derive(Debug, Clone, Default)]
pub struct AnswerRequest {
    pub round: String,
    /// `NAME@SHEET-CODE`: a group the sheet shows (a suggested batch, `other`, `held`) or `all`.
    pub batch: Option<String>,
    /// `STEP@SHEET-CODE`, one per selected row.
    pub effects: Vec<String>,
    /// `Some(true)` allows, `Some(false)` denies, `None` only shows the sheet.
    pub allow: Option<bool>,
    /// `listed` opts into the correction clause the sheet shows for the selected rows.
    pub corrections: Option<String>,
    /// UTC time after which the answer no longer covers its rows.
    pub expires: Option<String>,
    /// The work whose fulfilled decision the answer binds; found from the round when omitted.
    pub work: Option<String>,
    /// A file offered as an answer. It is never admitted.
    pub imported: Option<String>,
    pub channel: Channel,
    /// The private release enrollment and its database URL file.
    pub enrollment: Option<(std::path::PathBuf, std::path::PathBuf)>,
    /// Print the record instead of the text for the person.
    pub json: bool,
}

impl AnswerRequest {
    /// The command a person types to answer, as far as the request names it.
    #[must_use]
    pub fn command(&self) -> String {
        use std::fmt::Write as _;
        let round = if self.round.is_empty() {
            "ROUND"
        } else {
            self.round.as_str()
        };
        let mut line = format!("critx-workflow authorize {round}");
        if let Some(b) = &self.batch {
            let _ = write!(line, " --batch {b}");
        }
        for e in &self.effects {
            let _ = write!(line, " --effect {e}");
        }
        if self.batch.is_none() && self.effects.is_empty() {
            line.push_str(" --batch NAME@SHEET-CODE");
        }
        if self.corrections.as_deref() == Some("listed") {
            line.push_str(" --corrections listed");
        }
        if let Some(t) = &self.expires {
            let _ = write!(line, " --expires {t}");
        }
        line.push_str(if self.allow == Some(false) {
            " --deny"
        } else {
            " --allow"
        });
        line
    }
}

/// What cannot admit a send: an imported file, a bare request, an old single-effect grant or the
/// one-file promotion approval. Each names the commands that show the sheet and answer it, and
/// records nothing.
fn not_admitted(root: &RepositoryRoot, a: &AnswerRequest) -> Option<String> {
    let round = if a.round.is_empty() {
        "ROUND"
    } else {
        a.round.as_str()
    };
    let how = format!(
        "Nothing was recorded. To see what you would answer, run: critx-workflow authorize {round}\nTo answer it, the person types: {}\nOr the person tells an agent after the agent has shown them the sheet, and the agent passes their exact words with --word-stdin --said-at TIME. An agent must not answer for the person.",
        a.command()
    );
    if let Some(file) = &a.imported {
        let kind = input_key(file)
            .and_then(|k| store::regular(root, &k))
            .ok()
            .and_then(|b| parse(&b).ok())
            .and_then(|v| v.get("format").and_then(Value::as_str).map(str::to_owned));
        let what = match kind.as_deref() {
            Some(ReleaseAuthorization::FORMAT) => {
                "An earlier single-operation grant (critx.release-authorization/1) cannot allow anything in a release round."
            }
            Some(ReleaseAuthorizationV2::FORMAT) => {
                "An answer record read from a file cannot be recorded: an answer is recorded only from the person, against the sheet they were shown."
            }
            Some("critx-workflow.release-decision/1") => {
                "The approval of a one-file promotion cannot allow anything in a release round."
            }
            _ => "A file offered as the owner's answer cannot be recorded as one.",
        };
        return Some(format!("{what} {how}"));
    }
    (a.channel == Channel::Request).then(|| {
        format!(
            "A request over this connection cannot record a release answer; only the person's own answer is recorded. {how}"
        )
    })
}

/// What cannot admit a send was offered as an answer (an imported file, a request over a
/// transport): nothing was recorded, and the message names the commands that show the sheet and
/// answer it. Its code is `answer_not_admitted`.
#[derive(Debug)]
pub struct AnswerNotAdmitted(pub String);
impl std::fmt::Display for AnswerNotAdmitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AnswerNotAdmitted {}

/// Show a release round's sheet, or record the person's answer to it.
///
/// # Errors
/// Refuses what cannot admit a send, with the commands to run instead, and a build or session
/// without the release round.
pub fn answer(root: &RepositoryRoot, a: &AnswerRequest) -> Result<Value> {
    if let Some(message) = not_admitted(root, a) {
        return Err(Box::new(AnswerNotAdmitted(message)));
    }
    #[cfg(all(feature = "durable-release", unix))]
    return round::terminal(root, a);
    #[cfg(not(all(feature = "durable-release", unix)))]
    {
        let _ = root;
        Err(format!(
            "release answers are unavailable in this build: build critx-workflow with --features durable-release on Linux or macOS to run {}",
            a.command()
        )
        .into())
    }
}

/// The text a person reads for a record of [`answer`]: the sheet or outcome, or the refusal.
#[must_use]
pub fn text(record: &Value) -> String {
    let field = if record.get("ok") == Some(&Value::Bool(true)) {
        "/result/text"
    } else {
        "/error/message"
    };
    record
        .pointer(field)
        .and_then(Value::as_str)
        .map_or_else(|| record.to_string(), str::to_owned)
}

#[cfg(all(feature = "durable-release", unix))]
pub mod round;

#[cfg(test)]
pub(super) mod tests;
