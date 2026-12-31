use std::{
    borrow::Cow,
    ffi::OsStr,
    fs,
    io::Read as _,
    path::{Component, Path, PathBuf},
};

use crate::ToolingError;

/// Finite list bound shared by the closed evidence formats.
pub(crate) const MAX_EVIDENCE_ITEMS: usize = 256;
/// Byte bound of one evidence path or locator in the closed evidence formats.
pub(crate) const MAX_EVIDENCE_PATH_BYTES: usize = 512;

/// Where an evidence core reads the bytes a document binds: a checkout, read
/// file by file, or an exact supplied closure. One core serves both, so the
/// same document gets the same result and the same refusal from either.
pub(crate) trait ByteSource {
    /// Exact bounded bytes of one relative file, with the path refusals name.
    fn read(
        &self,
        relative: &Path,
        maximum: usize,
    ) -> Result<(PathBuf, Cow<'_, [u8]>), ToolingError>;
}

impl ByteSource for RepositoryRoot {
    fn read(
        &self,
        relative: &Path,
        maximum: usize,
    ) -> Result<(PathBuf, Cow<'_, [u8]>), ToolingError> {
        read_regular(self, relative, maximum).map(|(path, bytes)| (path, Cow::Owned(bytes)))
    }
}

impl ByteSource for critx_wire::ArtifactSet<'_> {
    fn read(
        &self,
        relative: &Path,
        maximum: usize,
    ) -> Result<(PathBuf, Cow<'_, [u8]>), ToolingError> {
        let name = relative
            .to_str()
            .ok_or_else(|| reject("key", "expected UTF-8 key"))?;
        let key = critx_wire::Key::parse(name).map_err(|_| reject(name, "invalid logical key"))?;
        let bytes = self
            .get(&key)
            .map_err(|_| ToolingError::missing_artifact(relative))?;
        if bytes.len() > maximum {
            return Err(reject(name, "regular-file input exceeds its byte bound"));
        }
        Ok((relative.to_owned(), Cow::Borrowed(bytes)))
    }
}
/// Read one regular file beneath the root, refusing symbolic links and more
/// than `maximum` bytes. Returns the resolved path and the exact bytes.
pub(crate) fn read_regular(
    root: &RepositoryRoot,
    input: &Path,
    maximum: usize,
) -> Result<(PathBuf, Vec<u8>), ToolingError> {
    let path = root.require_file(input)?;
    let metadata = fs::metadata(&path).map_err(|source| ToolingError::Io {
        path: path.clone(),
        source,
    })?;
    if metadata.len() > maximum as u64 {
        return Err(reject(
            input.display().to_string(),
            "regular-file input exceeds its byte bound",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|file| file.take(maximum as u64 + 1).read_to_end(&mut bytes))
        .map_err(|source| ToolingError::Io {
            path: path.clone(),
            source,
        })?;
    if bytes.len() > maximum {
        return Err(reject(
            input.display().to_string(),
            "regular-file input exceeds its byte bound",
        ));
    }
    Ok((path, bytes))
}

/// A bounded source-relative path of normal components only.
pub(crate) fn safe_relative(value: &str, field: &str) -> Result<PathBuf, ToolingError> {
    bounded_nonempty(value, field, MAX_EVIDENCE_PATH_BYTES)?;
    let candidate = Path::new(value);
    if value.contains('\\') || validate_relative_path(candidate).is_err() {
        return Err(reject(
            field,
            "path must contain only source-relative normal components",
        ));
    }
    Ok(candidate.to_owned())
}

pub(crate) fn identifier(value: &str, field: &str) -> Result<(), ToolingError> {
    critx_wire::validate_identifier(value, field)
        .map(|_| ())
        .map_err(|_| reject(field, "value is not a bounded identifier"))
}

pub(crate) fn bounded_nonempty(
    value: &str,
    field: &str,
    maximum: usize,
) -> Result<(), ToolingError> {
    critx_wire::validate_bounded_text(value, maximum, field)
        .map_err(|_| reject(field, "text is invalid or exceeds its bound"))?;
    if value.trim().is_empty() {
        return Err(reject(field, "text must not be empty"));
    }
    Ok(())
}

pub(crate) fn bounded_items(length: usize, field: &str) -> Result<(), ToolingError> {
    if length > MAX_EVIDENCE_ITEMS {
        return Err(reject(field, "list exceeds its finite bound"));
    }
    Ok(())
}

/// `sha256:` followed by exactly 64 lowercase hexadecimal characters.
pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn reject(path: impl Into<String>, reason: &'static str) -> ToolingError {
    ToolingError::InvalidDocument {
        path: path.into(),
        reason,
    }
}

/// A canonical root after lexical and filesystem checks.
#[derive(Clone, Debug)]
pub struct RepositoryRoot {
    canonical: PathBuf,
    pub(crate) overlay: Option<Box<Self>>,
    // The operator selects this once for the server, including implicit graph reads.
    pub(crate) read_only: bool,
}

impl RepositoryRoot {
    pub fn open(path: &Path) -> Result<Self, ToolingError> {
        open_impl(path, false)
    }

    /// Open an absolute repository root after the same lexical and filesystem checks as [`Self::open`].
    ///
    /// Absolute roots are accepted for native callers and the CLI when the caller
    /// already resolved their checkout location. Native Windows separators are
    /// accepted, including the canonical verbatim drive and UNC forms returned by
    /// `fs::canonicalize`. Every ancestor is
    /// still inspected with `symlink_metadata`; a symlinked ancestor, a lexical parent
    /// component and a non-directory root are rejected before canonicalization.
    pub fn open_absolute(path: &Path) -> Result<Self, ToolingError> {
        open_impl(path, true)
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }
}

fn open_impl(path: &Path, absolute: bool) -> Result<RepositoryRoot, ToolingError> {
    if absolute {
        if path.as_os_str().is_empty() {
            return Err(ToolingError::InvalidRelativePath {
                path: String::new(),
                reason: "path must not be empty",
            });
        }
        if !path.is_absolute() {
            return Err(ToolingError::InvalidRelativePath {
                path: path.display().to_string(),
                reason: "repository root must be absolute",
            });
        }
    } else {
        reject_non_relative(path, "repository root")?;
    }
    // Filesystem roots use native separators; artifact paths are validated
    // separately by `validate_relative_path`.
    #[cfg(not(windows))]
    reject_backslash(path)?;
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir => {
                return Err(ToolingError::PathEscapesRepository {
                    path: path.display().to_string(),
                });
            }
            Component::RootDir | Component::Prefix(_) if absolute => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(ToolingError::InvalidRelativePath {
                    path: path.display().to_string(),
                    reason: "repository root must contain only relative components",
                });
            }
        }
    }

    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => current.push(name),
            Component::CurDir => continue,
            Component::Prefix(prefix) if absolute => {
                current.push(prefix.as_os_str());
                // A Windows prefix alone (for example `\\?\C:`) is not
                // a directory. Probe it only after adding the root separator.
                continue;
            }
            Component::RootDir if absolute => current.push(component.as_os_str()),
            Component::RootDir | Component::Prefix(_) => {
                unreachable!("non-relative components were rejected above")
            }
            Component::ParentDir => unreachable!("parent components were rejected above"),
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(ToolingError::SymlinkRejected { path: current });
            }
            Ok(_) => {}
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ToolingError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    let metadata = fs::symlink_metadata(path).map_err(|source| ToolingError::Io {
        path: path.to_owned(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(ToolingError::InvalidRepositoryRoot {
            path: path.to_owned(),
        });
    }
    let canonical = fs::canonicalize(path).map_err(|source| ToolingError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(RepositoryRoot {
        canonical,
        overlay: None,
        read_only: false,
    })
}

impl RepositoryRoot {
    /// Resolve one existing or prospective repository-relative path.
    pub fn resolve(&self, relative: &Path) -> Result<PathBuf, ToolingError> {
        validate_relative_path(relative)?;
        let base = self.owner(relative)?;
        let candidate = base.canonical.join(relative);
        let mut current = base.canonical.clone();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Err(ToolingError::InvalidRelativePath {
                    path: relative.display().to_string(),
                    reason: "path contains a non-normal component",
                });
            };
            current.push(name);
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(ToolingError::SymlinkRejected { path: current });
                }
                Ok(metadata) if components.peek().is_some() && !metadata.is_dir() => {
                    return Err(ToolingError::PathEscapesRepository {
                        path: relative.display().to_string(),
                    });
                }
                Ok(_) => {}
                Err(source) if source.kind() == std::io::ErrorKind::NotFound => break,
                Err(source) => {
                    return Err(ToolingError::Io {
                        path: current,
                        source,
                    });
                }
            }
        }
        Ok(candidate)
    }

    pub fn require_file(&self, relative: &Path) -> Result<PathBuf, ToolingError> {
        let path = self.resolve(relative)?;
        let metadata = fs::symlink_metadata(&path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                // Absence is named by the key, as for supplied bytes; no host path.
                ToolingError::missing_artifact(relative)
            } else {
                ToolingError::Io {
                    path: path.clone(),
                    source,
                }
            }
        })?;
        if metadata.file_type().is_symlink() {
            return Err(ToolingError::SymlinkRejected { path });
        }
        if !metadata.is_file() {
            return Err(ToolingError::NotRegularFile { path });
        }
        Ok(path)
    }
}

fn reject_backslash(path: &Path) -> Result<(), ToolingError> {
    if path.as_os_str().as_encoded_bytes().contains(&b'\\') {
        return Err(ToolingError::InvalidRelativePath {
            path: path.display().to_string(),
            reason: "backslash is not a portable repository separator",
        });
    }
    Ok(())
}

#[cfg(windows)]
fn windows_component_has_forbidden_char(name: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;

    name.encode_wide()
        .any(|unit| unit < 0x20 || matches!(unit, 0x22 | 0x2a | 0x3c | 0x3e | 0x3f | 0x7c))
}

#[cfg(windows)]
fn windows_short_name_char(unit: u16) -> bool {
    // Unknown non-ASCII filename units remain alias candidates, never a bypass.
    unit > 0x7f
        || (unit <= 0x7f && (unit as u8).is_ascii_alphanumeric())
        || matches!(
            unit,
            0x21 | 0x23
                | 0x24
                | 0x25
                | 0x26
                | 0x27
                | 0x28
                | 0x29
                | 0x2b
                | 0x2c
                | 0x2d
                | 0x3b
                | 0x3d
                | 0x40
                | 0x5b
                | 0x5d
                | 0x5e
                | 0x60
                | 0x7b
                | 0x7d
                | 0x7e
        )
}

#[cfg(windows)]
fn has_windows_short_name_alias(name: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;

    let mut base_length = 0usize;
    let mut extension_length = 0usize;
    let mut prefix_length = 0usize;
    let mut digits_length = 0usize;
    let mut in_extension = false;
    let mut saw_tilde = false;

    for unit in name.encode_wide() {
        if unit == b'.' as u16 {
            if in_extension {
                return false;
            }
            in_extension = true;
            continue;
        }
        if in_extension {
            extension_length += 1;
            if extension_length > 3 || !windows_short_name_char(unit) {
                return false;
            }
        } else {
            base_length += 1;
            if base_length > 8 {
                return false;
            }
            if saw_tilde {
                if !(unit <= 0x7f && (unit as u8).is_ascii_digit()) {
                    return false;
                }
                digits_length += 1;
            } else if unit == b'~' as u16 {
                if prefix_length == 0 {
                    return false;
                }
                saw_tilde = true;
            } else if windows_short_name_char(unit) {
                prefix_length += 1;
            } else {
                return false;
            }
        }
    }

    saw_tilde && prefix_length > 0 && digits_length > 0 && (!in_extension || extension_length > 0)
}

fn reject_non_relative(path: &Path, field: &'static str) -> Result<(), ToolingError> {
    if path.as_os_str().is_empty() {
        return Err(ToolingError::InvalidRelativePath {
            path: String::new(),
            reason: "path must not be empty",
        });
    }
    if path.is_absolute() {
        return Err(ToolingError::InvalidRelativePath {
            path: path.display().to_string(),
            reason: if field == "repository root" {
                "repository root must be relative"
            } else {
                "path must be relative"
            },
        });
    }
    Ok(())
}

/// Spell a relative path derived by the filesystem adapter as a repository key.
/// Supplied keys must be validated as written, not passed through this conversion.
pub(crate) fn portable_relative(path: &Path) -> Result<PathBuf, ToolingError> {
    let mut key = String::with_capacity(path.as_os_str().len());
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(ToolingError::InvalidRelativePath {
                path: path.display().to_string(),
                reason: "path must contain only normal components",
            });
        };
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(
            name.to_str()
                .ok_or_else(|| ToolingError::InvalidRelativePath {
                    path: path.display().to_string(),
                    reason: "repository key must be UTF-8",
                })?,
        );
    }
    let key = PathBuf::from(key);
    validate_relative_path(&key)?;
    Ok(key)
}

pub fn validate_relative_path(path: &Path) -> Result<(), ToolingError> {
    reject_non_relative(path, "path")?;
    reject_backslash(path)?;
    if path.as_os_str().as_encoded_bytes().contains(&b':') {
        return Err(ToolingError::InvalidRelativePath {
            path: path.display().to_string(),
            reason: "alternate data streams are not portable artifact paths",
        });
    }
    for component in path.components() {
        match component {
            Component::Normal(value) if value != OsStr::new("") => {
                #[cfg(windows)]
                {
                    if windows_component_has_forbidden_char(value) {
                        return Err(ToolingError::InvalidRelativePath {
                            path: path.display().to_string(),
                            reason: "Windows path contains a forbidden filename character",
                        });
                    }
                    if has_windows_short_name_alias(value) {
                        return Err(ToolingError::InvalidRelativePath {
                            path: path.display().to_string(),
                            reason: "Windows short-name aliases are not admissible artifact paths",
                        });
                    }
                }
            }
            Component::ParentDir => {
                return Err(ToolingError::PathEscapesRepository {
                    path: path.display().to_string(),
                });
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ToolingError::InvalidRelativePath {
                    path: path.display().to_string(),
                    reason: "path must contain only normal components",
                });
            }
            Component::Normal(_) => {
                return Err(ToolingError::InvalidRelativePath {
                    path: path.display().to_string(),
                    reason: "path contains an empty component",
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        error::Error,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn create() -> Result<Self, Box<dyn Error>> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "critx-workflow-workspace-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn native_joins_produce_portable_keys_without_rewriting_supplied_names()
    -> Result<(), ToolingError> {
        let native = Path::new("dir").join("évidence.txt");
        assert_eq!(
            portable_relative(&native)?.to_str(),
            Some("dir/évidence.txt")
        );
        assert!(validate_relative_path(Path::new(r"dir\évidence.txt")).is_err());
        assert!(portable_relative(Path::new("../escape")).is_err());
        #[cfg(unix)]
        assert!(portable_relative(Path::new(r"dir\évidence.txt")).is_err());
        Ok(())
    }

    #[test]
    fn evidence_helpers_have_one_closed_definition() -> Result<(), Box<dyn Error>> {
        let digest = format!("sha256:{}", "0a".repeat(32));
        assert!(valid_digest(&digest));
        for invalid in [
            "",
            "sha256:0a",
            &digest.to_uppercase(),
            &digest[7..],
            &format!("{digest}0"),
        ] {
            assert!(!valid_digest(invalid), "{invalid}");
        }
        assert!(identifier("claim-one_2.b", "field").is_ok());
        for invalid in ["", "claim one", "claim/one", &"a".repeat(129)] {
            assert!(identifier(invalid, "field").is_err(), "{invalid}");
        }
        assert_eq!(
            safe_relative("dir/evidence.txt", "field")?,
            Path::new("dir/evidence.txt")
        );
        for invalid in [
            "",
            " ",
            "/absolute",
            "../escape",
            "dir/../escape",
            "dir\\file",
            "dir/a:b",
            &"a".repeat(513),
        ] {
            assert!(
                matches!(safe_relative(invalid, "field"), Err(error) if error.code() == crate::ErrorCode::InvalidDocument),
                "{invalid}"
            );
        }
        assert!(bounded_items(MAX_EVIDENCE_ITEMS, "field").is_ok());
        assert!(bounded_items(MAX_EVIDENCE_ITEMS + 1, "field").is_err());
        assert!(bounded_nonempty("text", "field", 4).is_ok());
        assert!(bounded_nonempty("texts", "field", 4).is_err());
        assert!(bounded_nonempty("  ", "field", 4).is_err());
        Ok(())
    }

    #[test]
    fn bounded_read_refuses_oversize_links_and_directories() -> Result<(), Box<dyn Error>> {
        let fixture = TempRoot::create()?;
        let root = RepositoryRoot::open_absolute(&fixture.0)?;
        fs::write(fixture.0.join("exact.txt"), b"12345678")?;
        fs::create_dir(fixture.0.join("directory"))?;
        let (path, bytes) = read_regular(&root, Path::new("exact.txt"), 8)?;
        assert_eq!(
            (path, bytes.as_slice()),
            (root.canonical_path().join("exact.txt"), &b"12345678"[..])
        );
        assert!(matches!(
            read_regular(&root, Path::new("exact.txt"), 7),
            Err(ToolingError::InvalidDocument { path, reason: "regular-file input exceeds its byte bound" }) if path == "exact.txt"
        ));
        assert!(matches!(
            read_regular(&root, Path::new("directory"), 8),
            Err(error) if error.code() == crate::ErrorCode::NotRegularFile
        ));
        assert!(matches!(
            read_regular(&root, Path::new("absent.txt"), 8),
            Err(error) if error.code() == crate::ErrorCode::MissingArtifact && error.to_string() == "artifact not supplied: \"absent.txt\""
        ));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(fixture.0.join("exact.txt"), fixture.0.join("link.txt"))?;
            assert!(matches!(
                read_regular(&root, Path::new("link.txt"), 8),
                Err(error) if error.code() == crate::ErrorCode::SymlinkRejected
            ));
        }
        // Both sources serve one core: the label is the resolved path or the key.
        let (label, bytes) = ByteSource::read(&root, Path::new("exact.txt"), 8)?;
        assert_eq!(
            (label, &*bytes),
            (root.canonical_path().join("exact.txt"), &b"12345678"[..])
        );
        let sealed = [critx_wire::SealedArtifact {
            key: "exact.txt",
            bytes: b"12345678",
        }];
        let set = critx_wire::ArtifactSet::new(&sealed, critx_wire::ArtifactLimits::default())?;
        let (label, bytes) = ByteSource::read(&set, Path::new("exact.txt"), 8)?;
        assert_eq!(
            (label.as_path(), &*bytes),
            (Path::new("exact.txt"), &b"12345678"[..])
        );
        assert!(ByteSource::read(&set, Path::new("exact.txt"), 7).is_err());
        assert!(ByteSource::read(&set, Path::new("absent.txt"), 8).is_err());
        Ok(())
    }

    #[test]
    fn alternate_stream_paths_are_rejected_on_every_platform() {
        for path in ["mc.yaml::$DATA", "carrier.txt:hidden", "dir/a:b"] {
            assert!(validate_relative_path(Path::new(path)).is_err(), "{path}");
        }
        assert!(validate_relative_path(Path::new("dir/evidence.json")).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn short_name_aliases_are_rejected_before_resolution() {
        for path in [
            "SECRET~1/token.txt",
            "HIDDEN~1.TXT",
            "dir/ABC~12.JSO",
            "é~1.txt",
        ] {
            assert!(validate_relative_path(Path::new(path)).is_err(), "{path}");
        }
        for path in [
            "named~draft/evidence.json",
            "plan~2026.json",
            "v1~2 notes/plan.json",
            "dir/ABC~12.JSON",
        ] {
            assert!(validate_relative_path(Path::new(path)).is_ok(), "{path}");
        }
    }

    #[test]
    fn relative_open_accepts_default_root_without_changing_process_directory()
    -> Result<(), Box<dyn Error>> {
        let before = std::env::current_dir()?;
        let expected = before.canonicalize()?;
        let root = RepositoryRoot::open(Path::new("."))?;
        assert_eq!(root.canonical_path(), expected.as_path());
        assert_eq!(std::env::current_dir()?, before);
        Ok(())
    }

    #[test]
    fn absolute_open_is_distinct_from_relative_open_and_rejects_lexical_escape()
    -> Result<(), Box<dyn Error>> {
        let fixture = TempRoot::create()?;
        let absolute = fixture.0.canonicalize()?;

        let root = RepositoryRoot::open_absolute(&absolute)?;
        assert_eq!(root.canonical_path(), absolute.as_path());
        assert!(matches!(
            RepositoryRoot::open(&absolute),
            Err(error) if error.code() == crate::ErrorCode::InvalidRelativePath
        ));
        // Appending raw bytes preserves `..`; PathBuf::join can normalize it
        // away when its Windows base already has a verbatim prefix.
        let mut escape = absolute.as_os_str().to_os_string();
        escape.push(std::path::MAIN_SEPARATOR_STR);
        escape.push("..");
        assert!(matches!(
            RepositoryRoot::open_absolute(Path::new(&escape)),
            Err(error) if error.code() == crate::ErrorCode::PathEscapesRepository
        ));
        #[cfg(not(windows))]
        {
            // Off Windows a backslash is an ordinary byte that would make an
            // absolute root non-portable.
            assert!(matches!(
                RepositoryRoot::open_absolute(Path::new("/tmp/critx\\checkout")),
                Err(error) if error.code() == crate::ErrorCode::InvalidRelativePath
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn absolute_open_accepts_native_and_verbatim_windows_roots() -> Result<(), Box<dyn Error>> {
        let fixture = TempRoot::create()?;
        let verbatim = fixture.0.canonicalize()?;

        // `fs::canonicalize` output on Windows is a verbatim `\\?\` path with
        // backslash separators; native callers must be able to reopen it.
        let root = RepositoryRoot::open_absolute(&verbatim)?;
        assert_eq!(root.canonical_path(), verbatim.as_path());

        // The same location expressed with plain native separators.
        let native = fixture.0.clone();
        assert!(native.to_string_lossy().contains('\\'));
        let root = RepositoryRoot::open_absolute(&native)?;
        assert_eq!(root.canonical_path(), verbatim.as_path());

        // Lexical `..` stays rejected for both native forms, including
        // verbatim input the filesystem would otherwise normalize.
        for base in [&native, &verbatim] {
            let mut escape = base.as_os_str().to_os_string();
            escape.push(r"\..\sibling");
            assert!(matches!(
                RepositoryRoot::open_absolute(Path::new(&escape)),
                Err(error) if error.code() == crate::ErrorCode::PathEscapesRepository
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn native_relative_roots_keep_artifact_paths_portable() -> Result<(), Box<dyn Error>> {
        let fixture = TempRoot(PathBuf::from(format!(
            ".workspace-native-{}",
            std::process::id()
        )));
        let checkout = fixture.0.join("checkout");
        fs::create_dir_all(checkout.join("records"))?;
        fs::write(
            checkout.join("records").join("artifact.txt"),
            b"selected bytes",
        )?;
        let root = RepositoryRoot::open(&checkout)?;
        assert_eq!(root.canonical_path(), checkout.canonicalize()?);
        assert_eq!(
            fs::read(root.require_file(Path::new("records/artifact.txt"))?)?,
            b"selected bytes"
        );
        assert!(root.resolve(Path::new(r"records\artifact.txt")).is_err());
        for invalid_root in [r"C:checkout", r"\checkout", r"checkout\..\outside"] {
            assert!(RepositoryRoot::open(Path::new(invalid_root)).is_err());
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn portable_relative_validation_rejects_windows_root_forms() -> Result<(), Box<dyn Error>> {
        for path in [
            r"\\?\C:\records\artifact.json",
            r"C:\records\artifact.json",
            r"\\server\share\records\artifact.json",
            r"C:records\artifact.json",
            "records\\artifact.json",
        ] {
            assert!(
                matches!(
                    validate_relative_path(Path::new(path)),
                    Err(error) if error.code() == crate::ErrorCode::InvalidRelativePath
                ),
                "expected non-portable form {path} to be rejected"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn absolute_open_rejects_symlinked_ancestor() -> Result<(), Box<dyn Error>> {
        let fixture = TempRoot::create()?;
        let actual = fixture.0.join("actual");
        let linked = fixture.0.join("linked");
        fs::create_dir(&actual)?;
        std::os::unix::fs::symlink(&actual, &linked)?;

        assert!(matches!(
            RepositoryRoot::open_absolute(&linked.join("checkout")),
            Err(error) if error.code() == crate::ErrorCode::SymlinkRejected
        ));
        let leaf_target = fixture.0.join("leaf-target");
        let leaf = fixture.0.join("leaf");
        fs::create_dir(&leaf_target)?;
        std::os::unix::fs::symlink(&leaf_target, &leaf)?;
        assert!(matches!(
            RepositoryRoot::open_absolute(&leaf),
            Err(error) if error.code() == crate::ErrorCode::SymlinkRejected
        ));
        Ok(())
    }
}
