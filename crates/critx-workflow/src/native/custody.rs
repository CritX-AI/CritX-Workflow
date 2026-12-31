use super::{Error, Result, decode};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

/// Cooperating local-account custody; no hostile same-UID replacement claim.
#[derive(Debug)]
pub(super) struct Custody {
    pub root: PathBuf,
    pub uid: u32,
}
impl Custody {
    fn owner() -> Result<u32> {
        let uid = rustix::process::geteuid().as_raw();
        if uid == 0 || uid != rustix::process::getuid().as_raw() {
            return Err(Error::Custody);
        }
        Ok(uid)
    }
    #[cfg(feature = "durable-release")]
    pub fn inspect_root(root: &Path) -> Result<Option<Self>> {
        let uid = Self::owner()?;
        checked_path(root, uid, true)?;
        if !root.try_exists().map_err(|_| Error::Custody)? {
            return Ok(None);
        }
        Self::existing(root, uid).map(Some)
    }
    pub fn open(root: &Path, create: bool) -> Result<Self> {
        let uid = Self::owner()?;
        checked_path(root, uid, create)?;
        if create && !root.exists() {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root)
                .map_err(|_| Error::Custody)?;
        }
        Self::existing(root, uid)
    }
    fn existing(root: &Path, uid: u32) -> Result<Self> {
        let meta = fs::symlink_metadata(root).map_err(|_| Error::Custody)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
            return Err(Error::Custody);
        }
        Ok(Self {
            root: root.into(),
            uid,
        })
    }
    pub fn read(&self, name: &str, max: usize) -> Result<Vec<u8>> {
        private_file(&self.root.join(name), self.uid, max)
    }
    pub fn load<T: DeserializeOwned>(&self, name: &str, max: usize) -> Result<T> {
        decode(&self.read(name, max)?, max)
    }
    pub fn lock(&self) -> Result<File> {
        self.lock_named("administration.lock")
    }
    #[cfg(feature = "durable-release")]
    pub fn execution_lock(&self) -> Result<File> {
        self.lock_named("execution.lock")
    }
    fn lock_named(&self, name: &str) -> Result<File> {
        let path = self.root.join(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Error::Custody)?;
        checked_file(&path, &file, self.uid)?;
        file.try_lock().map_err(|_| Error::Conflict)?;
        Ok(file)
    }
    pub fn save(&self, name: &str, value: &impl Serialize, replace: bool) -> Result<()> {
        self.save_bytes(
            name,
            &critx_wire::canonical_json_bytes(value).map_err(|_| Error::Invalid)?,
            replace,
        )
    }
    pub fn save_bytes(&self, name: &str, bytes: &[u8], replace: bool) -> Result<()> {
        let directory = File::open(&self.root).map_err(|_| Error::Custody)?;
        let nonce = random()?;
        let pending = format!(".pending-{}", &nonce.as_str()[7..]);
        let path = self.root.join(&pending);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Error::Custody)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| Error::Unresolved)?;
        let result = if replace {
            self.read(name, super::MAX_INSTALLATION)?;
            rustix::fs::renameat(&directory, &pending, &directory, name)
        } else {
            rustix::fs::renameat_with(
                &directory,
                &pending,
                &directory,
                name,
                rustix::fs::RenameFlags::NOREPLACE,
            )
        };
        if let Err(e) = result {
            let _ = fs::remove_file(path);
            return Err(if e == rustix::io::Errno::EXIST {
                Error::Conflict
            } else {
                Error::Unresolved
            });
        }
        directory.sync_all().map_err(|_| Error::Unresolved)
    }
}
fn checked_path(path: &Path, uid: u32, allow_missing: bool) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error::Custody);
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        if matches!(part, Component::ParentDir | Component::CurDir) {
            return Err(Error::Custody);
        }
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(m)
                if !m.file_type().is_symlink()
                    && (m.uid() == 0 || m.uid() == uid)
                    && (m.mode() & 0o022 == 0 || m.uid() == 0 && m.mode() & 0o1000 != 0) =>
            {
                ()
            }
            Err(e)
                if allow_missing && current == path && e.kind() == std::io::ErrorKind::NotFound =>
            {
                ()
            }
            _ => return Err(Error::Custody),
        }
    }
    Ok(())
}
const fn private_mode(mode: u32) -> bool {
    mode & 0o077 == 0
}
fn checked_file(path: &Path, file: &File, uid: u32) -> Result<()> {
    let m = file.metadata().map_err(|_| Error::Custody)?;
    let p = fs::symlink_metadata(path).map_err(|_| Error::Custody)?;
    if !m.is_file()
        || p.file_type().is_symlink()
        || m.uid() != uid
        || !private_mode(m.mode())
        || m.nlink() != 1
        || (m.dev(), m.ino()) != (p.dev(), p.ino())
    {
        return Err(Error::Custody);
    }
    Ok(())
}
pub(super) fn private_file(path: &Path, uid: u32, max: usize) -> Result<Vec<u8>> {
    checked_path(path, uid, false)?;
    let file = File::open(path).map_err(|_| Error::Custody)?;
    checked_file(path, &file, uid)?;
    if file.metadata().map_err(|_| Error::Custody)?.len() > max as u64 {
        return Err(Error::Bound);
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage)?;
    if bytes.len() > max {
        return Err(Error::Bound);
    }
    Ok(bytes)
}
pub(super) fn random() -> Result<critx_wire::Digest> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| Error::Custody)?;
    Ok(critx_wire::Digest::from_bytes(&bytes))
}

#[cfg(kani)]
mod verification {
    #[kani::proof]
    fn private_native_custody_excludes_every_group_and_other_permission() {
        let mode: u32 = kani::any();
        let accepted = super::private_mode(mode);
        assert!(!accepted || mode & 0o044 == 0);
        assert!(!accepted || mode & 0o022 == 0);
        assert!(!accepted || mode & 0o011 == 0);
        assert!(accepted || mode & 0o077 != 0);
    }
}
