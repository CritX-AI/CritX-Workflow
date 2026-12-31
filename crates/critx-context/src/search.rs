//! Inspect authenticated UTF-8 ranges without changing a projected conversation.
use crate::{
    Archive, CaptureRef, Error, MAX_PAGE_ENTRIES, MAX_RANGE_BYTES, RangeEvidence, Result, Storage,
    bound, is_hash,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[cfg(feature = "sqlite-index")]
mod index;
#[cfg(feature = "sqlite-index")]
pub use index::{SearchHit, SearchQuery, context_search};

#[derive(Debug, Serialize)]
pub struct TextPage {
    pub text: String,
    pub next_offset: Option<usize>,
    pub evidence: RangeEvidence,
}

/// # Errors
/// Refuses invalid UTF-8, mid-character starts and limits too small for one character.
pub fn peek_text<S: Storage>(
    archive: &Archive<S>,
    capture: &CaptureRef,
    offset: usize,
    limit: usize,
) -> Result<TextPage> {
    crate::check_limit("peek", "bytes", limit, 1..=MAX_RANGE_BYTES)?;
    bound("peek", "offset", offset, capture.bytes)?;
    let page = archive.read_range(capture, offset, limit)?;
    let mut bytes = page.bytes;
    if let Err(error) = std::str::from_utf8(&bytes) {
        if error.error_len().is_some() || error.valid_up_to() == 0 || page.next_offset.is_none() {
            return Err(Error::Capture);
        }
        bytes.truncate(error.valid_up_to());
    }
    let next = offset + bytes.len();
    let mut evidence = page.evidence;
    evidence.bytes = bytes.len();
    Ok(TextPage {
        text: String::from_utf8(bytes).map_err(|_utf8| Error::Capture)?,
        next_offset: (next < capture.bytes).then_some(next),
        evidence,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpandQuery {
    pub chunk_or_manifest: String,
    pub offset: usize,
    pub before: usize,
    pub after: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Serialize)]
pub struct Expansion {
    pub manifest: String,
    pub text: String,
    pub start_byte_offset: usize,
    pub end_byte_offset: usize,
    pub authenticated_chunks: Vec<String>,
}

const MAX_INDEX_ENTRIES: usize = 65_536;
fn visit<S: Storage>(
    archive: &Archive<S>,
    mut examine: impl FnMut(CaptureRef) -> Result<bool>,
) -> Result<()> {
    bound(
        "archive scan",
        "entries",
        usize::try_from(archive.capture_count()).unwrap_or(usize::MAX),
        MAX_INDEX_ENTRIES,
    )?;
    let mut cursor = None;
    loop {
        let page = archive.status(cursor.as_ref(), MAX_PAGE_ENTRIES)?;
        for capture in page.captures {
            if examine(capture)? {
                return Ok(());
            }
        }
        cursor = page.next;
        if cursor.is_none() {
            return Ok(());
        }
    }
}

fn target<S: Storage>(archive: &Archive<S>, id: &str) -> Result<(CaptureRef, usize, usize)> {
    if !is_hash(id) {
        return Err(Error::Integrity);
    }
    match archive.resolve(id) {
        Ok(capture) => {
            let end = capture.bytes;
            return Ok((capture, 0, end));
        }
        Err(Error::Missing) => {}
        Err(e) => return Err(e),
    }
    let mut found = None;
    visit(archive, |capture| {
        let mut start = 0;
        for chunk in archive.ensure_member(&capture)?.chunks {
            if chunk.id == id {
                if archive.object(id, "chunk", crate::CHUNK_BYTES)?.len() != chunk.bytes {
                    return Err(Error::Integrity);
                }
                if let Some((prior, position, _)) = &found
                    && (prior != &capture || *position != start)
                {
                    return Err(Error::AmbiguousChunk);
                }
                found = Some((capture.clone(), start, chunk.bytes));
            }
            start += chunk.bytes;
        }
        Ok(false)
    })?;
    found.ok_or(Error::Missing)
}

// A continuation byte is skippable only if an actual scalar crosses the cut.
// Authenticate the at-most-six adjacent bytes even across a physical chunk edge.
fn crosses_scalar<S: Storage>(
    archive: &Archive<S>,
    capture: &CaptureRef,
    cut: usize,
    evidence: &mut Vec<String>,
) -> Result<usize> {
    let start = cut.saturating_sub(3);
    let pivot = cut - start;
    let page = archive.read_range(capture, start, pivot + 3)?;
    for chunk in page.evidence.authenticated_chunks {
        if !evidence.contains(&chunk) {
            evidence.push(chunk);
        }
    }
    for i in 0..pivot {
        for end in pivot + 1..=page.bytes.len() {
            if page
                .bytes
                .get(i..end)
                .and_then(|b| std::str::from_utf8(b).ok())
                .is_some_and(|s| s.chars().count() == 1)
            {
                return Ok(start + end);
            }
        }
    }
    Err(Error::Capture)
}

/// Query offsets are relative to the named object. Search hits name a manifest
/// and an absolute offset. Bare chunks must identify a unique position.
///
/// # Errors
/// Refuses unknown or damaged sources, oversized windows and invalid UTF-8.
pub fn context_expand<S: Storage>(archive: &Archive<S>, query: &ExpandQuery) -> Result<Expansion> {
    crate::check_limit("expand", "bytes", query.max_bytes, 1..=MAX_RANGE_BYTES)?;
    let (capture, base, len) = target(archive, &query.chunk_or_manifest)?;
    bound("expand", "offset", query.offset, len)?;
    let start = base + query.offset.saturating_sub(query.before);
    let end =
        (base + query.offset.saturating_add(query.after).min(len)).min(start + query.max_bytes);
    let mut page =
        archive.read_range(&capture, start, if end == start { 4 } else { end - start })?;
    if start == end
        && let Err(error) = std::str::from_utf8(&page.bytes)
        && error.valid_up_to() == 0
    {
        return Err(Error::Capture);
    }
    let begin = if page.bytes.first().is_some_and(|b| b & 0xc0 == 0x80) {
        crosses_scalar(
            archive,
            &capture,
            start,
            &mut page.evidence.authenticated_chunks,
        )?
    } else {
        start
    };
    let bytes = page
        .bytes
        .get(begin - start..end - start)
        .ok_or(Error::Capture)?;
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() && end < capture.bytes => {
            crosses_scalar(
                archive,
                &capture,
                end,
                &mut page.evidence.authenticated_chunks,
            )?;
            std::str::from_utf8(bytes.split_at(e.valid_up_to()).0)
                .map_err(|_utf8| Error::Capture)?
        }
        Err(_) => return Err(Error::Capture),
    };
    Ok(Expansion {
        manifest: capture.manifest,
        text: text.to_owned(),
        start_byte_offset: begin,
        end_byte_offset: begin + text.len(),
        authenticated_chunks: page.evidence.authenticated_chunks,
    })
}

/// Materialize exact bytes at a host-admitted, previously absent scratch path.
///
/// # Errors
/// Refuses unsupported platforms, symlinks, existing destinations and failed authentication.
pub fn extract_to_file<S: Storage>(
    archive: &Archive<S>,
    capture: &CaptureRef,
    offset: usize,
    limit: usize,
    admitted_path: &Path,
) -> Result<RangeEvidence> {
    bound("extract", "offset", offset, capture.bytes)?;
    crate::check_limit(
        "extract",
        "bytes",
        limit,
        1..=crate::artifact::MAX_OBSERVATION_BYTES,
    )?;
    let source = archive.authenticated_bytes(capture)?;
    let end = offset.saturating_add(limit).min(source.len());
    let bytes = source.get(offset..end).ok_or(Error::Integrity)?;
    let manifest = archive.ensure_member(capture)?;
    publish(admitted_path, bytes)?;
    Ok(RangeEvidence {
        manifest: capture.manifest.clone(),
        offset,
        bytes: bytes.len(),
        declared_raw_sha256: capture.raw_sha256.clone(),
        authenticated_chunks: manifest.chunks.into_iter().map(|c| c.id).collect(),
    })
}

#[cfg(not(unix))]
fn publish(_: &Path, _: &[u8]) -> Result<()> {
    Err(Error::UnsupportedPlatform)
}

#[cfg(unix)]
fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::{
        fs::{self, OpenOptions, Permissions},
        io::Write,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
        path::Component,
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !path.is_absolute()
        || path.as_os_str().len() > 4096
        || path.file_name().is_none()
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(Error::UnsafePath);
    }
    let parent = path.parent().ok_or(Error::UnsafePath)?;
    let mut current = std::path::PathBuf::new();
    for component in parent.components() {
        current.push(component);
        let meta = fs::symlink_metadata(&current)?;
        #[cfg(target_os = "macos")]
        if meta.is_symlink() && matches!(current.to_str(), Some("/var" | "/tmp")) {
            use std::os::unix::fs::MetadataExt;
            let private = fs::symlink_metadata("/private")?;
            let expected = Path::new("private").join(current.file_name().ok_or(Error::UnsafePath)?);
            if meta.uid() == 0
                && fs::read_link(&current)? == expected
                && private.is_dir()
                && private.uid() == 0
                && private.mode() & 0o022 == 0
                && fs::symlink_metadata(Path::new("/").join(expected))?.is_dir()
            {
                continue;
            }
        }
        if !meta.is_dir() {
            return Err(Error::UnsafePath);
        }
    }
    let temp = parent.join(format!(
        ".extract-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if temp == path {
        return Err(Error::UnsafePath);
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // A hard link publishes all bytes at once and refuses any existing name.
        fs::hard_link(&temp, path)?;
        Ok(())
    })();
    fs::remove_file(&temp)?;
    result?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests;
