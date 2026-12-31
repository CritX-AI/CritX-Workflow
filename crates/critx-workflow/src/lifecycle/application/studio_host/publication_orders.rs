//! Exercise the real publishers and decision input, replacing only the external dispatch with a receipt fixture.
use super::*;
use protocol::review::Review;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const WORK: &str = "chapter";
const EVENTS: u8 = 14;
thread_local! { static INTERRUPT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) }; }
pub(super) fn interrupt(point: &str) -> Result<()> {
    if INTERRUPT.get() == Some(point) {
        INTERRUPT.set(None);
        return Err(format!("interrupted after {point}").into());
    }
    Ok(())
}
fn store(root: &RepositoryRoot) -> Result<Store<'_>> {
    Store::open(root, WORK, false)
}
fn latest(w: &Store) -> Result<(RecordRef, Review)> {
    let (p, b) = review::latest_publication(w)?.unwrap();
    Ok((p, protocol::review::decode(&b, &Limits::default())?))
}
fn freeze(root: &RepositoryRoot) -> Result<()> {
    let w = Store::open(root, WORK, true)?;
    let (profile, _, mut base) = profile(root.canonical_path(), "", "mission")?;
    let guidelines = Key::parse("critx-guidelines.lock")?;
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../critx-guidelines.lock"
    ));
    base.insert(guidelines.clone(), bytes.to_vec());
    let mut p = parse(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/lifecycle/plan.json"
    )))?;
    p["format"] = json!(protocol::Plan::FORMAT);
    p["revision"] = json!(1);
    p["context"] = json!({"profile":profile,"guidelines":Bytes::of(guidelines,bytes),"risk_class":"consequential","release_type":"development","rigor":"engineered","rules":[],"catalog":[],"triggers":[]});
    let classified = w.key("classification/fixture.json")?;
    let classification = canonical_json_bytes(&json!({"repositories":{}}))?;
    p["context"]["rules"] = json!([Bytes::of(classified.clone(), &classification)]);
    base.insert(classified, classification);
    if !w.list("plan")?.is_empty() {
        let (k, previous) = w.latest_plan()?;
        p["revision"] = json!(previous.revision.get() + 1);
        p["predecessor"] = json!(w.saved(&k, protocol::Plan::FORMAT)?);
        fs::write(
            root.canonical_path().join("chapter.md"),
            format!("# Revised chapter\nRevision {}.\n", p["revision"]),
        )?;
        p["criteria"][0]["id"] = json!(format!("AC-{}", p["revision"]));
    }
    let protocol::Record::Plan(p) = protocol::decode(
        protocol::Plan::FORMAT,
        &canonical_json_bytes(&p)?,
        &Default::default(),
    )?
    else {
        unreachable!()
    };
    plan::freeze_bytes(&w, *p, base, None)?;
    Ok(())
}
fn draft(root: &RepositoryRoot, r: &Review, mcp: bool) -> Result<()> {
    fs::write(
        root.canonical_path().join("input.json"),
        protocol::review::canonical_bytes(r)?,
    )?;
    let op = if mcp {
        Operation::McpReview {
            work: WORK.into(),
            draft: Some("input.json".into()),
        }
    } else {
        Operation::Review {
            work: WORK.into(),
            draft: Some("input.json".into()),
        }
    };
    let result = execute(root, op);
    if result["ok"] != true {
        return Err(result["error"]["message"].as_str().unwrap().into());
    }
    Ok(())
}
fn seed(root: &RepositoryRoot) -> Result<Vec<protocol::review::Remark>> {
    fs::write(
        root.canonical_path().join("chapter.md"),
        b"# Chapter\nWords.\n",
    )?;
    freeze(root)?;
    review::save(root, WORK, None, false)?;
    let w = store(root)?;
    let (_, mut r) = latest(&w)?;
    let s = &r.subjects[0];
    let source = w.view(&Bodies::from([(
        s.original.key.clone(),
        w.read(&s.original.key)?,
    )]))?;
    r.actors.push(serde_json::from_value(
        json!({"id":"reader","user":"Reader","kind":"person"}),
    )?);
    r.origins.push(serde_json::from_value(
        json!({"id":"notes","actor":"reader","run_id":"import","source":source}),
    )?);
    for (id, severity) in [
        ("blocker", "blocking"),
        ("minor", "minor"),
        ("stated", "major"),
    ] {
        let mut v = json!({"id":id,"origin":"notes","kind":"finding","text":id,"severity":severity,"anchor":r.units[0].anchor,"evidence":[]});
        if id == "blocker" {
            v["criterion"] = json!("AC-1");
        }
        if id == "stated" {
            v["kind"] = json!("review finding");
            v["unit"] = json!(r.units[0].id);
            v["cites"] = json!(["minor"]);
        }
        r.remarks.push(serde_json::from_value(v)?);
    }
    drop(w);
    draft(root, &r, false)?;
    Ok(r.remarks)
}
fn studio(root: &RepositoryRoot, account: bool) -> Result<studio::App> {
    let source = review::LOCAL_SOURCES[usize::from(account)];
    let user = if account { "login" } else { "reviewer" };
    let (w, r, b, _) = review::prepare_review(root, WORK, None, true)?;
    let mut options = studio::Options::local(
        root.canonical_path().join(".critx/work"),
        Actor {
            id: review::studio_actor(user, source),
            user: user.into(),
            kind: ActorKind::Person,
            role: None,
            organization: None,
        },
    )?;
    options.sink = Some(Arc::new(Sink {
        root: root.clone(),
        work: WORK.into(),
        plan: r.scope.plan.clone(),
        source,
    }));
    drop(w);
    Ok(studio::App::open(options, r, b)?)
}
fn act(app: &studio::App, state: &mut Value, mut a: Value) -> Result<()> {
    a["revision"] = state["revision"].clone();
    *state = app.action(a)?;
    Ok(())
}
fn delivery(w: &Store, r: Review) -> Result<()> {
    review::available(w, r.revision + 1)?;
    let (pk, _) = w.latest_plan()?;
    let pr = w.saved(&pk, protocol::Plan::FORMAT)?;
    if r.scope.plan.as_ref() != Some(&pr) {
        return Err("prepare the delivered review for the current plan first".into());
    }
    let journal = journal::local(w)?;
    let run = format!("fixture-{}", r.revision);
    let source = w.view(&Bodies::from([(
        r.subjects[0].original.key.clone(),
        w.read(&r.subjects[0].original.key)?,
    )]))?;
    let unit = &r.units[0];
    let answer = canonical_json_bytes(
        &json!([{ "unit":unit.id,"revision":unit.anchor.revision,"item_sha256":unit.item_sha256,"verdict":"clean","remarks":[] }]),
    )?;
    let answer_key = w.stage("answers", &run, 1)?;
    let mut info = json!({"work":WORK,"plan":pr,"role":"review","run":run,
        "policy_sha256":critx_wire::Digest::from_bytes(b"fixture policy"),
        "admission_sha256":critx_wire::Digest::from_bytes(b"fixture admission"),
        "executable_sha256":critx_wire::sha256_hex(b"fixture program")});
    let admission = canonical_json_bytes(&info)?;
    let ad = bind(
        w.stage("admission", &run, 1)?,
        &admission,
        "critx.critic-admission/1",
    );
    journal.put_immutable(&format!("admissions/{}.json", ad.sha256), &admission)?;
    journal::record(w, &ad, &[], None)?;
    info["admission"] = json!(ad);
    let fields = info.as_object_mut().ok_or("missing receipt object")?;
    fields.insert("format".into(), json!("critx.delegation-run/1"));
    fields.insert(
        "observed".into(),
        json!({"provider":"fixture","model":"reviewer","basis":"observed"}),
    );
    info["answer"] = json!(Bytes::of(answer_key, &answer));
    info["inputs"] = json!(source);
    let receipt = canonical_json_bytes(&info)?;
    let rr = bind(
        w.stage("native", &run, 1)?,
        &receipt,
        "critx.delegation-run/1",
    );
    journal.put_immutable(&format!("delegations/{}.json", rr.sha256), &receipt)?;
    journal::record(w, &rr, &[], None)?;
    critic::append_delivery(w, r, &run, source, &rr, &answer, &journal)?;
    Ok(())
}
// Give each intentional judgement a distinct statement in this fixture. Changing
// a finding to clean must withdraw the original finding, even across a retry.
fn judge_next(app: &studio::App, state: &mut Value) -> Result<()> {
    let unit = &state["units"][0];
    let own = unit["verdicts"].as_array().unwrap().iter().find(|j| {
        state["origins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["id"] == j["origin"] && o["actor"] == state["actor"]["id"])
    });
    let action = match own.map(|j| j["verdict"].as_str().unwrap()) {
        None => json!({"type":"judge","unit":unit["id"],"verdict":"finding","remarks":["minor"]}),
        Some("finding") => json!({"type":"judge","unit":unit["id"],"verdict":"clean"}),
        _ => json!({"type":"comment","document":"chapter.md","target":"document",
            "text":format!("Already judged at {}, step {}", state["saved"], state["revision"])}),
    };
    act(app, state, action)
}
fn event(root: &RepositoryRoot, op: u8) -> Result<()> {
    let w = store(root)?;
    let (_, mut r) = latest(&w)?;
    if r.scope.plan != Some(w.saved(&w.latest_plan()?.0, protocol::Plan::FORMAT)?)
        && matches!(op, 2 | 3 | 8)
    {
        // A publisher on a revised plan starts from its carried rows, not the old decisions.
        drop(w);
        r = review::prepare_review(root, WORK, None, false)?.1;
    } else {
        drop(w);
    }
    match op {
        0 | 1 => {
            let app = studio(root, op == 1)?;
            let mut s = app.state()?;
            judge_next(&app, &mut s)?;
            if let Some(d) = s["remarks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["claimed_via"].is_string())
            {
                let a = json!({"type":"decide","select":{"ids":[d["id"]]},"replaces":{d["id"].as_str().unwrap():d["decision"]},"decision":d["action"]});
                act(&app, &mut s, a)?;
                assert!(
                    s["remarks"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|n| n["id"] == "minor"
                            && n["closed"] == true
                            && n["claimed_via"].is_null())
                );
            }
            act(&app, &mut s, json!({"type":"save"}))?;
        }
        2 | 3 => {
            let n = r.revision;
            r.comments.push(serde_json::from_value(json!({"id":format!("external-{n}"),"actor":"reader","target":{"remark":"minor"},"text":format!("Published elsewhere {n}")}))?);
            if !r.dispositions.iter().any(|d| d.remark == "minor") {
                r.dispositions.push(serde_json::from_value(json!({"id":"claim","remark":"minor","actor":"reader","action":{"reject":{"reason":"Checked"}}}))?);
            }
            draft(root, &r, op == 3)?;
            let after = latest(&store(root)?)?.1;
            assert_eq!(after.comments, r.comments);
            assert_eq!(after.dispositions, r.dispositions);
        }
        4 => delivery(&store(root)?, r)?,
        5 => freeze(root)?,
        6 => {
            let app = studio(root, false)?;
            let mut s = app.state()?;
            let text = format!("Unsaved at revision {}, step {}", r.revision, s["revision"]);
            act(
                &app,
                &mut s,
                json!({"type":"comment","document":"chapter.md","target":"document","text":text}),
            )?;
            drop(app);
            assert!(
                studio(root, false)?.state()?["comments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["comment"]["text"] == text)
            );
        }
        7 => {
            let w = store(root)?;
            let k = w.stage("review", "review", r.revision + 1)?;
            if !w.root.canonical_path().join(k.as_str()).exists() {
                w.write(&k, b"foreign", false)?;
            }
        }
        8 => {
            let app = studio(root, false)?;
            let mut s = app.state()?;
            let text = format!(
                "Pending across publication {}, session step {}",
                r.revision, s["revision"]
            );
            act(
                &app,
                &mut s,
                json!({"type":"comment","document":"chapter.md","target":"document","text":text}),
            )?;
            let id = s["comments"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["comment"]["text"] == text)
                .unwrap()["comment"]["id"]
                .clone();
            let external = format!("Published while open at revision {}", r.revision);
            r.comments.push(serde_json::from_value(
                json!({"id":id,"actor":"reader","target":{"remark":"minor"},"text":external}),
            )?);
            draft(root, &r, true)?;
            act(&app, &mut s, json!({"type":"undo"}))?;
            assert!(
                s["comments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["comment"]["text"] == external)
            );
            assert!(
                !s["comments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["comment"]["text"] == text)
            );
            act(&app, &mut s, json!({"type":"redo"}))?;
            act(&app, &mut s, json!({"type":"save"}))?;
            let saved = latest(&store(root)?)?.1;
            assert!(saved.comments.iter().any(|c| c.text == text));
            assert!(saved.comments.starts_with(&r.comments));
        }
        9 | 10 => {
            let app = studio(root, false)?;
            let mut s = app.state()?;
            let op = if op == 9 { "undo" } else { "redo" };
            if s[op] == true {
                act(&app, &mut s, json!({"type":op}))?;
            } else {
                assert!(
                    act(&app, &mut s, json!({"type":op}))
                        .unwrap_err()
                        .to_string()
                        .contains("No further change")
                );
            }
            if r.scope.plan == s_plan(root)? {
                for c in &r.comments {
                    assert!(
                        s["comments"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v["comment"] == json!(c))
                    );
                }
            }
        }
        11 | 12 => {
            let app = studio(root, false)?;
            let mut s = app.state()?;
            judge_next(&app, &mut s)?;
            let text = format!("Before interrupt {}, step {}", r.revision, s["revision"]);
            act(
                &app,
                &mut s,
                json!({"type":"comment","document":"chapter.md","target":"document","text":text}),
            )?;
            let later = format!("Redo after {text}");
            act(
                &app,
                &mut s,
                json!({"type":"comment","document":"chapter.md","target":"document","text":later}),
            )?;
            act(&app, &mut s, json!({"type":"undo"}))?;
            let point = if op == 11 { "export" } else { "journal" };
            INTERRUPT.set(Some(point));
            let message = act(&app, &mut s, json!({"type":"save"}))
                .unwrap_err()
                .to_string();
            INTERRUPT.set(None);
            if !message.contains(&format!("interrupted after {point}")) {
                return Err(message.into());
            }
        }
        13 => {
            let app = studio(root, false)?;
            let mut s = app.state()?;
            act(&app, &mut s, json!({"type":"save"}))?;
        }
        _ => unreachable!(),
    }
    Ok(())
}
fn s_plan(root: &RepositoryRoot) -> Result<Option<RecordRef>> {
    let w = store(root)?;
    Ok(Some(w.saved(&w.latest_plan()?.0, protocol::Plan::FORMAT)?))
}

// Restore prefix bytes between siblings. Never roll back a real work or any shared journal.
type Image = BTreeMap<PathBuf, Vec<u8>>;
fn image(dir: &Path, files: &mut Image) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let e = entry?;
        if e.file_type()?.is_dir() {
            image(&e.path(), files)?;
        } else {
            files.insert(e.path(), fs::read(e.path())?);
        }
    }
    Ok(())
}
fn snapshot(dirs: &[PathBuf]) -> Result<Image> {
    let mut files = Image::new();
    for d in dirs {
        image(d, &mut files)?;
    }
    Ok(files)
}
fn restore(dirs: &[PathBuf], saved: &Image) -> Result<()> {
    let current = snapshot(dirs)?;
    for path in current.keys().filter(|k| !saved.contains_key(*k)) {
        fs::remove_file(path)?;
    }
    for (path, b) in saved {
        if current.get(path) != Some(b) {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, b)?;
        }
    }
    Ok(())
}
fn no_duplicates(r: &Review, prefix: &[u8]) {
    for (i, j) in r.judgements.iter().enumerate() {
        assert!(
            !r.judgements[..i].iter().any(|old| old.origin == j.origin
                && old.unit == j.unit
                && old.revision == j.revision
                && old.verdict == j.verdict),
            "{prefix:?}: duplicated judgement"
        );
        if j.verdict == protocol::review::Verdict::Clean {
            for id in r.judgements[..i]
                .iter()
                .filter(|old| old.origin == j.origin && old.unit == j.unit)
                .flat_map(|old| &old.remarks)
            {
                assert!(
                    r.dispositions.iter().any(|d| d.remark == *id
                        && matches!(&d.action,
                    protocol::review::Action::Reject { reason } if reason.starts_with("Withdrawn:"))),
                    "{prefix:?}: no withdrawal on {id}"
                );
            }
        }
    }
    for (i, n) in r.remarks.iter().enumerate() {
        assert!(
            !r.remarks[..i]
                .iter()
                .any(|old| old.origin == n.origin && old.text == n.text && old.unit == n.unit),
            "{prefix:?}: duplicated remark {}",
            n.text
        );
    }
    for (i, c) in r.comments.iter().enumerate() {
        assert!(
            !r.comments[..i].iter().any(|old| old.text == c.text),
            "{prefix:?}: duplicated {}",
            c.text
        );
    }
    for (i, o) in r.origins.iter().enumerate() {
        assert!(
            !r.origins[..i]
                .iter()
                .any(|old| old.actor == o.actor && old.run_id == o.run_id),
            "{prefix:?}: duplicated origin"
        );
    }
}
fn walk(
    root: &RepositoryRoot,
    dirs: &[PathBuf],
    expected: &[protocol::review::Remark],
    prefix: &mut Vec<u8>,
    depth: usize,
    first: std::ops::Range<u8>,
) -> Result<usize> {
    let w = store(root)?;
    let (published, r) = latest(&w)?;
    assert!(r.remarks.starts_with(expected), "{prefix:?}");
    let (pk, _) = w.latest_plan()?;
    let pr = w.saved(&pk, protocol::Plan::FORMAT)?;
    let journal = journal::local(&w)?;
    drop(w);
    let saved = snapshot(dirs)?;
    let decision = plan::decide(root, WORK, Some(&ReviewSession { journal: &journal }), None)?;
    let w = store(root)?;
    let delivered = w.load_view(&serde_json::from_value(decision["snapshot"].clone())?)?;
    let claims = decision["unreceipted_closures"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let credit: Value = parse(
        delivered
            .iter()
            .find(|(k, _)| k.as_str().contains("/review-credit/"))
            .expect("decision examined review")
            .1,
    )?;
    assert_eq!(credit["review"], json!(published));
    let mut examined = protocol::review::decode(
        &delivered[&input_key(credit["examined_review"]["key"].as_str().unwrap())?],
        &Limits::default(),
    )?;
    for (remark, published) in examined.remarks.iter_mut().zip(&r.remarks) {
        let binding = &mut remark.anchor.revision;
        let before = &published.anchor.revision;
        if binding.key != before.key {
            let key = w.key(&format!(
                "review-context/{}/{}",
                critx_wire::sha256_hex(before.key.as_str().as_bytes()),
                before.sha256
            ))?;
            assert_eq!(binding.key, key);
            assert_eq!(
                *binding,
                Bytes::of(
                    key.clone(),
                    delivered
                        .get(&key)
                        .ok_or("missing historical finding bytes")?
                )
            );
            binding.key.clone_from(&before.key);
        }
    }
    assert_eq!(
        examined.remarks, r.remarks,
        "{prefix:?}: decide lost a statement"
    );
    let configured = review::studio_actor("reviewer", review::LOCAL_SOURCES[0]);
    let configured_judged = r.scope.plan.as_ref() == Some(&pr)
        && r.judgements.iter().any(|j| {
            r.origins
                .iter()
                .any(|o| o.id == j.origin && o.actor == configured)
        });
    assert_eq!(
        credit["independent_route_met"], configured_judged,
        "{prefix:?}"
    );
    assert!(
        examined.remarks.starts_with(expected)
            && examined.dispositions.iter().all(|d| d.remark != "blocker")
    );
    if let Some(d) = r.dispositions.iter().find(|d| d.actor == "reader")
        && r.scope.plan.as_ref() == Some(&pr)
    {
        assert!(claims.iter().any(|v| v["remark"] == d.remark
            && v["claimed_by"] == "Reader"
            && matches!(
                v["via"].as_str(),
                Some("the command line" | "the MCP review tool")
            )));
        assert!(!examined.dispositions.contains(d));
    }
    let occupied = review::available(&w, r.revision + 1)
        .err()
        .map(|e| e.to_string());
    drop(w);
    assert_eq!(
        claims.len(),
        usize::from(
            r.scope.plan.as_ref() == Some(&pr)
                && r.dispositions.iter().any(|d| d.actor == "reader")
        )
    );
    let reason = decision["reason"].as_str().unwrap();
    assert!(!reason.contains("..") && reason.ends_with('.'));
    for claim in claims {
        assert!(reason.contains(&format!(
            "Decision on {} claimed by {} through {}",
            claim["remark"].as_str().unwrap(),
            claim["claimed_by"].as_str().unwrap(),
            claim["via"].as_str().unwrap()
        )));
    }
    // A live unsaved act must survive either the next save or a named refusal.
    let app = studio(root, false)?;
    let mut s = app.state()?;
    for claim in claims {
        let note = s["remarks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == claim["remark"])
            .unwrap();
        if note["decision"]["id"] == claim["decision"] && note["decided_by"] == claim["claimed_by"]
        {
            assert_eq!(note["claimed_via"], claim["via"]);
        }
    }
    act(
        &app,
        &mut s,
        json!({"type":"comment","target":"document","document":"chapter.md","text":"pending probe"}),
    )?;
    let keep = s["comments"].clone();
    let save = act(&app, &mut s, json!({"type":"save"}));
    if let Err(e) = save {
        let message = e.to_string();
        assert!(
            occupied
                .as_ref()
                .is_some_and(|reason| message.contains(reason)),
            "{prefix:?}: {message}"
        );
        assert_eq!(app.state()?["comments"], keep);
    } else {
        let after = latest(&store(root)?)?.1;
        no_duplicates(&after, prefix);
        assert!(after.comments.iter().any(|c| c.text == "pending probe"));
        for c in keep.as_array().unwrap() {
            assert!(
                after.comments.iter().any(|v| v.text == c["comment"]["text"]
                    && v.actor == c["comment"]["actor"]
                    && json!(v.target) == c["comment"]["target"]),
                "{prefix:?}: unsaved comment missing"
            );
        }
        assert!(
            r.comments
                .iter()
                .all(|c| r.scope.plan != after.scope.plan || after.comments.contains(c))
        );
    }
    drop(app);
    restore(dirs, &saved)?;
    let mut count = 1;
    if prefix.len() < depth {
        for op in if prefix.is_empty() {
            first.clone()
        } else {
            0..EVENTS
        } {
            prefix.push(op);
            if let Err(e) = event(root, op) {
                let m = e.to_string();
                assert!(
                    occupied.as_ref().is_some_and(|name| m.contains(name))
                        || (op == 4 && m.contains("current plan first")),
                    "{prefix:?}: {m}"
                );
            }
            let successor = latest(&store(root)?)?.1;
            if op == 13 && prefix.len() == 2 && matches!(prefix[0], 11 | 12) {
                assert_eq!(successor.revision, 3, "{prefix:?}: retry published twice");
                assert_eq!(successor.judgements.len(), 1);
                assert_eq!(successor.comments.len(), 1);
            }
            no_duplicates(&successor, prefix);
            for (i, old) in r.remarks.iter().enumerate() {
                let new = &successor.remarks[i];
                let mut statement = old.clone();
                if old.severity != new.severity {
                    let origin = r.origins.iter().find(|o| o.id == old.origin).unwrap();
                    assert!(
                        matches!(op, 0 | 1 | 8 | 11 | 12 | 13)
                            && origin.session.is_some()
                            && old.cites.as_deref() == Some(&["minor".to_owned()][..])
                    );
                    assert_eq!(
                        origin.actor,
                        review::studio_actor(
                            if op == 1 { "login" } else { "reviewer" },
                            review::LOCAL_SOURCES[usize::from(op == 1)]
                        )
                    );
                    statement.severity = if successor.dispositions.iter().any(|d| {
                        d.remark == "minor"
                            && matches!(d.action, protocol::review::Action::Reject { .. })
                    }) {
                        protocol::review::Severity::Info
                    } else {
                        protocol::review::Severity::Minor
                    };
                }
                assert_eq!(new, &statement, "{prefix:?}");
            }
            assert!(r.origins.iter().all(|o| successor.origins.contains(o)));
            assert!(r.evidence.iter().all(|e| successor.evidence.contains(e)));
            if r.scope.plan == successor.scope.plan {
                assert!(successor.comments.starts_with(&r.comments));
                assert!(successor.judgements.starts_with(&r.judgements));
                assert!(successor.observations.starts_with(&r.observations));
                assert!(successor.proposals.starts_with(&r.proposals));
                assert!(successor.edits.starts_with(&r.edits));
                assert!(successor.waivers.starts_with(&r.waivers));
                for old in &r.dispositions {
                    assert!(
                        successor.dispositions.contains(old)
                            || (op <= 1
                                && old.actor == "reader"
                                && successor.dispositions.iter().any(|d| d.id == old.id
                                    && d.remark == old.remark
                                    && d.action == old.action
                                    && d.actor
                                        == review::studio_actor(
                                            if op == 0 { "reviewer" } else { "login" },
                                            review::LOCAL_SOURCES[op as usize]
                                        )))
                    );
                }
            }
            assert!(r.actors.iter().all(|a| successor.actors.contains(a)));
            count += walk(root, dirs, expected, prefix, depth, first.clone())
                .unwrap_or_else(|e| panic!("{prefix:?}: {e}"));
            prefix.pop();
            restore(dirs, &saved)?;
        }
    }
    Ok(count)
}
fn orders(depth: usize, first: std::ops::Range<u8>) -> Result<()> {
    let now = Instant::now();
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    let remarks = seed(&root)?;
    let journal = journal::local(&store(&root)?)?.root().to_owned();
    let dirs = [temp.path().to_owned(), journal.clone()];
    let n = walk(&root, &dirs, &remarks, &mut vec![], depth, first.clone())?;
    assert_eq!(
        n,
        1 + first.len()
            * (0..depth)
                .map(|d| usize::from(EVENTS).pow(d as u32))
                .sum::<usize>()
    );
    fs::remove_dir_all(journal)?;
    eprintln!(
        "{n} publication orders (length 0..={depth}, first {first:?}) in {:.2?}",
        now.elapsed()
    );
    Ok(())
}
#[test]
fn two_open_studios_only_undo_their_own_acts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    let a = studio(&root, false)?;
    let mut one = a.state()?;
    act(
        &a,
        &mut one,
        json!({"type":"comment","document":"chapter.md","target":"document","text":"One"}),
    )?;
    let b = studio(&root, true)?;
    let mut two = b.state()?;
    assert_eq!(two["undo"], false);
    assert!(two["history"].as_array().unwrap().contains(&json!(
        "Unsaved changes made as reviewer stay in that session and are not carried."
    )));
    assert!(two["comments"].as_array().unwrap().is_empty());
    act(
        &b,
        &mut two,
        json!({"type":"comment","document":"chapter.md","target":"document","text":"Two"}),
    )?;
    act(&b, &mut two, json!({"type":"save"}))?;
    act(&a, &mut one, json!({"type":"undo"}))?;
    assert_eq!(one["comments"].as_array().unwrap().len(), 1);
    assert_eq!(one["comments"][0]["comment"]["text"], "Two");
    act(&a, &mut one, json!({"type":"redo"}))?;
    act(&a, &mut one, json!({"type":"save"}))?;
    let w = store(&root)?;
    let (_, saved) = latest(&w)?;
    assert!(
        saved
            .comments
            .iter()
            .map(|c| c.text.as_str())
            .eq(["Two", "One"])
    );
    fs::remove_dir_all(journal::local(&w)?.root())?;
    Ok(())
}

/// A dashboard read that never ends: the studio's save answers within the command's bound and
/// saves once the read has ended.
#[cfg(all(feature = "durable-release", unix))]
#[test]
fn a_studio_save_reports_a_dashboard_timeout_and_can_retry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    let app = studio(&root, false)?;
    let mut state = app.state()?;
    act(
        &app,
        &mut state,
        json!({"type":"comment","document":"chapter.md","target":"document","text":"Kept"}),
    )?;
    let reader = Store::observe(&root, WORK)?.ok_or("work is not busy")?;
    let started = Instant::now();
    let refused = act(&app, &mut state, json!({"type":"save"}))
        .err()
        .ok_or("saved while a dashboard read held the work")?;
    let elapsed = started.elapsed();
    assert!(
        refused
            .to_string()
            .contains("Workflow is running a command on this work."),
        "{refused}"
    );
    assert!(
        elapsed >= store::DASHBOARD_READ_WAIT
            && elapsed < store::DASHBOARD_READ_WAIT + store::SCHEDULING_TOLERANCE,
        "{elapsed:?}"
    );
    drop(reader);
    act(&app, &mut state, json!({"type":"save"}))?;
    let w = store(&root)?;
    assert!(latest(&w)?.1.comments.iter().any(|c| c.text == "Kept"));
    fs::remove_dir_all(journal::local(&w)?.root())?;
    Ok(())
}

#[test]
fn undo_conflicting_decision_keeps_the_published_one() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    let app = studio(&root, false)?;
    let mut s = app.state()?;
    act(
        &app,
        &mut s,
        json!({"type":"decide","select":{"ids":["minor"]},"decision":"accept"}),
    )?;
    event(&root, 3)?;
    let reason = app
        .action(json!({"type":"save","revision":s["revision"]}))
        .unwrap_err()
        .message;
    assert_eq!(
        reason,
        "review/review-r3.json: your unsaved decision on minor (Accepted: minor) conflicts with published decision claim. Undo it, save, then decide again."
    );
    assert_eq!(
        app.state()?["remarks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "minor")
            .unwrap()["action"],
        "accept"
    );
    act(&app, &mut s, json!({"type":"undo"}))?;
    assert_eq!(s["undo"], false);
    act(
        &app,
        &mut s,
        json!({"type":"comment","document":"chapter.md","target":"document","text":"After undo"}),
    )?;
    act(&app, &mut s, json!({"type":"save"}))?;
    let w = store(&root)?;
    let (_, saved) = latest(&w)?;
    assert_eq!(saved.dispositions[0].id, "claim");
    assert!(
        saved
            .comments
            .iter()
            .any(|c| c.text == "Published elsewhere 2")
    );
    fs::remove_dir_all(journal::local(&w)?.root())?;
    Ok(())
}
#[cfg(feature = "mutate")]
fn proposal_on_own_finding(root: &RepositoryRoot) -> Result<()> {
    seed(root)?;
    let own: Actor = serde_json::from_value(studio(root, false)?.state()?["actor"].clone())?;
    let (_, mut r) = latest(&store(root)?)?;
    let mut origin = r.origins[0].clone();
    origin.id = "author".into();
    origin.actor = own.id.clone();
    let mut remark = r.remarks[0].clone();
    remark.id = "wording".into();
    remark.origin = origin.id.clone();
    remark.anchor.target = serde_json::from_value(json!({"kind":"quote","quote":"Words."}))?;
    r.proposals.push(serde_json::from_value(json!({"id":"revision","origin":origin.id,
        "target":remark.anchor,"expected_sha256":critx_wire::sha256_hex(b"Words."),"suggestion":{"replacement":"New wording."}}))?);
    r.actors.push(own);
    r.origins.push(origin);
    r.remarks.push(remark);
    draft(root, &r, false)
}

#[cfg(feature = "mutate")]
fn apply_wording(app: &studio::App, state: &mut Value) -> Result<()> {
    act(
        app,
        state,
        json!({"type":"decide","select":{"ids":["wording"]},
        "decision":{"apply":{"proposals":{"wording":"revision"}}}}),
    )
}

#[cfg(feature = "mutate")]
#[test]
fn unsaved_apply_reports_who_decided_the_remark_in_the_meantime() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    proposal_on_own_finding(&root)?;
    let app = studio(&root, false)?;
    let mut state = app.state()?;
    apply_wording(&app, &mut state)?;
    let (_, mut r) = latest(&store(&root)?)?;
    r.dispositions.push(serde_json::from_value(
        json!({"id":"decision-1","actor":"reader","remark":"wording","action":"accept"}),
    )?);
    draft(&root, &r, true)?;
    state = app.state()?;
    let row = state["remarks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "wording")
        .unwrap();
    assert_eq!(row["published_decision"], true);
    let reason = "review/review-r4.json: wording was decided in revision 4 by Reader. Undo the Apply, then decide again.";
    assert_eq!(row["revert_conflict"], reason);
    for decision in [Value::Null, json!("accept")] {
        assert_eq!(
            app.action(
                json!({"type":"revert","remark":"wording","decision":decision,
            "revision":state["revision"]})
            )
            .unwrap_err()
            .message,
            reason
        );
    }
    act(&app, &mut state, json!({"type":"undo"}))?;
    assert_eq!(
        state["remarks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == "wording")
            .unwrap()["decided_by"],
        "Reader"
    );
    fs::remove_dir_all(journal::local(&store(&root)?)?.root())?;
    Ok(())
}

#[cfg(feature = "mutate")]
#[test]
fn batch_beside_saved_apply_then_revert_with_a_receipted_decision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    proposal_on_own_finding(&root)?;
    let account = studio(&root, true)?;
    let mut state = account.state()?;
    apply_wording(&account, &mut state)?;
    act(&account, &mut state, json!({"type":"save"}))?;
    drop(account);
    let (_, before) = latest(&store(&root)?)?;
    let app = studio(&root, false)?;
    let mut state = app.state()?;
    let documents = state["documents"].clone();
    act(
        &app,
        &mut state,
        json!({"type":"decide","select":{"ids":["minor","stated"]},"decision":"accept"}),
    )?;
    assert_eq!(state["documents"], documents);
    for n in state["remarks"].as_array().unwrap() {
        match n["id"].as_str().unwrap() {
            "minor" | "stated" => assert_eq!(n["action"], "accept"),
            "wording" => assert_eq!(n["decision"], json!(before.dispositions[0])),
            _ => assert!(n["action"].is_null()),
        }
    }
    let reject = json!({"reject":{"reason":"Earlier wording is correct."}});
    act(
        &app,
        &mut state,
        json!({"type":"revert","remark":"wording","decision":reject}),
    )?;
    act(&app, &mut state, json!({"type":"save"}))?;
    let w = store(&root)?;
    let (_, after) = latest(&w)?;
    let replacement = &after.dispositions[0];
    assert_eq!(replacement.id, before.dispositions[0].id);
    assert_eq!(replacement.remark, "wording");
    assert_eq!(json!(replacement.action), reject);
    assert_ne!(replacement.actor, before.dispositions[0].actor);
    assert_eq!(replacement.actor, state["actor"]["id"]);
    assert_eq!(after.edits.len(), 2);
    assert_eq!(after.edits[1].before, before.edits[0].after);
    assert_eq!(after.edits[1].after.sha256, before.edits[0].before.sha256);
    let journal = journal::local(&w)?;
    for (snapshot, source) in [
        (&before, review::LOCAL_SOURCES[1]),
        (&after, review::LOCAL_SOURCES[0]),
    ] {
        let (actor, row) = ReviewAct::Disposition(0).row(snapshot)?;
        let (key, bytes) = ReviewSession::receipt(&w, snapshot, &actor, source, &row)?;
        journal.get_immutable(&key, &critx_wire::Digest::from_bytes(&bytes))?;
    }
    drop(w);
    let result = plan::decide(
        &root,
        WORK,
        Some(&ReviewSession { journal: &journal }),
        None,
    )?;
    assert!(result["unreceipted_closures"].is_null());
    let delivered =
        store(&root)?.load_view(&serde_json::from_value(result["snapshot"].clone())?)?;
    let exam = parse(
        delivered
            .iter()
            .find(|(k, _)| {
                k.as_str().contains("/examination/")
                    && k.as_str().contains(result["id"].as_str().unwrap())
            })
            .unwrap()
            .1,
    )?;
    assert!(
        exam["obligations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["target"] == "wording" && o["outcome"] == "pass")
    );
    fs::remove_dir_all(journal.root())?;
    Ok(())
}

#[test]
fn fork_after_interrupted_endorsement_withdraws_the_published_finding() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    let prefix = [2, 11, 9, 0];
    for op in prefix {
        event(&root, op)?;
    }
    let w = store(&root)?;
    let r = latest(&w)?.1;
    no_duplicates(&r, &prefix);
    let finding = r
        .remarks
        .iter()
        .find(|n| n.id.starts_with("finding-"))
        .unwrap();
    assert_eq!(finding.severity, protocol::review::Severity::Info);
    assert!(r.dispositions.iter().any(|d| d.remark == finding.id
        && matches!(&d.action, protocol::review::Action::Reject { reason } if reason.starts_with("Withdrawn:"))));
    fs::remove_dir_all(journal::local(&w)?.root())?;
    Ok(())
}
#[test]
fn interrupted_save_with_an_open_tab_and_another_publisher() -> Result<()> {
    for later_act in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = RepositoryRoot::open_absolute(temp.path())?;
        seed(&root)?;
        let app = studio(&root, false)?;
        let mut s = app.state()?;
        let unit = s["units"][0]["id"].clone();
        act(
            &app,
            &mut s,
            json!({"type":"judge","unit":unit,"verdict":"clean"}),
        )?;
        act(
            &app,
            &mut s,
            json!({"type":"comment","document":"chapter.md","target":"document","text":"First"}),
        )?;
        INTERRUPT.set(Some("journal"));
        assert!(
            act(&app, &mut s, json!({"type":"save"}))
                .unwrap_err()
                .to_string()
                .contains("interrupted after journal")
        );
        if later_act {
            act(
                &app,
                &mut s,
                json!({"type":"comment","document":"chapter.md","target":"document","text":"Later"}),
            )?;
        }
        event(&root, 2)?;
        act(&app, &mut s, json!({"type":"save"}))?;
        let w = store(&root)?;
        let (_, r) = latest(&w)?;
        assert_eq!(s["save_result"]["revision"], if later_act { 5 } else { 3 });
        assert_eq!(r.revision, if later_act { 5 } else { 4 });
        assert_eq!(r.judgements.len(), 1);
        assert_eq!(r.origins.len(), 2);
        let texts: Vec<_> = r.comments.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            if later_act {
                vec!["First", "Published elsewhere 3", "Later"]
            } else {
                vec!["First", "Published elsewhere 3"]
            }
        );
        fs::remove_dir_all(journal::local(&w)?.root())?;
    }
    Ok(())
}

#[test]
fn reopened_decision_survives_an_id_collision_and_a_claim_counts_when_remade() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    let app = studio(&root, false)?;
    let mut s = app.state()?;
    let reject = json!({"reject":{"reason":"Checked"}});
    act(
        &app,
        &mut s,
        json!({"type":"decide","select":{"ids":["minor"]},"decision":reject}),
    )?;
    let note = |state: &Value, id: &str| {
        state["remarks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == id)
            .unwrap()
            .clone()
    };
    let id = note(&s, "minor")["decision"]["id"].clone();
    drop(app);
    let app = studio(&root, false)?;
    let mut s = app.state()?;
    assert_eq!(note(&s, "minor")["closed"], true);
    assert!(note(&s, "minor")["claimed_via"].is_null());
    let (_, mut r) = latest(&store(&root)?)?;
    let own: Actor = serde_json::from_value(s["actor"].clone())?;
    let mut origin = r.origins[0].clone();
    origin.id = "own".into();
    origin.actor = own.id.clone();
    let mut remark = r.remarks[0].clone();
    remark.id = "own-finding".into();
    remark.origin = origin.id.clone();
    r.actors.push(own);
    r.origins.push(origin);
    r.remarks.push(remark);
    r.dispositions.push(serde_json::from_value(
        json!({"id":id,"actor":"reader","remark":"own-finding","action":reject}),
    )?);
    draft(&root, &r, false)?;
    act(&app, &mut s, json!({"type":"save"}))?;
    let claim = note(&s, "own-finding");
    assert_eq!(claim["decision"]["id"], id);
    assert_eq!(claim["claimed_via"], "the command line");
    assert_ne!(note(&s, "minor")["decision"]["id"], id);
    assert_eq!(note(&s, "minor")["closed"], true);
    act(
        &app,
        &mut s,
        json!({"type":"decide","select":{"ids":["own-finding"]},"replaces":{"own-finding":claim["decision"]},"decision":reject}),
    )?;
    assert_eq!(note(&s, "own-finding")["decision"]["id"], id);
    assert_eq!(note(&s, "own-finding")["closed"], true);
    assert!(
        s["history"][0]
            .as_str()
            .unwrap()
            .contains("instead of the claim by Reader through the command line (“Checked”)")
    );
    act(&app, &mut s, json!({"type":"save"}))?;
    let journal = journal::local(&store(&root)?)?;
    let decided = plan::decide(
        &root,
        WORK,
        Some(&ReviewSession { journal: &journal }),
        None,
    )?;
    assert!(decided["unreceipted_closures"].is_null());
    let delivered =
        store(&root)?.load_view(&serde_json::from_value(decided["snapshot"].clone())?)?;
    let examination = parse(
        delivered
            .iter()
            .find(|(k, _)| {
                k.as_str().contains("/examination/")
                    && k.as_str().contains(decided["id"].as_str().unwrap())
            })
            .unwrap()
            .1,
    )?;
    assert!(
        examination["obligations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["target"] == "own-finding" && v["outcome"] == "pass")
    );
    fs::remove_dir_all(journal.root())?;
    Ok(())
}

#[test]
fn another_sessions_pending_decision_cannot_replace_or_earn_a_receipt() -> Result<()> {
    use studio::SaveSink as _;
    let temp = tempfile::tempdir()?;
    let root = RepositoryRoot::open_absolute(temp.path())?;
    seed(&root)?;
    event(&root, 2)?;
    let (_, published) = latest(&store(&root)?)?;
    let mut r = published.clone();
    let sink = Sink {
        root: root.clone(),
        work: WORK.into(),
        plan: r.scope.plan.clone(),
        source: review::LOCAL_SOURCES[0],
    };
    let mine: Actor = serde_json::from_value(studio(&root, false)?.state()?["actor"].clone())?;
    let other: Actor = serde_json::from_value(studio(&root, true)?.state()?["actor"].clone())?;
    r.actors.extend([mine.clone(), other.clone()]);
    let (w, _, mut b, _) = review::prepare_review(&root, WORK, None, false)?;
    for origin in &published.origins {
        b.insert(origin.source.key.clone(), w.read(&origin.source.key)?);
    }
    let key = w.stage("review", "review", r.revision)?;
    let journal = journal::local(&w)?;
    drop(w);
    for (person, source) in [(&other, sink.source), (&mine, review::LOCAL_SOURCES[1])] {
        let witness = Sink {
            source,
            root: root.clone(),
            work: WORK.into(),
            plan: r.scope.plan.clone(),
        };
        r.dispositions[0].actor.clone_from(&person.id);
        witness.pending(&r, person, None, &[&r.dispositions[0]])?;
        let coverage = protocol::review::check(
            &r,
            &store::artifacts(&b)?,
            &protocol::review::Requirements::default(),
        )?;
        let Err(e) = sink.preserve(&key, &published, &r, &mine, &coverage) else {
            return Err("accepted another session's pending decision".into());
        };
        let refusal = e.to_string();
        assert!(refusal.contains("Keep published decision"), "{refusal}");
    }
    r.dispositions[0] = published.dispositions[0].clone();
    let mut extra = r.dispositions[0].clone();
    extra.actor = other.id.clone();
    extra.id = "extra".into();
    extra.remark = "blocker".into();
    r.dispositions.push(extra);
    sink.pending(&r, &other, None, &[&r.dispositions[1]])?;
    let snap = critx_review::save(r)?;
    let w = store(&root)?;
    let output = w.stage("review", "review", snap.review().revision)?;
    let binding = bind(output.clone(), snap.bytes(), protocol::review::FORMAT);
    let (_, row) = ReviewAct::Disposition(1).row(snap.review())?;
    let (name, bytes) = ReviewSession::receipt(&w, snap.review(), &other.id, sink.source, &row)?;
    drop(w);
    let path = root.canonical_path().join(output.as_str());
    sink.record(&binding, &snap, &mine, &b, &mut || {
        fs::write(&path, snap.bytes()).map_err(sink_error)?;
        Ok(path.clone())
    })?;
    assert!(
        journal
            .get_immutable(&name, &critx_wire::Digest::from_bytes(&bytes))
            .is_err()
    );
    fs::remove_dir_all(journal.root())?;
    Ok(())
}

#[test]
fn publication_orders() -> Result<()> {
    orders(2, 0..EVENTS)
}
#[test]
#[ignore = "exhaustive filesystem and CERT exercise; run explicitly"]
fn publication_orders_four() -> Result<()> {
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..EVENTS)
            .step_by(2)
            .map(|start| scope.spawn(move || orders(4, start..(start + 2).min(EVENTS))))
            .collect();
        for worker in workers {
            worker.join().unwrap()?;
        }
        Ok(())
    })
}
