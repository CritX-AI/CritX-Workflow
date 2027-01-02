//! Validate Cargo package inputs before the release adapter extracts them. Implements: DD-11.

use flate2::bufread::GzDecoder;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

pub const MAX_PACKAGE_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_UNPACKED_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 16_384;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Read at most one compressed package, rejecting non-regular or oversized inputs.
///
/// # Errors
/// The file cannot be read or is outside the compressed package budget.
#[cfg_attr(
    all(test, not(all(feature = "durable-release", unix))),
    expect(
        dead_code_pub_in_binary,
        unused_attributes,
        reason = "J-FALSE-POSITIVE: libtest excludes the release adapter that reads the public archive API in this feature set"
    )
)]
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let info = path.symlink_metadata()?;
    if !info.is_file() || info.len() > MAX_PACKAGE_ARCHIVE_BYTES {
        return Err(invalid(
            "expected a regular package archive of at most 64 MiB",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_PACKAGE_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    check_size(&bytes)?;
    Ok(bytes)
}

fn check_size(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > MAX_PACKAGE_ARCHIVE_BYTES {
        return Err(invalid("compressed package exceeds 64 MiB"));
    }
    Ok(())
}

/// Inspect the entire gzip stream, including padding. Raw tar iteration exposes
/// extension headers that could otherwise change the extractor's effective paths.
///
/// # Errors
/// Refuses malformed streams, extra gzip members, unsafe paths, special entries,
/// more than 16,384 entries or more than 256 MiB of decoded data.
pub fn validate(bytes: &[u8]) -> io::Result<()> {
    check_size(bytes)?;
    inspect(bytes, MAX_UNPACKED_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES)
}

fn inspect(bytes: &[u8], limit: u64, count: usize) -> io::Result<()> {
    let mut decoder = GzDecoder::new(bytes).take(limit + 1);
    let mut archive = tar::Archive::new(&mut decoder);
    let mut end = 0;
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        if index >= count {
            return Err(invalid("package exceeds 16,384 entries"));
        }
        let entry = entry?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir() && entry.size() == 0) {
            return Err(invalid("only regular files and directories are permitted"));
        }
        let name = entry.path_bytes();
        let name = std::str::from_utf8(&name)
            .map_err(|_encoding| invalid("expected UTF-8 package path"))?;
        if name.is_empty()
            || name.starts_with('/')
            || name.contains(['\\', ':'])
            || name.split('/').any(|part| part == "..")
        {
            return Err(invalid(
                "expected a relative package path without traversal",
            ));
        }
        end = entry
            .raw_file_position()
            .checked_add(
                entry
                    .size()
                    .checked_next_multiple_of(512)
                    .ok_or_else(|| invalid("invalid tar entry size"))?,
            )
            .filter(|&n| n <= limit)
            .ok_or_else(|| invalid("package exceeds 256 MiB decoded"))?;
    }
    // tar stops on the first zero header. Consume the remainder to check
    // the gzip checksum, the decoded ceiling and the second zero block.
    let mut padding = [0; 8192];
    loop {
        let n = decoder.read(&mut padding)?;
        if n == 0 {
            break;
        }
        if padding.iter().take(n).any(|&b| b != 0) {
            return Err(invalid("nonzero bytes after tar terminator"));
        }
    }
    let stream_size = limit + 1 - decoder.limit();
    if stream_size > limit
        || stream_size < end + 1024
        || !stream_size.is_multiple_of(512)
        || !decoder.into_inner().into_inner().is_empty()
    {
        return Err(invalid("invalid, trailing or oversized package stream"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write as _;

    #[test]
    fn decoded_budget_includes_tar_padding_and_additional_members() -> io::Result<()> {
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(&[0; 2048])?;
        let bytes = writer.finish()?;
        inspect(&bytes, 2048, 1)?;
        assert!(inspect(&bytes, 2047, 1).is_err());
        assert!(validate(&bytes.repeat(2)).is_err());
        Ok(())
    }
}
