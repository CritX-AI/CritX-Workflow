//! Select the host's admission and actual receipt; the model checks their relationship.
use super::{
    BTreeMap, BTreeSet, Bodies, Bytes, Limits, Path, RecordRef, RepositoryRoot, Result, Review,
    ReviewSession, Serialize, Store, input_key, insert_bound, journal, parse, store,
};
use critx_protocol::review::route::{NoWitness, RouteRows, route_witnesses_for};
use serde::Deserialize;

#[derive(Serialize)]
pub(in super::super) struct Selected {
    pub(super) origin: String,
    admission: RecordRef,
    receipt: RecordRef,
    run: RecordRef,
    confirmed_by: &'static str,
    pub(super) witnessed: BTreeSet<String>,
}

#[derive(Default)]
pub(in super::super) struct Examination {
    pub(super) rows: RouteRows,
    pub(super) selected: Vec<Selected>,
    unchecked: BTreeMap<String, Unchecked>,
    pub(super) claims: BTreeSet<(String, String)>,
    pub(super) witnessed: BTreeMap<String, BTreeSet<String>>,
    pub(super) stated: BTreeMap<usize, (String, critx_wire::Sha256Hex)>,
    pub(super) counting: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
enum Unchecked {
    Claim,
    Session,
    EarlierSave,
    OtherCheckout,
    Unconfirmed,
}

impl Unchecked {
    fn reason(self) -> (&'static str, &'static str) {
        match self {
            Self::Claim => (
                "unverified_claim",
                "This is an imported claim. Dispatch the planned reviewer to judge this item",
            ),
            Self::Session => (
                "route_not_checked",
                "Run critx-workflow decide in the checkout that dispatched the review",
            ),
            Self::EarlierSave => (
                "no_retained_run",
                "This judgement has no retained review run. Dispatch the review again",
            ),
            Self::OtherCheckout => (
                "checkout_journal_missing",
                "This checkout has no index for that dispatch. Run critx-workflow decide at the original checkout path",
            ),
            Self::Unconfirmed => (
                "session_index_missing",
                "This session did not confirm the dispatch. Run critx-workflow decide in the checkout that dispatched the review",
            ),
        }
    }
}

impl Examination {
    /// Keep a receipt attached to the exact published judgment and its citations.
    #[cfg(feature = "review")]
    pub(in super::super) fn studio_witnesses(
        &self,
        published: &Review,
        plan: &critx_protocol::Plan,
    ) -> Vec<serde_json::Value> {
        use critx_protocol::{Actor, RouteSubject};
        self.rows.iter().filter_map(|((unit, origin), row)| {
            let witness = row.as_ref().ok()?;
            if !self.witnessed.get(origin)?.contains(unit) {
                return None;
            }
            let j = published.judgements.get(witness.index)?;
            let run = &witness.route;
            let cross = plan.routes.iter().flatten().any(|r| {
                let (Actor::Agent(author), Actor::Agent(reviewer)) = (&r.author, &r.reviewer) else {
                    return false;
                };
                r.subject == RouteSubject::Delivery
                    && author.family != reviewer.family
                    && author.family_map == reviewer.family_map
                    && reviewer.provider == run.provider
                    && reviewer.model == run.model
            });
            Some(serde_json::json!({
                "origin":origin, "unit":unit, "revision":j.revision, "item":j.item_sha256,
                "remarks":j.remarks, "cross_family":cross, "provider":run.provider, "model":run.model,
                "run":run.run.sha256, "receipt":run.receipt.sha256, "published":published.revision
            }))
        }).collect()
    }

    pub(super) fn issue(&self, key: &(String, String)) -> Option<(&'static str, String)> {
        if self.claims.contains(key) {
            return Some(("unsupported_claim", "This imported judgement has no host statement. It earns no independent credit; dispatch the planned reviewer if this item still needs review.".into()));
        }
        let (code, action) = match self.rows.get(key) {
            Some(Ok(_)) => return None,
            Some(Err(reason)) => (reason.code(), action(*reason)),
            None => self
                .unchecked
                .get(&key.1)
                .copied()
                .unwrap_or(Unchecked::Claim)
                .reason(),
        };
        Some((code, format!("No independent credit ({code}). {action}.")))
    }
}

fn statements(
    result: &mut Examination,
    w: &Store<'_>,
    r: &Review,
    s: &ReviewSession<'_>,
) -> Result<()> {
    s.outside(w)?;
    let agents = super::agent_origins(r);
    for (i, j) in r
        .judgements
        .iter()
        .enumerate()
        .filter(|(_, j)| agents.contains(&j.origin))
    {
        let (actor, row) = super::ReviewAct::Judgement(i).row(r)?;
        let (name, bytes) = ReviewSession::receipt(w, r, &actor, "admitted-dispatch", &row)?;
        if s.journal
            .get_immutable(&name, &critx_wire::Digest::from_bytes(&bytes))
            .is_ok()
        {
            result
                .stated
                .insert(i, (actor, critx_wire::sha256_hex(&bytes)));
        } else {
            result.claims.insert((j.unit.clone(), j.origin.clone()));
        }
    }
    Ok(())
}

fn bind_dispatch(
    w: &Store<'_>,
    originals: &mut Bodies,
    pins: &[u8],
) -> Result<(RecordRef, RecordRef, RecordRef)> {
    let (admission, receipt, run, answer): (RecordRef, RecordRef, RecordRef, Bytes) =
        serde_json::from_value(parse(pins)?)?;
    for b in [
        critx_cert::raw(&admission),
        critx_cert::raw(&receipt),
        critx_cert::raw(&run),
        answer,
    ] {
        if let Ok(bytes) = w.read(&b.key)
            && Bytes::of(b.key.clone(), &bytes) == b
        {
            insert_bound(originals, b.key, bytes)?;
        }
    }
    // A host-selected, bound run names its source. Never load one from an imported path.
    if let Some(body) = originals.get(&run.key)
        && let Ok(value) = parse(body)
        && let Some(source) = value
            .get("inputs")
            .and_then(|v| RecordRef::deserialize(v).ok())
        && let Ok(bytes) = super::origin_bytes(w, &source)
    {
        insert_bound(originals, source.key, bytes)?;
    }
    Ok((admission, receipt, run))
}

pub(super) fn examine(
    w: &Store<'_>,
    r: &Review,
    reference: &RecordRef,
    units: &critx_protocol::review::Requirements,
    originals: &mut Bodies,
    session: Option<&ReviewSession<'_>>,
) -> Result<Examination> {
    let mut result = Examination::default();
    if let Some(s) = session {
        statements(&mut result, w, r, s)?;
    }
    let stated_origins: BTreeSet<_> = result
        .stated
        .keys()
        .filter_map(|i| r.judgements.get(*i))
        .map(|j| j.origin.as_str())
        .collect();
    let mut receipts = BTreeMap::new();
    for o in &r.origins {
        let reason = if session.is_none() {
            Unchecked::Session
        } else if let Some(a) = &o.agent
            && a.route_receipt.is_some()
        {
            if a.run.is_none() {
                Unchecked::EarlierSave
            } else {
                Unchecked::OtherCheckout
            }
        } else {
            Unchecked::Claim
        };
        result.unchecked.insert(o.id.clone(), reason);
        if stated_origins.contains(o.id.as_str())
            && let Some(receipt) = o.agent.as_ref().and_then(|a| a.route_receipt.as_ref())
        {
            receipts
                .entry(receipt.sha256.clone())
                .or_insert_with(BTreeSet::new)
                .insert(o.id.as_str());
        }
    }
    if receipts.is_empty() {
        return Ok(result);
    }
    let host = RepositoryRoot::open_absolute(journal::local(w)?.root())?;
    for (digest, origins) in receipts {
        let name = format!("review-dispatch/{digest}.json");
        let key = input_key(&name)?;
        if !host.resolve(Path::new(&name))?.try_exists()? {
            continue;
        }
        // Never use a path from an imported agent row to select files to package.
        let pins = store::regular(&host, &key)?;
        let (admission, receipt, run) = bind_dispatch(w, originals, &pins)?;
        let Some(session) = session else { continue };
        if session
            .journal
            .get_immutable(&name, &critx_wire::Digest::from_bytes(&pins))
            .is_err()
        {
            for origin in origins {
                result
                    .unchecked
                    .insert(origin.to_owned(), Unchecked::Unconfirmed);
            }
            continue;
        }
        let confirmed_by = session.confirmed_by(host.canonical_path());
        for origin in &origins {
            result.selected.push(Selected {
                origin: (*origin).to_owned(),
                admission: admission.clone(),
                receipt: receipt.clone(),
                run: run.clone(),
                confirmed_by,
                witnessed: BTreeSet::new(),
            });
        }
        let rows = route_witnesses_for(
            reference,
            units,
            &store::artifacts(originals)?,
            &admission,
            &receipt,
            &Limits::default(),
            |i| result.stated.contains_key(&i),
        )?;
        result.rows.extend(
            rows.into_iter()
                .filter(|((_, origin), _)| origins.contains(origin.as_str())),
        );
    }
    Ok(result)
}

fn action(reason: NoWitness) -> &'static str {
    match reason {
        NoWitness::AnotherRun | NoWitness::SourceMismatch | NoWitness::UnsupportedAnswer => {
            "The retained run does not support this judgement. Restore the original run files or dispatch the review again"
        }
        NoWitness::AmbiguousOrigin => {
            "Another origin names the same dispatch. Dispatch the review again"
        }
        NoWitness::NoAdmission => {
            "The retained admission or receipt is missing, changed or belongs to another dispatch. Restore the files under .critx/work or dispatch the planned reviewer again"
        }
        NoWitness::StaleUnit => "Dispatch the review again to judge the current passage",
        NoWitness::Limit => "Review a smaller selection of items",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{ReviewAct, bind, canonical_json_bytes, json};
    use critx_protocol::review::{
        Actor, ActorKind, AgentRun, Judgement, Origin, Purpose, Scope, Subject, Unit, Verdict,
        canonical_bytes, derive_requirements,
    };
    use critx_state::store::{FileStore, StoreKind};
    use critx_wire::{Digest, Key};

    const WORDING: &[u8] = b"# Identical wording\n";

    fn write_dispatch(
        work: &Store<'_>,
        session: &FileStore,
        plan: &RecordRef,
        source: &RecordRef,
        tag: &str,
        judged: &Unit,
        confirm: bool,
    ) -> Result<(RecordRef, RecordRef)> {
        let answer_bytes = canonical_json_bytes(&json!([{
            "unit": judged.id,
            "revision": judged.anchor.revision,
            "item_sha256": judged.item_sha256,
            "verdict": "clean",
            "remarks": []
        }]))?;
        let answer_key = Key::parse(&format!(".critx/work/mission/native/{tag}-answer.json"))?;
        work.write(&answer_key, &answer_bytes, true)?;
        let answer = Bytes::of(answer_key, &answer_bytes);

        let dispatch_fields = json!({
            "role": "review",
            "run": format!("run-{tag}"),
            "plan": plan,
            "admission_sha256": Digest::from_bytes(tag.as_bytes()),
            "policy_sha256": Digest::from_bytes(b"policy"),
            "executable_sha256": critx_wire::sha256_hex(b"reviewer"),
        });
        let mut admission_body = dispatch_fields.clone();
        admission_body
            .as_object_mut()
            .ok_or("admission object")?
            .insert("work".into(), json!("mission"));
        let admission_bytes = canonical_json_bytes(&admission_body)?;
        let admission_key =
            Key::parse(&format!(".critx/work/mission/native/{tag}-admission.json"))?;
        work.write(&admission_key, &admission_bytes, true)?;
        let admission = bind(admission_key, &admission_bytes, "critx.critic-admission/1");

        let mut receipt_body = dispatch_fields;
        let receipt_obj = receipt_body.as_object_mut().ok_or("receipt object")?;
        receipt_obj.insert("format".into(), json!("critx.delegation-run/1"));
        receipt_obj.insert("admission".into(), json!(admission));
        receipt_obj.insert("inputs".into(), json!(source));
        receipt_obj.insert("answer".into(), json!(answer));
        receipt_obj.insert(
            "observed".into(),
            json!({"provider": "provider", "model": "m0", "basis": "observed"}),
        );
        let receipt_bytes = canonical_json_bytes(&receipt_body)?;
        let receipt_key = Key::parse(&format!(".critx/work/mission/native/{tag}-receipt.json"))?;
        work.write(&receipt_key, &receipt_bytes, true)?;
        let receipt = bind(receipt_key, &receipt_bytes, "critx.delegation-run/1");

        let run_bytes = canonical_json_bytes(&json!({
            "format": critx_protocol::Run::FORMAT,
            "work_id": "mission",
            "id": format!("run-{tag}"),
            "revision": 1,
            "activity": "review",
            "role": "delegate",
            "target": "local",
            "plan": plan,
            "inputs": source,
            "outputs": [answer],
            "native": [receipt],
            "outcome": "completed",
        }))?;
        let run_key = Key::parse(&format!(".critx/work/mission/run/{tag}-run.json"))?;
        work.write(&run_key, &run_bytes, true)?;
        let run = bind(run_key, &run_bytes, critx_protocol::Run::FORMAT);

        let pins = canonical_json_bytes(&json!([admission, receipt, run, answer]))?;
        let index_name = format!("review-dispatch/{}.json", receipt.sha256);
        journal::local(work)?.put_immutable(&index_name, &pins)?;
        if confirm {
            session.put_immutable(&index_name, &pins)?;
        }
        Ok((receipt, run))
    }

    fn clean_judgement(origin: &str, unit: &Unit) -> Judgement {
        Judgement {
            origin: origin.into(),
            unit: unit.id.clone(),
            revision: unit.anchor.revision.clone(),
            item_sha256: unit.item_sha256.clone(),
            verdict: Verdict::Clean,
            remarks: Vec::new(),
            note: None,
        }
    }

    fn agent_origin(
        id: &str,
        actor: &str,
        run_id: &str,
        source: RecordRef,
        dispatch: Option<(RecordRef, RecordRef)>,
    ) -> Origin {
        Origin {
            id: id.into(),
            actor: actor.into(),
            run_id: run_id.into(),
            source,
            session: None,
            agent: dispatch.map(|(route_receipt, run)| AgentRun {
                harness: "fixture".into(),
                model: "m0".into(),
                effort: "high".into(),
                route_receipt: Some(route_receipt),
                run: Some(run),
            }),
        }
    }

    fn review_fixture(
        plan: RecordRef,
        source: &RecordRef,
        subjects: Vec<Subject>,
        unit_a: &Unit,
        unit_b: &Unit,
        confirmed: (RecordRef, RecordRef),
        unconfirmed: (RecordRef, RecordRef),
    ) -> Result<Review> {
        let &(profile_key, profile_bytes) = critx_protocol::BUILTIN_PROFILES
            .first()
            .ok_or("missing built-in profile")?;
        let profile = bind(
            Key::parse(profile_key)?,
            profile_bytes,
            critx_protocol::Profile::FORMAT,
        );
        Ok(Review {
            format: critx_protocol::review::FORMAT.into(),
            work_id: "mission".into(),
            id: "delivery".into(),
            revision: 1,
            purpose: Purpose::DeliveredChange,
            profile,
            scope: Scope {
                subjects: vec![Key::parse("a.md")?, Key::parse("b.md")?],
                criteria: Vec::new(),
                plan: Some(plan),
            },
            subjects,
            baselines: Vec::new(),
            evidence: Vec::new(),
            units: vec![unit_a.clone(), unit_b.clone()],
            observations: Vec::new(),
            judgements: vec![
                clean_judgement("witnessed", unit_a),
                clean_judgement("witnessed", unit_b),
                clean_judgement("imported-name", unit_b),
                clean_judgement("unconfirmed-dispatch", unit_b),
            ],
            waivers: Vec::new(),
            actors: ["agent-a", "agent-b"]
                .into_iter()
                .map(|id| Actor {
                    id: id.into(),
                    kind: ActorKind::Agent,
                    user: "provider/m0".into(),
                    role: Some("reviewer".into()),
                    organization: None,
                })
                .collect(),
            origins: vec![
                agent_origin(
                    "witnessed",
                    "agent-a",
                    "run-confirmed",
                    source.clone(),
                    Some(confirmed),
                ),
                agent_origin(
                    "imported-name",
                    "agent-b",
                    "imported-run",
                    source.clone(),
                    None,
                ),
                agent_origin(
                    "unconfirmed-dispatch",
                    "agent-a",
                    "run-unconfirmed",
                    source.clone(),
                    Some(unconfirmed),
                ),
            ],
            remarks: Vec::new(),
            comments: Vec::new(),
            proposals: Vec::new(),
            dispositions: Vec::new(),
            edits: Vec::new(),
        })
    }

    fn identical_subjects() -> Result<(Vec<Subject>, Bodies, critx_protocol::review::Requirements)>
    {
        let blob_a = Bytes::of(Key::parse(".critx/work/mission/blobs/unit-a.md")?, WORDING);
        let blob_b = Bytes::of(Key::parse(".critx/work/mission/blobs/unit-b.md")?, WORDING);
        let subjects = vec![
            Subject {
                path: Key::parse("a.md")?,
                original: blob_a.clone(),
            },
            Subject {
                path: Key::parse("b.md")?,
                original: blob_b.clone(),
            },
        ];
        let originals = Bodies::from([
            (blob_a.key, WORDING.to_vec()),
            (blob_b.key, WORDING.to_vec()),
        ]);
        let requirements =
            derive_requirements((&subjects, &store::artifacts(&originals)?), None, &[])?;
        Ok((subjects, originals, requirements))
    }

    #[test]
    fn identical_wording_on_second_unit_never_inherits_dispatch_or_imported_credit() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let custody = journal::fixture_directory()?;
        let root = RepositoryRoot::open_absolute(repo.path())?;
        let work = Store::open(&root, "mission", true)?;
        let session_store = FileStore::open_objects(custody.path(), "mission", StoreKind::Mission)?;
        let session = ReviewSession {
            journal: &session_store,
        };

        let (subjects, mut originals, requirements) = identical_subjects()?;
        let [first, second] = requirements.units.as_slice() else {
            return Err("expected two derived units".into());
        };
        let (unit_a, unit_b) = (&first.unit, &second.unit);
        assert_ne!(unit_a.id, unit_b.id);
        assert_eq!(unit_a.item_sha256, unit_b.item_sha256);

        let plan = bind(
            Key::parse(".critx/work/mission/plan/plan-r1.json")?,
            b"{}",
            critx_protocol::Plan::FORMAT,
        );
        let entries: Vec<Bytes> = subjects.iter().map(|s| s.original.clone()).collect();
        let source_bytes = critx_wire::inventory_bytes(&entries, &Limits::default())?;
        let source_key = Key::parse(".critx/work/mission/source.json")?;
        work.write(&source_key, &source_bytes, true)?;
        let source = bind(source_key, &source_bytes, critx_wire::INVENTORY_FORMAT);

        let confirmed = write_dispatch(
            &work,
            &session_store,
            &plan,
            &source,
            "confirmed",
            unit_a,
            true,
        )?;
        let unconfirmed = write_dispatch(
            &work,
            &session_store,
            &plan,
            &source,
            "unconfirmed",
            unit_b,
            false,
        )?;
        let review = review_fixture(
            plan,
            &source,
            subjects,
            unit_a,
            unit_b,
            confirmed,
            unconfirmed,
        )?;

        for index in [0, 1, 3] {
            let (actor, row) = ReviewAct::Judgement(index).row(&review)?;
            let (name, bytes) =
                ReviewSession::receipt(&work, &review, &actor, "admitted-dispatch", &row)?;
            session_store.put_immutable(&name, &bytes)?;
        }

        let review_bytes = canonical_bytes(&review)?;
        let review_key = Key::parse(".critx/work/mission/review/review-r1.json")?;
        originals.insert(review_key.clone(), review_bytes.clone());
        let review_ref = bind(review_key, &review_bytes, critx_protocol::review::FORMAT);
        let exam = examine(
            &work,
            &review,
            &review_ref,
            &requirements,
            &mut originals,
            Some(&session),
        )?;

        let key_a = (unit_a.id.clone(), "witnessed".into());
        assert!(exam.rows.get(&key_a).is_some_and(Result::is_ok));
        assert!(exam.issue(&key_a).is_none());

        let key_b_reused = (unit_b.id.clone(), "witnessed".into());
        assert_eq!(
            exam.rows.get(&key_b_reused),
            Some(&Err(NoWitness::UnsupportedAnswer))
        );
        assert_eq!(
            exam.issue(&key_b_reused).map(|(code, _)| code),
            Some("unsupported_answer")
        );

        let key_b_imported = (unit_b.id.clone(), "imported-name".into());
        assert!(exam.claims.contains(&key_b_imported));
        assert_eq!(
            exam.issue(&key_b_imported).map(|(code, _)| code),
            Some("unsupported_claim")
        );

        let key_b_unconfirmed = (unit_b.id.clone(), "unconfirmed-dispatch".into());
        assert!(!exam.rows.contains_key(&key_b_unconfirmed));
        assert_eq!(
            exam.issue(&key_b_unconfirmed).map(|(code, _)| code),
            Some("session_index_missing")
        );
        Ok(())
    }
}
