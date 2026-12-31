//! Separate subject reads from state writes. Implements: DD-13.

use crate::{
    RepositoryRoot, ToolingError,
    lifecycle::{folded, store},
    workspace::reject,
};
use serde_json::json;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub(crate) const ATTACHMENT: &str = "critx.project-attachment/1";

pub(crate) fn attachment(root: &RepositoryRoot) -> serde_json::Value {
    json!({"format": ATTACHMENT, "root": root.canonical_path()})
}

/// Check every existing ancestor before creating even the first missing component.
/// A leading relative ".." is resolved from the process directory, never across a link.
fn prospective(path: &Path) -> Result<PathBuf, ToolingError> {
    if path.as_os_str().is_empty() {
        return Err(reject("directory", "supply a nonempty directory path"));
    }
    let io = |source| ToolingError::Io {
        path: path.into(),
        source,
    };
    let mut absolute = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().map_err(io)?
    };
    let mut named = false;
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if !named && !path.is_absolute() => {
                absolute.pop();
            }
            Component::ParentDir => {
                return Err(reject("directory", "avoid embedded parent components"));
            }
            _ => {
                named |= matches!(part, Component::Normal(_));
                absolute.push(part);
            }
        }
    }
    let mut existing = absolute.as_path();
    while let Err(e) = existing.symlink_metadata() {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(io(e));
        }
        existing = existing
            .parent()
            .ok_or_else(|| reject("directory", "missing parent"))?;
    }
    let parent = RepositoryRoot::open_absolute(existing)?;
    let suffix = absolute
        .strip_prefix(existing)
        .map_err(|_prefix| reject("directory", "invalid parent"))?;
    Ok(parent.canonical_path().join(suffix))
}

fn create(path: &Path) -> Result<RepositoryRoot, ToolingError> {
    fs::create_dir_all(path).map_err(|source| ToolingError::Io {
        path: path.into(),
        source,
    })?;
    RepositoryRoot::open_absolute(path)
}

impl RepositoryRoot {
    /// Open a new project directory, checking ancestors before creating it.
    ///
    /// # Errors
    /// The path crosses a link or cannot be created.
    pub fn create_project(path: &Path) -> Result<Self, ToolingError> {
        create(&prospective(path)?)
    }

    /// Bind external state to the canonical subject, even before project attachment.
    ///
    /// # Errors
    /// The overlay overlaps the subject, traverses links or cannot be opened.
    pub fn with_overlay(mut self, path: &Path) -> Result<Self, ToolingError> {
        let target = prospective(path)?;
        let a = folded(&self.canonical_path().to_string_lossy()).into_owned();
        let b = folded(&target.to_string_lossy()).into_owned();
        if Path::new(&a).starts_with(&b) || Path::new(&b).starts_with(&a) {
            return Err(reject(
                "overlay",
                "select a separate directory outside and disjoint from the subject",
            ));
        }
        let subject = self
            .canonical_path()
            .to_str()
            .ok_or_else(|| reject("root", "select a UTF-8 subject path"))?;
        target
            .to_str()
            .ok_or_else(|| reject("overlay", "select a UTF-8 overlay path"))?;
        let state = if self.read_only {
            let mut state = Self::open_absolute(&target)?;
            state.read_only = true;
            state
        } else {
            create(&target)?
        };
        let descriptor = Path::new("project.json");
        let binding = state.resolve(descriptor)?;
        if binding.try_exists().map_err(|source| ToolingError::Io {
            path: descriptor.into(),
            source,
        })? {
            let (_, bytes) = crate::workspace::read_regular(&state, descriptor, 1024 * 1024)?;
            let record = critx_wire::parse_bounded_json(&bytes, critx_wire::Limits::default().json)
                .map_err(|_syntax| {
                    reject("project.json", "expected a bounded project attachment")
                })?;
            if record.get("format").and_then(serde_json::Value::as_str) != Some(ATTACHMENT)
                || record.get("root").and_then(serde_json::Value::as_str) != Some(subject)
            {
                return Err(reject(
                    "project.json",
                    "select the matching subject or a fresh overlay",
                ));
            }
        } else if self.read_only {
            return Err(reject(
                "project.json",
                "select an existing project attachment",
            ));
        } else {
            let bytes = critx_wire::canonical_json_bytes(&attachment(&self))
                .map_err(|_encoding| reject("project.json", "cannot encode project attachment"))?;
            store::atomic(&binding, &bytes, false).map_err(|error| ToolingError::Io {
                path: binding,
                source: std::io::Error::other(error),
            })?;
        }
        self.overlay = Some(Box::new(state));
        Ok(self)
    }

    /// State root. Subject scans always use the original canonical path.
    #[must_use]
    pub fn state(&self) -> &Self {
        self.overlay.as_deref().unwrap_or(self)
    }

    #[must_use]
    pub fn is_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    // Read each logical key independently. Never inherit another checkout's
    // private work, and never fall back past an invalid overlay component.
    pub(crate) fn owner(&self, path: &Path) -> Result<&Self, ToolingError> {
        let Some(state) = self.overlay.as_deref() else {
            return Ok(self);
        };
        if [".critx/work", ".critx/journals", ".critx/runs"]
            .iter()
            .any(|dir| path.starts_with(dir))
        {
            return Ok(state);
        }
        let candidate = state.resolve(path)?;
        if candidate.try_exists().map_err(|source| ToolingError::Io {
            path: candidate,
            source,
        })? {
            return Ok(state);
        }
        Ok(self)
    }

    /// CLI absolute destinations must stay inside the selected overlay.
    #[cfg(feature = "graph")]
    pub(crate) fn output(&self, path: &Path) -> Result<PathBuf, ToolingError> {
        if path.is_absolute() {
            let path = prospective(path)?;
            if self.is_overlay() && !path.starts_with(self.state().canonical_path()) {
                return Err(reject(
                    "output",
                    "select a destination inside the external overlay",
                ));
            }
            Ok(path)
        } else {
            self.state().resolve(path)
        }
    }
}
