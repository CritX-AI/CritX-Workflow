use super::{HostFile, LocalError, Result};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Native-owned lookup scope for the two explicitly selected mapping helpers.
/// Serialized metadata never enrolls this value or authorizes execution.
#[derive(Clone)]
pub struct MappingHelpers {
    pub directory: PathBuf,
    pub uidmap: HostFile,
    pub gidmap: HostFile,
}
impl std::fmt::Debug for MappingHelpers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappingHelpers").finish_non_exhaustive()
    }
}
impl MappingHelpers {
    pub(crate) fn validate_metadata(&self) -> Result<()> {
        search_path(&self.directory)?;
        for file in [&self.uidmap, &self.gidmap] {
            search_path(&file.path)?;
            file.binding.validate()?;
            if file.binding.bytes > 512 * 1024 * 1024 {
                return Err(LocalError::Bound("mapping helper bytes"));
            }
        }
        Ok(())
    }
}
fn search_path(path: &Path) -> Result<()> {
    let value = path
        .to_str()
        .ok_or(LocalError::Invalid("non-UTF8 mapping helper path"))?;
    if !path.is_absolute()
        || value.len() > 4096
        || value.contains([':', '\n', '\r', '\0'])
        || value
            .split('/')
            .skip(1)
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(LocalError::Invalid(
            "relative, oversized or compound mapping helper path",
        ));
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl MappingHelpers {
    /// Exclusively creates a private directory and exact links. No executable is
    /// copied, installed, executed or granted privileges. Partial failures retain
    /// the newly owned directory and links for explicit owner reconciliation.
    pub fn create(directory: impl AsRef<Path>, uidmap: HostFile, gidmap: HostFile) -> Result<Self> {
        use std::{
            fs,
            os::unix::fs::{DirBuilderExt, symlink},
        };
        let helpers = Self {
            directory: directory.as_ref().to_path_buf(),
            uidmap,
            gidmap,
        };
        helpers.validate_metadata()?;
        let parent = helpers
            .directory
            .parent()
            .ok_or(LocalError::Invalid("mapping helper parent"))?;
        super::custody::directory_ancestry(parent)?;
        for file in [&helpers.uidmap, &helpers.gidmap] {
            executable(file)?;
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&helpers.directory)?;
        fs::File::open(parent)?.sync_all()?;
        // The only symlink admission in this scope: fixed names and exact native
        // targets, preserving the selected files' ordinary owner/set-ID semantics.
        symlink(&helpers.uidmap.path, helpers.directory.join("newuidmap"))?;
        symlink(&helpers.gidmap.path, helpers.directory.join("newgidmap"))?;
        fs::File::open(&helpers.directory)?.sync_all()?;
        helpers.validate()?;
        Ok(helpers)
    }

    /// Rechecks directory/ancestry, exact link population/targets and helper bytes.
    /// This is an owner-cooperating custody check, not defense against root or the
    /// enrolled account replacing paths between observation and execution.
    pub fn validate(&self) -> Result<()> {
        use std::{fs, os::unix::fs::MetadataExt};
        self.validate_metadata()?;
        super::custody::private_directory(&self.directory)?;
        let uid = rustix::process::geteuid().as_raw();
        let mut uidmap = false;
        let mut gidmap = false;
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let expected = if name == "newuidmap" && !uidmap {
                uidmap = true;
                &self.uidmap
            } else if name == "newgidmap" && !gidmap {
                gidmap = true;
                &self.gidmap
            } else {
                return Err(LocalError::Invalid("unexpected mapping helper entry"));
            };
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_symlink()
                || metadata.uid() != uid
                || fs::read_link(&path)? != expected.path
            {
                return Err(LocalError::Invalid("mapping helper link changed"));
            }
        }
        if !uidmap || !gidmap {
            return Err(LocalError::Invalid("missing mapping helper link"));
        }
        for file in [&self.uidmap, &self.gidmap] {
            executable(file)?;
        }
        Ok(())
    }

    /// Installs only this validated private directory as the host helper PATH.
    /// Callers must keep the container payload environment separately prebound.
    pub fn apply(&self, command: &mut Command) -> Result<()> {
        self.validate()?;
        command.env("PATH", &self.directory);
        Ok(())
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn executable(file: &HostFile) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    super::podman::verify(file)?;
    if std::fs::symlink_metadata(&file.path)?.mode() & 0o111 == 0 {
        return Err(LocalError::Invalid("mapping helper is not executable"));
    }
    Ok(())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
impl MappingHelpers {
    pub fn create(
        _directory: impl AsRef<Path>,
        _uidmap: HostFile,
        _gidmap: HostFile,
    ) -> Result<Self> {
        Err(LocalError::Unsupported(
            "mapping helpers require Linux x86_64",
        ))
    }
    pub fn validate(&self) -> Result<()> {
        Err(LocalError::Unsupported(
            "mapping helpers require Linux x86_64",
        ))
    }
    pub fn apply(&self, _command: &mut Command) -> Result<()> {
        Err(LocalError::Unsupported(
            "mapping helpers require Linux x86_64",
        ))
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[allow(
    clippy::unwrap_used,
    reason = "isolated bounded helper custody fixtures"
)]
pub(crate) mod tests {
    use super::*;
    use critx_state::runtime::ArtifactBinding;
    use critx_wire::Digest;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
        sync::atomic::{AtomicU64, Ordering},
    };

    pub(crate) struct Fixture {
        pub(crate) root: PathBuf,
        pub(crate) helpers: MappingHelpers,
    }
    impl Fixture {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "critx-mapping-helpers-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            let root = fs::canonicalize(root).unwrap();
            // These files exercise real filesystem custody without pretending to
            // be an installed helper implementation or ever executing a fixture.
            let uidmap = file(&root, "selected-uidmap", b"pinned uid mapping bytes");
            let gidmap = file(&root, "selected-gidmap", b"pinned gid mapping bytes");
            let helpers = MappingHelpers::create(root.join("lookup"), uidmap, gidmap).unwrap();
            Self { root, helpers }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    fn file(root: &Path, name: &str, bytes: &[u8]) -> HostFile {
        let path = root.join(name);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        HostFile {
            path,
            binding: ArtifactBinding {
                id: name.into(),
                format: "native-file/1".into(),
                digest: Digest::from_bytes(bytes),
                bytes: bytes.len() as u64,
            },
        }
    }
    #[test]
    fn exact_links_preserve_selected_file_identity_and_setid_mode() {
        let fixture = Fixture::new();
        let original = fs::metadata(&fixture.helpers.uidmap.path).unwrap();
        fs::set_permissions(
            &fixture.helpers.uidmap.path,
            fs::Permissions::from_mode(0o4755),
        )
        .unwrap();
        let second = MappingHelpers::create(
            fixture.root.join("second-lookup"),
            fixture.helpers.uidmap.clone(),
            fixture.helpers.gidmap.clone(),
        )
        .unwrap();
        assert_eq!(
            fs::metadata(second.directory.join("newuidmap"))
                .unwrap()
                .ino(),
            original.ino()
        );
        fixture.helpers.validate().unwrap();
        let linked = fs::metadata(fixture.helpers.directory.join("newuidmap")).unwrap();
        assert_eq!(original.ino(), linked.ino());
        assert_eq!(original.dev(), linked.dev());
        assert_eq!(linked.mode() & 0o7777, 0o4755);
        assert_eq!(linked.nlink(), 1);
        assert_eq!(
            fs::metadata(&fixture.helpers.directory).unwrap().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::read_link(fixture.helpers.directory.join("newuidmap")).unwrap(),
            fixture.helpers.uidmap.path
        );
    }
    #[test]
    fn creation_is_exclusive_and_keeps_existing_owned_evidence() {
        let fixture = Fixture::new();
        let marker = fixture.helpers.directory.join("evidence");
        fs::write(&marker, b"retain exact original bytes").unwrap();
        assert!(
            MappingHelpers::create(
                &fixture.helpers.directory,
                fixture.helpers.uidmap.clone(),
                fixture.helpers.gidmap.clone()
            )
            .is_err()
        );
        assert_eq!(fs::read(marker).unwrap(), b"retain exact original bytes");
        assert!(
            fs::symlink_metadata(fixture.helpers.directory.join("newuidmap"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    #[test]
    fn extra_missing_rebound_relative_and_regular_helper_entries_are_rejected() {
        let fixture = Fixture::new();
        let extra = fixture.helpers.directory.join("other");
        fs::write(&extra, b"unbound").unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::remove_file(extra).unwrap();
        let link = fixture.helpers.directory.join("newuidmap");
        fs::remove_file(&link).unwrap();
        assert!(fixture.helpers.validate().is_err());
        symlink(&fixture.helpers.gidmap.path, &link).unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::remove_file(&link).unwrap();
        symlink("../selected-uidmap", &link).unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"pinned uid mapping bytes").unwrap();
        assert!(fixture.helpers.validate().is_err());
    }
    #[test]
    fn helper_hash_change_nonexecutable_writable_and_linked_targets_are_rejected() {
        let fixture = Fixture::new();
        let mut wrong = fixture.helpers.clone();
        wrong.uidmap.binding.digest = Digest::from_bytes(b"different bytes");
        assert!(wrong.validate().is_err());
        fs::set_permissions(
            &fixture.helpers.uidmap.path,
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::set_permissions(
            &fixture.helpers.uidmap.path,
            fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::set_permissions(
            &fixture.helpers.uidmap.path,
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let extra = fixture.root.join("extra-hardlink");
        fs::hard_link(&fixture.helpers.uidmap.path, &extra).unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::remove_file(extra).unwrap();
        fs::write(&fixture.helpers.uidmap.path, b"changed uid mapping bytes").unwrap();
        assert!(fixture.helpers.validate().is_err());
    }
    #[test]
    fn inert_metadata_and_symlinked_native_targets_never_create_authority() {
        let fixture = Fixture::new();
        let mut metadata = fixture.helpers.clone();
        metadata.directory = fixture.root.join("not-created-by-metadata");
        assert!(metadata.validate().is_err());
        assert!(!metadata.directory.exists());
        metadata.uidmap.binding.digest = Digest::from_bytes(b"wrong binding");
        assert!(
            MappingHelpers::create(&metadata.directory, metadata.uidmap, metadata.gidmap).is_err()
        );
        assert!(!metadata.directory.exists());
        let selected = fixture.root.join("retained-selected-uidmap");
        fs::rename(&fixture.helpers.uidmap.path, &selected).unwrap();
        symlink(&selected, &fixture.helpers.uidmap.path).unwrap();
        assert!(fixture.helpers.validate().is_err());
        assert!(
            MappingHelpers::create(
                fixture.root.join("not-created-from-linked-target"),
                fixture.helpers.uidmap.clone(),
                fixture.helpers.gidmap.clone()
            )
            .is_err()
        );
        assert!(!fixture.root.join("not-created-from-linked-target").exists());
    }
    #[test]
    fn private_directory_replacement_permissions_and_unsafe_ancestry_are_rejected() {
        let fixture = Fixture::new();
        fs::set_permissions(
            &fixture.helpers.directory,
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(fixture.helpers.validate().is_err());
        fs::set_permissions(
            &fixture.helpers.directory,
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(fixture.helpers.validate().is_err());
        assert!(
            MappingHelpers::create(
                fixture.root.join("unsafe-child"),
                fixture.helpers.uidmap.clone(),
                fixture.helpers.gidmap.clone()
            )
            .is_err()
        );
        assert!(!fixture.root.join("unsafe-child").exists());
        fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o700)).unwrap();
        let original = fixture.root.join("original");
        fs::rename(&fixture.helpers.directory, &original).unwrap();
        symlink(&original, &fixture.helpers.directory).unwrap();
        assert!(fixture.helpers.validate().is_err());
    }
    #[test]
    fn compound_noncanonical_and_oversized_lookup_paths_are_rejected_before_creation() {
        let fixture = Fixture::new();
        for path in [
            PathBuf::from("relative"),
            fixture.root.join("scope:other"),
            fixture.root.join("scope\nother"),
            fixture.root.join("scope\0other"),
            fixture.root.join("x".repeat(4097)),
            fixture.root.join("missing/../lookup"),
        ] {
            assert!(
                MappingHelpers::create(
                    path,
                    fixture.helpers.uidmap.clone(),
                    fixture.helpers.gidmap.clone()
                )
                .is_err()
            );
        }
        let mut changed = fixture.helpers.clone();
        changed.directory = fixture.root.join("scope:other");
        assert!(changed.validate().is_err());
    }
    #[test]
    fn apply_replaces_any_lookup_path_with_the_exact_private_scope_and_fails_closed() {
        let fixture = Fixture::new();
        let mut command = Command::new("/never-executed");
        command
            .env_clear()
            .env("PATH", "/arbitrary:/inherited")
            .env("FIXED", "scalar");
        fixture.helpers.apply(&mut command).unwrap();
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == "PATH")
                .and_then(|(_, value)| value),
            Some(fixture.helpers.directory.as_os_str())
        );
        fs::remove_file(fixture.helpers.directory.join("newgidmap")).unwrap();
        let mut rejected = Command::new("/never-executed");
        rejected.env_clear();
        assert!(fixture.helpers.apply(&mut rejected).is_err());
        assert!(!rejected.get_envs().any(|(key, _)| key == "PATH"));
    }
    #[test]
    fn debug_does_not_expose_private_paths_or_bindings() {
        let fixture = Fixture::new();
        let debug = format!("{:?}", fixture.helpers);
        assert_eq!(debug, "MappingHelpers { .. }");
    }
}
