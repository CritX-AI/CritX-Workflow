//! Retained assurance argument operations on explicitly selected files.
use crate::{RepositoryRoot, ToolingError, assurance_case};
use serde_json::{Value, json};
use std::path::Path;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    AssuranceCheck,
    DossierReview,
    Evaluate,
    AssuranceCaseInspect,
    AssuranceCasePlan,
    AssuranceCaseFold,
    AssuranceCaseProject,
    AssuranceSetCheck,
    AssuranceSetPlan,
    AssuranceSetRefresh,
}
impl Check {
    pub const ALL: [Self; 10] = [
        Self::AssuranceCheck,
        Self::DossierReview,
        Self::Evaluate,
        Self::AssuranceCaseInspect,
        Self::AssuranceCasePlan,
        Self::AssuranceCaseFold,
        Self::AssuranceCaseProject,
        Self::AssuranceSetCheck,
        Self::AssuranceSetPlan,
        Self::AssuranceSetRefresh,
    ];
    pub fn command(self) -> &'static str {
        match self {
            Self::AssuranceCheck => "assurance-check",
            Self::DossierReview => "dossier-review",
            Self::Evaluate => "evaluate",
            Self::AssuranceCaseInspect => "assurance-case-inspect",
            Self::AssuranceCasePlan => "assurance-case-plan",
            Self::AssuranceCaseFold => "assurance-case-fold",
            Self::AssuranceCaseProject => "assurance-case-project",
            Self::AssuranceSetCheck => "assurance-set-check",
            Self::AssuranceSetPlan => "assurance-set-plan",
            Self::AssuranceSetRefresh => "assurance-set-refresh",
        }
    }
}
#[derive(Debug, Clone)]
pub struct Outcome {
    pub record: Value,
    pub exit_code: u8,
}
impl Outcome {
    pub fn text(&self) -> String {
        self.record.to_string()
    }
}
#[derive(Debug)]
pub struct Classified {
    pub kind: &'static str,
    pub check: Option<Check>,
}
pub fn classify(root: &RepositoryRoot, path: &Path) -> Result<Option<Classified>, ToolingError> {
    let (_, b) = crate::workspace::read_regular(root, path, 1 << 20)?;
    let Ok(v) = critx_wire::parse_bounded_json(&b, Default::default()) else {
        return Ok(None);
    };
    Ok(match v["format"].as_str() {
        Some(assurance_case::FORMAT | assurance_case::FORMAT_V1) => Some(Classified {
            kind: "assurance_case",
            check: Some(Check::AssuranceCaseInspect),
        }),
        Some(assurance_case::set::FORMAT) => Some(Classified {
            kind: "assurance_set",
            check: Some(Check::AssuranceSetCheck),
        }),
        Some(assurance_case::set::REFRESH_FORMAT) => Some(Classified {
            kind: "assurance_set_refresh",
            check: Some(Check::AssuranceSetRefresh),
        }),
        Some(crate::assurance::FORMAT) => Some(Classified {
            kind: "assurance_dossier",
            check: Some(Check::AssuranceCheck),
        }),
        Some(assurance_case::FOLD_FORMAT) => Some(Classified {
            kind: "assurance_case_fold",
            check: Some(Check::AssuranceCaseFold),
        }),
        _ => None,
    })
}
pub fn check(root: &RepositoryRoot, op: Check, path: &Path) -> Outcome {
    let f: fn(&RepositoryRoot, &Path) -> Result<Value, ToolingError> = match op {
        Check::AssuranceCheck => crate::assurance::check,
        Check::DossierReview => |r, p| {
            crate::assurance::review(r, p)
                .map(Value::String)
                .map(|v| json!({"review":v}))
        },
        Check::Evaluate => crate::evaluation::evaluate,
        Check::AssuranceCaseInspect => assurance_case::inspect,
        Check::AssuranceCasePlan => assurance_case::plan,
        Check::AssuranceCaseFold => assurance_case::fold,
        Check::AssuranceCaseProject => assurance_case::project,
        Check::AssuranceSetCheck => assurance_case::set::check,
        Check::AssuranceSetPlan => assurance_case::set::plan,
        Check::AssuranceSetRefresh => assurance_case::set::refresh,
    };
    match f(root, path) {
        Ok(mut v) => {
            v["ok"] = true.into();
            v["command"] = op.command().into();
            Outcome {
                record: v,
                exit_code: 0,
            }
        }
        Err(e) => {
            let (message, action) = match &e {
                ToolingError::StaleOutputs(keys) => (
                    format!("stale binding: {}", keys.join("; ")),
                    "restore_bound_bytes_or_refresh_reviewed_revisions",
                ),
                _ => (e.to_string(), "fix_input"),
            };
            Outcome {
                exit_code: 2,
                record: json!({"ok":false,"command":op.command(),"error":{
                    "code":e.code(),"message":message,"where":path.to_string_lossy(),"next":{"action":action}
                }}),
            }
        }
    }
}
