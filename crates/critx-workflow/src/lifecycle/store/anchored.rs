//! Open each directory relative to the preceding handle. A swapped symlink never redirects a write.
use super::*;
use rustix::fs::{AtFlags, Mode, OFlags, linkat, mkdirat, open, openat, unlinkat};
use std::{ffi::OsStr, io, path::Component};
fn parent<'a>(root: &RepositoryRoot, k: &'a Key, create: bool) -> io::Result<(File, &'a OsStr)> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let path = Path::new(k.as_str());
    let owner = if create {
        root.state()
    } else {
        root.owner(path).map_err(io::Error::other)?
    };
    let mut fd = open(owner.canonical_path(), flags, Mode::empty())?;
    for part in path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .components()
    {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if create {
            match mkdirat(&fd, name, Mode::RWXU) {
                Err(rustix::io::Errno::EXIST) => (),
                result => result?,
            }
        }
        fd = openat(&fd, name, flags, Mode::empty())?;
    }
    Ok((
        fd.into(),
        path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
    ))
}
pub(super) fn work_directory(root: &RepositoryRoot, lock: &Key) -> io::Result<File> {
    parent(root, lock, false).map(|(dir, _)| dir)
}

pub(super) fn file(
    root: &RepositoryRoot,
    k: &Key,
    create_dirs: bool,
    lock: bool,
) -> io::Result<File> {
    let (dir, name) = parent(root, k, create_dirs)?;
    let flags = if lock {
        OFlags::RDWR | OFlags::CREATE
    } else {
        OFlags::RDONLY
    };
    let file: File = openat(
        &dir,
        name,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )?
    .into();
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}
pub(super) fn publish(root: &RepositoryRoot, k: &Key, b: &[u8]) -> io::Result<()> {
    let (dir, name) = parent(root, k, true)?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("random source unavailable"))?;
    let tmp = format!(".tmp-{}", critx_wire::sha256_hex(&nonce));
    let mut file: File = openat(
        &dir,
        &tmp,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?
    .into();
    let result = (|| -> io::Result<()> {
        file.write_all(b)?;
        file.sync_all()?;
        linkat(&dir, &tmp, &dir, name, AtFlags::empty())?;
        dir.sync_all()
    })();
    let removed = unlinkat(&dir, &tmp, AtFlags::empty());
    result?;
    removed?;
    Ok(())
}
