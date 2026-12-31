use super::*;
use serde::Deserialize;
use std::collections::BTreeSet;
#[derive(Deserialize)]
pub(super) struct Request {
    revision: u64,
    active_document: Option<Key>,
    #[serde(flatten)]
    op: Operation,
}
impl Request {
    pub(super) fn decode(mut input: Value) -> serde_json::Result<Self> {
        // The studio uses "type". Support the diagram action spelling for JSON clients.
        if let Some(fields) = input.as_object_mut()
            && !fields.contains_key("type")
            && fields.get("action").and_then(Value::as_str) == Some("render_diagram")
        {
            fields.remove("action");
            fields.insert("type".into(), json!("render_diagram"));
        }
        serde_json::from_value(input)
    }
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    RenderDiagram {
        document: Option<Key>,
        target: Option<String>,
        unit: Option<String>,
        #[serde(alias = "model", alias = "diagram")]
        book: Option<Value>,
    },
    Undo,
    Redo,
    #[cfg(feature = "mutate")]
    PreviewArgument {
        changes: Vec<Value>,
    },
    #[cfg(all(feature = "mutate", feature = "acp"))]
    AskArgument {
        request: String,
        selection: presets::Selection,
    },
    #[cfg(feature = "mutate")]
    ApplyArgument {
        preview: String,
    },
    #[cfg(feature = "mutate")]
    DismissArgument {
        preview: String,
    },
    Save,
    WriteFile {
        document: Key,
    },
    OutsideFile {
        document: Key,
    },
    UseOutside {
        document: Key,
        sha256: Sha256Hex,
    },
    Waive {
        unit: String,
        class: WaiverClass,
        reason: String,
    },
    Judge {
        unit: String,
        verdict: Verdict,
        #[serde(default)]
        remarks: Vec<String>,
    },
    #[cfg(feature = "acp")]
    Discover {
        harness: String,
    },
    #[cfg(feature = "acp")]
    CancelAgent,
    Decide {
        select: Selector,
        #[serde(default)]
        replaces: BTreeMap<String, Disposition>,
        decision: Decision,
    },
    Comment {
        document: Key,
        target: String,
        text: String,
        remark: Option<String>,
    },
    #[cfg(feature = "mutate")]
    Revert {
        remark: String,
        decision: Option<Action>,
    },
    #[cfg(feature = "mutate")]
    RestoreText {
        document: Key,
        remarks: Vec<String>,
    },
    #[cfg(feature = "mutate")]
    Edit {
        document: Key,
        target: String,
        text: String,
    },
    #[cfg(feature = "acp")]
    Ask {
        document: Key,
        target: String,
        task: acp::Task,
        #[serde(default)]
        request: String,
        remark: Option<String>,
        selection: Option<presets::Selection>,
    },
    #[cfg(feature = "acp")]
    Settings {
        settings: presets::Settings,
    },
}
#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Selector {
    Ids(Vec<String>),
    Origin(String),
    Section { document: Key, section: String },
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Decision {
    Accept,
    Reject {
        reason: String,
    },
    Defer {
        reason: String,
        to: String,
    },
    Resolve {
        reason: String,
        support: Resolution,
    },
    #[cfg(feature = "mutate")]
    Apply {
        proposals: BTreeMap<String, String>,
    },
}
pub(super) fn next_id<'a>(prefix: &str, ids: impl Iterator<Item = &'a str>) -> String {
    let used: BTreeSet<_> = ids.collect();
    let mut n = used.len() + 1;
    loop {
        let s = format!("{prefix}-{n}");
        if !used.contains(s.as_str()) {
            return s;
        }
        n += 1;
    }
}
fn subject<'a>(r: &'a Review, key: &Key) -> Result<&'a Subject> {
    r.subjects
        .iter()
        .chain(&r.baselines)
        .find(|s| s.path == *key)
        .ok_or_else(|| {
            StudioError::invalid(
                "document_missing",
                "This document is no longer in the review. Reload and select a current document.",
            )
        })
}
#[cfg(feature = "acp")]
fn current_remark(v: &Remark, sub: &Subject) -> bool {
    v.anchor.document == sub.path
        && v.unmatched_reason.is_none()
        && v.anchor.revision == sub.original
}

// Build the single list used for both the ACP packet and its retained evidence.
#[cfg(feature = "acp")]
fn ask_notes(
    session: &Session,
    review: &Review,
    sub: &Subject,
    draft: &Draft<'_>,
    selected: Option<&str>,
    range: &std::ops::Range<usize>,
) -> Result<Value> {
    let originals = Originals::load(review, &session.store)?;
    let mut placement = originals.placement(review, &session.criteria)?;
    let note = |v: &Remark| json!({"id":v.id,"text":v.text});
    if let Some(id) = selected {
        if let Some(v) = review
            .remarks
            .iter()
            .find(|v| v.id == id && current_remark(v, sub))
            && placement.position(&v.anchor, sub, draft)?.is_some()
        {
            return Ok(Value::Array(vec![note(v)]));
        }
        return Err(StudioError::invalid(
            "agent_remark",
            "The remark no longer matches this document. Reload and select a current remark.",
        ));
    }
    let disposed: BTreeSet<_> = review
        .dispositions
        .iter()
        .filter(|d| {
            matches!(
                d.action,
                Action::Reject { .. } | Action::Resolve { .. } | Action::Apply { .. }
            )
        })
        .map(|d| &d.remark)
        .collect();
    let mut notes = Vec::new();
    for v in &review.remarks {
        if !current_remark(v, sub)
            || disposed.contains(&v.id)
            || is_endorsement(v, review)
            || turn_context(v, &originals, review)?.is_some()
        {
            continue;
        }
        if let Some(position) = placement.position(&v.anchor, sub, draft)? {
            let p = position.span;
            if (p.start < range.end && p.end > range.start)
                || (p.is_empty() && (range.start..=range.end).contains(&p.start))
            {
                notes.push(note(v));
            }
        }
    }
    Ok(Value::Array(notes))
}

fn decision_label(action: &Action) -> String {
    match action {
        Action::Accept => "Accepted".into(),
        Action::Apply { .. } => "Applied".into(),
        Action::Reject { reason } => format!("Rejected: {reason}"),
        Action::Defer { reason, to } => format!("Deferred to {to}: {reason}"),
        Action::Resolve { reason, .. } => format!("Resolved: {reason}"),
    }
}
pub(super) fn dependent<'a>(r: &'a Review, apply: &Disposition) -> Option<&'a str> {
    let Action::Apply { edit, .. } = &apply.action else {
        return None;
    };
    let d = r.dispositions.iter().find(|d| match &d.action {
        Action::Resolve {
            support: Resolution::Disposition(id),
            ..
        } => id == &apply.id,
        Action::Resolve {
            support: Resolution::Edit(id),
            ..
        } => id == edit,
        _ => false,
    })?;
    r.remarks
        .iter()
        .find(|v| v.id == d.remark)
        .map(|v| v.text.as_str())
}
fn disposition(r: &mut Review, id: &str, actor: &str, action: Action) {
    if let Some(d) = r.dispositions.iter_mut().find(|d| d.remark == id) {
        d.actor = actor.into();
        d.action = action;
    } else {
        r.dispositions.push(Disposition {
            id: next_id("decision", r.dispositions.iter().map(|d| d.id.as_str())),
            remark: id.into(),
            actor: actor.into(),
            action,
        });
    }
}
impl App {
    pub(super) fn apply(&self, req: Request) -> Result<Value> {
        let mut s = self.lock()?;
        s.expect(req.revision)?;
        let mut r = s.review()?;
        let active = req.active_document.as_ref();
        if let Some(key) = active {
            subject(&r, key)?;
        }
        let actor = s.actor.id.clone();
        if !matches!(req.op, Operation::Save) && !r.actors.iter().any(|a| a.id == actor) {
            r.actors.push(s.actor.clone());
        }
        let mut blobs = Vec::<(Bytes, Vec<u8>)>::new();
        let mut focus = Value::Null;
        #[cfg(feature = "acp")]
        let mut answer_diagram = None;
        let prior_decisions = s.sink.as_ref().map(|_| r.dispositions.clone());
        let mut performed = None;
        #[cfg(feature = "mutate")]
        if matches!(
            req.op,
            Operation::Edit { .. }
                | Operation::Revert { .. }
                | Operation::RestoreText { .. }
                | Operation::Decide {
                    decision: Decision::Apply { .. },
                    ..
                }
        ) && s.active_argument(&r)?.is_some()
        {
            return Err(invalid(
                "Use Argument to edit this case. Text replacements cannot preserve its bindings.",
            ));
        }
        let label = match req.op {
            Operation::RenderDiagram {
                document,
                target,
                unit,
                book,
            } => {
                let model = if let Some(model) = book {
                    model
                } else {
                    let key = document
                        .as_ref()
                        .or(active)
                        .or_else(|| r.subjects.first().map(|sub| &sub.path))
                        .ok_or_else(|| invalid("Select a review file."))?;
                    diagram::context(
                        &s,
                        &r,
                        subject(&r, key)?,
                        target.as_deref(),
                        unit.as_deref(),
                    )?
                };
                drop(s);
                let fragment = diagram::render(&model)?;
                return Ok(json!({"revision":req.revision,"diagram":fragment,"book":model}));
            }
            #[cfg(feature = "mutate")]
            Operation::PreviewArgument { changes } => {
                let body = serde_json::to_string(&changes).map_err(error)?;
                return s.preview_argument(&r, req.revision, &body, None);
            }
            #[cfg(all(feature = "mutate", feature = "acp"))]
            Operation::AskArgument { request, selection } => {
                return self.ask_argument(s, &r, req.revision, &request, &selection);
            }
            #[cfg(feature = "mutate")]
            Operation::DismissArgument { preview } => {
                s.pending_argument(req.revision, &preview)?;
                s.preview = None;
                return Ok(Value::Null);
            }
            #[cfg(feature = "mutate")]
            Operation::ApplyArgument { preview } => {
                let pending = s.pending_argument(req.revision, &preview)?;
                let sub = argument::draft(&r)?;
                let (host, before) = s.current_argument(&r)?;
                host.check(&before)?;
                let target = Draft::text(&sub.path, &before)?
                    .anchor("document", sub)?
                    .target;
                let change = Replacement {
                    target,
                    replacement: pending.edit.text.clone(),
                };
                let id = next_id("edit", r.edits.iter().map(|e| e.id.as_str()));
                let (edit, after) =
                    mutate::edit(sub, &before, &actor, &id, vec![change]).map_err(error)?;
                host.check(&after)?;
                focus = json!({"doc":sub.path,"target":"document"});
                install(&mut r, edit, after, &mut blobs)?;
                pending.label.clone()
            }
            Operation::Undo | Operation::Redo => {
                let redo = matches!(req.op, Operation::Redo);
                let journal = s.sink.clone().filter(|host| host.journaled());
                let work = s.work.clone();
                let prior = if let Some(host) = &journal {
                    host.predecessor(&work, &r, s.store.latest_save().map_err(error)?)?
                } else {
                    None
                };
                if let (Some(host), Some(p)) = (&journal, &prior)
                    && let Err(e) = rebase(&mut s.store, &work, p, &actor, host.as_ref())
                    && (redo || e.code != "review_revision")
                {
                    return Err(e);
                }
                let moved = if matches!(req.op, Operation::Undo) {
                    s.store.undo()
                } else {
                    s.store.redo()
                }
                .map_err(error)?;
                if !moved {
                    return Err(StudioError::invalid(
                        "history_end",
                        "No further change is available in that direction. Continue from the current draft.",
                    ));
                }
                // Undo may have removed the act that conflicted during the first replay.
                if !redo && let (Some(host), Some(p)) = (&journal, &prior) {
                    if let Err(e) = rebase(&mut s.store, &work, p, &actor, host.as_ref()) {
                        if e.code != "review_revision" {
                            return Err(e);
                        }
                        s.store
                            .db
                            .execute("INSERT INTO events(label) VALUES(?)", [e.message])
                            .map_err(error)?;
                    }
                }
                let active = match active {
                    Some(key) if subject(&s.review()?, key).is_err() => None,
                    _ => active,
                };
                return self.view(&s, active);
            }
            Operation::OutsideFile { document } => {
                let file = s
                    .files
                    .get(&document)
                    .ok_or_else(|| invalid("No opened file"))?;
                let bytes = file.read()?;
                return Ok(
                    json!({"sha256":critx_wire::sha256_hex(&bytes),"text":std::str::from_utf8(&bytes).map_err(error)?}),
                );
            }
            Operation::UseOutside { document, sha256 } => {
                let bytes = s
                    .files
                    .get(&document)
                    .ok_or_else(|| invalid("No opened file"))?
                    .read()?;
                if critx_wire::sha256_hex(&bytes) != sha256 {
                    return Err(StudioError::invalid(
                        "file_changed",
                        "The file changed again. Review the new version first.",
                    ));
                }
                let session = &mut *s;
                Import::SubjectVersion {
                    document: document.clone(),
                    bytes,
                }
                .record(&mut session.store, session.argument.as_deref())?;
                s.outside.retain(|k| k != &document);
                return self.view(&s, active);
            }
            Operation::WriteFile { document } => {
                if !cfg!(feature = "mutate") {
                    return Err(invalid("Writing a subject requires the mutate feature."));
                }
                if let Some((host, bytes)) = s.active_argument(&r)? {
                    #[cfg(feature = "mutate")]
                    if host.editor().is_none() {
                        return Err(invalid("This case is open for reading only."));
                    }
                    host.check(&bytes)?;
                }
                let index = s
                    .saves
                    .last()
                    .and_then(|v| v.subjects.iter().position(|sub| sub.document == document))
                    .ok_or_else(|| {
                        invalid("Save the edited version before writing it to your file")
                    })?;
                let source = s.file_source(&document)?;
                let revision = s.saves.last().unwrap().revision;
                let item = &mut s.saves.last_mut().unwrap().subjects[index];
                if subject(&r, &document)?.original != item.version {
                    return Err(conflict(
                        "Save the current version before writing it to your file",
                    ));
                }
                item.source = source;
                item.write_to_file()?;
                let digest = item.version.sha256.clone();
                s.last_written.insert(document.clone(), (digest, revision));
                let written = serde_json::to_string(&s.last_written).map_err(error)?;
                s.store
                    .db
                    .execute(
                        "INSERT OR REPLACE INTO settings VALUES('written',?)",
                        [written],
                    )
                    .map_err(error)?;
                s.store
                    .db
                    .execute(
                        "INSERT INTO events(label) VALUES(?)",
                        [format!("{document} holds revision {revision}")],
                    )
                    .map_err(error)?;
                return self.view(&s, active);
            }
            Operation::Save => {
                let cached = s
                    .store
                    .latest_save()
                    .map_err(error)?
                    .unwrap_or(r.revision - 1);
                let mut prior = sink::predecessor(s.sink.as_deref(), &s.work, &r, Some(cached))?;
                let journal = s.sink.clone().filter(|host| host.journaled());
                if let Some(host) = &journal
                    && prior.as_ref().map_or(0, |p| p.revision) == cached
                    && let Some(digest) = rebase::publishing(&s.store)?
                    && let Some(mut exported) = host.exported(&r, cached + 1, &digest)?
                {
                    // The cache identifies an export, not a witness. Apply the same provenance rule as a live save.
                    s.mark_for_sink(&mut exported)?;
                    if let Some(published) = &prior {
                        for o in &mut exported.origins {
                            if let Some(old) = published.origins.iter().find(|old| old.id == o.id) {
                                o.session = old.session;
                            }
                        }
                    }
                    exported.revision = cached;
                    let snap = crate::save(exported).map_err(error)?;
                    if critx_wire::sha256_hex(snap.bytes()).as_str() != digest {
                        return Err(invalid(format!(
                            "review/{}-r{}.json: the exported review does not match the witnessed save.",
                            r.id,
                            cached + 1
                        )));
                    }
                    let record = snap.review();
                    let binding = RecordRef {
                        key: Key::parse(&format!(
                            ".critx/work/{}/review/{}-r{}.json",
                            r.work_id, r.id, record.revision
                        ))
                        .map_err(error)?,
                        byte_len: snap.bytes().len() as u64,
                        sha256: critx_wire::sha256_hex(snap.bytes()),
                        format: FORMAT.into(),
                    };
                    host.publish(
                        &binding,
                        &snap,
                        &s.actor,
                        &[],
                        &[],
                        &Originals::load(record, &s.store)?.0,
                        &mut || {
                            store::export(&s.work, &snap, |b| s.store.original(b)).map_err(error)
                        },
                    )?;
                    prior = Some(record.clone());
                }
                let high = prior.as_ref().map_or(0, |p| p.revision);
                if let (Some(published), Some(host)) = (&prior, &journal)
                    && high > cached
                {
                    let work = s.work.clone();
                    rebase(&mut s.store, &work, published, &actor, host.as_ref())?;
                    r = s.review()?;
                }
                if journal.is_some()
                    && let Some(p) = &prior
                {
                    for o in &mut r.origins {
                        if let Some(old) = p.origins.iter().find(|old| old.id == o.id) {
                            o.session = old.session;
                        }
                    }
                }
                if r.remarks.iter().any(|v| v.cites.is_some()) {
                    let originals = Originals::load(&r, &s.store)?;
                    for (i, severity) in endorsement_severities(
                        &r,
                        &s.actor,
                        &originals.placement(&r, &s.criteria)?.closed,
                    ) {
                        r.remarks[i].severity = severity;
                    }
                }
                r.revision = cached.max(high);
                use rusqlite::OptionalExtension as _;
                let recovered: Option<u64> = if journal.is_some() && prior.as_ref() == Some(&r) {
                    s.store.db.query_row("SELECT CAST(body AS INTEGER) FROM settings WHERE scope='recovered-save'", [], |row| row.get(0)).optional().map_err(error)?
                } else {
                    None
                };
                if let Some(n) = recovered {
                    if n != high {
                        r = journal
                            .as_ref()
                            .unwrap()
                            .publication(&r, n)?
                            .ok_or_else(|| invalid("Interrupted publication not found"))?;
                    }
                    r.revision = n - 1;
                }
                if high > cached
                    && prior.as_ref() == Some(&r)
                    && !s.sink.as_ref().is_some_and(|host| host.journaled())
                {
                    r.revision = high - 1;
                }
                if let Some((host, bytes)) = s.active_argument(&r)? {
                    s.check_disk(argument::draft(&r)?)?;
                    host.check(&bytes)?;
                }
                let snap = crate::save(r).map_err(error)?;
                let r = snap.review();
                let previous = s
                    .store
                    .saved(&r.work_id, &r.id, r.revision - 1)
                    .map_err(error)?
                    .map(|b| decode(&b, &Limits::default()))
                    .transpose()
                    .map_err(error)?;
                let initial = match previous {
                    Some(r) => r,
                    None => {
                        let bytes: Vec<u8> = s
                            .store
                            .db
                            .query_row("SELECT body FROM review_history WHERE step=1", [], |r| {
                                r.get(0)
                            })
                            .map_err(error)?;
                        decode(&bytes, &Limits::default()).map_err(error)?
                    }
                };
                let mut export =
                    || store::export(&s.work, &snap, |b| s.store.original(b)).map_err(error);
                let path = if recovered.is_some() {
                    s.work
                        .join(&r.work_id)
                        .join("review")
                        .join(format!("{}-r{}.json", r.id, r.revision))
                } else if let Some(sink) = &s.sink {
                    let key = Key::parse(&format!(
                        ".critx/work/{}/review/{}-r{}.json",
                        r.work_id, r.id, r.revision
                    ))
                    .map_err(error)?;
                    let binding = RecordRef {
                        key,
                        byte_len: snap.bytes().len() as u64,
                        sha256: critx_wire::sha256_hex(snap.bytes()),
                        format: FORMAT.into(),
                    };
                    if journal.is_some() {
                        let step: Vec<u8> = s
                            .store
                            .db
                            .query_row(
                                "SELECT body FROM review_history JOIN review_cursor USING(step)",
                                [],
                                |row| row.get(0),
                            )
                            .map_err(error)?;
                        s.store.db.execute("INSERT OR REPLACE INTO settings VALUES('publishing',?),('publishing-step',(SELECT step FROM review_cursor)),('publishing-history',?)",
                            [binding.sha256.as_str(), critx_wire::sha256_hex(&step).as_str()]).map_err(error)?;
                    }
                    let rows: Vec<_> = r
                        .dispositions
                        .iter()
                        .filter(|d| {
                            d.actor == s.actor.id
                                && critx_wire::canonical_json_bytes(d).is_ok_and(|b| {
                                    s.performed.contains(&critx_wire::sha256_hex(&b))
                                })
                        })
                        .collect();
                    let live = sink::acts(r, &s.actor)?
                        .into_iter()
                        .filter(|a| a.digest().is_ok_and(|d| s.performed.contains(&d)))
                        .collect::<Vec<_>>();
                    sink.publish(
                        &binding,
                        &snap,
                        &s.actor,
                        &live,
                        &rows,
                        &Originals::load(r, &s.store)?.0,
                        &mut export,
                    )
                    .map_err(|e| StudioError::invalid("save_sink", e.message))?
                } else {
                    export()?
                };
                let saved = Saved {
                    subjects: r
                        .subjects
                        .iter()
                        .filter(|sub| r.edits.iter().any(|e| e.document == sub.path))
                        .map(|sub| {
                            Ok(SavedSubject::new(
                                sub.path.clone(),
                                sub.original.clone(),
                                s.work
                                    .join(&r.work_id)
                                    .join("blobs")
                                    .join(sub.original.sha256.as_str()),
                                s.file_source(&sub.path)?,
                                s.last_written
                                    .get(&sub.path)
                                    .map(|(digest, _)| digest.clone()),
                            ))
                        })
                        .collect::<Result<_>>()?,
                    path,
                    revision: snap.review().revision,
                    changed_subjects: r
                        .subjects
                        .iter()
                        .filter(|sub| !initial.subjects.contains(sub))
                        .map(|s| s.path.clone())
                        .collect(),
                };
                if recovered.is_some() {
                    // Replay already set the floor. Keep the latest publication and its redo tail in view.
                    let tx = s.store.db.transaction().map_err(error)?;
                    tx.execute("DELETE FROM settings WHERE scope='recovered-save'", [])
                        .map_err(error)?;
                    tx.execute(
                        "INSERT INTO events(label) VALUES(?)",
                        [format!("Saved revision {}", r.revision)],
                    )
                    .map_err(error)?;
                    tx.commit().map_err(error)?;
                } else if journal.is_some() {
                    rebase::acknowledge(&mut s.store, &snap).map_err(|e| StudioError::invalid("save_cache", format!("The publication is saved, but the session did not record it: {e}. Save again to finish.")))?;
                } else {
                    s.store.save(&snap).map_err(|_| StudioError::invalid("save_cache","The review file was written, but the session did not record it. Save again to complete the save."))?;
                }
                s.saves.push(saved.clone());
                let mut view = self.view(&s, active)?;
                view["save_result"] = json!(saved);
                return Ok(view);
            }
            Operation::Waive {
                unit,
                class,
                reason,
            } => {
                if !s.waivers {
                    return Err(StudioError::invalid(
                        "waiver_unavailable",
                        "Waivers are not available in this studio.",
                    ));
                }
                let orig = Originals::load(&r, &s.store)?;
                let u = orig
                    .placement(&r, &s.criteria)?
                    .units
                    .into_iter()
                    .find(|(u, judged)| u.id == unit && !judged)
                    .ok_or_else(|| conflict("Select a current, unjudged item to waive."))?
                    .0;
                if r.waivers.iter().any(|w| w.unit == unit) {
                    return Err(invalid("This item already has a waiver"));
                }
                let w = Waiver {
                    actor: actor.clone(),
                    unit,
                    revision: u.anchor.revision.clone(),
                    item_sha256: u.item_sha256.clone(),
                    class,
                    reason,
                };
                let origin = Origin {
                    id: next_id("waiver", r.origins.iter().map(|o| o.id.as_str())),
                    actor,
                    run_id: waiver_run(&w)?,
                    source: inventory(std::slice::from_ref(&w.revision), &mut blobs)?,
                    session: Some(SessionProvenance::LocalSession),
                    agent: None,
                };
                performed = Some(
                    LocalAct::Waiver {
                        origin: &origin,
                        waiver: &w,
                    }
                    .digest()?,
                );
                let label = format!("Waived review of {}: {}", u.subject, w.reason);
                if let Some(old) = r.units.iter_mut().find(|v| v.id == u.id) {
                    *old = u;
                } else {
                    r.units.push(u);
                }
                r.origins.push(origin);
                r.waivers.push(w);
                label
            }
            Operation::Judge {
                unit,
                verdict,
                remarks,
            } => {
                let originals = Originals::load(&r, &s.store)?;
                let u = originals
                    .placement(&r, &s.criteria)?
                    .units
                    .into_iter()
                    .map(|(u, _)| u)
                    .find(|u| u.id == unit)
                    .ok_or_else(|| conflict("The item changed. Reload before judging it."))?;
                let source = inventory(&[u.anchor.revision.clone()], &mut blobs)?;
                let run = format!("studio-review-{}", source.sha256);
                let origin = if let Some(o) = r.origins.iter().find(|o| {
                    o.actor == actor
                        && o.source == source
                        && o.session.is_some()
                        && !o.run_id.starts_with("studio-waiver-")
                }) {
                    o.id.clone()
                } else {
                    let id = next_id("reviewer", r.origins.iter().map(|o| o.id.as_str()));
                    r.origins.push(Origin {
                        id: id.clone(),
                        actor: actor.clone(),
                        run_id: if r
                            .origins
                            .iter()
                            .any(|o| o.actor == actor && o.run_id == run)
                        {
                            next_id("local-review", r.origins.iter().map(|o| o.run_id.as_str()))
                        } else {
                            run
                        },
                        session: Some(SessionProvenance::LocalSession),
                        source,
                        agent: None,
                    });
                    id
                };
                let mut findings = Vec::new();
                let mut cited = Vec::new();
                let mut severity = Severity::Info;
                for id in &remarks {
                    let v = r
                        .remarks
                        .iter()
                        .find(|v| {
                            &v.id == id && v.anchor.document == u.subject && !is_endorsement(v, &r)
                        })
                        .ok_or_else(|| {
                            StudioError::invalid(
                                "citation_document",
                                "Select supporting remarks from the document being judged.",
                            )
                        })?;
                    if v.severity as u8 > severity as u8 {
                        severity = v.severity;
                    }
                    cited.push(format!("“{}”", v.text));
                }
                if (verdict == Verdict::Clean) != remarks.is_empty() {
                    return Err(StudioError::invalid(
                        "judgement_findings",
                        "Select the remarks supporting this finding, or choose no findings.",
                    ));
                }
                let verdict_name = if verdict == Verdict::Clean {
                    "no findings"
                } else {
                    "has findings"
                };
                let old: Vec<_> = r
                    .remarks
                    .iter()
                    .filter(|v| {
                        v.unit.as_ref() == Some(&unit)
                            && is_endorsement(v, &r)
                            && r.origins
                                .iter()
                                .any(|o| o.id == v.origin && o.actor == actor)
                            && !r.dispositions.iter().any(|d| {
                                d.remark == v.id && matches!(d.action, Action::Reject { .. })
                            })
                    })
                    .map(|v| v.id.clone())
                    .collect();
                for id in &old {
                    disposition(
                        &mut r,
                        id,
                        &actor,
                        Action::Reject {
                            reason: format!("Withdrawn: verdict changed to {verdict_name}"),
                        },
                    );
                }
                if verdict == Verdict::Finding {
                    // The model requires findings from the judging origin. Endorse the citations on this item, without reattributing the imported remarks.
                    let id = next_id("finding", r.remarks.iter().map(|v| v.id.as_str()));
                    findings.push(id.clone());
                    r.remarks.push(Remark {
                        id,
                        origin: origin.clone(),
                        kind: "review finding".into(),
                        cites: Some(remarks.clone()),
                        severity,
                        text: format!("Finding on {}: {}", u.subject, cited.join("; ")),
                        anchor: u.anchor.clone(),
                        unit: Some(unit.clone()),
                        criterion: u.criterion.clone(),
                        unmatched_reason: None,
                        evidence: vec![],
                    });
                }
                if let Some(old) = r.units.iter_mut().find(|v| v.id == unit) {
                    *old = u.clone()
                } else {
                    r.units.push(u.clone())
                }
                r.judgements.push(Judgement {
                    origin,
                    unit,
                    revision: u.anchor.revision,
                    item_sha256: u.item_sha256,
                    verdict,
                    remarks: findings,
                    note: (!cited.is_empty()).then(|| format!("citing {}", cited.join("; "))),
                });
                if s.sink.is_some() {
                    let judgement = r.judgements.last().unwrap();
                    let origin = r.origins.iter().find(|o| o.id == judgement.origin).unwrap();
                    performed = Some(LocalAct::Judgement { origin, judgement }.digest()?);
                }
                let withdrawal = if old.is_empty() {
                    ""
                } else {
                    " · Previous finding withdrawn"
                };
                format!("Reviewed {}: {verdict_name}{withdrawal}", u.subject)
            }
            #[cfg(feature = "acp")]
            Operation::Discover { harness } => {
                let _turn = self.agent_turn.try_lock().map_err(|_| {
                    StudioError::invalid(
                        "agent_busy",
                        "An agent is working. Wait or cancel its request.",
                    )
                })?;
                let preset = self.agents.discovery(&self.settings(&s)?, &harness)?;
                drop(s);
                return Ok(json!(acp::discover(&preset)?));
            }
            #[cfg(feature = "acp")]
            Operation::CancelAgent => {
                self.cancelled
                    .store(true, std::sync::atomic::Ordering::Release);
                return Ok(Value::Null);
            }
            Operation::Comment {
                document,
                target,
                text,
                remark,
            } => {
                let sub = subject(&r, &document)?;
                focus = json!({"doc":document,"target":target,"remark":remark});
                let (label, anchor) = if let Some(id) = remark {
                    let note = r
                        .remarks
                        .iter()
                        .find(|v| v.id == id && v.anchor.document == document)
                        .ok_or_else(|| {
                            StudioError::invalid(
                                "remark_missing",
                                "The remark no longer exists. Reload and select it again.",
                            )
                        })?;
                    (short(&note.text), CommentTarget::Remark(id))
                } else {
                    let b = s.store.original(&sub.original).map_err(error)?;
                    let d = Draft::file(&document, &b)?;
                    let label = short(d.source.get(d.range(&target)?).unwrap_or(document.as_str()));
                    (label, CommentTarget::Anchor(d.anchor(&target, sub)?))
                };
                r.comments.push(Comment {
                    id: next_id("comment", r.comments.iter().map(|v| v.id.as_str())),
                    actor,
                    target: anchor,
                    parent: None,
                    text,
                });
                format!("Commented on “{label}”")
            }
            #[cfg(feature = "mutate")]
            Operation::RestoreText { document, remarks } => {
                let sub = subject(&r, &document)?;
                let objects = Originals::load(&r, &s.store)?;
                let mut place = objects.placement(&r, &s.criteria)?;
                let mut changes = Vec::new();
                for id in &remarks {
                    let change = r
                        .dispositions
                        .iter()
                        .find(|d| &d.remark == id)
                        .and_then(|d| {
                            let Action::Apply { edit, .. } = &d.action else {
                                return None;
                            };
                            if !r
                                .edits
                                .iter()
                                .any(|e| e.id == *edit && e.document == document)
                            {
                                return None;
                            }
                            place.applied(&r, sub, &d.action)?.1
                        })
                        .ok_or_else(|| {
                            conflict("The earlier text no longer matches. No changes restored.")
                        })?;
                    changes.push(change);
                }
                let id = next_id("edit", r.edits.iter().map(|e| e.id.as_str()));
                let restored = changes
                    .iter()
                    .map(|c| format!("“{}”", short(&c.replacement)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let (edit, after) =
                    mutate::edit(sub, objects.body(&sub.original.key)?, &actor, &id, changes)
                        .map_err(error)?;
                install(&mut r, edit, after, &mut blobs)?;
                format!(
                    "Restored {} earlier changes as one edit: {restored}",
                    remarks.len()
                )
            }
            #[cfg(feature = "mutate")]
            Operation::Revert {
                remark,
                decision: replacement,
            } => {
                let decision = r
                    .dispositions
                    .iter()
                    .find(|d| d.remark == remark)
                    .ok_or_else(|| invalid("No applied change for this remark"))?;
                let Action::Apply { proposal, edit } = &decision.action else {
                    return Err(invalid("This remark is not applied"));
                };
                if let Some(p) = s.apply_publication(&r)? {
                    if let Some(reason) = revert_conflict(&p, decision) {
                        return Err(conflict(reason));
                    }
                    if replacement.is_none() && p.dispositions.iter().any(|d| d.remark == remark) {
                        return Err(invalid(
                            "Revert text and decide again: choose the new decision for this published remark.",
                        ));
                    }
                }
                if let Some(text) = dependent(&r, decision) {
                    return Err(StudioError::invalid(
                        "revert_changed",
                        format!(
                            "Resolved “{}” depends on this change. Change that decision first.",
                            short(text)
                        ),
                    ));
                }
                let e = r.edits.iter().find(|e| e.id == *edit).unwrap();
                let p = r.proposals.iter().find(|p| p.id == *proposal).unwrap();
                let sub = subject(&r, &e.document)?;
                let objects = Originals::load(&r, &s.store)?;
                let (old, now) = objects
                    .placement(&r, &s.criteria)?
                    .applied_span(&r, sub, e, p)?;
                let before = objects.body(&sub.original.key)?;
                let original =
                    std::str::from_utf8(&objects.body(&e.before.key)?[old]).map_err(error)?;
                let applied = std::str::from_utf8(&before[now.clone()]).map_err(error)?;
                let change = Replacement {
                    target: Target::Span {
                        span: Span {
                            start: now.start as u64,
                            end: now.end as u64,
                        },
                    },
                    replacement: original.into(),
                };
                let id = next_id("edit", r.edits.iter().map(|e| e.id.as_str()));
                let (reverse, after) =
                    mutate::edit(sub, before, &actor, &id, vec![change]).map_err(error)?;
                let outcome = if let Some(action) = replacement {
                    if matches!(action, Action::Apply { .. }) {
                        return Err(invalid(
                            "Choose a decision other than Apply when reverting text.",
                        ));
                    }
                    let label = decision_label(&action);
                    disposition(&mut r, &remark, &actor, action);
                    label
                } else {
                    r.dispositions.retain(|d| d.remark != remark);
                    "remark undecided".into()
                };
                let label = format!(
                    "Reverted “{}” to “{}”; {outcome}",
                    short(applied),
                    short(original)
                );
                install(&mut r, reverse, after, &mut blobs)?;
                focus = json!({"remark":remark});
                label
            }
            #[cfg(feature = "mutate")]
            Operation::Edit {
                document,
                target,
                text,
            } => {
                let sub = subject(&r, &document)?;
                let b = s.store.original(&sub.original).map_err(error)?;
                let draft = Draft::text(&document, &b)?;
                focus = json!({"doc":document,"target":target});
                let change = Replacement {
                    target: draft.anchor(&target, sub)?.target,
                    replacement: draft.replacement(&target, &text)?,
                };
                let id = next_id("edit", r.edits.iter().map(|e| e.id.as_str()));
                let (edit, after) =
                    mutate::edit(sub, &b, &actor, &id, vec![change]).map_err(error)?;
                install(&mut r, edit, after, &mut blobs)?;
                format!("Edited “{}”", short(&draft.source[draft.range(&target)?]))
            }
            Operation::Decide {
                select,
                decision,
                replaces,
            } => {
                let ids = match select {
                    Selector::Ids(ids) => ids,
                    Selector::Origin(origin) => r
                        .remarks
                        .iter()
                        .filter(|v| v.origin == origin)
                        .map(|v| v.id.clone())
                        .collect(),
                    Selector::Section { document, section } => {
                        let sub = subject(&r, &document)?;
                        let b = s.store.original(&sub.original).map_err(error)?;
                        let d = Draft::text(&document, &b)?;
                        let originals = Originals::load(&r, &s.store)?;
                        let mut placement = originals.placement(&r, &s.criteria)?;
                        let mut ids = Vec::new();
                        for v in r.remarks.iter().filter(|v| {
                            v.anchor.document == document && v.unmatched_reason.is_none()
                        }) {
                            if turn_context(v, &originals, &r)?.is_some() || is_endorsement(v, &r) {
                                continue;
                            }
                            if placement
                                .position(&v.anchor, sub, &d)?
                                .is_some_and(|p| p.section.as_ref() == Some(&section))
                            {
                                ids.push(v.id.clone());
                            }
                        }
                        ids
                    }
                };
                if ids.is_empty() {
                    return Err(StudioError::invalid(
                        "selection_empty",
                        "No remarks are selected. Select one or more first.",
                    ));
                }
                let mut seen = BTreeSet::new();
                let bad: Vec<_> = ids
                    .iter()
                    .filter(|id| {
                        !seen.insert(id.as_str()) || !r.remarks.iter().any(|v| &v.id == *id)
                    })
                    .collect();
                if !bad.is_empty() {
                    return Err(StudioError::invalid(
                        "review_selection",
                        "The selected remarks changed. Reload and select them again.",
                    ));
                }
                if r.dispositions
                    .iter()
                    .any(|d| ids.contains(&d.remark) && matches!(d.action, Action::Apply { .. }))
                {
                    let objects = Originals::load(&r, &s.store)?;
                    let mut place = objects.placement(&r, &s.criteria)?;
                    for d in r.dispositions.iter().filter(|d| ids.contains(&d.remark)) {
                        let sub = subject(
                            &r,
                            &r.remarks
                                .iter()
                                .find(|v| v.id == d.remark)
                                .unwrap()
                                .anchor
                                .document,
                        )?;
                        if place.applied(&r, sub, &d.action).is_some_and(|p| p.0) {
                            return Err(StudioError::invalid(
                                "already_applied",
                                "Revert the applied change before deciding this remark again.",
                            ));
                        }
                    }
                }
                let mut named = replaces;
                if r.dispositions
                    .iter()
                    .filter(|d| ids.contains(&d.remark))
                    .any(|d| named.remove(&d.remark).as_ref() != Some(d))
                    || !named.is_empty()
                {
                    return Err(StudioError::invalid(
                        "decision_replaced",
                        "Review the existing decisions before replacing them.",
                    ));
                }
                let prior = r
                    .dispositions
                    .iter()
                    .filter(|d| ids.contains(&d.remark))
                    .map(|d| {
                        let by = &r.actors.iter().find(|a| a.id == d.actor).unwrap().user;
                        let via = if let Some(host) = &s.sink {
                            host.claimed_via(&r, d)?
                        } else {
                            None
                        };
                        Ok(match (&d.action, via) {
                            (Action::Reject { reason }, Some(route)) => {
                                format!("the claim by {by} through {route} (“{reason}”)")
                            }
                            (_, Some(route)) => format!("the claim by {by} through {route}"),
                            (Action::Reject { reason }, None) => {
                                format!("the rejection by {by} (“{reason}”)")
                            }
                            _ => format!("{} by {by}", decision_label(&d.action)),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let what = match &decision {
                    Decision::Accept => "Accepted",
                    Decision::Reject { .. } => "Rejected",
                    Decision::Defer { .. } => "Deferred",
                    Decision::Resolve { .. } => "Resolved",
                    #[cfg(feature = "mutate")]
                    Decision::Apply { .. } => "Applied",
                };
                #[cfg(feature = "mutate")]
                if let Decision::Apply { proposals } = &decision {
                    batch_apply(&s, &mut r, &ids, proposals, &mut blobs)?;
                }
                for id in &ids {
                    let action = match &decision {
                        Decision::Accept => Action::Accept,
                        Decision::Defer { reason, to } => Action::Defer {
                            reason: reason.clone(),
                            to: to.clone(),
                        },
                        Decision::Reject { reason } => Action::Reject {
                            reason: reason.clone(),
                        },
                        Decision::Resolve { reason, support } => Action::Resolve {
                            reason: reason.clone(),
                            support: support.clone(),
                        },
                        #[cfg(feature = "mutate")]
                        Decision::Apply { .. } => continue,
                    };
                    disposition(&mut r, id, &actor, action);
                }
                focus = json!({"remark":ids.first(),"remarks":ids});
                let mut label = if ids.len() == 1 {
                    format!(
                        "{what}: {}",
                        short(&r.remarks.iter().find(|v| v.id == ids[0]).unwrap().text)
                    )
                } else {
                    format!("{what} {} remarks", ids.len())
                };
                #[cfg(feature = "mutate")]
                if ids.len() == 1
                    && let Decision::Apply { proposals } = &decision
                    && let Some(p) = r
                        .proposals
                        .iter()
                        .find(|p| Some(&p.id) == proposals.get(&ids[0]))
                    && let Suggestion::Replacement(text) | Suggestion::Insertion(text) =
                        &p.suggestion
                {
                    label = format!("Applied “{}”", short(text));
                }
                if ids.len() == 1
                    && let Decision::Resolve { reason, .. } = &decision
                    && let Some(n) = r
                        .remarks
                        .iter()
                        .find(|n| n.id == ids[0] && is_endorsement(n, &r))
                {
                    label = format!(
                        "Resolved your finding on {}: “{}”",
                        n.anchor.document,
                        short(reason)
                    );
                } else if let Some(d) = r.dispositions.iter().find(|d| d.remark == ids[0])
                    && matches!(
                        d.action,
                        Action::Reject { .. } | Action::Defer { .. } | Action::Resolve { .. }
                    )
                {
                    label += &format!(" · {}", decision_label(&d.action));
                }
                if !prior.is_empty() {
                    label += &format!(" instead of {}", prior.join("; "));
                }
                label
            }
            #[cfg(feature = "acp")]
            Operation::Settings { settings } => {
                self.agents.validate(&settings)?;
                if settings.enable_mcp && self.agents.servers.is_empty() {
                    return Err(invalid("No trusted MCP servers are available."));
                }
                let tx = s.store.db.transaction().map_err(error)?;
                tx.execute(
                    "INSERT OR REPLACE INTO settings VALUES(?,?)",
                    [
                        self.agents.scope(),
                        serde_json::to_string(&settings).map_err(error)?,
                    ],
                )
                .map_err(error)?;
                tx.execute(
                    "INSERT INTO events(label) VALUES('Updated agent settings')",
                    [],
                )
                .map_err(error)?;
                tx.commit().map_err(error)?;
                return self.view(&s, active);
            }
            #[cfg(feature = "acp")]
            Operation::Ask {
                remark,
                document,
                target,
                task,
                request,
                selection,
            } => {
                if task == acp::Task::Propose && s.active_argument(&r)?.is_some() {
                    return Err(invalid(
                        "Use Ask agent in Argument to propose checked changes.",
                    ));
                }
                if request.len() > 16384 {
                    return Err(StudioError::invalid(
                        "request_size",
                        "The request is too long. Shorten it to 16 KiB or less.",
                    ));
                }
                let sub = subject(&r, &document)?.clone();
                let b = s.store.original(&sub.original).map_err(error)?;
                let draft = Draft::text(&document, &b)?;
                let anchor = draft.anchor(&target, &sub)?;
                let range = draft.range(&target)?;
                let notes = if target == "document" && remark.is_none() {
                    json!([])
                } else {
                    ask_notes(&s, &r, &sub, &draft, remark.as_deref(), &range)?
                };
                let settings = self.settings(&s)?;
                let selection =
                    selection
                        .or_else(|| settings.defaults.clone())
                        .ok_or_else(|| {
                            StudioError::invalid(
                                "agent_selection",
                                "Choose a model and effort in Agent settings first.",
                            )
                        })?;
                let _turn = self.agent_turn.try_lock().map_err(|_| {
                    StudioError::invalid(
                        "agent_busy",
                        "An agent is working. Wait or cancel its request.",
                    )
                })?;
                self.cancelled
                    .store(false, std::sync::atomic::Ordering::Release);
                drop(s);
                let mut answer = acp::ask_cancellable(
                    &self.agents,
                    &settings,
                    &selection,
                    task,
                    &draft.source[range.clone()],
                    &notes,
                    &request,
                    &self.cancelled,
                    self.agent_timeout,
                )?;
                let book = if task == acp::Task::Diagram {
                    let (takeaway, book) = diagram::extract(&answer.text)?;
                    answer_diagram = Some(diagram::render(&book)?);
                    answer.text = takeaway;
                    Some(book)
                } else {
                    None
                };
                s = self.lock()?;
                if s.expect(req.revision).is_err() {
                    r = s.review()?;
                    if subject(&r, &document)? != &sub
                        || remark.as_ref().is_some_and(|id| {
                            !r.remarks
                                .iter()
                                .any(|v| v.id == *id && current_remark(v, &sub))
                        })
                    {
                        return Err(conflict(
                            "The passage changed while the agent worked. Select its current version and ask again.",
                        ));
                    }
                }
                // An origin inventory binds the selected source *and* what this turn was asked about.
                let proposal = Proposal {
                    id: next_id("proposal", r.proposals.iter().map(|p| p.id.as_str())),
                    origin: next_id("turn", r.origins.iter().map(|o| o.id.as_str())),
                    target: anchor.clone(),
                    expected_sha256: critx_wire::sha256_hex(&b[range.clone()]),
                    suggestion: Suggestion::Replacement(answer.text.clone()),
                };
                let why = if task == acp::Task::Propose {
                    check_proposal(
                        &draft,
                        &sub,
                        &proposal,
                        remark
                            .as_ref()
                            .and_then(|id| r.remarks.iter().find(|v| v.id == *id)),
                    )
                    .err()
                    .map(|e| e.message)
                } else {
                    None
                };
                let mut turn = json!({"task":task,"remark":remark,"anchor":anchor,"request":request,
                    "text":draft.source[range],"remarks":notes,"reason":why});
                if let Some(model) = book {
                    turn["book"] = model;
                }
                if settings.enable_mcp {
                    turn["tools"] = json!(answer.tools);
                }
                let context = critx_wire::canonical_json_bytes(&turn).map_err(error)?;
                let context_binding = Bytes::of(
                    Key::parse(&format!("turns/{}.json", critx_wire::sha256_hex(&context)))
                        .map_err(error)?,
                    &context,
                );
                let source =
                    inventory(&[sub.original.clone(), context_binding.clone()], &mut blobs)?;
                if !r.evidence.iter().any(|e| e.key() == &context_binding.key) {
                    r.evidence.push(Evidence::Raw(context_binding.clone()));
                }
                let evidence = vec![context_binding.key.clone()];
                blobs.push((context_binding, context));
                let agent_id = r
                    .actors
                    .iter()
                    .find(|a| a.kind == ActorKind::Agent && a.user == answer.attribution)
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| {
                        let id = next_id("agent", r.actors.iter().map(|a| a.id.as_str()));
                        r.actors.push(Actor {
                            id: id.clone(),
                            kind: ActorKind::Agent,
                            user: answer.attribution,
                            role: None,
                            organization: None,
                        });
                        id
                    });
                let origin = next_id("turn", r.origins.iter().map(|o| o.id.as_str()));
                r.origins.push(Origin {
                    id: origin.clone(),
                    actor: agent_id,
                    run_id: origin.clone(),
                    source,
                    session: None,
                    agent: Some(AgentRun {
                        harness: selection.harness,
                        model: selection.model,
                        effort: selection.effort,
                        run: None,
                        route_receipt: None,
                    }),
                });
                let id = next_id("note", r.remarks.iter().map(|v| v.id.as_str()));
                if task == acp::Task::Propose && why.is_none() {
                    r.proposals.push(proposal);
                }
                focus = json!({"doc":document,"target":target,"remark":remark,"answer":id});
                let kind = match task {
                    acp::Task::Explain => "explanation",
                    acp::Task::Diagram => "diagram",
                    acp::Task::Summarise => "summary",
                    acp::Task::Questions => "questions",
                    acp::Task::Propose if why.is_some() => "note",
                    acp::Task::Propose => "proposal",
                };
                r.remarks.push(Remark {
                    cites: None,
                    id: id.clone(),
                    kind: kind.into(),
                    origin,
                    severity: Severity::Info,
                    text: answer.text,
                    anchor,
                    unit: None,
                    criterion: None,
                    unmatched_reason: None,
                    evidence,
                });
                if target == "document" {
                    format!("Agent {kind} for the whole document")
                } else {
                    format!(
                        "Agent {kind} for “{}”",
                        short(&draft.source[draft.range(&target)?])
                    )
                }
            }
        };
        let objects = blobs
            .iter()
            .map(|(b, data)| (b, data.as_slice()))
            .collect::<Vec<_>>();
        s.store
            .record_at(&r, &label, &objects, Some(&focus.to_string()))
            .map_err(|e|match e {store::StoreError::Review(_)=>StudioError::invalid("decision_data","This change could not be recorded. Check the text, reason and any supporting decision, then try again."),_=>StudioError::invalid("session_write","The session could not record this change. Check free space and reopen the session before trying again.")})?;
        #[cfg(feature = "mutate")]
        {
            s.preview = None;
        }
        if let Some(prior) = prior_decisions {
            let mut decisions = Vec::new();
            for d in &r.dispositions {
                if d.actor != s.actor.id
                    || (prior.contains(d)
                        && !focus["remarks"]
                            .as_array()
                            .is_some_and(|ids| ids.iter().any(|id| id == &d.remark)))
                {
                    continue;
                }
                decisions.push(d);
                s.performed.insert(critx_wire::sha256_hex(
                    &critx_wire::canonical_json_bytes(d).map_err(error)?,
                ));
            }
            let acts = sink::acts(&r, &s.actor)?;
            let act = acts
                .iter()
                .find(|a| performed.is_some() && a.digest().ok() == performed);
            if act.is_some() || !decisions.is_empty() {
                s.sink
                    .as_ref()
                    .unwrap()
                    .pending(&r, &s.actor, act, &decisions)?;
            }
        }
        if let Some(row) = performed {
            s.performed.insert(row);
        }
        let mut view = self.view(&s, active)?;
        if !focus["answer"].is_null() {
            view["answer"] = focus["answer"].clone();
            #[cfg(feature = "acp")]
            if let Some(fragment) = answer_diagram {
                view["diagram"] = Value::String(fragment);
            }
        }
        Ok(view)
    }
}
#[cfg(feature = "mutate")]
fn install(
    r: &mut Review,
    edit: Edit,
    after: Vec<u8>,
    blobs: &mut Vec<(Bytes, Vec<u8>)>,
) -> Result<()> {
    Draft::text(&edit.document, &after)?;
    r.subjects
        .iter_mut()
        .find(|s| s.path == edit.document)
        .ok_or_else(|| {
            StudioError::invalid(
                "subject_missing",
                "This document cannot be edited. Choose a current draft.",
            )
        })?
        .original = edit.after.clone();
    blobs.push((edit.after.clone(), after));
    r.edits.push(edit);
    Ok(())
}
#[cfg(feature = "mutate")]
fn batch_apply(
    s: &Session,
    r: &mut Review,
    ids: &[String],
    proposals: &BTreeMap<String, String>,
    blobs: &mut Vec<(Bytes, Vec<u8>)>,
) -> Result<()> {
    let mut groups: BTreeMap<Key, Vec<(&str, &str, Replacement)>> = BTreeMap::new();
    let mut bad = Vec::new();
    let originals = Originals::load(r, &s.store)?;
    for id in ids {
        let v = r.remarks.iter().find(|v| v.id == *id).ok_or_else(|| {
            StudioError::invalid(
                "remark_missing",
                "The remark no longer exists. Reload and select it again.",
            )
        })?;
        let sub = subject(r, &v.anchor.document)?;
        let b = s.store.original(&sub.original).map_err(error)?;
        let mut p = None;
        if let Some(name) = proposals.get(id)
            && let Some(candidate) = r.proposals.iter().find(|p| p.id == *name)
        {
            for note in r.remarks.iter().filter(|n| {
                n.origin == candidate.origin
                    && n.anchor == candidate.target
                    && n.unmatched_reason.is_none()
            }) {
                if note.id == *id
                    || turn_context(note, &originals, r)?.is_some_and(|t| t["remark"] == *id)
                {
                    p = Some(candidate);
                    break;
                }
            }
        }
        if let Some(p) = p {
            let draft = Draft::text(&sub.path, &b)?;
            let change = check_proposal(&draft, sub, p, Some(v))?;
            groups
                .entry(sub.path.clone())
                .or_default()
                .push((id, proposals[id].as_str(), change));
            continue;
        }
        bad.push(id.clone());
    }
    for (path, rows) in groups {
        let sub = subject(r, &path)?;
        let b = s.store.original(&sub.original).map_err(error)?;
        let id = next_id("edit", r.edits.iter().map(|e| e.id.as_str()));
        let changes = rows.iter().map(|v| v.2.clone()).collect();
        if let Ok((edit, data)) = mutate::edit(sub, &b, &s.actor.id, &id, changes) {
            install(r, edit, data, blobs)?;
            for (remark, p, _) in rows {
                disposition(
                    r,
                    remark,
                    &s.actor.id,
                    Action::Apply {
                        proposal: p.into(),
                        edit: id.clone(),
                    },
                );
            }
        } else {
            bad.extend(rows.iter().map(|v| v.0.to_owned()));
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(StudioError::invalid(
            "proposal_conflict",
            "These proposals overlap or no longer match the selection. Select one current change at a time.",
        ))
    }
}

pub(super) fn short(text: &str) -> String {
    text.trim()
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(70)
        .collect()
}
fn inventory(subjects: &[Bytes], blobs: &mut Vec<(Bytes, Vec<u8>)>) -> Result<RecordRef> {
    let data = critx_wire::inventory_bytes(subjects, &Limits::default()).map_err(error)?;
    let digest = critx_wire::sha256_hex(&data);
    let key = Key::parse(&format!("manifests/{digest}.json")).map_err(error)?;
    let binding = Bytes::of(key.clone(), &data);
    let byte_len = binding.byte_len;
    blobs.push((binding, data));
    Ok(RecordRef {
        key,
        sha256: digest,
        format: critx_wire::INVENTORY_FORMAT.into(),
        byte_len,
    })
}
pub(super) fn check_proposal(
    d: &Draft<'_>,
    sub: &Subject,
    p: &Proposal,
    owner: Option<&Remark>,
) -> Result<Replacement> {
    let bad = |msg| StudioError::invalid("proposal_conflict", msg);
    if p.target.revision != sub.original || p.target.document != sub.path {
        return Err(bad(
            "Proposed on an earlier version. Ask again or edit with this text.",
        ));
    }
    let Location::Exact(span) = locate(&p.target, d.source.as_bytes()) else {
        return Err(bad(
            "The target is no longer unique. Select the text and ask again.",
        ));
    };
    if let Some(v) = owner
        && (v.unmatched_reason.is_some()
            || v.anchor.revision != sub.original
            || !matches!(locate(&v.anchor,d.source.as_bytes()),Location::Exact(r) if (span.start<r.end && r.start<span.end)||(span.is_empty() && (r.start..=r.end).contains(&span.start))))
    {
        return Err(bad(
            "This answer does not replace the current passage for this remark. Select the passage to edit it directly.",
        ));
    }
    let text = match &p.suggestion {
        Suggestion::Replacement(s) => s,
        Suggestion::Insertion(s) if span.is_empty() => s,
        _ => {
            return Err(bad(
                "This answer is not replacement text. Decide the remark instead.",
            ));
        }
    };
    if p.expected_sha256 != critx_wire::sha256_hex(&d.source.as_bytes()[span.clone()])
        || d.source.get(span.clone()) == Some(text.as_str())
    {
        return Err(bad(
            "The proposed text would not change the expected target. Ask for another refinement.",
        ));
    }
    if let Target::Element { id, .. } = &p.target.target {
        if d.range(id)? != span || d.replacement(id, text).as_ref().ok() != Some(text) {
            return Err(bad(if text.contains('\n') {
                "This answer has several lines and cannot replace this element. Ask for one line."
            } else {
                "This answer changes the element structure. Edit the text or ask again."
            }));
        }
    }
    Ok(Replacement {
        target: p.target.target.clone(),
        replacement: text.clone(),
    })
}
