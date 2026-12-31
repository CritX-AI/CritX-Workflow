use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::{collections::BTreeSet, path::Path};

type People = BTreeMap<String, String>;

// Legacy sessions have no owner. Inspect the redo tail too: opening it gives access to Redo.
fn legacy_people(db: &Connection) -> Result<People> {
    let saved: Option<Vec<u8>> = db
        .query_row(
            "SELECT body FROM review_saves ORDER BY revision DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)?;
    let floor: i64 = db.query_row("SELECT COALESCE((SELECT MAX(step) FROM review_history WHERE body=?1), (SELECT MAX(step)-1 FROM history_labels WHERE label LIKE 'Continued from published revision % with%'), 1)", [&saved], |r| r.get(0)).map_err(error)?;
    let mut previous = saved
        .map(|b| decode(&b, &Limits::default()))
        .transpose()
        .map_err(error)?;
    let mut people = People::new();
    let mut query = db
        .prepare("SELECT step,body FROM review_history WHERE step>=? ORDER BY step")
        .map_err(error)?;
    let mut rows = query.query([floor]).map_err(error)?;
    while let Some(row) = rows.next().map_err(error)? {
        let step: i64 = row.get(0).map_err(error)?;
        let body: Vec<u8> = row.get(1).map_err(error)?;
        let r = decode(&body, &Limits::default()).map_err(error)?;
        if step > floor
            && let Some(old) = &previous
        {
            let mut actors = BTreeSet::new();
            macro_rules! changed {
                ($field:ident,$key:ident) => {
                    for x in &r.$field {
                        if !old.$field.contains(x) {
                            actors.insert(x.$key.as_str());
                        }
                    }
                };
            }
            changed!(actors, id);
            changed!(origins, actor);
            changed!(edits, actor);
            changed!(waivers, actor);
            changed!(observations, actor);
            changed!(comments, actor);
            changed!(dispositions, actor);
            for origin in r
                .remarks
                .iter()
                .filter(|x| !old.remarks.contains(x))
                .map(|x| &x.origin)
                .chain(
                    r.proposals
                        .iter()
                        .filter(|x| !old.proposals.contains(x))
                        .map(|x| &x.origin),
                )
                .chain(
                    r.judgements
                        .iter()
                        .filter(|x| !old.judgements.contains(x))
                        .map(|x| &x.origin),
                )
            {
                if let Some(o) = r.origins.iter().find(|o| &o.id == origin) {
                    actors.insert(&o.actor);
                }
            }
            // An unattributed import (including a subject-only change) cannot establish ownership.
            if actors.is_empty() || r.evidence != old.evidence {
                people.insert(String::new(), "another identity".into());
            }
            for id in actors {
                if let Some(a) = r.actors.iter().find(|a| a.id == id) {
                    people.insert(id.into(), a.user.clone());
                }
            }
        }
        if step != floor || previous.is_none() {
            previous = Some(r);
        }
    }
    Ok(people)
}

fn unsaved(path: &Path) -> Result<People> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(error)?;
    let owner: Option<String> = db
        .query_row(
            "SELECT body FROM settings WHERE scope='session-person'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)?;
    if let Some(owner) = owner {
        let dirty: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM review_history WHERE step>1)",
                [],
                |r| r.get(0),
            )
            .map_err(error)?;
        if !dirty {
            return Ok(People::new());
        }
        let actor: Actor = serde_json::from_str(&owner).map_err(error)?;
        return Ok(People::from([(actor.id, actor.user)]));
    }
    legacy_people(&db)
}

pub(super) fn person_directory(
    dir: PathBuf,
    review: &str,
    actor: &Actor,
) -> Result<(PathBuf, String)> {
    use std::io::Write;
    let hash = critx_wire::sha256_hex(actor.id.as_bytes());
    let mut selected = dir.join(hash.as_str());
    let mut others = BTreeSet::new();
    let mut own_legacy_changes = false;
    let file = format!("{review}.sqlite3");
    let legacy = dir.join(&file);
    if legacy.try_exists().map_err(error)? {
        let people = unsaved(&legacy)?;
        let owner = dir.join(format!("{file}-owner"));
        if people.keys().all(|id| id == &actor.id)
            && !selected.join(&file).try_exists().map_err(error)?
        {
            if !owner.try_exists().map_err(error)? {
                let mut f = tempfile::NamedTempFile::new_in(&dir).map_err(error)?;
                f.write_all(hash.as_str().as_bytes()).map_err(error)?;
                if let Err(e) = f.persist_noclobber(&owner)
                    && e.error.kind() != std::io::ErrorKind::AlreadyExists
                {
                    return Err(error(e));
                }
            }
            if std::fs::read(&owner).map_err(error)? == hash.as_str().as_bytes() {
                selected = dir.clone();
            }
        }
        own_legacy_changes = selected != dir && people.contains_key(&actor.id);
        others.extend(
            people
                .into_iter()
                .filter(|(id, _)| id != &actor.id)
                .map(|(_, name)| name),
        );
    }
    if dir.try_exists().map_err(error)? {
        for entry in std::fs::read_dir(&dir).map_err(error)? {
            let entry = entry.map_err(error)?;
            if entry.path() == selected
                || !entry.file_type().map_err(error)?.is_dir()
                || Sha256Hex::parse(&entry.file_name().to_string_lossy()).is_err()
            {
                continue;
            }
            let cache = entry.path().join(&file);
            if cache.is_file() {
                others.extend(unsaved(&cache)?.into_values());
            }
        }
    }
    let mut notice = if others.is_empty() {
        String::new()
    } else {
        format!(
            "Unsaved changes made as {} stay in that session and are not carried.",
            others.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    if own_legacy_changes {
        if !notice.is_empty() {
            notice.push(' ');
        }
        notice
            .push_str("Your unsaved changes in the earlier shared session are not carried either.");
    }
    Ok((selected, notice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_cursor_is_claimed_only_by_its_sole_unsaved_actor() -> Result<()> {
        let temp = tempfile::tempdir().map_err(error)?;
        let dir = temp.path().to_owned();
        let mut r = decode(
            include_bytes!("../../tests/fixtures/session/review.json"),
            &Limits::default(),
        )
        .map_err(error)?;
        let (a, b) = (r.actors[0].clone(), r.actors[1].clone());
        let path = dir.join(format!("{}.sqlite3", r.id));
        let mut store = Store::new(Connection::open(path).map_err(error)?).map_err(error)?;
        store.record(&r).map_err(error)?;
        let snap = crate::save(r.clone()).map_err(error)?;
        store.save(&snap).map_err(error)?;
        r.comments.push(Comment {
            id: "one".into(),
            actor: a.id.clone(),
            parent: None,
            target: CommentTarget::Remark(r.remarks[0].id.clone()),
            text: "First".into(),
        });
        store.record(&r).map_err(error)?;
        assert_ne!(person_directory(dir.clone(), &r.id, &b)?.0, dir);
        r.comments.push(Comment {
            id: "two".into(),
            actor: b.id.clone(),
            parent: None,
            target: CommentTarget::Remark(r.remarks[0].id.clone()),
            text: "Second".into(),
        });
        store.record(&r).map_err(error)?;
        store.undo().map_err(error)?;
        for person in [&a, &b] {
            let (selected, notice) = person_directory(dir.clone(), &r.id, person)?;
            assert_ne!(selected, dir);
            assert!(notice.contains(
                "Your unsaved changes in the earlier shared session are not carried either."
            ));
        }
        // Replacing the redo tail with another act by A leaves just one owner.
        r.comments.pop();
        r.comments[0].text = "Revised".into();
        store.record(&r).map_err(error)?;
        assert_eq!(person_directory(dir.clone(), &r.id, &a)?.0, dir);
        Ok(())
    }
}
