//! The operator's environment of the release adapters: one closed JSON file,
//! `environment.json` in the private enrollment directory, for both adapter families.
//!
//! It binds the transports of the Git and hosted adapters (programs by path and SHA-256, hosts,
//! sources, the scan lists), the package adapters (Cargo and its toolchain, the units, the
//! registry with its stated rule), the site adapters (the deployment tool, the site's paths and
//! access rules), the work whose promoted plan and fulfilled decision the round's answers rest on,
//! and one staging root. Every directory an adapter writes lies under the staging root, and no
//! build tool's configuration may lie in it or above it: a build tool then reads only what the
//! operator bound.
use super::{NativeActivities, cargo_adapter, cloudflare_adapter, git_adapter, github_adapter};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The format of the operator's environment.
pub const FORMAT: &str = "critx.release-environment/1";
/// Its file in the private enrollment directory.
pub const FILE: &str = "environment.json";
/// The most bytes of the file that are read.
pub const MAX_BYTES: usize = 1024 * 1024;

/// Where an owner's answers rest: the workspace and work whose promoted release plan binds the
/// round's description and whose fulfilled decision judged the files that leave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Work {
    /// The workspace, by absolute path.
    pub workspace: PathBuf,
    pub work: String,
    /// The admitted critic's journal, outside the workspace. Without it no critic's approval is
    /// attached and preparation waits for it.
    #[serde(default)]
    pub critic_journal: Option<PathBuf>,
}

/// The operator's environment: closed JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operator {
    pub format: String,
    /// The root of every directory an adapter writes: scratch stores, staging, evidence.
    pub staging: PathBuf,
    /// The Git and hosted adapters' transports (`critx.release-transports/1`).
    pub transports: git_adapter::Binding,
    /// The package adapters (`lock.resolve`, `crate.upload`); none registered without it.
    #[serde(default)]
    pub packages: Option<cargo_adapter::Binding>,
    /// The site adapters (`worker.deploy`, `access.set`); none registered without it.
    #[serde(default)]
    pub site: Option<cloudflare_adapter::Binding>,
    /// The work an answer rests on; without it the round's authority is not installed.
    #[serde(default)]
    pub work: Option<Work>,
}

/// The configuration files a build tool of these adapters discovers from a directory and every
/// ancestor: Cargo's and the toolchain selector's, and the deployment tool's.
fn build_tool_configuration() -> Vec<&'static str> {
    cargo_adapter::CARGO_CONFIGURATION
        .iter()
        .chain(cloudflare_adapter::TOOL_CONFIGURATION)
        .copied()
        .collect()
}

impl Operator {
    pub(crate) fn enrolled(state: &Path) -> Result<Self, String> {
        let bytes = crate::native::custody_file(&state.join(FILE), MAX_BYTES)
            .map_err(|e| format!("{FILE}: {e}"))?;
        Self::read(&bytes)
    }

    /// Read the environment's exact bytes.
    /// # Errors
    /// Not closed JSON of this format.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let operator: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("{FILE}: {e}; write closed JSON of {FORMAT}"))?;
        if operator.format != FORMAT {
            return Err(format!("{FILE}: bind the adapters with {FORMAT}"));
        }
        Ok(operator)
    }
    /// The staging root, checked: absolute, reached through no link, with no build tool's
    /// configuration in it or above it, and holding every directory an adapter writes.
    /// # Errors
    /// Names the problem and where to put the staging root instead.
    pub fn staging_root(&self) -> Result<PathBuf, String> {
        let root = cargo_adapter::private_directory(
            &self.staging,
            &build_tool_configuration(),
            "a build tool",
        )
        .map_err(|e| {
            format!(
                "the staging root {}: {e}. Put the staging root outside every directory tree that holds a build tool's configuration, for example in a private directory under XDG_RUNTIME_DIR on Linux or the canonical path of TMPDIR on macOS, and bind every adapter directory below it",
                self.staging.display()
            )
        })?;
        let mut bound: Vec<(&str, &Path)> = vec![
            (
                "the transports' scratch directory",
                &self.transports.scratch,
            ),
            (
                "the transports' evidence directory",
                &self.transports.evidence,
            ),
        ];
        if let Some(p) = &self.packages {
            bound.push(("the package adapters' staging directory", &p.staging));
        }
        if let Some(s) = &self.site {
            bound.push(("the site adapters' scratch directory", &s.scratch));
            bound.push(("the site adapters' evidence directory", &s.evidence));
        }
        let prepared = root.join("prepared");
        let sealed = root.join("sealed");
        let reserved = [
            ("the resolver's preparation directory", prepared.as_path()),
            ("the resolver's sealed directory", sealed.as_path()),
        ];
        for (i, &(what, dir)) in bound.iter().enumerate() {
            for &(other, path) in bound.iter().take(i).chain(&reserved) {
                if dir.starts_with(path) || path.starts_with(dir) {
                    return Err(format!(
                        "{what} {} and {other} {} overlap; bind separate directories below the staging root",
                        dir.display(),
                        path.display()
                    ));
                }
            }
        }
        for (what, dir) in bound {
            if dir == root
                || !dir.starts_with(&root)
                || dir
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
            {
                return Err(format!(
                    "{what} {} lies outside the staging root {}; bind it below the staging root",
                    dir.display(),
                    root.display()
                ));
            }
            // Check each parent before creating a child. Do not create through an alias
            // and then discover, on resolving the leaf, that it was outside staging.
            let mut parent = root.clone();
            for component in dir
                .strip_prefix(&root)
                .map_err(|e| e.to_string())?
                .components()
            {
                parent.push(component);
                match std::fs::create_dir(&parent) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(format!("{what} {}: {e}", parent.display())),
                }
                let metadata = std::fs::symlink_metadata(&parent)
                    .map_err(|e| format!("{what} {}: {e}", parent.display()))?;
                if !metadata.is_dir() {
                    return Err(format!(
                        "{what} {} is not a directory reached without links",
                        parent.display()
                    ));
                }
            }
        }
        Ok(root)
    }
    /// Register both adapter families: the Git and hosted kinds over one transport environment
    /// with `custody` as its reader of frozen inputs and sealed members, and the package and site
    /// kinds when they are bound. Returns the transport environment the adapters share.
    /// # Errors
    /// The staging root or a family's binding is refused, or a kind is registered twice.
    pub fn register(
        &self,
        native: &mut NativeActivities,
        custody: Arc<dyn git_adapter::Custody>,
    ) -> Result<Arc<git_adapter::Environment>, String> {
        self.staging_root()?;
        let environment = Arc::new(git_adapter::Environment::new(
            self.transports.clone(),
            custody,
        )?);
        git_adapter::register(native, &environment)?;
        github_adapter::register(native, &environment, self.packages.as_ref())?;
        if let Some(p) = &self.packages {
            cargo_adapter::register(native, p.clone())?;
        }
        if let Some(s) = &self.site {
            cloudflare_adapter::register(native, s.clone())?;
        }
        Ok(environment)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        reason = "J-TEST: temporary directories; every step is an assertion"
    )]
    use super::*;
    use std::collections::BTreeMap;

    fn operator(staging: &Path) -> Operator {
        Operator {
            format: FORMAT.into(),
            staging: staging.to_path_buf(),
            transports: git_adapter::Binding {
                format: git_adapter::BINDING_FORMAT.into(),
                programs: BTreeMap::new(),
                hosts: BTreeMap::new(),
                sources: BTreeMap::new(),
                scratch: staging.join("scratch"),
                evidence: staging.join("evidence"),
            },
            packages: None,
            site: None,
            work: None,
        }
    }

    /// The staging root is refused with a build tool's configuration above it, with a message
    /// that says where to put it; every adapter directory must lie below it; and the file is
    /// closed JSON of its format.
    #[test]
    fn the_staging_root_is_checked_and_holds_every_adapter_directory() {
        let clean = tempfile::Builder::new()
            .prefix("release-environment-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = fs_real(clean.path()).join("staging");
        assert_eq!(operator(&root).staging_root().unwrap(), root);
        // A Cargo configuration above the root: refused, naming the runtime directory.
        std::fs::create_dir_all(clean.path().join(".cargo")).unwrap();
        std::fs::write(clean.path().join(".cargo/config.toml"), "").unwrap();
        let e = operator(&root).staging_root().unwrap_err();
        assert!(
            e.contains("config.toml") && e.contains("XDG_RUNTIME_DIR"),
            "{e}"
        );
        std::fs::remove_file(clean.path().join(".cargo/config.toml")).unwrap();
        // The deployment tool's configuration in the root itself: refused too.
        std::fs::write(root.join("wrangler.toml"), "").unwrap();
        assert!(operator(&root).staging_root().is_err());
        std::fs::remove_file(root.join("wrangler.toml")).unwrap();
        // An adapter directory outside the root.
        let mut outside = operator(&root);
        outside.transports.evidence = clean.path().join("evidence");
        let e = outside.staging_root().unwrap_err();
        assert!(e.contains("outside the staging root"), "{e}");
        for dir in ["scratch", "scratch/reads", "prepared/reads", "sealed"] {
            let mut op = operator(&root);
            op.transports.evidence = root.join(dir);
            assert!(op.staging_root().unwrap_err().contains("overlap"));
        }
        // A linked component is refused even when it points back inside staging.
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::os::unix::fs::symlink(root.join("private"), root.join("alias")).unwrap();
        for dir in [root.join("../outside"), root.join("alias/child")] {
            let mut op = operator(&root);
            op.transports.scratch = dir.clone();
            assert!(op.staging_root().is_err());
            let mut op = operator(&root);
            op.transports.evidence = dir;
            assert!(op.staging_root().is_err());
        }
        // The file: closed JSON of this format.
        let bytes = serde_json::to_vec(&operator(&root)).unwrap();
        assert!(Operator::read(&bytes).is_ok());
        let mut other: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        other["format"] = "critx.release-environment/0".into();
        assert!(Operator::read(other.to_string().as_bytes()).is_err());
        other["format"] = FORMAT.into();
        other["unbound"] = true.into();
        assert!(Operator::read(other.to_string().as_bytes()).is_err());
    }

    fn fs_real(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap()
    }
}
