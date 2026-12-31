//! Qualified native storage: Linux and macOS descriptor-relative operations only.
//! Other targets return UnsupportedPlatform; they never use a path-based fallback.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use crate::storage::component;
    use crate::{Error, Result, Storage};
    use rustix::fs::{self, AtFlags, Dir, FlockOperation, Mode, OFlags, RenameFlags};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Component, Path};

    fn flags() -> OFlags {
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK
    }
    fn err(error: rustix::io::Errno) -> Error {
        Error::Io(std::io::Error::from_raw_os_error(error.raw_os_error()))
    }
    fn private_directory(file: &File) -> Result<()> {
        let m = file.metadata()?;
        if !m.is_dir()
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.mode() & 0o7777 != 0o700
        {
            return Err(Error::UnsafePath);
        }
        Ok(())
    }
    fn private_file(file: &File) -> Result<std::fs::Metadata> {
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.nlink() != 1
            || m.mode() & 0o7777 != 0o600
        {
            return Err(Error::UnsafePath);
        }
        Ok(m)
    }
    fn parent(path: &Path) -> Result<File> {
        if !path.is_absolute() || path.as_os_str().len() > 4096 {
            return Err(Error::UnsafePath);
        }
        let mut file = File::from(
            fs::openat(fs::CWD, "/", flags() | OFlags::DIRECTORY, Mode::empty()).map_err(err)?,
        );
        #[cfg(target_os = "macos")]
        let mut at_root = true;
        for item in path.components() {
            match item {
                Component::RootDir => {}
                Component::Normal(name) => {
                    #[cfg(target_os = "macos")]
                    if at_root && (name == "var" || name == "tmp") {
                        let expected: &[u8] = if name == "var" {
                            b"private/var"
                        } else {
                            b"private/tmp"
                        };
                        let link = fs::statat(&file, name, AtFlags::SYMLINK_NOFOLLOW)
                            .map_err(|_error| Error::UnsafePath)?;
                        if u64::from(link.st_uid) == 0
                            && fs::readlinkat(&file, name, Vec::new())
                                .is_ok_and(|target| target.as_bytes() == expected)
                        {
                            file = File::from(
                                fs::openat(
                                    &file,
                                    "private",
                                    flags() | OFlags::DIRECTORY,
                                    Mode::empty(),
                                )
                                .map_err(|_error| Error::UnsafePath)?,
                            );
                            let pm = file.metadata()?;
                            if pm.uid() != 0 || pm.mode() & 0o022 != 0 {
                                return Err(Error::UnsafePath);
                            }
                        }
                    }
                    #[cfg(target_os = "macos")]
                    {
                        at_root = false;
                    }
                    file = File::from(
                        fs::openat(&file, name, flags() | OFlags::DIRECTORY, Mode::empty())
                            .map_err(|_error| Error::UnsafePath)?,
                    );
                    let m = file.metadata()?;
                    if (m.uid() != 0 && m.uid() != rustix::process::geteuid().as_raw())
                        || (m.mode() & 0o022 != 0 && !(m.uid() == 0 && m.mode() & 0o1000 != 0))
                    {
                        return Err(Error::UnsafePath);
                    }
                }
                _ => return Err(Error::UnsafePath),
            }
        }
        private_directory(&file)?;
        Ok(file)
    }
    fn fresh_prefix() -> Result<String> {
        let mut entropy = [0u8; 32];
        getrandom::fill(&mut entropy)
            .map_err(|_error| Error::Io(std::io::Error::other("native entropy unavailable")))?;
        Ok(crate::hash(&entropy))
    }
    #[derive(Debug)]
    pub struct NativeStorage {
        parent: File,
        root: File,
        visible: String,
        #[cfg(feature = "sqlite-index")]
        root_path: std::path::PathBuf,
        staged: Option<String>,
        serial: u64,
        temporary_prefix: String,
    }
    impl NativeStorage {
        /// Actual OS custody identity. Logical bindings must not be used in its place.
        /// # Errors
        /// Refuses a directory that lost its private permissions or cannot be inspected.
        pub fn custody_identity(&self) -> Result<(u32, u64, u64)> {
            private_directory(&self.root)?;
            let metadata = self.root.metadata()?;
            Ok((metadata.uid(), metadata.dev(), metadata.ino()))
        }
        /// Trusted host path is a capability location, never portable archive identity.
        /// # Errors
        /// Rejects invalid components, unsafe parents and conflicting staging directories.
        pub fn stage(parent_path: &Path, destination: &str, fresh_stage_id: &str) -> Result<Self> {
            component(destination)?;
            component(fresh_stage_id)?;
            let staging = format!(".stage-{fresh_stage_id}");
            component(&staging)?;
            if staging == destination {
                return Err(Error::UnsafePath);
            }
            let parent = parent(parent_path)?;
            // Fail before staging when an existing destination (including symlink) exists.
            match fs::statat(&parent, destination, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => return Err(Error::Binding),
                Err(rustix::io::Errno::NOENT) => {}
                Err(_) => return Err(Error::UnsafePath),
            }
            fs::mkdirat(&parent, staging.as_str(), Mode::from_raw_mode(0o700)).map_err(err)?;
            let root = File::from(
                fs::openat(
                    &parent,
                    staging.as_str(),
                    flags() | OFlags::DIRECTORY,
                    Mode::empty(),
                )
                .map_err(err)?,
            );
            fs::fchmod(&root, Mode::from_raw_mode(0o700)).map_err(err)?;
            private_directory(&root)?;
            fs::flock(&root, FlockOperation::NonBlockingLockExclusive)
                .map_err(|_error| Error::Busy)?;
            parent.sync_all()?;
            Ok(Self {
                parent,
                root,
                visible: destination.into(),
                #[cfg(feature = "sqlite-index")]
                root_path: parent_path.join(destination),
                staged: Some(staging),
                serial: 0,
                temporary_prefix: fresh_prefix()?,
            })
        }
        /// # Errors
        /// Refuses missing, unsafe or already locked storage.
        pub fn open(parent_path: &Path, name: &str) -> Result<Self> {
            component(name)?;
            let parent = parent(parent_path)?;
            let root = File::from(
                fs::openat(&parent, name, flags() | OFlags::DIRECTORY, Mode::empty())
                    .map_err(|_error| Error::UnsafePath)?,
            );
            private_directory(&root)?;
            fs::flock(&root, FlockOperation::NonBlockingLockExclusive)
                .map_err(|_error| Error::Busy)?;
            Ok(Self {
                parent,
                root,
                visible: name.into(),
                #[cfg(feature = "sqlite-index")]
                root_path: parent_path.join(name),
                staged: None,
                serial: 0,
                temporary_prefix: fresh_prefix()?,
            })
        }
        fn write_atomic(&mut self, name: &str, bytes: &[u8], replace: bool) -> Result<()> {
            component(name)?;
            private_directory(&self.root)?;
            let temporary = format!(".pending-{}-{}", self.temporary_prefix, self.serial);
            self.serial = self.serial.checked_add(1).ok_or(Error::Limit)?;
            let mut file = File::from(
                fs::openat(
                    &self.root,
                    temporary.as_str(),
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                )
                .map_err(err)?,
            );
            let result = (|| {
                fs::fchmod(&file, Mode::from_raw_mode(0o600)).map_err(err)?;
                file.write_all(bytes)?;
                file.sync_all()?;
                if private_file(&file)?.len() != bytes.len() as u64 {
                    return Err(Error::Integrity);
                }
                if replace {
                    // Validate a prior head instead of silently replacing an unsafe link.
                    let _ = self.read(name, crate::MAX_METADATA_BYTES)?;
                }
                fs::renameat_with(
                    &self.root,
                    temporary.as_str(),
                    &self.root,
                    name,
                    if replace {
                        RenameFlags::empty()
                    } else {
                        RenameFlags::NOREPLACE
                    },
                )
                .map_err(err)?;
                self.root.sync_all()?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::unlinkat(&self.root, temporary.as_str(), AtFlags::empty());
            }
            result
        }
        #[cfg(feature = "redb-catalog")]
        pub(crate) fn new_catalog_file(&mut self) -> Result<(String, File)> {
            let name = format!(".catalog-{}-{}", self.temporary_prefix, self.serial);
            self.serial = self.serial.checked_add(1).ok_or(Error::Limit)?;
            let file = File::from(
                fs::openat(
                    &self.root,
                    name.as_str(),
                    OFlags::RDWR
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                )
                .map_err(err)?,
            );
            fs::fchmod(&file, Mode::from_raw_mode(0o600)).map_err(err)?;
            private_file(&file)?;
            Ok((name, file))
        }
        #[cfg(feature = "redb-catalog")]
        pub(crate) fn publish_catalog(&self, temporary: &str) -> Result<()> {
            match fs::openat(&self.root, "catalog.redb", flags(), Mode::empty()) {
                Ok(fd) => {
                    private_file(&File::from(fd))?;
                }
                Err(rustix::io::Errno::NOENT) => {}
                Err(_) => return Err(Error::UnsafePath),
            }
            fs::renameat(&self.root, temporary, &self.root, "catalog.redb").map_err(err)?;
            self.root.sync_all()?;
            Ok(())
        }
        #[cfg(feature = "redb-catalog")]
        pub(crate) fn catalog_file(&self) -> Result<File> {
            let file = File::from(
                fs::openat(
                    &self.root,
                    "catalog.redb",
                    OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                    Mode::empty(),
                )
                .map_err(err)?,
            );
            private_file(&file)?;
            Ok(file)
        }
    }
    impl Storage for NativeStorage {
        #[cfg(feature = "sqlite-index")]
        fn open_search_index(&self) -> Result<rusqlite::Connection> {
            use rusqlite::{Connection, OpenFlags};
            const NAME: &str = ".fts5.sqlite";
            // SQLite needs a pathname. Re-admit the directory and compare it to
            // the locked descriptor before opening the private sidecar (AoU-4).
            let check = parent(&self.root_path)?.metadata()?;
            if self.custody_identity()? != (check.uid(), check.dev(), check.ino()) {
                return Err(Error::UnsafePath);
            }
            let file = File::from(
                fs::openat(
                    &self.root,
                    NAME,
                    OFlags::CREATE
                        | OFlags::RDWR
                        | OFlags::NOFOLLOW
                        | OFlags::NONBLOCK
                        | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                )
                .map_err(|_io| Error::UnsafePath)?,
            );
            private_file(&file)?;
            let path = self.root_path.canonicalize()?.join(NAME);
            for sidecar in [
                ".fts5.sqlite-wal",
                ".fts5.sqlite-shm",
                ".fts5.sqlite-journal",
            ] {
                if !matches!(
                    fs::statat(&self.root, sidecar, AtFlags::SYMLINK_NOFOLLOW),
                    Err(rustix::io::Errno::NOENT)
                ) {
                    return Err(Error::UnsafePath);
                }
            }
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .map_err(|_db| Error::SearchIndex)
        }

        fn read(&self, name: &str, maximum: usize) -> Result<Option<Vec<u8>>> {
            component(name)?;
            private_directory(&self.root)?;
            let file = match fs::openat(&self.root, name, flags(), Mode::empty()) {
                Ok(fd) => File::from(fd),
                Err(rustix::io::Errno::NOENT) => return Ok(None),
                Err(_) => return Err(Error::UnsafePath),
            };
            let before = private_file(&file)?;
            let length = usize::try_from(before.len()).map_err(|_error| Error::Limit)?;
            crate::bound("archive object", "bytes", length, maximum)?;
            let mut bytes = Vec::with_capacity(length);
            (&file)
                .take(before.len().checked_add(1).ok_or(Error::Limit)?)
                .read_to_end(&mut bytes)?;
            let after = private_file(&file)?;
            if bytes.len() != length
                || (
                    before.dev(),
                    before.ino(),
                    before.len(),
                    before.mtime(),
                    before.mtime_nsec(),
                    before.ctime(),
                    before.ctime_nsec(),
                ) != (
                    after.dev(),
                    after.ino(),
                    after.len(),
                    after.mtime(),
                    after.mtime_nsec(),
                    after.ctime(),
                    after.ctime_nsec(),
                )
            {
                return Err(Error::Integrity);
            }
            Ok(Some(bytes))
        }
        fn put_immutable(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
            if let Some(existing) = self.read(name, bytes.len())? {
                if existing != bytes {
                    return Err(Error::Integrity);
                }
                return Ok(());
            }
            self.write_atomic(name, bytes, false)
        }
        fn replace_head(&mut self, bytes: &[u8]) -> Result<()> {
            self.write_atomic("head.json", bytes, true)
        }
        fn admit_creation(&self) -> Result<()> {
            if self.staged.is_none() {
                return Err(Error::UnsafePath);
            }
            private_directory(&self.root)?;
            let mut directory = Dir::read_from(&self.root).map_err(err)?;
            while let Some(entry) = directory.read() {
                let entry = entry.map_err(err)?;
                if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                    return Err(Error::Binding);
                }
            }
            Ok(())
        }
        fn publish(&mut self) -> Result<()> {
            let staging = self.staged.as_ref().ok_or(Error::UnsafePath)?;
            self.root.sync_all()?;
            fs::renameat_with(
                &self.parent,
                staging.as_str(),
                &self.parent,
                self.visible.as_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(err)?;
            self.parent.sync_all()?;
            self.staged = None;
            Ok(())
        }
    }
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use unix::NativeStorage;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[derive(Debug)]
pub struct NativeStorage;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl NativeStorage {
    pub fn custody_identity(&self) -> crate::Result<(u32, u64, u64)> {
        Err(crate::Error::UnsupportedPlatform)
    }
    pub fn stage(_: &std::path::Path, _: &str, _: &str) -> crate::Result<Self> {
        Err(crate::Error::UnsupportedPlatform)
    }
    pub fn open(_: &std::path::Path, _: &str) -> crate::Result<Self> {
        Err(crate::Error::UnsupportedPlatform)
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl crate::Storage for NativeStorage {
    fn read(&self, _: &str, _: usize) -> crate::Result<Option<Vec<u8>>> {
        Err(crate::Error::UnsupportedPlatform)
    }
    fn put_immutable(&mut self, _: &str, _: &[u8]) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }
    fn replace_head(&mut self, _: &[u8]) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }
    fn admit_creation(&self) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }
    fn publish(&mut self) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }
}
