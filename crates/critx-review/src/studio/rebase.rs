use super::*;

/// Allocate from both namespaces before updating any references, including forward links.
fn rekey(base: &Review, local: &mut Review, published: &Review) {
    // Updating a reference can distinguish two previously identical rows. Each pass
    // that continues removes at least one ID collision without introducing another.
    while rekey_pass(base, local, published) {}
}

fn rekey_pass(base: &Review, local: &mut Review, published: &Review) -> bool {
    macro_rules! collisions {
        ($rows:ident, $($prefix:literal)|+) => {{
            let mut used: std::collections::BTreeSet<String> = published.$rows.iter()
                .chain(&local.$rows).map(|v| v.id.clone()).collect();
            let mut map = BTreeMap::new();
            for row in &mut local.$rows {
                let Some((prefix, ordinal)) = row.id.rsplit_once('-') else { continue };
                if matches!(prefix, $($prefix)|+) && ordinal.parse::<u64>().is_ok()
                    && !base.$rows.iter().any(|v| v.id == row.id)
                    && published.$rows.iter().any(|v| v.id == row.id && v != row) {
                    let id = actions::next_id(prefix, used.iter().map(String::as_str));
                    used.insert(id.clone());
                    map.insert(std::mem::replace(&mut row.id, id.clone()), id);
                }
            }
            map
        }};
    }
    fn fix(id: &mut String, map: &BTreeMap<String, String>) {
        if let Some(new) = map.get(id) {
            id.clone_from(new);
        }
    }
    let actors = collisions!(actors, "agent");
    let origins = collisions!(origins, "reviewer" | "waiver" | "turn");
    let findings = collisions!(remarks, "finding" | "note");
    let decisions = collisions!(dispositions, "decision");
    let comments = collisions!(comments, "comment");
    let proposals = collisions!(proposals, "proposal");
    let edits = collisions!(edits, "edit");
    if [
        &actors, &origins, &findings, &decisions, &comments, &proposals, &edits,
    ]
    .iter()
    .all(|map| map.is_empty())
    {
        return false;
    }
    for o in &mut local.origins {
        fix(&mut o.actor, &actors);
    }
    for o in &mut local.observations {
        fix(&mut o.actor, &actors);
    }
    for w in &mut local.waivers {
        fix(&mut w.actor, &actors);
    }
    for e in &mut local.edits {
        fix(&mut e.actor, &actors);
    }
    for n in &mut local.remarks {
        fix(&mut n.origin, &origins);
        for id in n.cites.iter_mut().flatten() {
            fix(id, &findings);
        }
    }
    for j in &mut local.judgements {
        fix(&mut j.origin, &origins);
        for id in &mut j.remarks {
            fix(id, &findings);
        }
    }
    for c in &mut local.comments {
        fix(&mut c.actor, &actors);
        if let Some(id) = &mut c.parent {
            fix(id, &comments);
        }
        if let CommentTarget::Remark(id) = &mut c.target {
            fix(id, &findings);
        }
    }
    for p in &mut local.proposals {
        fix(&mut p.origin, &origins);
    }
    for d in &mut local.dispositions {
        fix(&mut d.actor, &actors);
        fix(&mut d.remark, &findings);
        match &mut d.action {
            Action::Apply { proposal, edit } => {
                fix(proposal, &proposals);
                fix(edit, &edits);
            }
            Action::Resolve {
                support: Resolution::Edit(id),
                ..
            } => fix(id, &edits),
            Action::Resolve {
                support: Resolution::Disposition(id),
                ..
            } => fix(id, &decisions),
            _ => {}
        }
    }
    true
}

/// Replay the working delta, not the cached document, onto the authenticated publication.
fn merge(base: &Review, local: &Review, published: &Review, action: &str) -> Result<Review> {
    let mut out = published.clone();
    let file = format!("review/{}-r{}.json", published.id, published.revision);
    macro_rules! replay {
        ($rows:ident, $key:ident) => {{
            for row in &local.$rows {
                let old = base.$rows.iter().find(|v| v.$key == row.$key);
                if old == Some(row) { continue; }
                if let Some(other) = out.$rows.iter_mut().find(|v| v.$key == row.$key) {
                    if other == row { continue; }
                    if Some(&*other) != old {
                        return Err(conflict(format!("{file}: your unsaved {} act on {} ({action}) conflicts with a published row. Undo it, save, then redo it on the publication.", stringify!($rows), row.$key)));
                    }
                    *other = row.clone();
                } else { out.$rows.push(row.clone()); }
            }
        }};
    }
    replay!(actors, id);
    replay!(origins, id);
    replay!(remarks, id);
    replay!(subjects, path);
    replay!(units, id);
    replay!(proposals, id);
    replay!(edits, id);
    replay!(waivers, unit);
    for decision in &local.dispositions {
        let old = base
            .dispositions
            .iter()
            .find(|d| d.remark == decision.remark);
        if old != Some(decision)
            && let Some(other) = published
                .dispositions
                .iter()
                .find(|d| d.remark == decision.remark)
            && old != Some(other)
            && other != decision
        {
            return Err(conflict(format!(
                "{file}: your unsaved decision on {} ({action}) conflicts with published decision {}. Undo it, save, then decide again.",
                decision.remark, other.id
            )));
        }
    }
    replay!(dispositions, remark);
    replay!(comments, id);
    macro_rules! append_delta {
        ($rows:ident) => {{
            let common = base
                .$rows
                .iter()
                .zip(&local.$rows)
                .take_while(|(a, b)| a == b)
                .count();
            for row in &local.$rows[common..] {
                if !out.$rows.contains(row) {
                    out.$rows.push(row.clone());
                }
            }
        }};
    }
    append_delta!(judgements);
    append_delta!(observations);
    for e in &local.evidence {
        if !out.evidence.contains(e) {
            out.evidence.push(e.clone());
        }
    }
    out.revision = published
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("No next revision"))?;
    Ok(out)
}

use rusqlite::{OptionalExtension, params};

pub(super) fn publishing(store: &Store) -> Result<Option<String>> {
    store
        .db
        .query_row(
            "SELECT body FROM settings WHERE scope='publishing'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)
}

fn retain_sources(tx: &rusqlite::Transaction<'_>, step: Option<i64>) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO settings
        SELECT 'floor-source:'||document,expected FROM studio_sources
        WHERE step<=COALESCE(?,(SELECT step FROM review_cursor)) GROUP BY document
        HAVING step=MAX(step)",
        [step],
    )
    .map_err(error)?;
    Ok(())
}

pub(super) fn acknowledge(store: &mut Store, snap: &Snapshot) -> Result<()> {
    let r = snap.review();
    let tx = store.db.transaction().map_err(error)?;
    let label = format!("Saved revision {}", r.revision);
    tx.execute(
        "INSERT OR IGNORE INTO review_saves VALUES(?,?,?,?)",
        params![r.work_id, r.id, r.revision, snap.bytes()],
    )
    .map_err(error)?;
    retain_sources(&tx, None)?;
    tx.execute_batch("DELETE FROM review_history; DELETE FROM history_labels; UPDATE review_cursor SET step=1; DELETE FROM settings WHERE scope IN ('publishing','publishing-step','publishing-history','recovered-save');").map_err(error)?;
    tx.execute(
        "INSERT OR REPLACE INTO settings VALUES('publication-floor','1')",
        [],
    )
    .map_err(error)?;
    tx.execute("INSERT INTO review_history VALUES(1,?)", [snap.bytes()])
        .map_err(error)?;
    tx.execute("INSERT INTO history_labels VALUES(1,?)", [&label])
        .map_err(error)?;
    tx.execute("INSERT INTO events(label) VALUES(?)", [label])
        .map_err(error)?;
    tx.commit().map_err(error)
}

// Cached steps contain the stated rows; the publication also contains the save's
// derivations. Match everything except that field before taking its published value.
pub(super) fn align_derived(local: &mut Review, publication: &Review, person: &str) {
    for o in &mut local.origins {
        if let Some(p) = publication
            .origins
            .iter()
            .find(|p| p.id == o.id && p.session != o.session)
        {
            let stated = std::mem::replace(&mut o.session, p.session);
            if o != p {
                o.session = stated;
            }
        }
    }
    for row in local.remarks.iter_mut().filter(|r| r.cites.is_some()) {
        if let Some(p) = publication
            .remarks
            .iter()
            .find(|p| p.id == row.id && p.severity != row.severity)
            && local.origins.iter().any(|o| {
                o.id == row.origin
                    && o.actor == person
                    && o.session.is_some()
                    && publication.origins.contains(o)
            })
        {
            let stated = std::mem::replace(&mut row.severity, p.severity);
            if row != p {
                row.severity = stated;
            }
        }
    }
}

/// Store a new floor and its undoable/redoable successors together. The public
/// event log stays intact; the cursor can no longer reach an older publication.
pub(super) fn rebase(
    store: &mut Store,
    root: &std::path::Path,
    published: &Review,
    person: &str,
    host: &dyn SaveSink,
) -> Result<()> {
    let cached = store.latest_save().map_err(error)?.unwrap_or(0);
    let migrated: bool = store
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE scope='publication-floor')",
            [],
            |r| r.get(0),
        )
        .map_err(error)?;
    if cached > published.revision || (cached == published.revision && migrated) {
        return Ok(());
    }
    let local = store
        .current(&Limits::default())
        .map_err(error)?
        .ok_or_else(|| invalid("No working review"))?;
    if local.scope.plan != published.scope.plan {
        return Ok(());
    }
    let bytes = match store
        .saved(&local.work_id, &local.id, cached)
        .map_err(error)?
    {
        Some(bytes) => bytes,
        None => store
            .db
            .query_row("SELECT body FROM review_history WHERE step=1", [], |r| {
                r.get(0)
            })
            .map_err(error)?,
    };
    let mut base = decode(&bytes, &Limits::default()).map_err(error)?;
    let body = canonical_bytes(published).map_err(error)?;
    let label = format!("Continued from published revision {}", published.revision);
    let cursor: i64 = store
        .db
        .query_row("SELECT step FROM review_cursor", [], |r| r.get(0))
        .map_err(error)?;
    let mut recovered = None;
    let mut interrupted = None;
    if let Some(digest) = publishing(store)? {
        if cached < published.revision {
            let next = if cached + 1 == published.revision {
                Some(published.clone())
            } else {
                host.publication(&local, cached + 1)?
            };
            if let Some(next) = next {
                let saved = canonical_bytes(&next).map_err(error)?;
                if critx_wire::sha256_hex(&saved).as_str() == digest {
                    recovered = Some(saved);
                    base = next;
                }
            }
        }
    }
    let floor = if recovered.is_some() {
        let (step, history, expected): (i64, Option<Vec<u8>>, Option<String>) = store.db.query_row(
            "SELECT CAST(p.body AS INTEGER), h.body, (SELECT body FROM settings WHERE scope='publishing-history')
             FROM settings p LEFT JOIN review_history h ON h.step=CAST(p.body AS INTEGER) WHERE p.scope='publishing-step'",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(error)?;
        if history
            .is_some_and(|b| expected.is_none_or(|d| critx_wire::sha256_hex(&b).as_str() == d))
        {
            step
        } else {
            // Undo followed by a new act forked the history before the interrupted export.
            interrupted = Some(base);
            base = decode(&bytes, &Limits::default()).map_err(error)?;
            1
        }
    } else if !migrated && cached != 0 {
        // Older caches kept both saves and continuations in the undo chain.
        store.db.query_row("SELECT COALESCE((SELECT MAX(step) FROM review_history WHERE body=?1),(SELECT MAX(step)-1 FROM history_labels WHERE label LIKE ?2),1)",params![bytes,format!("Continued from published revision {cached} with%")],|r| r.get::<_,i64>(0)).map_err(error)?.min(cursor)
    } else {
        1
    };
    align_derived(&mut base, published, person);
    let originals = store::saved_originals(root, published).map_err(error)?;
    let tx = store.db.transaction().map_err(error)?;
    retain_sources(&tx, Some(floor))?;
    // Stage old steps on the connection, not an unbounded Vec of decoded session bytes.
    tx.execute_batch("CREATE TEMP TABLE replay_steps AS SELECT step,body,label FROM review_history JOIN history_labels USING(step); DELETE FROM review_history; DELETE FROM history_labels;").map_err(error)?;
    tx.execute("INSERT INTO review_history VALUES(1,?)", [&body])
        .map_err(error)?;
    tx.execute("INSERT INTO history_labels VALUES(1,?)", [&label])
        .map_err(error)?;
    let mut selected = 1;
    let mut query = tx
        .prepare("SELECT step,body,label FROM replay_steps WHERE step>? ORDER BY step")
        .map_err(error)?;
    for row in query
        .query_map([floor], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(error)?
    {
        let (step, bytes, action) = row.map_err(error)?;
        let local = decode(&bytes, &Limits::default()).map_err(error)?;
        let mut rewritten = local.clone();
        if let Some(reference) = &interrupted {
            align_derived(&mut rewritten, reference, person);
        }
        align_derived(&mut rewritten, published, person);
        rekey(&base, &mut rewritten, published);
        let candidate = merge(&base, &rewritten, published, &action)
            .and_then(|r| canonical_bytes(&r).map_err(error));
        let bytes = match candidate {
            Ok(bytes) => bytes,
            Err(_) if step > cursor => break, // An undone act no longer applies to the new base.
            Err(e) if e.code == "review_revision" => return Err(e),
            Err(e) => {
                return Err(conflict(format!(
                    "review/{}-r{}.json: {action}: {} Undo this act before saving.",
                    published.id, published.revision, e.message
                )));
            }
        };
        if rewritten != local {
            host.rekeyed(&local, &rewritten)?;
        }
        let index = step - floor + 1;
        tx.execute(
            "INSERT INTO review_history VALUES(?,?)",
            params![index, bytes],
        )
        .map_err(error)?;
        tx.execute(
            "INSERT INTO history_labels VALUES(?,?)",
            params![index, action],
        )
        .map_err(error)?;
        if step <= cursor {
            selected = index;
        }
    }
    drop(query);
    tx.execute_batch("DROP TABLE replay_steps").map_err(error)?;
    for bytes in originals.values() {
        tx.execute(
            "INSERT OR IGNORE INTO objects VALUES(?,?)",
            params![critx_wire::sha256_hex(bytes).as_str(), bytes],
        )
        .map_err(error)?;
    }
    tx.execute("UPDATE review_cursor SET step=?", [selected])
        .map_err(error)?;
    if let Some(saved) = recovered {
        tx.execute(
            "INSERT OR IGNORE INTO review_saves VALUES(?,?,?,?)",
            params![published.work_id, published.id, cached + 1, saved],
        )
        .map_err(error)?;
        tx.execute(
            "INSERT OR REPLACE INTO settings VALUES('recovered-save',?)",
            [cached + 1],
        )
        .map_err(error)?;
    }
    tx.execute(
        "DELETE FROM settings WHERE scope IN ('publishing','publishing-step','publishing-history')",
        [],
    )
    .map_err(error)?;
    tx.execute(
        "INSERT OR IGNORE INTO review_saves VALUES(?,?,?,?)",
        params![published.work_id, published.id, published.revision, body],
    )
    .map_err(error)?;
    tx.execute(
        "INSERT OR REPLACE INTO settings VALUES('publication-floor','1')",
        [],
    )
    .map_err(error)?;
    tx.execute("INSERT INTO events(label) VALUES(?)", [label])
        .map_err(error)?;
    tx.commit().map_err(error)
}
