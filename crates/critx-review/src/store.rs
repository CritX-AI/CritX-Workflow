//! SQLite working history. Saved review bytes are immutable and independent of the cursor.
use crate::Snapshot;
use critx_protocol::review::{
    Bytes, CommentTarget, Error, Evidence, Key, Limits, RecordRef, Review, canonical_bytes, decode,
};
use rusqlite::{Connection, OptionalExtension, params};
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Review(#[from] Error),
}
#[derive(Debug)]
pub struct Store {
    pub(crate) db: Connection,
}
impl Store {
    /// One connection per review session. Opening the cache performs no save.
    pub fn new(db: Connection) -> Result<Self, StoreError> {
        db.execute_batch("BEGIN; CREATE TABLE IF NOT EXISTS objects(digest TEXT PRIMARY KEY, body BLOB NOT NULL); CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY,label TEXT NOT NULL,focus TEXT); CREATE TABLE IF NOT EXISTS settings(scope TEXT PRIMARY KEY, body TEXT NOT NULL); CREATE TABLE IF NOT EXISTS review_history(step INTEGER PRIMARY KEY, body BLOB NOT NULL); CREATE TABLE IF NOT EXISTS history_labels(step INTEGER PRIMARY KEY, label TEXT NOT NULL); CREATE TABLE IF NOT EXISTS review_cursor(singleton INTEGER PRIMARY KEY CHECK(singleton=1), step INTEGER NOT NULL); INSERT OR IGNORE INTO review_cursor VALUES(1,0); CREATE TABLE IF NOT EXISTS review_saves(work TEXT NOT NULL,id TEXT NOT NULL, revision INTEGER NOT NULL,body BLOB NOT NULL, PRIMARY KEY(work,id,revision)); COMMIT;")?;
        Ok(Self { db })
    }
    pub fn record(&mut self, r: &Review) -> Result<(), StoreError> {
        self.record_action(r, "Update review", &[])
    }
    /// Record the working review and its referenced objects at the current cursor.
    ///
    /// # Errors
    /// Refuses invalid review data, mismatched object bytes or a failed database write.
    pub fn record_action(
        &mut self,
        r: &Review,
        label: &str,
        objects: &[(&Bytes, &[u8])],
    ) -> Result<(), StoreError> {
        self.record_at(r, label, objects, None)
    }
    pub(crate) fn record_at(
        &mut self,
        r: &Review,
        label: &str,
        objects: &[(&Bytes, &[u8])],
        focus: Option<&str>,
    ) -> Result<(), StoreError> {
        self.record_working(r, label, objects, focus, None)
    }
    pub(crate) fn record_working(
        &mut self,
        r: &Review,
        label: &str,
        objects: &[(&Bytes, &[u8])],
        focus: Option<&str>,
        publication: Option<&Review>,
    ) -> Result<(), StoreError> {
        let body = canonical_bytes(r)?;
        critx_wire::parse_bounded_json(&body, Limits::default().json).map_err(Error::from)?;
        let tx = self.db.transaction()?;
        for (binding, data) in objects {
            if binding.byte_len != data.len() as u64
                || binding.sha256 != critx_wire::sha256_hex(data)
            {
                return Err(StoreError::Invalid(format!(
                    "Original does not match {}",
                    binding.key
                )));
            }
            tx.execute(
                "INSERT OR IGNORE INTO objects VALUES(?1,?2)",
                params![binding.sha256.as_str(), data],
            )?;
        }
        tx.execute(
            "INSERT INTO events(label,focus) VALUES(?,?)",
            params![label, focus],
        )?;
        tx.execute(
            "DELETE FROM review_history WHERE step>(SELECT step FROM review_cursor)",
            [],
        )?;
        tx.execute("UPDATE review_cursor SET step=step+1", [])?;
        tx.execute(
            "INSERT INTO review_history SELECT step,?1 FROM review_cursor",
            [body],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO history_labels SELECT step,? FROM review_cursor",
            [label],
        )?;
        if let Some(p) = publication {
            tx.execute(
                "INSERT INTO review_saves VALUES(?,?,?,?)",
                params![p.work_id, p.id, p.revision, canonical_bytes(p)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn current(&self, limits: &Limits) -> Result<Option<Review>, StoreError> {
        let bytes: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT body FROM review_history JOIN review_cursor USING(step)",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(bytes.map(|b| decode(&b, limits)).transpose()?)
    }
    pub fn undo(&mut self) -> Result<bool, StoreError> {
        self.move_cursor("UPDATE review_cursor SET step=step-1 WHERE step>1", "Undo")
    }
    pub fn redo(&mut self) -> Result<bool, StoreError> {
        self.move_cursor("UPDATE review_cursor SET step=step+1 WHERE step<(SELECT MAX(step) FROM review_history)","Redo")
    }
    fn move_cursor(&mut self, sql: &str, label: &str) -> Result<bool, StoreError> {
        let tx = self.db.transaction()?;
        let step: i64 = tx.query_row("SELECT step FROM review_cursor", [], |r| r.get(0))?;
        let moved = tx.execute(sql, [])? == 1;
        if moved {
            let redo = label == "Redo";
            let what: String = tx
                .query_row(
                    "SELECT label FROM history_labels WHERE step=?",
                    [step + i64::from(redo)],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_else(|| "review change".into());
            tx.execute(
                "INSERT INTO events(label) VALUES(?)",
                [format!("{}: {what}", if redo { "Redid" } else { "Undid" })],
            )?;
        }
        tx.commit()?;
        Ok(moved)
    }
    pub fn save(&mut self, s: &Snapshot) -> Result<(), StoreError> {
        let r = s.review();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO review_saves VALUES(?1,?2,?3,?4)",
            params![r.work_id, r.id, r.revision, s.bytes()],
        )?;
        // The working rows must reflect the acknowledged derivations and provenance,
        // including when the next person opens this cursor under a different actor.
        tx.execute(
            "UPDATE review_history SET body=? WHERE step=(SELECT step FROM review_cursor)",
            [s.bytes()],
        )?;
        tx.execute(
            "INSERT INTO events(label) VALUES(?)",
            [format!("Saved revision {}", r.revision)],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn saved(
        &self,
        work: &str,
        id: &str,
        revision: u64,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .db
            .query_row(
                "SELECT body FROM review_saves WHERE work=?1 AND id=?2 AND revision=?3",
                params![work, id, revision],
                |r| r.get(0),
            )
            .optional()?)
    }
}

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// All referenced subject versions, including old judgements and both endpoints of every edit.
/// Other records (profile, plan and run receipts) remain external citations.
pub fn originals(r: &Review) -> Result<BTreeMap<Key, Bytes>, StoreError> {
    Ok(bindings(r)?.into_iter().map(|(k, (b, _))| (k, b)).collect())
}

pub(crate) fn bindings(r: &Review) -> Result<BTreeMap<Key, (Bytes, bool)>, StoreError> {
    let mut out = BTreeMap::new();
    let mut add = |b: Bytes| {
        if out
            .insert(b.key.clone(), (b.clone(), true))
            .is_some_and(|(v, _)| v != b)
        {
            return Err(StoreError::Invalid(format!(
                "Conflicting original: {}",
                b.key
            )));
        }
        Ok(())
    };
    for b in r
        .subjects
        .iter()
        .chain(&r.baselines)
        .map(|s| &s.original)
        .chain(r.remarks.iter().map(|x| &x.anchor.revision))
        .chain(r.units.iter().map(|x| &x.anchor.revision))
        .chain(r.proposals.iter().map(|x| &x.target.revision))
        .chain(r.comments.iter().filter_map(|x| match &x.target {
            CommentTarget::Anchor(a) => Some(&a.revision),
            CommentTarget::Remark(_) => None,
        }))
        .chain(r.observations.iter().map(|x| &x.revision))
        .chain(r.judgements.iter().map(|x| &x.revision))
    {
        add(b.clone())?;
    }
    for evidence in &r.evidence {
        add(match evidence {
            Evidence::Raw(b) => b.clone(),
            Evidence::Record(r) => raw(r),
        })?;
    }
    for o in &r.origins {
        add(raw(&o.source))?;
    }
    // Checking allows an edit to name an absent endpoint, even when evidence
    // supplies other bytes at its published key. A waiver is not a body witness.
    for b in r
        .edits
        .iter()
        .flat_map(|e| [&e.before, &e.after])
        .chain(r.waivers.iter().map(|w| &w.revision))
    {
        out.entry(b.key.clone())
            .or_insert_with(|| (b.clone(), false));
    }
    Ok(out)
}
pub(crate) fn present<T>(
    read: Result<T, StoreError>,
    required: bool,
) -> Result<Option<T>, StoreError> {
    match read {
        Err(StoreError::Io(e)) if !required && e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(StoreError::Database(rusqlite::Error::QueryReturnedNoRows)) if !required => Ok(None),
        other => other.map(Some),
    }
}
fn raw(r: &RecordRef) -> Bytes {
    Bytes {
        key: r.key.clone(),
        byte_len: r.byte_len,
        sha256: r.sha256.clone(),
    }
}
fn immutable(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| StoreError::Invalid("Missing parent".into()))?;
    fs::create_dir_all(parent)?;
    let compare = |mut existing: fs::File| -> Result<(), StoreError> {
        let mut buf = [0u8; 8192];
        let mut rest = bytes;
        loop {
            let n = existing.read(&mut buf)?;
            if n == 0 && rest.is_empty() {
                return Ok(());
            }
            if n == 0 || !rest.starts_with(&buf[..n]) {
                return Err(StoreError::Invalid(format!(
                    "Different bytes already saved at {}",
                    path.display()
                )));
            }
            rest = &rest[n..];
        }
    };
    match fs::File::open(path) {
        Ok(existing) => return compare(existing),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            compare(fs::File::open(path)?)
        }
        Err(e) => Err(e.error.into()),
    }
}
/// `work_root` is the host-selected `.critx/work`. Publish the review last; the SQLite cache is not needed to read it.
pub fn export(
    work_root: &Path,
    s: &Snapshot,
    mut read: impl FnMut(&Bytes) -> Result<Vec<u8>, StoreError>,
) -> Result<PathBuf, StoreError> {
    let r = s.review();
    let dir = work_root.join(component(&r.work_id)?);
    component(&r.id)?;
    for (b, required) in bindings(r)?.into_values() {
        let Some(bytes) = present(read(&b), required)? else {
            continue;
        };
        if Bytes::of(b.key.clone(), &bytes) != b {
            return Err(StoreError::Invalid(format!(
                "Original does not match {}",
                b.key
            )));
        }
        immutable(&dir.join("blobs").join(b.sha256.as_str()), &bytes)?;
    }
    #[cfg(unix)]
    if dir.join("blobs").is_dir() {
        fs::File::open(dir.join("blobs"))?.sync_all()?;
    }
    let record = dir
        .join("review")
        .join(format!("{}-r{}.json", r.id, r.revision));
    immutable(&record, s.bytes())?;
    #[cfg(unix)]
    {
        fs::File::open(dir.join("review"))?.sync_all()?;
        fs::File::open(&dir)?.sync_all()?;
        fs::File::open(work_root)?.sync_all()?;
    }
    Ok(record)
}
pub(crate) fn generation(
    root: &Path,
    work: &str,
    id: &str,
) -> Result<Option<(u64, PathBuf)>, StoreError> {
    let dir = root.join(component(work)?).join("review");
    let prefix = format!("{}-r", component(id)?);
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut latest = None;
    for entry in entries {
        let entry = entry?;
        if let Some(n) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.strip_prefix(&prefix)?.strip_suffix(".json"))
            .and_then(|s| {
                s.parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0 && n.to_string() == s)
            })
            && latest.as_ref().is_none_or(|(prior, _)| n > *prior)
        {
            latest = Some((n, entry.path()));
        }
    }
    Ok(latest)
}
pub type Generation = (Review, BTreeMap<Key, Vec<u8>>);
/// Load and bind the newest published review without opening its session cache.
pub fn latest(root: &Path, work: &str, id: &str) -> Result<Option<Generation>, StoreError> {
    newest_record(root, work, id)?
        .map(|r| {
            let data = saved_originals(root, &r)?;
            Ok((r, data))
        })
        .transpose()
}

fn bounded(path: &Path, max: u64) -> Result<Vec<u8>, StoreError> {
    let mut data = Vec::new();
    fs::File::open(path)?.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err(StoreError::Invalid(
            "Saved file exceeds its size limit".into(),
        ));
    }
    Ok(data)
}

pub(crate) fn newest_record(
    root: &Path,
    work: &str,
    id: &str,
) -> Result<Option<Review>, StoreError> {
    let Some((n, path)) = generation(root, work, id)? else {
        return Ok(None);
    };
    let limits = Limits::default();
    let r = decode(&bounded(&path, limits.json.max_bytes as u64)?, &limits)?;
    if r.id != id || r.work_id != work || r.revision != n {
        return Err(StoreError::Invalid(
            "Saved generation does not match its name".into(),
        ));
    }
    Ok(Some(r))
}

pub(crate) fn saved_originals(
    root: &Path,
    r: &Review,
) -> Result<BTreeMap<Key, Vec<u8>>, StoreError> {
    let limits = Limits::default();
    let mut data = BTreeMap::new();
    let mut left = limits.artifacts.max_total_bytes;
    for (key, (b, required)) in bindings(r)? {
        if data.len() >= limits.artifacts.max_files
            || b.byte_len > left.min(limits.artifacts.max_file_bytes)
        {
            return Err(StoreError::Invalid(
                "Saved originals exceed the review limits".into(),
            ));
        }
        let Some(body) = present(
            bounded(
                &root
                    .join(component(&r.work_id)?)
                    .join("blobs")
                    .join(b.sha256.as_str()),
                b.byte_len,
            ),
            required,
        )?
        else {
            continue;
        };
        if Bytes::of(key.clone(), &body) != b {
            return Err(StoreError::Invalid(
                "Saved original does not match its binding".into(),
            ));
        }
        left -= b.byte_len;
        data.insert(key, body);
    }
    Ok(data)
}
impl Store {
    pub fn original(&self, b: &Bytes) -> Result<Vec<u8>, StoreError> {
        let data: Vec<u8> = self.db.query_row(
            "SELECT body FROM objects WHERE digest=?",
            [b.sha256.as_str()],
            |row| row.get(0),
        )?;
        if Bytes::of(b.key.clone(), &data) != *b {
            return Err(StoreError::Invalid(format!("Corrupt original: {}", b.key)));
        }
        Ok(data)
    }
    pub fn revision(&self) -> Result<u64, StoreError> {
        Ok(self
            .db
            .query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |r| r.get(0))?)
    }
    pub fn cursor(&self) -> Result<(bool, bool), StoreError> {
        Ok(self.db.query_row(
            "SELECT step>1,step<(SELECT MAX(step) FROM review_history) FROM review_cursor",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    pub fn history(&self) -> Result<Vec<String>, StoreError> {
        Ok(self
            .db
            .prepare("SELECT label FROM events ORDER BY seq DESC LIMIT 100")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    pub fn latest_save(&self) -> Result<Option<u64>, StoreError> {
        Ok(self
            .db
            .query_row("SELECT MAX(revision) FROM review_saves", [], |r| r.get(0))?)
    }
}

/// A record identifier is not necessarily a portable directory component (e.g. `..` or `CON`).
pub(crate) fn component(id: &str) -> Result<&str, StoreError> {
    if id.contains('/') {
        return Err(StoreError::Invalid(
            "Expected a single file name component".into(),
        ));
    }
    let k = Key::parse(id).map_err(Error::from)?;
    k.check_destination().map_err(Error::from)?;
    Ok(id)
}
