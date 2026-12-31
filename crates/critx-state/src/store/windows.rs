//! Local NTFS, cooperating writers and stable, host-selected directory anchors.
use super::{
    Component, Error, File, FilePublication, OpenOptions, Path, PathBuf, Result, Write, checkpoint,
    fs,
};
use std::{
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Prefix,
    time::Duration,
};

const REPARSE_POINT: u32 = 0x400;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const SHARE_READ_DELETE: u32 = 1 | 4;

fn wait() {
    #[cfg(test)]
    RETRY_WAITS.set(RETRY_WAITS.get() + 1);
    std::thread::sleep(Duration::from_millis(10));
}

#[cfg(test)]
thread_local! { pub(super) static RETRY_WAITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

fn sharing<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    Native::retry((), false, |()| operation().map_err(|e| (e, ())), wait)
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match sharing(|| fs::symlink_metadata(path)) {
        Ok(m) if m.file_attributes() & REPARSE_POINT != 0 => Err(Error::Invalid(
            "store reparse point; choose a real directory or file",
        )),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn require_drive(path: &Path) -> Result<()> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(Error::Invalid("store needs an absolute local drive path"));
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(Error::Invalid("store needs an absolute local drive path"));
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(Error::Invalid(
            "store needs an absolute local drive path without traversal",
        ));
    }
    // A drive letter may be a mapped network share. Check before looking up its directories.
    #[link(name = "kernel32")]
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: Win32 drive-type query has no std equivalent"
    )]
    // SAFETY: matches the kernel32 GetDriveTypeW ABI (LPCWSTR -> UINT).
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: distinguish a local drive from a mapped share"
    )]
    // SAFETY: drive is a live NUL-terminated UTF-16 drive root; the call does not retain it.
    let kind = unsafe { GetDriveTypeW(drive.as_ptr()) };
    if !matches!(kind, 2 | 3 | 6) {
        // Local removable, fixed or RAM disk.
        return Err(Error::Invalid(
            "store needs a local drive, not a remote or unavailable volume",
        ));
    }
    Ok(())
}

// Canonicalize only the existing prefix; first use need not have a state directory yet.
fn location(path: &Path) -> Result<PathBuf> {
    require_drive(path)?;
    for prefix in path.ancestors() {
        match sharing(|| fs::canonicalize(prefix)) {
            Ok(existing) => {
                require_drive(&existing)?; // In particular, reject a resolved UNC share.
                let suffix = path
                    .strip_prefix(prefix)
                    .map_err(|_| Error::Invalid("store prefix"))?;
                return Ok(existing.join(suffix));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Invalid("store drive unavailable"))
}

pub(crate) fn capture_root(path: &Path) -> Result<PathBuf> {
    require_drive(path)?;
    let ancestors: Vec<_> = path.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        if let Some(part) = ancestor.file_name() {
            // Check Win32 aliases (including stream/device names) without re-encoding the path.
            critx_wire::Key::parse(&part.to_string_lossy())?.check_destination()?;
        }
        if let Some(meta) = metadata(ancestor)? {
            if !meta.is_dir() {
                return Err(Error::Invalid("store path needs real directory ancestors"));
            }
        }
    }
    Ok(sharing(|| fs::canonicalize(path))?)
}

pub(super) fn open_root(root: &Path) -> Result<PathBuf> {
    open_root_in(
        root,
        std::env::home_dir().as_deref(),
        std::env::var_os("XDG_STATE_HOME").as_deref().map(Path::new),
        std::env::var_os("HOME").as_deref().map(Path::new),
    )
}

pub(super) fn open_root_in(
    root: &Path,
    profile: Option<&Path>,
    xdg: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    // Match Workflow's user_state::directory(_, false), including its application subdirectory.
    let (var, state) = if let Some(xdg) = xdg {
        ("XDG_STATE_HOME", Some(xdg.join("critx-workflow")))
    } else {
        (
            if home.is_some() {
                "HOME"
            } else {
                "USERPROFILE"
            },
            home.or(profile)
                .map(|base| base.join(".local/state/critx-workflow")),
        )
    };
    let admit = || {
        require_drive(root)?;
        for anchor in [profile, state.as_deref()].into_iter().flatten() {
            let supplied = root.strip_prefix(anchor).ok();
            let base = match location(anchor) {
                Ok(base) => base,
                Err(e) if supplied.is_some() => return Err(e),
                Err(_) => continue, // An unavailable alternative cannot disqualify the other.
            };
            let Some(suffix) = supplied.or_else(|| root.strip_prefix(&base).ok()) else {
                continue;
            };
            if suffix.as_os_str().is_empty() {
                continue;
            }
            if metadata(anchor)?.is_some_and(|m| !m.is_dir()) {
                return Err(Error::Invalid("store anchor is not a directory"));
            }
            let mut target = base.clone();
            for c in suffix.components() {
                let Component::Normal(name) = c else {
                    return Err(Error::Invalid("store root component"));
                };
                critx_wire::Key::parse(&name.to_string_lossy())?.check_destination()?;
                target.push(name);
                if let Some(m) = metadata(&target)?
                    && (!m.is_dir() || sharing(|| fs::canonicalize(&target))? != target)
                {
                    return Err(Error::Invalid(
                        "store root component is not a real directory with the retained spelling",
                    ));
                }
            }
            sharing(|| fs::create_dir_all(&target))?;
            return confirm_root(&target, &base);
        }
        Err(Error::Invalid(
            "store root is not below an admitted directory",
        ))
    };
    admit().map_err(|e| Error::Backend(format!(
        "state directory {} (USERPROFILE={profile:?}, state selected by {var}: {state:?}): {e}; \
         choose a real directory below the local profile or set XDG_STATE_HOME to a local state directory",
        root.display()
    )))
}

fn confirm_root(target: &Path, base: &Path) -> Result<PathBuf> {
    let actual = sharing(|| fs::canonicalize(target))?;
    if actual != target || !actual.starts_with(base) || actual == base {
        return Err(Error::Invalid("store root changed while it was created"));
    }
    Ok(actual)
}

#[cfg(test)]
mod roots {
    use super::*;

    #[test]
    fn profile_or_selected_local_state_only() -> Result<()> {
        let run = crate::store_parent::fixture()?;
        let profile = run.path().join("profile");
        fs::create_dir(&profile)?;
        let home = run.path().join("home");
        let home_store = home.join(".local/state/critx-workflow/work-one");
        let open =
            |path: &Path, xdg: Option<&Path>| open_root_in(path, Some(&profile), xdg, Some(&home));
        assert_eq!(open(&home_store, None)?, fs::canonicalize(&home_store)?);
        // Use actual attempt scratch for XDG; on cells with TEMP on a second local drive
        // this exercises the cross-volume anchor without creating or mapping a drive.
        let scratch = tempfile::tempdir()?;
        let xdg = scratch.path();
        let xdg_store = xdg.join("critx-workflow/work-two");
        assert_eq!(open(&xdg_store, Some(xdg))?, fs::canonicalize(&xdg_store)?);
        let profile_store = profile.join("local");
        assert_eq!(
            open(&profile_store, Some(xdg))?,
            fs::canonicalize(&profile_store)?
        );
        for path in [
            &profile,
            &home_store,
            &xdg.join("unrelated"),
            &xdg.join("critx-workflow"),
        ] {
            let err = open(path, Some(xdg))
                .expect_err("profile itself or non-selected location admitted");
            let message = err.to_string();
            assert!(
                message.contains(&path.display().to_string())
                    && message.contains("XDG_STATE_HOME")
                    && message.contains("choose"),
                "{message}"
            );
        }
        assert!(!xdg.join("unrelated").try_exists()?);
        let unc = Path::new(r"\\server\share\state");
        let err = open(&unc.join("critx-workflow/work-three"), Some(unc))
            .expect_err("UNC state admitted");
        assert!(err.to_string().contains("absolute local drive"), "{err}");
        Ok(())
    }

    #[test]
    fn relocation_above_anchor_is_allowed_but_a_redirected_created_root_is_not() -> Result<()> {
        let run = crate::store_parent::fixture()?;
        let base = fs::canonicalize(run.path())?;
        let actual = base.join("actual");
        fs::create_dir_all(actual.join("profile"))?;
        let relocated = base.join("relocated");
        junction::create(&actual, &relocated)?;
        let profile = relocated.join("profile");
        let path = profile.join("store");
        let root = open_root_in(&path, Some(&profile), None, None)?;
        assert_eq!(root, actual.join("profile/store"));
        let switched = root.join("switched");
        junction::create(&actual, &switched)?;
        assert!(matches!(
            confirm_root(&switched, &root),
            Err(Error::Invalid("store root changed while it was created"))
        ));
        junction::delete(switched)?;
        junction::delete(relocated)?;
        Ok(())
    }
}

pub(super) fn object_path(root: &Path, relative: &str) -> Result<PathBuf> {
    critx_wire::Key::parse(relative)?.check_destination()?;
    let mut p = root.to_owned();
    if !metadata(root)?.is_some_and(|m| m.is_dir()) {
        return Err(Error::Invalid("store root is not a directory"));
    }
    for part in relative.split('/') {
        p.push(part);
        if metadata(&p)?.is_some() {
            match sharing(|| fs::canonicalize(&p)) {
                Ok(actual) if actual != p => {
                    return Err(Error::Invalid(
                        "store path spelling differs from the retained name",
                    ));
                }
                Ok(_) => (),
                // A cooperating writer can release its lock between the two lookups.
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(p)
}

pub(super) fn read_file(path: &Path) -> io::Result<File> {
    let file = sharing(|| {
        OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_DELETE)
            .custom_flags(OPEN_REPARSE_POINT)
            .open(path)
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected regular non-reparse store file",
        ));
    }
    Ok(file)
}

pub(super) fn create_lock(path: &Path) -> io::Result<File> {
    // Request DELETE access: other handles must share deletion while this guard lives.
    sharing(|| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(0x4000_0000 | 0x0001_0000)
            .open(path)
    })
}
pub(super) fn remove_lock(path: &Path) -> io::Result<()> {
    sharing(|| fs::remove_file(path))
}
pub(super) fn open_stage(path: &Path) -> io::Result<File> {
    sharing(|| {
        OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .custom_flags(OPEN_REPARSE_POINT)
            .open(path)
    })
}

pub(super) struct Native;
impl FilePublication for Native {
    fn write_once(store: &super::FileStore, path: &Path, bytes: &[u8]) -> Result<()> {
        if sharing(|| path.try_exists())? {
            return Ok(()); // The caller compares the complete retained bytes.
        }
        let parent = path
            .parent()
            .ok_or(Error::Invalid("store object has no parent"))?;
        // A concurrent creator of a differently cased directory must not redirect publication.
        if sharing(|| fs::canonicalize(parent))? != parent {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "store parent spelling differs",
            )
            .into());
        }
        let stage =
            tempfile::Builder::new()
                .prefix("stage-")
                .make_in(store.path(".native")?, |p| {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .share_mode(0)
                        .open(p)
                })?;
        let (mut file, stage) = stage.into_parts();
        checkpoint("object", "created");
        file.write_all(bytes)?;
        checkpoint("object", "written");
        file.sync_all()?;
        checkpoint("object", "flushed");
        drop(file);
        match persist_new(stage, path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn replace(stage: &Path, destination: &Path) -> io::Result<()> {
        Self::retry(
            (),
            true,
            |()| fs::rename(stage, destination).map_err(|e| (e, ())),
            wait,
        )
    }
}

pub(super) fn persist_new(stage: tempfile::TempPath, path: &Path) -> io::Result<()> {
    Native::retry(
        stage,
        true,
        |s| s.persist_noclobber(path).map_err(|e| (e.error, e.path)),
        wait,
    )
}
