use crate::progress::producer::RepositoryBinding;
use crate::{Error, Result};
use critx_wire::Digest;
#[cfg(target_os = "linux")]
use std::path::Component;
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

/// Native, explicit local repository selection. Artifact locators never open roots.
#[derive(Debug)]
pub struct SourceRoot {
    #[cfg(target_os = "linux")]
    directory: File,
    identity: (u64, u64),
}
impl SourceRoot {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{Mode, OFlags, openat};
            use std::os::unix::fs::MetadataExt;
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(Error::Invalid("absolute native source root required"));
            }
            let mut directory = File::open("/")?;
            for part in path.components() {
                match part {
                    Component::RootDir => {}
                    Component::Normal(name) => {
                        directory = openat(
                            &directory,
                            name,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                        )
                        .map(File::from)
                        .map_err(std::io::Error::from)?;
                    }
                    _ => return Err(Error::Invalid("native source root traversal")),
                }
            }
            let metadata = directory.metadata()?;
            Ok(Self {
                directory,
                identity: (metadata.dev(), metadata.ino()),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            Err(Error::Invalid(
                "native progress receiver requires Linux custody and BOOTTIME",
            ))
        }
    }
    pub(super) fn identity(&self) -> (u64, u64) {
        self.identity
    }
    fn open_file(&self, path: &str) -> Result<File> {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{Mode, OFlags, openat};
            if path.is_empty()
                || path.contains(['\\', ':', '\0'])
                || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(Error::Invalid("relative confined source locator required"));
            }
            let mut names = Path::new(path).components().peekable();
            // Holding each directory FD prevents path replacement from redirecting traversal.
            let mut directory = self.directory.try_clone()?;
            while let Some(part) = names.next() {
                let Component::Normal(name) = part else {
                    return Err(Error::Invalid("source component"));
                };
                let last = names.peek().is_none();
                let flags = OFlags::RDONLY
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC
                    | OFlags::NONBLOCK
                    | if last {
                        OFlags::empty()
                    } else {
                        OFlags::DIRECTORY
                    };
                let next = File::from(
                    openat(&directory, name, flags, Mode::empty()).map_err(std::io::Error::from)?,
                );
                if last {
                    if !next.metadata()?.is_file() {
                        return Err(Error::Invalid("source must be a regular file"));
                    }
                    return Ok(next);
                }
                directory = next;
            }
            Err(Error::Invalid("source locator"))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            Err(Error::Invalid(
                "native progress receiver requires Linux custody and BOOTTIME",
            ))
        }
    }
    pub(super) fn read(&self, path: &str, maximum: u64) -> Result<Vec<u8>> {
        let mut file = self.open_file(path)?;
        let before = file.metadata()?;
        if before.len() > maximum {
            return Err(Error::Capacity("progress source bytes"));
        }
        let size = usize::try_from(before.len())
            .map_err(|_| Error::Capacity("progress source address space"))?;
        let mut bytes = Vec::with_capacity(size);
        (&mut file)
            .take(
                maximum
                    .checked_add(1)
                    .ok_or(Error::Capacity("progress read bound"))?,
            )
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > maximum
            || !same_file(&before, &file.metadata()?)
            || bytes.len() as u64 != before.len()
        {
            return Err(Error::Invalid("source changed during read"));
        }
        Ok(bytes)
    }
    fn verify(&self, binding: &RepositoryBinding, retain: bool) -> Result<Option<Vec<u8>>> {
        let mut file = self.open_file(&binding.path)?;
        let before = file.metadata()?;
        if before.len() != binding.bytes {
            return Err(Error::Invalid("source byte length"));
        }
        let (digest, retained) = if retain {
            if binding.bytes > 8 * 1024 * 1024 {
                return Err(Error::Capacity("qualification input bytes"));
            }
            let mut bytes = Vec::with_capacity(binding.bytes as usize);
            (&mut file)
                .take(binding.bytes + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 != binding.bytes {
                return Err(Error::Invalid("qualification source length changed"));
            }
            (Digest::from_bytes(&bytes), Some(bytes))
        } else {
            (
                Digest::from_reader(
                    (&mut file).take(
                        binding
                            .bytes
                            .checked_add(1)
                            .ok_or(Error::Capacity("source size"))?,
                    ),
                )?,
                None,
            )
        };
        if digest != binding.sha256.to_artifact_digest() || !same_file(&before, &file.metadata()?) {
            return Err(Error::Invalid("source raw digest or concurrent mutation"));
        }
        Ok(retained)
    }
}
#[cfg(target_os = "linux")]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
#[cfg(not(target_os = "linux"))]
fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    false
}

/// Root names are enrolled by the native host, independently of producer bytes.
#[derive(Debug, Default)]
pub struct Repositories {
    roots: BTreeMap<String, SourceRoot>,
}
impl Repositories {
    pub fn new(roots: BTreeMap<String, SourceRoot>) -> Result<Self> {
        if roots.is_empty()
            || roots.len() > 64
            || roots.keys().any(|id| id.is_empty() || id.len() > 128)
        {
            return Err(Error::Invalid("native repository enrollment"));
        }
        Ok(Self { roots })
    }
    pub(super) fn verify(
        &self,
        binding: &RepositoryBinding,
        retain: bool,
    ) -> Result<Option<Vec<u8>>> {
        self.roots
            .get(&binding.repository)
            .ok_or(Error::Invalid("unenrolled source repository"))?
            .verify(binding, retain)
    }
}
