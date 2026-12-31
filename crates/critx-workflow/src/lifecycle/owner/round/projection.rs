//! Row facts decoded from one round prefix. No checkout or destination is consulted.
use super::*;
use crate::lifecycle::{journal, store};
use crate::native::release::resolver::PreparedRecord;
use crate::native::release::targets::MemberReader;
use critx_protocol::{Decision, Plan, Record, State};
use critx_state::release::{DecisionBasis, Observation};
use critx_wire::{Key, Limits};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub(crate) enum Basis {
    Answer {
        work: String,
        decision: RecordRef,
        candidate: RecordRef,
    },
    Correction {
        work: String,
        decision: RecordRef,
    },
    PreparedWork {
        work: String,
        plan: RecordRef,
    },
}
impl From<&DecisionBasis> for Basis {
    fn from(a: &DecisionBasis) -> Self {
        Self::Answer {
            work: a.work_id.clone(),
            decision: a.decision.clone(),
            candidate: a.candidate.clone(),
        }
    }
}
impl Basis {
    pub(super) fn work(&self) -> &str {
        match self {
            Self::Answer { work, .. }
            | Self::Correction { work, .. }
            | Self::PreparedWork { work, .. } => work,
        }
    }
}

fn unique<'a>(members: impl Iterator<Item = &'a Bytes>, what: &str) -> Result<&'a Bytes> {
    let mut members = members;
    let one = members.next().ok_or_else(|| format!("restore {what}"))?;
    if let Some(other) = members.next() {
        return Err(format!(
            "ambiguous {what}: {} ({}) and {} ({})",
            one.key, one.sha256, other.key, other.sha256
        )
        .into());
    }
    Ok(one)
}
fn checked(w: &Store<'_>, r: &RecordRef, format: &str) -> Result<Vec<u8>> {
    let data = w.read(&r.key).map_err(|e| {
        store::missing_record(w.root, r, format!("restore {} ({}): {e}", r.key, r.sha256))
    })?;
    if store::bind(r.key.clone(), &data, format) != *r {
        return Err(RetainedFailure::Restore {
            reference: Bytes {
                key: r.key.clone(),
                byte_len: r.byte_len,
                sha256: r.sha256.clone(),
            },
            message: format!(
                "restore {format} {} ({} bytes, sha256:{})",
                r.key, r.byte_len, r.sha256
            ),
        }
        .into());
    }
    Ok(data)
}
fn record_key(w: &Store<'_>, key: &Key, stage: &str) -> Result<()> {
    if key.as_str().rsplit_once('/').map(|(dir, _)| dir) != Some(w.key(stage)?.as_str()) {
        return Err(format!("{key} is not a {stage} record of work {}", w.work).into());
    }
    Ok(())
}

/// Resolve the two immutable records cited at preparation, never the latest plan or verdict.
pub(crate) fn preparation_records(
    work: &environment::Work,
    plan: &RecordRef,
    verdict: &Bytes,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let root = RepositoryRoot::open_absolute(&work.workspace)?;
    let w = Store::observe(&root, &work.work)?.ok_or(WorkBusy)?;
    record_key(&w, &plan.key, "plan")?;
    record_key(&w, &verdict.key, "verdict")?;
    let approval = w.read(&verdict.key)?;
    if Bytes::of(verdict.key.clone(), &approval) != *verdict {
        return Err("restore the critic verdict recorded at preparation".into());
    }
    Ok((checked(&w, plan, Plan::FORMAT)?, approval))
}

pub(crate) fn decision_record(work: &environment::Work, decision: &RecordRef) -> Result<Vec<u8>> {
    let root = RepositoryRoot::open_absolute(&work.workspace)?;
    let w = Store::observe(&root, &work.work)?.ok_or(WorkBusy)?;
    record_key(&w, &decision.key, "decision")?;
    checked(&w, decision, Decision::FORMAT)
}

fn decision(w: &Store<'_>, basis: &Basis) -> Result<(RecordRef, Decision)> {
    let (reference, d) = match basis {
        Basis::PreparedWork { plan, .. } => {
            record_key(w, &plan.key, "plan")?;
            let found = super::super::fulfilled(w, &plan.key)?.ok_or_else(|| {
                format!(
                    "no fulfilled journalled decision for work {} plan {} ({})",
                    w.work, plan.key, plan.sha256
                )
            })?;
            if &found.1.plan != plan {
                return Err(format!("restore prepared plan {} ({})", plan.key, plan.sha256).into());
            }
            found
        }
        Basis::Answer { decision, .. } | Basis::Correction { decision, .. } => {
            record_key(w, &decision.key, "decision")?;
            if !journal::published(w, decision)? {
                return Err(format!(
                    "restore the journal entry for {} ({})",
                    decision.key, decision.sha256
                )
                .into());
            }
            let Record::Decision(d) = protocol::decode(
                Decision::FORMAT,
                &checked(w, decision, Decision::FORMAT)?,
                &Limits::default(),
            )?
            else {
                return Err("expected a decision".into());
            };
            (decision.clone(), *d)
        }
    };
    if d.state != State::Fulfilled
        || d.work_id != w.work
        || w.stage("decision", &d.id, d.revision.get())? != reference.key
    {
        return Err(format!(
            "{} is not the fulfilled decision of {}",
            reference.key, w.work
        )
        .into());
    }
    Ok((reference, d))
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct UnboundDescription(String);

/// Resolve the saved records and inventory, not today's delivery or source checkouts.
pub(super) fn delivery(w: &Store<'_>, basis: &Basis, description: &Bytes) -> Result<Judged> {
    let (reference, d) = decision(w, basis)?;
    record_key(w, &d.plan.key, "plan")?;
    let Record::Plan(plan) = protocol::decode(
        Plan::FORMAT,
        &checked(w, &d.plan, Plan::FORMAT)?,
        &Limits::default(),
    )?
    else {
        return Err("expected a plan".into());
    };
    if plan.work_id != w.work
        || w.stage("plan", &plan.id, plan.revision.get())? != d.plan.key
        || plan.predecessor.is_none()
        || plan.context.release_type != protocol::ReleaseType::Release
        || !plan.scope.subjects.contains(description)
    {
        return Err(UnboundDescription(format!(
            "{} does not bind this round's description {} ({}) on a promoted release",
            d.plan.key, description.key, description.sha256
        ))
        .into());
    }
    let release = plan.release.as_ref().ok_or("expected a promoted release")?;
    if d.snapshot.key != w.key(&format!("manifests/{}.json", d.snapshot.sha256))? {
        return Err(format!(
            "restore snapshot {} ({})",
            d.snapshot.key, d.snapshot.sha256
        )
        .into());
    }
    let snapshot = critx_wire::read_inventory(
        &checked(w, &d.snapshot, critx_wire::INVENTORY_FORMAT)?,
        &Limits::default(),
    )?;
    let entry = |key: &Key| {
        snapshot.iter().find(|f| f.key == *key).ok_or_else(|| {
            format!(
                "restore {key} in snapshot {} ({})",
                d.snapshot.key, d.snapshot.sha256
            )
        })
    };
    let as_record = |b: &Bytes, fmt: &str| RecordRef {
        key: b.key.clone(),
        byte_len: b.byte_len,
        sha256: b.sha256.clone(),
        format: fmt.into(),
    };
    let cand = entry(&release.candidate)?;
    let candidate = as_record(cand, critx_wire::INVENTORY_FORMAT);
    if matches!(basis, Basis::Answer { candidate: expected, .. } if expected != &candidate) {
        return Err(format!(
            "candidate {} ({}) differs from the answer",
            candidate.key, candidate.sha256
        )
        .into());
    }
    let blob = |b: &Bytes| store::retained_member(w.root, &w.work, b);
    let inventory = critx_wire::read_inventory(&blob(cand)?, &Limits::default())?;
    let by_key: BTreeMap<_, _> = snapshot.iter().map(|b| (&b.key, b)).collect();
    for b in &inventory {
        if by_key.get(&b.key).copied() != Some(b) {
            return Err(format!(
                "restore {} ({}) in snapshot {}",
                b.key, b.sha256, d.snapshot.key
            )
            .into());
        }
    }
    let argument = as_record(entry(&release.argument)?, "critx.assurance-case/2");
    let train = release
        .train
        .as_ref()
        .map(|key| -> Result<_> {
            let b = entry(key)?;
            let value: Value = serde_json::from_slice(&blob(b)?)?;
            let format = value
                .get("format")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "critx.release-train/1" | "critx.release-train/2"))
                .ok_or_else(|| format!("restore train {} ({})", b.key, b.sha256))?;
            Ok(as_record(b, format))
        })
        .transpose()?;
    Ok(Judged {
        work: w.work.clone(),
        decision_id: d.id,
        decision: reference,
        candidate,
        argument,
        train,
        inventory,
        description: Some((description.clone(), blob(description)?)),
        commits: d.observed_commits.unwrap_or_default(),
    })
}

pub(super) fn work_delivery(
    root: &RepositoryRoot,
    named: Option<&str>,
    r: &RoundCapture,
    basis: &Basis,
) -> Result<Judged> {
    if named.is_some_and(|id| id != basis.work()) {
        return Err(format!("this round binds work {}, not the named work", basis.work()).into());
    }
    delivery(
        &Store::open(root, basis.work(), false)?,
        basis,
        &r.membership.description,
    )
}

pub(super) fn prepared(
    r: &RoundCapture,
    operator: Option<&environment::Operator>,
) -> Result<Basis> {
    let p = r
        .preparation
        .as_ref()
        .filter(|o| o.outcome == Outcome::Prepared)
        .ok_or("no prepared work at this sequence")?;
    let b = unique(
        p.evidence
            .iter()
            .filter(|b| b.key.as_str() == "prepared.json"),
        "prepared.json of this round",
    )?;
    let dir = &operator
        .ok_or_else(|| format!("restore the environment for {} ({})", b.key, b.sha256))?
        .staging;
    let data = crate::native::release::resolver::retained(&dir.join("prepared"), b)?;
    let p = PreparedRecord::read(&data)?;
    if p.round != r.membership.round
        || p.head != r.head
        || p.description != r.membership.description
        || p.pins != r.revision.pins
    {
        return Err(format!("{} ({}) does not describe this admission", b.key, b.sha256).into());
    }
    Ok(Basis::PreparedWork {
        work: p.work.ok_or("preparation states no work")?,
        plan: p.plan.ok_or("preparation states no plan")?,
    })
}

#[derive(Debug)]
pub(crate) enum Payload {
    Git(git_adapter::UpdateRecord),
    Publication(
        github_adapter::Hosted,
        github_adapter::inventory::Inventory,
        Bytes,
    ),
    Dispatch(github_adapter::CiDispatch),
    Draft(github_adapter::Transfer),
    Upload(Bytes),
    ImageManifest(Digest),
    CrateArchive,
    NoSourceCommit,
    Unanswerable(&'static str),
}

fn decode_record<T: serde::de::DeserializeOwned>(
    (reference, body): (&Bytes, Vec<u8>),
) -> Result<T> {
    serde_json::from_slice(&body)
        .map_err(|e| format!("restore {} ({}): {e}", reference.key, reference.sha256).into())
}

pub(super) fn payload(
    entries: &[Bytes],
    kind: &str,
    target: &Target,
    mut read: impl FnMut(&Bytes) -> Result<Vec<u8>>,
) -> Result<Payload> {
    if entries.is_empty() {
        return Ok(Payload::Unanswerable(NO_FILES));
    }
    let mut checked = |b: &Bytes| -> Result<Vec<u8>> {
        let body = read(b)?;
        if Bytes::of(b.key.clone(), &body) != *b {
            return Err(format!(
                "restore {} ({} bytes, sha256:{})",
                b.key, b.byte_len, b.sha256
            )
            .into());
        }
        Ok(body)
    };
    let mut record = |format| -> Result<(&Bytes, Vec<u8>)> {
        let (index, body) = git_adapter::record_in(entries, format, |i| {
            let b = entries.get(i).ok_or("missing record index")?;
            checked(b).map_err(|e| e.to_string())
        })
        .map_err(|e| {
            format!(
                "{e}; selected references: {}",
                entries
                    .iter()
                    .map(|b| format!("{} ({})", b.key, b.sha256))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        Ok((entries.get(index).ok_or("missing record index")?, body))
    };
    Ok(match kind {
        "git.push" | "git.tag" | "ref.delete" | "history.replace" => {
            Payload::Git(decode_record(record(git_adapter::UPDATE_FORMAT)?)?)
        }
        "ci.dispatch" => {
            Payload::Dispatch(decode_record(record(github_adapter::CI_DISPATCH_FORMAT)?)?)
        }
        "transfer.create" | "transfer.delete" => {
            Payload::Draft(decode_record(record(github_adapter::TRANSFER_FORMAT)?)?)
        }
        "transfer.upload" => {
            Payload::Upload(unique(entries.iter(), "transfer upload file")?.clone())
        }
        "image.push" => manifest(entries).map_or(Payload::Unanswerable(NO_MANIFEST), |m| {
            Payload::ImageManifest(m.sha256.to_artifact_digest())
        }),
        "hosted.release" => {
            let h: github_adapter::Hosted = decode_record(record(github_adapter::HOSTED_FORMAT)?)?;
            let b = unique(
                entries
                    .iter()
                    .filter(|b| b.key.as_str().rsplit('/').next() == Some("inventory.json")),
                &format!("inventory.json ({})", h.inventory_sha256),
            )?;
            let (inventory, _, _) = h
                .resolve(&checked(b)?, &target.coordinate)
                .map_err(|e| format!("{} ({}): {e}", b.key, b.sha256))?;
            Payload::Publication(h, inventory, b.clone())
        }
        "crate.upload" => Payload::CrateArchive,
        _ => Payload::NoSourceCommit,
    })
}

#[derive(Debug)]
pub(crate) struct RowFacts {
    work: String,
    pub target: Target,
    entries: Vec<Bytes>,
    pub head: Digest,
    pub decision: Option<RecordRef>,
    pub settlement: Option<Observation>,
    pub payload: Result<Payload, String>,
    pub reading: Result<Option<Value>, String>,
}
#[derive(Debug)]
pub(crate) struct Projection {
    pub sequence: u64,
    pub basis: Result<Basis, String>,
    pub current: Result<Judged, String>,
    pub rows: BTreeMap<String, RowFacts>,
}
impl Projection {
    pub fn complete(&self) -> Result<(), &str> {
        self.current.as_ref().map_err(String::as_str)?;
        for row in self.rows.values() {
            row.payload.as_ref().map_err(String::as_str)?;
            row.reading.as_ref().map_err(String::as_str)?;
        }
        Ok(())
    }
}

/// Object-store inputs can only be constructed from the references selected for a row.
pub(crate) struct MemberRef<'a>(&'a str, &'a Bytes);
impl<'a> MemberRef<'a> {
    pub(super) fn parts(&self) -> (&'a str, &'a Bytes) {
        (self.0, self.1)
    }
}
pub(crate) struct EvidenceRef<'a>(&'a Bytes);
impl EvidenceRef<'_> {
    pub(super) fn reference(&self) -> &Bytes {
        self.0
    }
}
fn member(
    binding: &impl BoundObjects,
    work: &str,
    entries: &[Bytes],
    b: &Bytes,
) -> Result<Vec<u8>> {
    if !entries.contains(b) {
        return Err(format!("{} ({}) is not bound to this row", b.key, b.sha256).into());
    }
    binding.member(MemberRef(work, b))
}
impl RowFacts {
    pub(crate) fn entries(&self) -> &[Bytes] {
        &self.entries
    }
    pub(super) fn read(&self, binding: &impl BoundObjects, b: &Bytes) -> Result<Vec<u8>> {
        member(binding, &self.work, &self.entries, b)
    }
}
pub(super) fn answered_member(
    binding: &impl BoundObjects,
    r: &RoundCapture,
    step: &str,
    b: &Bytes,
) -> Result<Vec<u8>> {
    let a = r.answers.get(step).ok_or("restore the reader's answer")?;
    let basis = r
        .answer_basis(&a.answer)
        .ok_or_else(|| format!("restore answer {}", a.answer))?;
    member(binding, &basis.work_id, &a.entries, b)
}

async fn current_basis<J: FrozenInputs, B: BoundObjects>(
    journal: &J,
    binding: &B,
    r: &RoundCapture,
    live: bool,
) -> Result<Basis> {
    if live {
        return binding.prepared(r);
    }
    if let Some(b) = r.latest_basis() {
        return Ok(b.into());
    }
    if let Some(change) = &r.revision.correction {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Change {
            format: String,
            work: String,
            decision: RecordRef,
        }
        let data = frozen_input(journal, r, change).await?;
        let c: Change = serde_json::from_slice(&data)?;
        if c.format != CORRECTION_FORMAT {
            return Err(format!(
                "restore {CORRECTION_FORMAT} {} ({})",
                change.key, change.sha256
            )
            .into());
        }
        return Ok(Basis::Correction {
            work: c.work,
            decision: c.decision,
        });
    }
    Err("this prefix binds no decision for proposed writes".into())
}

/// Without a sequence, capture the live sheet here. A replay uses only journalled decisions.
pub(crate) async fn project<J: RoundJournal, B: BoundObjects>(
    journal: &J,
    binding: &B,
    round: &str,
    sequence: Option<u64>,
) -> Result<(RoundCapture, Projection)> {
    let capture = match sequence {
        Some(seq) => journal.capture_at(round, seq).await,
        None => journal.capture(round).await,
    }
    .map_err(|e| format!("{}: {}", code(e.code), e.message))?;
    let facts = for_capture(journal, binding, &capture, sequence.is_none()).await;
    Ok((capture, facts))
}

pub(super) async fn for_capture<J: FrozenInputs, B: BoundObjects>(
    journal: &J,
    binding: &B,
    capture: &RoundCapture,
    live: bool,
) -> Projection {
    let basis = current_basis(journal, binding, capture, live)
        .await
        .map_err(|e| e.to_string());
    project_basis(journal, binding, capture, basis).await
}

pub(super) async fn project_basis<J: FrozenInputs, B: BoundObjects>(
    journal: &J,
    binding: &B,
    r: &RoundCapture,
    basis: Result<Basis, String>,
) -> Projection {
    let current = match &basis {
        Ok(b) => resolve(journal, binding, r, b, &r.head).await,
        Err(e) => Err(e.clone()),
    };
    let desc = current
        .as_ref()
        .ok()
        .and_then(|j| j.description.as_ref())
        .and_then(|(_, data)| ReleaseDescription::read(data).ok());
    let steps = desc.as_ref().map_or_else(BTreeMap::new, steps);
    let mut past = BTreeMap::new();
    let mut rows = BTreeMap::new();
    for (id, m) in &r.membership.steps {
        let Some(row) = r.write_row(id) else { continue };
        let claim = row.claim;
        let settlement = row.settlement;
        let head = row.head;
        let covering = claim
            .and_then(|c| c.intent.coverage.as_ref())
            .zip(row.decision);
        let answer = covering.map(|(_, a)| a);
        let delivery = if let Some((cover, a)) = covering {
            let key = &cover.answer;
            if current.as_ref().is_ok_and(|j| {
                &r.head == head
                    && j.work == a.work_id
                    && j.decision == a.decision
                    && j.candidate == a.candidate
            }) {
                current.as_ref()
            } else {
                let entry = match past.entry(key) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(resolve(journal, binding, r, &a.into(), head).await)
                    }
                };
                entry.as_ref()
            }
        } else {
            current.as_ref()
        };
        let target = row.target.clone();
        let step = steps.get(id.as_str());
        let entries = claim.map_or_else(
            || {
                delivery
                    .ok()
                    .and_then(|j| Some(sealed(step?, id, &j.inventory)))
                    .unwrap_or_default()
            },
            |c| c.intent.sealed.clone(),
        );
        let reader = m.reader_kind();
        let facts = delivery.map_err(Clone::clone).and_then(|j| {
            if claim.is_none() && step.is_none() {
                return Err(format!("restore {id} in {}", r.membership.description.key));
            }
            if claim.is_some() && entries.iter().any(|b| !j.inventory.contains(b)) {
                return Err(format!(
                    "claim of {id} differs from candidate {} ({})",
                    j.candidate.key, j.candidate.sha256
                ));
            }
            payload(&entries, reader, &target, |b| {
                member(binding, &j.work, &entries, b)
            })
            .map_err(|e| e.to_string())
        });
        let reading = reading(binding, r, id, reader, settlement, facts.as_ref().ok())
            .map_err(|e| e.to_string());
        rows.insert(
            id.clone(),
            RowFacts {
                target,
                entries,
                work: answer
                    .map(|a| a.work_id.clone())
                    .or_else(|| delivery.ok().map(|j| j.work.clone()))
                    .unwrap_or_default(),
                head: head.clone(),
                decision: answer
                    .map(|a| a.decision.clone())
                    .or_else(|| delivery.ok().map(|j| j.decision.clone())),
                settlement: settlement.cloned(),
                payload: facts,
                reading,
            },
        );
    }
    Projection {
        sequence: r.sequence,
        basis,
        current,
        rows,
    }
}
async fn resolve<J: FrozenInputs, B: BoundObjects>(
    journal: &J,
    binding: &B,
    r: &RoundCapture,
    b: &Basis,
    head: &Digest,
) -> Result<Judged, String> {
    let rev = r
        .admission(head)
        .ok_or_else(|| format!("restore admission {head}"))?;
    let data = frozen_input(journal, r, &rev.pins)
        .await
        .map_err(|e| e.to_string())?;
    let pins = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    let delivery = binding.bound(r, b).map_err(|e| e.to_string())?;
    same_release(r, &delivery, &pins).map_err(|e| e.to_string())?;
    Ok(delivery)
}
fn reading<B: BoundObjects>(
    binding: &B,
    r: &RoundCapture,
    id: &str,
    kind: &str,
    settled: Option<&Observation>,
    facts: Option<&Payload>,
) -> Result<Option<Value>> {
    let refs = if let Some(o) = settled {
        &o.evidence[..]
    } else if let Some(Reading::Present { evidence, .. } | Reading::Absent { evidence, .. }) =
        r.held.get(id).and_then(|h| h.last_read.as_ref())
    {
        std::slice::from_ref(evidence)
    } else {
        return Ok(None);
    };
    let (key, format) = match kind {
        "hosted.release" => ("hosted/reading.json", "critx.hosted-reading/2"),
        "ci.dispatch" => ("ci/dispatch-reading.json", "critx.ci-dispatch-reading/1"),
        _ => return Ok(None),
    };
    let b = unique(
        refs.iter().filter(|b| b.key.as_str() == key),
        &format!("{id} {key} among {refs:?}"),
    )?;
    let body = binding
        .evidence(EvidenceRef(b))
        .filter(|v| Bytes::of(b.key.clone(), v) == *b)
        .ok_or_else(|| format!("restore {} ({})", b.key, b.sha256))?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|e| format!("{} ({}): {e}", b.key, b.sha256))?;
    if value.get("format").and_then(Value::as_str) != Some(format) {
        return Err(format!("restore {format} {} ({})", b.key, b.sha256).into());
    }
    let claim = r
        .steps
        .get(id)
        .and_then(|s| s.claim.as_ref())
        .ok_or_else(|| format!("{id} has no claim for {}", b.key))?;
    let correlation = claim.intent.effect.as_str().trim_start_matches("sha256:");
    if value.get("correlation").and_then(Value::as_str) != Some(correlation) {
        return Err(format!(
            "restore the reading of claim {}: {} ({})",
            claim.fence, b.key, b.sha256
        )
        .into());
    }
    if let Some(Payload::Publication(h, inv, _)) = facts {
        let t: github_adapter::Reading =
            serde_json::from_slice(&body).map_err(|e| format!("{} ({}): {e}", b.key, b.sha256))?;
        if t.repository != h.repository
            || t.commit != h.commit
            || t.inventory_sha256 != h.inventory_sha256
            || !t.rows.iter().map(|row| row.child.as_str()).eq(inv
                .children
                .iter()
                .map(github_adapter::inventory::Child::id))
        {
            return Err(format!("restore matching publication reading {refs:?}").into());
        }
    }
    Ok(Some(value))
}
