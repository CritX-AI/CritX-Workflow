#![cfg(feature = "archive")]

use critx_workflow::package_archive::{
    MAX_ARCHIVE_ENTRIES, MAX_PACKAGE_ARCHIVE_BYTES, read, validate,
};
use flate2::{Compression, write::GzEncoder};
use std::io;
use tar::{Builder, EntryType, Header};

fn package(kind: EntryType, name: &[u8], count: usize) -> io::Result<Vec<u8>> {
    let mut archive = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(0);
    // Construct hostile names without asking the builder to sanitize them.
    header
        .as_mut_bytes()
        .get_mut(..name.len())
        .ok_or_else(|| io::Error::other("name"))?
        .copy_from_slice(name);
    header.set_cksum();
    for _ in 0..count {
        archive.append(&header, io::empty())?;
    }
    archive.into_inner()?.finish()
}

/// Verifies: AC-11-2.
#[test]
fn rejects_special_entries_traversal_and_excess_input() -> io::Result<()> {
    validate(&package(EntryType::Directory, b"src/", 1)?)?;
    for kind in [
        EntryType::Symlink,
        EntryType::Link,
        EntryType::Fifo,
        EntryType::Char,
        EntryType::Block,
        EntryType::XHeader,
    ] {
        assert!(validate(&package(kind, b"src/lib.rs", 1)?).is_err());
    }
    for name in ["/outside", "src/../outside", "C:/outside", "..\\outside"] {
        assert!(validate(&package(EntryType::Regular, name.as_bytes(), 1)?).is_err());
    }
    validate(&package(
        EntryType::Regular,
        b"src/lib.rs",
        MAX_ARCHIVE_ENTRIES,
    )?)?;
    assert!(
        validate(&package(
            EntryType::Regular,
            b"src/lib.rs",
            MAX_ARCHIVE_ENTRIES + 1
        )?)
        .is_err()
    );
    let file = tempfile::NamedTempFile::new()?;
    file.as_file().set_len(MAX_PACKAGE_ARCHIVE_BYTES + 1)?;
    assert!(read(file.path()).is_err());
    Ok(())
}
