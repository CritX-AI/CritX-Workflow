use super::{LocalError, Result};
use critx_state::runtime::{ArtifactBinding, MAX_ARTIFACTS};
use critx_wire::Digest;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

/// Native-owned paths. Output and scratch MUST be separate, freshly allocated
/// tmpfs mounts whose *whole filesystem* capacity is no larger than their bound.
/// The runner never mounts filesystems or silently substitutes polling for quotas.
#[derive(Debug)]
pub struct OwnedRoots {
    pub(crate) work: PathBuf,
    pub(crate) output: PathBuf,
    pub(crate) scratch: PathBuf,
}
fn separate_filesystems(work: &Path, output: &Path, scratch: &Path) -> Result<()> {
    let work = fs::metadata(work)?.dev();
    let output = fs::metadata(output)?.dev();
    let scratch = fs::metadata(scratch)?.dev();
    if work == output || work == scratch || output == scratch {
        return Err(LocalError::Invalid(
            "work, output and scratch must not share quota",
        ));
    }
    Ok(())
}
impl OwnedRoots {
    /// Native execution setup after Ready, never compile/plan. Filesystem checks
    /// run off Tokio workers; no filesystem is mounted or installation changed.
    pub async fn claim_async(
        work: PathBuf,
        output: PathBuf,
        scratch: PathBuf,
        output_bytes: u64,
        scratch_bytes: u64,
    ) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            Self::claim(work, output, scratch, output_bytes, scratch_bytes)
        })
        .await
        .map_err(|_| LocalError::Invalid("native root custody task unavailable"))?
    }
    pub fn claim(
        work: PathBuf,
        output: PathBuf,
        scratch: PathBuf,
        output_bytes: u64,
        scratch_bytes: u64,
    ) -> Result<Self> {
        for path in [&work, &output, &scratch] {
            private_directory(path)?;
            if fs::read_dir(path)?.next().is_some() {
                return Err(LocalError::Invalid("workspace is not fresh"));
            }
        }
        for (a, b) in [(&work, &output), (&work, &scratch), (&output, &scratch)] {
            if a.starts_with(b) || b.starts_with(a) {
                return Err(LocalError::Invalid("overlapping workspace roots"));
            }
        }
        bounded_tmpfs(&output, output_bytes)?;
        bounded_tmpfs(&scratch, scratch_bytes)?;
        separate_filesystems(&work, &output, &scratch)?;
        Ok(Self {
            work,
            output,
            scratch,
        })
    }
    pub(crate) fn recheck(&self, output_bytes: u64, scratch_bytes: u64) -> Result<()> {
        for path in [&self.work, &self.output, &self.scratch] {
            private_directory(path)?;
            if fs::read_dir(path)?.next().is_some() {
                return Err(LocalError::Invalid("workspace changed before execution"));
            }
        }
        bounded_tmpfs(&self.output, output_bytes)?;
        bounded_tmpfs(&self.scratch, scratch_bytes)?;
        separate_filesystems(&self.work, &self.output, &self.scratch)?;
        Ok(())
    }
    pub(crate) fn stage<'a>(
        &self,
        references: impl Iterator<Item = &'a ArtifactBinding>,
        sources: &critx_wire::ArtifactSet<'_>,
    ) -> Result<()> {
        let inputs = self.work.join("inputs");
        fs::DirBuilder::new().mode(0o700).create(&inputs)?;
        for (index, reference) in references.enumerate() {
            if index >= MAX_ARTIFACTS {
                return Err(LocalError::Bound("input inventory"));
            }
            let bytes = reference.bound(sources)?;
            let path = inputs.join(&reference.digest.as_str()[7..]);
            if path.exists() {
                if read_binding(&path, reference.bytes)?
                    != (reference.digest.clone(), reference.bytes)
                {
                    return Err(LocalError::Invalid("staged input mismatch"));
                }
                continue;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o400)
                .open(path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        File::open(inputs)?.sync_all()?;
        Ok(())
    }
    pub(crate) fn seal(&self, run_key: &str) -> Result<()> {
        // Persistent native single-use marker: a consumed root cannot replay a permit.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(self.work.join("delivery"))?;
        file.write_all(run_key.as_bytes())?;
        file.sync_all()?;
        File::open(&self.work)?.sync_all()?;
        Ok(())
    }
}
pub(crate) fn private_directory(path: &Path) -> Result<()> {
    if !path.is_absolute() || fs::canonicalize(path)? != path {
        return Err(LocalError::Invalid("noncanonical native path"));
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o7777 != 0o700
    {
        return Err(LocalError::Invalid("workspace ownership or permissions"));
    }
    directory_ancestry(path)
}
/// Canonical root/current-owner ancestry; only root-owned sticky directories may
/// be group/other writable. No third-party owner or symlink component is trusted.
pub(crate) fn directory_ancestry(path: &Path) -> Result<()> {
    if !path.is_absolute() || fs::canonicalize(path)? != path {
        return Err(LocalError::Invalid(
            "noncanonical native directory ancestry",
        ));
    }
    for ancestor in path.ancestors() {
        let m = fs::symlink_metadata(ancestor)?;
        if !m.is_dir() || !trusted_ancestor(m.uid(), m.mode(), rustix::process::geteuid().as_raw())
        {
            return Err(LocalError::Invalid("writable workspace ancestor"));
        }
    }
    Ok(())
}
fn trusted_ancestor(owner: u32, mode: u32, current: u32) -> bool {
    (owner == 0 || owner == current) && (mode & 0o022 == 0 || owner == 0 && mode & 0o1000 != 0)
}

fn bounded_tmpfs(path: &Path, maximum: u64) -> Result<()> {
    const TMPFS_MAGIC: i64 = 0x0102_1994;
    let stat = rustix::fs::statfs(path)?;
    let block_size =
        u64::try_from(stat.f_bsize).map_err(|_| LocalError::Bound("filesystem block size"))?;
    let capacity = stat
        .f_blocks
        .checked_mul(block_size)
        .ok_or(LocalError::Bound("filesystem capacity"))?;
    if stat.f_type != TMPFS_MAGIC || capacity == 0 || capacity > maximum {
        return Err(LocalError::Unsupported(
            "dedicated bounded tmpfs mount required",
        ));
    }
    Ok(())
}
pub(crate) fn leaf(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || Path::new(value)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(LocalError::Invalid("unsafe output name"));
    }
    Ok(())
}
pub(crate) fn regular(path: &Path, maximum: u64) -> Result<File> {
    // O_NOFOLLOW closes the leaf-link race; qualified owned ancestors remain a
    // cooperating-owner boundary, not protection against the account's owner.
    let file = File::from(rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > maximum {
        return Err(LocalError::Invalid("nonregular, linked or oversized file"));
    }
    Ok(file)
}
pub(crate) fn read_binding(path: &Path, maximum: u64) -> Result<(Digest, u64)> {
    let file = regular(path, maximum)?;
    let before = file.metadata()?;
    let digest = Digest::from_reader((&file).take(maximum.saturating_add(1)))?;
    let after = file.metadata()?;
    if before.len() != after.len()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
        || after.len() > maximum
    {
        return Err(LocalError::Invalid(
            "file mutated during custody observation",
        ));
    }
    Ok((digest, after.len()))
}
pub(crate) fn read_body(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    regular(path, maximum)?
        .take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err(LocalError::Bound("output body"));
    }
    Ok(bytes)
}
pub(crate) fn copy_tool(
    source: &Path,
    destination: &Path,
    binding: &ArtifactBinding,
) -> Result<()> {
    let input = regular(source, binding.bytes)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o500)
        .open(destination)?;
    let copied = std::io::copy(
        &mut input.take(binding.bytes.saturating_add(1)),
        &mut output,
    )?;
    output.sync_all()?;
    fs::set_permissions(destination, fs::Permissions::from_mode(0o500))?;
    if copied != binding.bytes
        || read_binding(destination, binding.bytes)? != (binding.digest.clone(), binding.bytes)
    {
        return Err(LocalError::Invalid("executable copy binding"));
    }
    let mut magic = [0u8; 4];
    regular(destination, binding.bytes)?.read_exact(&mut magic)?;
    if magic != *b"\x7fELF" {
        return Err(LocalError::Unsupported(
            "only pinned native ELF entrypoints are supported",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "isolated bounded custody regression fixtures"
)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::symlink,
        sync::atomic::{AtomicU64, Ordering},
    };
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "critx-local-custody-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn directory_ancestry_rejects_third_party_even_when_private_or_sticky() {
        // Ownership branches are exercised without privileged chown or probes.
        assert!(!trusted_ancestor(2000, 0o700, 1000));
        assert!(!trusted_ancestor(2000, 0o1777, 1000));
        assert!(!trusted_ancestor(1000, 0o1777, 1000));
        assert!(!trusted_ancestor(0, 0o777, 1000));
        assert!(trusted_ancestor(0, 0o1777, 1000));
        assert!(trusted_ancestor(0, 0o755, 1000));
        assert!(trusted_ancestor(1000, 0o700, 1000));
    }
    #[test]
    fn output_bound_is_checked_before_reading_and_never_returns_a_truncated_success() {
        let root = Root::new();
        let path = root.0.join("output");
        fs::write(&path, b"123456789").unwrap();
        assert!(read_body(&path, 8).is_err());
        assert_eq!(read_body(&path, 9).unwrap(), b"123456789");
    }
    #[test]
    fn links_and_directories_cannot_be_collected_as_output_bodies() {
        let root = Root::new();
        let file = root.0.join("file");
        fs::write(&file, b"body").unwrap();
        let link = root.0.join("link");
        symlink(&file, &link).unwrap();
        assert!(read_body(&link, 64).is_err());
        assert!(read_body(&root.0, 64).is_err());
        let hard = root.0.join("hard");
        fs::hard_link(&file, &hard).unwrap();
        assert!(read_body(&file, 64).is_err());
        assert!(read_body(&hard, 64).is_err());
    }
    #[test]
    fn output_names_are_flat_native_leaves() {
        for name in [
            "",
            ".",
            "..",
            "../outside",
            "/absolute",
            "nested/file",
            "a,b",
            "a\nb",
        ] {
            assert!(leaf(name).is_err(), "{name:?}");
        }
        assert!(leaf("check-result.json").is_ok());
    }
    #[test]
    fn pinned_tool_copy_rejects_mutated_bytes_and_script_entrypoints() {
        let root = Root::new();
        let source = root.0.join("source");
        let bytes = b"#!not-an-allowed-interpreter\n";
        fs::write(&source, bytes).unwrap();
        let mut binding = ArtifactBinding {
            id: "tool".into(),
            format: "native-elf/1".into(),
            digest: Digest::from_bytes(bytes),
            bytes: bytes.len() as u64,
        };
        assert!(matches!(
            copy_tool(&source, &root.0.join("copy"), &binding),
            Err(LocalError::Unsupported(_))
        ));
        binding.digest = Digest::from_bytes(b"different");
        assert!(matches!(
            copy_tool(&source, &root.0.join("other"), &binding),
            Err(LocalError::Invalid(_))
        ));
    }
    #[test]
    fn durable_delivery_marker_cannot_be_reused() {
        let root = Root::new();
        // This test exercises only marker durability, never claims a quota or spawns.
        let roots = OwnedRoots {
            work: root.0.clone(),
            output: root.0.join("unused-output"),
            scratch: root.0.join("unused-scratch"),
        };
        roots.seal("original-native-delivery").unwrap();
        assert!(roots.seal("original-native-delivery").is_err());
        assert!(roots.seal("another-delivery").is_err());
    }
}
