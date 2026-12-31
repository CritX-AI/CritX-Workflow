//! Fuse Porter and trigram ranks, then reread every returned byte from custody.
use super::visit;
use crate::{
    Archive, CaptureRef, Error, MAX_PAGE_ENTRIES, MAX_RANGE_BYTES, MAX_TRANSFER_BYTES, Result,
    ScopeKind, Storage, artifact::PI_SOURCE, bound, capture::message_ranges,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_QUERY: usize = 256;
const MAX_ROWS: usize = 262_144;
const SCHEMA: &str = "
DROP TABLE IF EXISTS stem;
DROP TABLE IF EXISTS tri;
DROP TABLE IF EXISTS docs;
DROP TABLE IF EXISTS stamp;
CREATE TABLE stamp(binding_sha256 TEXT,head_sha256 TEXT,rows INTEGER);
CREATE TABLE docs(manifest TEXT,start INTEGER,ordinal INTEGER,session TEXT,body TEXT);
CREATE VIRTUAL TABLE stem USING fts5(body,content='docs',tokenize='porter unicode61');
CREATE VIRTUAL TABLE tri USING fts5(body,content='docs',tokenize='trigram');";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    pub query: String,
    pub session: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub manifest: String,
    pub chunk_sha256: String,
    pub authenticated_chunks: Vec<String>,
    pub raw_byte_offset: usize,
    pub raw_byte_len: usize,
    pub message_ordinal: Option<usize>,
    pub session: Option<String>,
    pub score: f64,
    pub snippet: String,
}

/// Select absolute coordinates in the original capture, even when two
/// captures share the physical chunk that contains the match.
impl From<&SearchHit> for super::ExpandQuery {
    fn from(hit: &SearchHit) -> Self {
        Self {
            chunk_or_manifest: hit.manifest.clone(),
            offset: hit.raw_byte_offset,
            before: 0,
            after: hit.raw_byte_len,
            max_bytes: MAX_RANGE_BYTES,
        }
    }
}

fn sql<T>(result: rusqlite::Result<T>) -> Result<T> {
    result.map_err(|_db| Error::SearchIndex)
}

fn integer(n: usize) -> Result<i64> {
    i64::try_from(n).map_err(|_size| Error::SearchIndex)
}
fn size(n: i64) -> Result<usize> {
    usize::try_from(n).map_err(|_size| Error::SearchIndex)
}

struct Documents<'a> {
    db: &'a Transaction<'a>,
    count: usize,
}

impl Documents<'_> {
    fn insert(
        &mut self,
        capture: &CaptureRef,
        session: Option<&str>,
        ordinal: Option<usize>,
        offset: usize,
        text: &str,
    ) -> Result<()> {
        // Overlap windows so any literal up to MAX_QUERY survives a split.
        let mut start = 0;
        while start < text.len() {
            let end = text.floor_char_boundary(start + MAX_RANGE_BYTES);
            let body = text.get(start..end).ok_or(Error::Integrity)?;
            self.count += 1;
            bound("search index", "rows", self.count, MAX_ROWS)?;
            sql(self.db.execute(
                "INSERT INTO docs VALUES (?1,?2,?3,?4,?5)",
                params![
                    capture.manifest,
                    integer(offset + start)?,
                    ordinal.map(integer).transpose()?,
                    session,
                    body
                ],
            ))?;
            if end == text.len() {
                break;
            }
            start = text.floor_char_boundary(end - MAX_QUERY);
        }
        Ok(())
    }

    fn source<S: Storage>(&mut self, archive: &Archive<S>, capture: &CaptureRef) -> Result<()> {
        let bytes = archive.authenticated_bytes(capture)?;
        let text = std::str::from_utf8(&bytes).map_err(|_utf8| Error::Capture)?;
        let session = match &archive.binding.scope.subject {
            ScopeKind::Session(s) => Some(s.as_str()),
            ScopeKind::Mission(_) => None,
        };
        if capture.messages != 0 {
            for (ordinal, range) in message_ranges(&bytes, capture.messages)?
                .into_iter()
                .enumerate()
            {
                self.insert(
                    capture,
                    session,
                    Some(ordinal),
                    range.start,
                    text.get(range).ok_or(Error::Integrity)?,
                )?;
            }
        } else if archive.ensure_member(capture)?.format == PI_SOURCE {
            let (id, ranges) = crate::pi_session::raw_ranges(&bytes)?;
            for (ordinal, range) in ranges.into_iter().enumerate() {
                self.insert(
                    capture,
                    Some(&id),
                    Some(ordinal),
                    range.start,
                    text.get(range).ok_or(Error::Integrity)?,
                )?;
            }
        } else {
            self.insert(capture, session, None, 0, text)?;
        }
        Ok(())
    }
}

fn prepare<S: Storage>(archive: &Archive<S>, connection: &mut Connection) -> Result<()> {
    let binding = archive.binding.id()?;
    let head = &archive.stamp.head;
    sql(connection.execute_batch(
        "PRAGMA journal_mode=MEMORY; PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF;",
    ))?;
    let tx = sql(connection.transaction())?;
    let exists: bool = sql(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='stamp')",
        [],
        |row| row.get(0),
    ))?;
    let count = if exists {
        sql(tx
            .query_row(
                "SELECT rows FROM stamp WHERE binding_sha256=? AND head_sha256=?",
                params![binding, head],
                |row| row.get::<_, i64>(0),
            )
            .optional())?
    } else {
        None
    };
    if let Some(expected) = count {
        let rows: i64 = sql(tx.query_row("SELECT count(*) FROM docs", [], |row| row.get(0)))?;
        if expected != rows {
            return Err(Error::SearchIndex);
        }
        // Rank=1 asks FTS5 to compare external content with its inverted index.
        sql(tx.execute_batch(
            "INSERT INTO stem(stem,rank) VALUES('integrity-check',1);
                              INSERT INTO tri(tri,rank) VALUES('integrity-check',1);",
        ))?;
    } else {
        sql(tx.execute_batch(SCHEMA))?;
        let mut seen = BTreeSet::new();
        let mut total = 0usize;
        let mut docs = Documents { db: &tx, count: 0 };
        visit(archive, |capture| {
            if seen.insert(capture.manifest.clone()) {
                total = total.saturating_add(capture.bytes);
                bound("search index", "source bytes", total, MAX_TRANSFER_BYTES)?;
                docs.source(archive, &capture)?;
            }
            Ok(false)
        })?;
        sql(tx.execute_batch(
            "INSERT INTO stem(stem) VALUES('rebuild'); INSERT INTO tri(tri) VALUES('rebuild');",
        ))?;
        sql(tx.execute(
            "INSERT INTO stamp VALUES(?,?,?)",
            params![binding, head, integer(docs.count)?],
        ))?;
    }
    archive.fresh()?;
    sql(tx.commit())
}

fn ranks(connection: &Connection, query: &SearchQuery) -> Result<Vec<(i64, f64)>> {
    let literal = query.query.chars().count() < 3
        || query
            .query
            .chars()
            .any(|c| !c.is_alphanumeric() && !c.is_whitespace());
    let mut scores = BTreeMap::new();
    let phrase = format!("\"{}\"", query.query.replace('"', "\"\""));
    let queries = if literal {
        vec![
            "SELECT rowid FROM docs WHERE instr(lower(body),lower(?1))>0 AND (?2 IS NULL OR session=?2) ORDER BY rowid",
        ]
    } else {
        vec![
            "SELECT stem.rowid FROM stem JOIN docs d ON d.rowid=stem.rowid WHERE stem MATCH ?1 AND (?2 IS NULL OR d.session=?2) ORDER BY rank,stem.rowid",
            "SELECT tri.rowid FROM tri JOIN docs d ON d.rowid=tri.rowid WHERE tri MATCH ?1 AND (?2 IS NULL OR d.session=?2) ORDER BY rank,tri.rowid",
        ]
    };
    for statement in queries {
        let mut stmt = sql(connection.prepare(statement))?;
        let term = if literal { &query.query } else { &phrase };
        let rows = sql(stmt.query_map(params![term, query.session], |row| row.get::<_, i64>(0)))?;
        for (i, row) in rows.enumerate() {
            bound("rank fusion", "rows", i + 1, MAX_ROWS)?;
            let rank = u32::try_from(i + 1).map_err(|_overflow| Error::SearchIndex)?;
            *scores.entry(sql(row)?).or_insert(0.0) += 1.0 / (60.0 + f64::from(rank));
        }
    }
    let mut ranked: Vec<(i64, f64)> = scores.into_iter().collect();
    ranked.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.cmp(b)));
    Ok(ranked)
}

fn location(db: &Connection, rowid: i64, body: &str, term: &str) -> Result<(usize, usize)> {
    if let Some(start) = body.to_ascii_lowercase().find(&term.to_ascii_lowercase()) {
        return Ok((start, start + term.len()));
    }
    // A stemmed term may have no literal occurrence. Locate its original spelling.
    let phrase = format!("\"{}\"", term.replace('"', "\"\""));
    for table in ["stem", "tri"] {
        // Two renderings differ only at inserted markers, even when the
        // original contains both marker bytes.
        let statement = format!(
            "SELECT highlight({table},0,char(1),char(1)),highlight({table},0,char(2),char(2)) FROM {table} WHERE rowid=?1 AND {table} MATCH ?2"
        );
        if let Some((a, b)) = sql(db
            .query_row(&statement, params![rowid, phrase], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional())?
        {
            let mut markers = a
                .bytes()
                .zip(b.bytes())
                .enumerate()
                .filter_map(|(i, (x, y))| (x != y).then_some(i));
            let start = markers.next().ok_or(Error::SearchIndex)?;
            let end = markers.next().ok_or(Error::SearchIndex)? - 1;
            if start < end
                && body
                    .get(start..end)
                    .is_some_and(|word| a.get(start + 1..=end) == Some(word))
            {
                return Ok((start, end));
            }
        }
    }
    Err(Error::SearchIndex)
}

fn authenticated_hit<S: Storage>(
    archive: &Archive<S>,
    db: &Connection,
    rowid: i64,
    score: f64,
    term: &str,
) -> Result<SearchHit> {
    let (manifest, offset, ordinal, session, body): (
        String,
        i64,
        Option<i64>,
        Option<String>,
        String,
    ) = sql(db.query_row(
        "SELECT manifest,start,ordinal,session,body FROM docs WHERE rowid=?",
        [rowid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ))?;
    let offset = size(offset)?;
    let ordinal = ordinal.map(size).transpose()?;
    let capture = archive.resolve(&manifest)?;
    let page = archive.read_range(&capture, offset, body.len())?;
    if page.bytes != body.as_bytes() {
        return Err(Error::Integrity);
    }
    let text = std::str::from_utf8(&page.bytes).map_err(|_utf8| Error::Integrity)?;
    let (start, end) = location(db, rowid, text, term)?;
    let raw_byte_offset = offset + start;
    let mut position = 0;
    let chunk_sha256 = archive
        .ensure_member(&capture)?
        .chunks
        .into_iter()
        .find_map(|chunk| {
            position += chunk.bytes;
            (position > raw_byte_offset).then_some(chunk.id)
        })
        .ok_or(Error::Integrity)?;
    let snippet = text
        .get(text.ceil_char_boundary(start.saturating_sub(96))..text.floor_char_boundary(end + 96))
        .ok_or(Error::Integrity)?
        .to_owned();
    Ok(SearchHit {
        manifest,
        chunk_sha256,
        authenticated_chunks: page.evidence.authenticated_chunks,
        raw_byte_offset,
        raw_byte_len: end - start,
        message_ordinal: ordinal,
        session,
        score,
        snippet,
    })
}

/// Search the attached journal. An empty vector means an indexed, successful query.
///
/// # Errors
/// Refuses invalid queries, excessive work, corrupt indexes and unauthenticated hits.
pub fn context_search<S: Storage>(
    archive: &Archive<S>,
    query: &SearchQuery,
) -> Result<Vec<SearchHit>> {
    bound("search", "query bytes", query.query.len(), MAX_QUERY)?;
    bound("search", "hits", query.limit, MAX_PAGE_ENTRIES)?;
    if query.limit == 0 || query.query.trim().is_empty() || query.query.contains('\0') {
        return Err(Error::Capture);
    }
    if let Some(session) = &query.session {
        bound("search", "session bytes", session.len(), 4096)?;
    }
    archive.fresh()?;
    let mut index = archive
        .search_index
        .lock()
        .map_err(|_lock| Error::SearchIndex)?;
    if index.is_none() {
        *index = Some(archive.store.open_search_index()?);
    }
    let db = index.as_mut().ok_or(Error::SearchIndex)?;
    prepare(archive, db)?;
    let mut hits = Vec::new();
    let mut seen = BTreeSet::new();
    for (rowid, score) in ranks(db, query)? {
        let hit = authenticated_hit(archive, db, rowid, score, &query.query)?;
        if seen.insert((hit.manifest.clone(), hit.raw_byte_offset)) {
            hits.push(hit);
        }
        if hits.len() == query.limit {
            break;
        }
    }
    Ok(hits)
}
