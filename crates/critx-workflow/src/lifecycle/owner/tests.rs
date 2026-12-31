use super::*;
use critx_state::{
    governance::HostTrust,
    records::{Subject, Validity},
};

#[path = "../../../tests/git_env/mod.rs"]
pub(in crate::lifecycle) mod git_env;

pub(in crate::lifecycle) fn capability(
    store: &mut critx_state::store::FileStore,
    trust: &HostTrust,
    id: &str,
    source: &[u8],
    reference: &RecordRef,
    action: Action,
) -> Result<Capability> {
    use critx_state::store::{CommitRequest, StateStore};
    let manage = Scope {
        mission: id.into(),
        resource: id.into(),
        action: Action::Govern,
        destination: None,
        artifact: None,
    };
    let mut gov = match store.head()? {
        Some(head) => Governance::from_committed(
            critx_state::records::decode(&store.read(&head)?)?,
            trust.clone(),
            10,
        )?,
        None => {
            let a = trust.authenticate("editor", 1, 10, 1, 1)?;
            let gov = Governance::initialize(id, &a, trust.clone(), 10)?;
            let cap = gov.authorize(&a, &manage, 10)?;
            let initial = critx_state::records::encode(gov.mission())?;
            store.commit(CommitRequest::mission(
                "initial", None, &initial, &cap, &gov, 10,
            ))?;
            gov
        }
    };
    let a = trust.authenticate(
        "editor",
        1,
        10,
        gov.mission().policy_generation,
        gov.mission().entity_generation,
    )?;
    let instruction = format!("instruction-{}", critx_wire::sha256_hex(source));
    let scope = Scope {
        mission: id.into(),
        resource: reference.sha256.to_string(),
        action,
        destination: Some("editor".into()),
        artifact: Some(critx_wire::Digest::from_bytes(source)),
    };
    let authority = trust.attest_authority(
        &gov,
        &a,
        scope.clone(),
        Validity {
            not_before: 0,
            expires: 90,
            revoked: false,
        },
        10,
    )?;
    gov.issue_authority_grant(
        &authority,
        &instruction,
        Subject::Principal("editor".into()),
        10,
    )?;
    let a = trust.authenticate(
        "editor",
        1,
        10,
        gov.mission().policy_generation,
        gov.mission().entity_generation,
    )?;
    let cap = gov.authorize(&a, &scope, 10)?;
    let commit = gov.authorize(
        &a,
        &Scope {
            mission: id.into(),
            resource: id.into(),
            action: Action::Govern,
            destination: None,
            artifact: None,
        },
        10,
    )?;
    let bytes = critx_state::records::encode(gov.mission())?;
    let head = store.head()?;
    store.commit(CommitRequest::mission(
        &instruction,
        head.as_ref(),
        &bytes,
        &commit,
        &gov,
        10,
    ))?;
    Ok(cap)
}

/// A syntactically valid workspace decision is not a journaled Workflow decision.
#[test]
fn unjournaled_decision_never_takes_an_owner_successor_or_grant() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    std::fs::write(
        dir.join("critx-guidelines.lock"),
        include_bytes!("../../../../../critx-guidelines.lock"),
    )?;
    std::fs::write(
        dir.join("release.json"),
        include_bytes!("../../../tests/fixtures/lifecycle/release.json"),
    )?;
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
    ] {
        assert!(git_env::run(|git| git.current_dir(dir).args(args).status()).success());
    }
    let root = RepositoryRoot::open_absolute(dir)?;
    let release = |source: &str| Work {
        profile: Some("release".into()),
        source: Some(source.into()),
        ..Default::default()
    };
    prepare_checkouts(&root, release("release.json"), None, None)?;
    plan::promote(&root, &release("product"), None)?;
    let pending = {
        let w = Store::open(&root, "product", false)?;
        let (k, p) = w.latest_plan()?;
        let claim = Key::parse("chapter.md")?;
        let candidate = critx_wire::inventory_bytes(
            &[Bytes::of(claim.clone(), b"delivery")],
            &Limits::default(),
        )?;
        let mut del = Bodies::from([
            (claim, b"delivery".to_vec()),
            (Key::parse("candidate.json")?, candidate),
            (
                Key::parse("argument.json")?,
                br#"{"format":"critx.assurance-case/2"}"#.to_vec(),
            ),
            (k.clone(), w.read(&k)?),
        ]);
        let snapshot = w.view(&del)?;
        del.insert(snapshot.key.clone(), w.read(&snapshot.key)?);
        let d = Record::Decision(Box::new(Decision {
            work_id: w.work.clone(),
            id: "decision-2".into(),
            revision: NonZeroU64::MIN,
            plan: w.saved(&k, Plan::FORMAT)?,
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
            reason: "only editor judgement remains".into(),
            predecessor: None,
            owner_input: None,
            observed_commits: p.observed_commits,
        }));
        let b = protocol::encode(&d)?;
        let key = w.stage("decision", "decision-2", 1)?;
        del.insert(key.clone(), b.clone());
        validate(&w, &k, &key, Decision::FORMAT, &mut del)?;
        w.write(&key, &b, false)?;
        bind(key, &b, Decision::FORMAT)
    };
    let input = canonical_json_bytes(
        &json!({"owner":"editor","decision":pending,"answers":{"AC-1":true}}),
    )?;
    let custody = journal::fixture_directory()?;
    let mut store = critx_state::store::FileStore::open(
        custody.path(),
        "product",
        critx_state::store::StoreKind::Mission,
    )?;
    let g = HostTrust::default();
    g.enroll("editor", Some("human-editor"), 100, 1)?;
    let c = capability(
        &mut store,
        &g,
        "product",
        &input,
        &pending,
        Action::DomainAccept,
    )?;
    let session = NativeOwner {
        mission: &store,
        trust: &g,
        capability: &c,
        now: 10,
    };
    assert!(accept(&root, "product", &input, None).is_err());
    assert_eq!(
        accept(&root, "product", &input, Some(&session))
            .unwrap_err()
            .to_string(),
        "decision not journaled by Workflow"
    );
    let w = Store::open(&root, "product", false)?;
    journal::record(&w, &pending, &[], None)?;
    let Record::Decision(mut d) =
        protocol::decode(Decision::FORMAT, &w.read(&pending.key)?, &Limits::default())?
    else {
        return Err("expected the pending decision".into());
    };
    d.state = State::Fulfilled;
    d.results.get_mut("AC-1").ok_or("missing AC-1")?.status = Status::AcceptedByOwner;
    d.revision = NonZeroU64::new(2).ok_or("invalid revision")?;
    d.predecessor = Some(pending);
    d.owner_input = Some(Bytes::of(w.blob(&input)?, &input));
    let key = w.stage("decision", &d.id, 2)?;
    let bytes = protocol::encode(&Record::Decision(d))?;
    w.write(&key, &bytes, false)?;
    let reference = bind(key, &bytes, Decision::FORMAT);
    drop(w);
    let basis = || judged(&root, "product", &root, &dir.join("out"));
    assert_eq!(
        basis()
            .err()
            .ok_or("accepted an unjournaled decision")?
            .to_string(),
        "no fulfilled decision on the promoted release revision; decide it before asking for an answer"
    );
    journal::record(
        &Store::open(&root, "product", false)?,
        &reference,
        &[],
        None,
    )?;
    assert_eq!(basis()?.decision, reference);
    Ok(())
}

/// Neither a file nor a bare request is an answer: each names the commands to run instead and
/// writes nothing, in every build.
#[test]
fn what_cannot_admit_a_send_records_nothing_and_names_the_sheet_command() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    std::fs::write(
        temp.path().join("grant.json"),
        br#"{"format":"critx.release-authorization/1"}"#,
    )?;
    let request = |imported: Option<&str>| AnswerRequest {
        round: "atlas-14".into(),
        batch: Some("source@7".into()),
        allow: Some(true),
        imported: imported.map(str::to_owned),
        ..Default::default()
    };
    for (r, said) in [
        (
            request(Some("grant.json")),
            "An earlier single-operation grant",
        ),
        (
            request(Some("missing.json")),
            "A file offered as the owner's answer",
        ),
        (
            request(None),
            "A request over this connection cannot record",
        ),
    ] {
        let record = execute(&root, Operation::Authorize(Box::new(r)));
        assert_eq!(record.get("ok"), Some(&Value::Bool(false)));
        let message = text(&record);
        assert!(message.starts_with(said), "{message}");
        assert!(message.contains("critx-workflow authorize atlas-14 --batch source@7 --allow"));
    }
    assert!(!temp.path().join(".critx").exists());
    Ok(())
}
