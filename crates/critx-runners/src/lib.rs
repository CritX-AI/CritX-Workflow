//! Examine retained evidence, dispatch installed suites, or reproduce a package offline.
mod basis;
mod cargo_config;
pub use basis::Basis;
pub mod catalog;
mod check;
mod dispatch;
#[cfg(feature = "engine")]
#[forbid(unsafe_code)]
pub mod engine;
mod files;
mod omission;
mod overlay;
mod package;
pub mod pi;
mod report_paths;
pub use pi::PiRunner;
pub mod stage;
pub use catalog::{HOST, capabilities};
#[cfg(feature = "engine")]
pub use check::examine_nextest;
pub use check::{check, check_at};
pub use critx_wire::Limits;
pub use dispatch::{
    Dispatch, PlanlessWork, RunOptions, StageSink, provider_digest, run, run_selected, run_with,
};
pub use package::{Manifest, VerifyOptions, package_run, verify, write_package};
use serde::Serialize;
use serde_json::Value;
pub use stage::{Exit, Invocation, launch};
use std::{io, path::Path};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "stage {stage} requires an approving critic verdict for {plan}; check the verdict and plan revision"
    )]
    DispatchBasis {
        plan: String,
        stage: String,
        verdict: Option<String>,
    },
    #[error("{0}")]
    Record(#[from] critx_wire::Refusal),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{code} at {key}#{pointer}: {next}")]
    Refused {
        code: &'static str,
        key: String,
        pointer: String,
        next: &'static str,
    },
    #[error("{budget} observed {observed}, ceiling {ceiling}: {next}")]
    Limit {
        budget: &'static str,
        observed: u64,
        ceiling: u64,
        next: &'static str,
    },
    #[error("{0}")]
    Input(String),
}
impl From<critx_wire::WireError> for Error {
    fn from(e: critx_wire::WireError) -> Self {
        Self::Record(e.into())
    }
}
impl Error {
    pub fn diagnostic(&self) -> Value {
        match self {
            Self::DispatchBasis {
                plan,
                stage,
                verdict,
            } => serde_json::json!({
                "code":"dispatch_basis_required", "key":plan, "stage":stage, "verdict":verdict,
                "pointer":"/dispatch_basis", "next":"pass the approving critic verdict for this plan revision"
            }),
            Self::Refused {
                code,
                key,
                pointer,
                next,
            } => {
                serde_json::json!({"code":code,"key":key,"pointer":pointer,"where":key,"next":next})
            }
            Self::Limit {
                budget,
                observed,
                ceiling,
                next,
            } => serde_json::json!({
                "code":"limit_exceeded", "message": self.to_string(), "where":budget,
                "budget":budget, "observed":observed, "ceiling":ceiling, "next":next
            }),
            Self::Record(r) => {
                use critx_wire::Code;
                let mut detail = serde_json::json!(r);
                match r.code {
                    Code::Limit => detail["code"] = "limit_exceeded".into(),
                    Code::MissingArtifact => detail["code"] = "missing_body".into(),
                    _ => {}
                }
                let site = if r.code == Code::Limit && r.pointer.starts_with("/limits/") {
                    r.node_pointer.as_deref().unwrap_or("")
                } else {
                    &r.pointer
                };
                if r.key.is_none() {
                    detail["key"] = Value::Null;
                }
                detail["where"] = r.key.as_ref().map_or(site, |k| k.as_str()).into();
                detail
            }
            _ => {
                let mut message = self.to_string();
                if message.len() > 4096 {
                    message.truncate(message.floor_char_boundary(4096));
                    message.push_str("… [truncated]");
                }
                serde_json::json!({"code":"invalid_input","message":message,"next":"fix_input"})
            }
        }
    }
}
fn refusal(code: &'static str, key: &str, pointer: &str, next: &'static str) -> Error {
    Error::Refused {
        code,
        key: key.into(),
        pointer: pointer.into(),
        next,
    }
}
pub type Result<T, E = Error> = std::result::Result<T, E>;
fn invalid(s: impl Into<String>) -> Error {
    Error::Input(s.into())
}
fn needed(key: &str) -> Error {
    refusal("missing_body", key, "", "supply the cited body")
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub exit: u8,
    pub detail: Value,
}
impl Report {
    fn examination(exam: &critx_cert::Examination) -> u8 {
        use critx_cert::Outcome;
        exam.obligations
            .iter()
            .filter(|r| r.required)
            .map(|r| match r.outcome {
                Outcome::Pass => 0,
                Outcome::Fail => 1,
                _ => 2,
            })
            .max()
            .unwrap_or(2)
    }
}
fn simple_key(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("select a named record"))
}
fn json<T: serde::de::DeserializeOwned>(b: &[u8], l: &Limits) -> Result<T> {
    serde_json::from_value(critx_wire::parse_bounded_json(b, l.json)?)
        .map_err(|e| invalid(e.to_string()))
}
