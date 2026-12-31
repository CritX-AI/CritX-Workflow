use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

pub(crate) fn control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
}

/// Stable machine-readable error codes emitted by the tooling boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRepositoryRoot,
    InvalidRelativePath,
    /// A file a closure names is absent: under the root, or from the supplied artifacts.
    MissingArtifact,
    DuplicateArtifact,
    LimitExceeded,
    PathEscapesRepository,
    SymlinkRejected,
    NotRegularFile,
    IoError,
    InvalidMode,
    InvalidDocument,
    SchemaViolation,
    SemanticViolation,
    ModelGate,
    StaleOutputs,
    MissingPrerequisite,
    ExternalCommand,
}

/// Shared validation, packaging and native-consumer errors.
#[derive(Debug, Error)]
pub enum ToolingError {
    #[error("{path} exceeds {budget} (observed {observed}, ceiling {ceiling})")]
    LimitExceeded {
        path: String,
        budget: &'static str,
        observed: u64,
        ceiling: u64,
    },

    #[error("repository root is not a real directory: {path}")]
    InvalidRepositoryRoot { path: PathBuf },

    #[error("invalid repository-relative path {path:?}: {reason}")]
    InvalidRelativePath { path: String, reason: &'static str },

    #[error("repository-relative path escapes the repository: {path:?}")]
    PathEscapesRepository { path: String },

    #[error("symbolic-link path component rejected: {path}")]
    SymlinkRejected { path: PathBuf },

    #[error("repository input is not a regular file: {path}")]
    NotRegularFile { path: PathBuf },

    #[error("repository I/O failed for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("command mode must select exactly one of --check or --write")]
    InvalidMode,

    #[error("invalid document field {path:?}: {reason}")]
    InvalidDocument { path: String, reason: &'static str },

    /// Canonical schema failure; fields identify the first safe locations without
    /// retaining the rejected instance value.
    #[error(
        "artifact fails canonical JSON schema at {path:?} (JSON Pointer {pointer:?}, keyword {keyword:?}, schema pointer {schema_pointer:?})"
    )]
    SchemaViolation {
        path: String,
        pointer: String,
        keyword: String,
        schema_pointer: String,
    },

    /// Semantic artifact failure with a stable machine code; sensitive-material
    /// checks never include matched values.
    #[error("semantic artifact violation at {path:?}: {reason}")]
    SemanticViolation { path: String, reason: &'static str },

    #[error("process model gate failed: {message}")]
    ModelGate { message: String },

    #[error("stale process model outputs: {}", .0.join("; "))]
    StaleOutputs(Vec<String>),

    #[error("required build prerequisite {tool} ({expected}) is unavailable")]
    MissingPrerequisite {
        tool: &'static str,
        expected: &'static str,
    },

    #[error("native command {command} failed: {reason}")]
    ExternalCommand {
        command: &'static str,
        reason: String,
    },

    #[error("artifact not supplied: {0:?}")]
    MissingArtifact(String),
}

impl ToolingError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::LimitExceeded { .. } => ErrorCode::LimitExceeded,
            Self::InvalidRepositoryRoot { .. } => ErrorCode::InvalidRepositoryRoot,
            Self::InvalidRelativePath { .. } => ErrorCode::InvalidRelativePath,
            Self::PathEscapesRepository { .. } => ErrorCode::PathEscapesRepository,
            Self::SymlinkRejected { .. } => ErrorCode::SymlinkRejected,
            Self::NotRegularFile { .. } => ErrorCode::NotRegularFile,
            Self::Io { .. } => ErrorCode::IoError,
            Self::InvalidMode => ErrorCode::InvalidMode,
            Self::InvalidDocument { .. } => ErrorCode::InvalidDocument,
            Self::SchemaViolation { .. } => ErrorCode::SchemaViolation,
            Self::SemanticViolation { .. } => ErrorCode::SemanticViolation,
            Self::ModelGate { .. } => ErrorCode::ModelGate,
            Self::StaleOutputs(_) => ErrorCode::StaleOutputs,
            Self::MissingPrerequisite { .. } => ErrorCode::MissingPrerequisite,
            Self::ExternalCommand { .. } => ErrorCode::ExternalCommand,
            Self::MissingArtifact(_) => ErrorCode::MissingArtifact,
        }
    }
}

impl ToolingError {
    /// A file a closure names is absent. `key` is its root-relative name, the
    /// same name a caller that supplies bytes would have given the artifact.
    pub fn missing_artifact(key: &std::path::Path) -> Self {
        Self::MissingArtifact(key.to_string_lossy().replace('\\', "/"))
    }

    /// Whether this is the absence of one named file, and nothing else.
    pub const fn is_missing_artifact(&self) -> bool {
        matches!(self, Self::MissingArtifact(_))
    }
}
