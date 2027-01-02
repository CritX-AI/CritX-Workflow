//! Keep disposable fixtures inspectable and restore their modes before cleanup.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Snapshot = BTreeMap<PathBuf, (SystemTime, Option<critx_wire::Sha256Hex>)>;

fn snapshot(root: &Path) -> io::Result<Snapshot> {
    let mut pending = vec![root.to_owned()];
    let mut entries = BTreeMap::new();
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        let digest = if meta.is_dir() {
            for entry in path.read_dir()? {
                pending.push(entry?.path());
            }
            None
        } else {
            Some(critx_wire::sha256_hex(&fs::read(&path)?))
        };
        entries.insert(path, (meta.modified()?, digest));
    }
    Ok(entries)
}

pub struct Subject<'a> {
    root: &'a Path,
    before: Snapshot,
    #[cfg(unix)]
    modes: Vec<(PathBuf, fs::Permissions)>,
}

impl<'a> Subject<'a> {
    pub fn freeze(root: &'a Path) -> io::Result<Self> {
        let subject = Self {
            root,
            before: snapshot(root)?,
            #[cfg(unix)]
            modes: Vec::new(),
        };
        #[cfg(unix)]
        let subject = {
            use std::os::unix::fs::PermissionsExt as _;
            let mut guard = subject;
            for path in guard.before.keys() {
                let meta = path.symlink_metadata()?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                guard.modes.push((path.clone(), meta.permissions()));
                let mode = if meta.is_dir() { 0o555 } else { 0o444 };
                fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
            }
            guard
        };
        Ok(subject)
    }

    pub fn check(&self) -> io::Result<()> {
        assert_eq!(snapshot(self.root)?, self.before);
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Subject<'_> {
    fn drop(&mut self) {
        for (path, mode) in &self.modes {
            let _ = fs::set_permissions(path, mode.clone());
        }
    }
}
