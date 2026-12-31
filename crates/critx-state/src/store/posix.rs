//! Existing create-new, rename and directory-sync contract.
use super::{
    Component, Error, File, FilePublication, OpenOptions, Path, PathBuf, Result, Write, fs,
};
use std::io;

pub(super) fn open_root(root: &Path) -> Result<PathBuf> {
    if root.exists() && fs::symlink_metadata(root)?.file_type().is_symlink() {
        return Err(Error::Invalid("symlink store root"));
    }
    fs::create_dir_all(root)?;
    Ok(fs::canonicalize(root)?)
}

pub(super) fn object_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(Error::Invalid("unsafe store path"));
    }
    let mut p = root.to_path_buf();
    for part in rel.components() {
        p.push(part.as_os_str());
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => return Err(Error::Invalid("store symlink")),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(p)
}

pub(super) fn read_file(path: &Path) -> io::Result<File> {
    File::open(path)
}
pub(super) fn create_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new().create_new(true).write(true).open(path)
}
pub(super) fn remove_lock(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}
pub(super) fn open_stage(path: &Path) -> io::Result<File> {
    File::create(path)
}

pub(super) struct Native;
impl FilePublication for Native {
    fn write_once(_: &super::FileStore, path: &Path, bytes: &[u8]) -> Result<()> {
        match OpenOptions::new().create_new(true).write(true).open(path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                Ok(file.sync_all()?)
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn replace(stage: &Path, destination: &Path) -> io::Result<()> {
        fs::rename(stage, destination)?;
        File::open(destination.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
    }
}
