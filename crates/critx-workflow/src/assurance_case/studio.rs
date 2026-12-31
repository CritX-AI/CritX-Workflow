//! Host-selected /2 reader. The draft's logical path, not its retained
//! storage key, determines the base for evidence and citation bindings.
use super::{
    Checked, FORMAT, MAX_DOCUMENT_BYTES, RepositoryRoot, parse_case, parse_unique_json,
    sha256_digest, validate,
};
use critx_review::studio::{Argument, ArgumentView, Result, StudioError};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(all(test, feature = "mutate"))]
mod tests;

#[derive(Debug)]
pub(super) struct Editor {
    root: RepositoryRoot,
    key: PathBuf,
}

pub(crate) fn open(root: &RepositoryRoot, key: &Path) -> Arc<dyn Argument> {
    Arc::new(Editor {
        root: root.clone(),
        key: key.to_owned(),
    })
}

pub(super) fn invalid(reason: impl std::fmt::Display) -> StudioError {
    StudioError::invalid("argument_edit", reason.to_string())
}

pub(super) fn impact(checked: &Checked) -> Value {
    json!({"support":checked.goal_support, "complete":checked.complete,
        "goals":checked.undeveloped_goals,"strategies":checked.undeveloped_strategies,
        "challenges":checked.challenges,"defeated_nodes":checked.defeated_elements,
        "defeated_links":checked.defeated_links,"lost_support":checked.unsupported_by_defeat})
}

impl Editor {
    pub(super) fn checked(&self, bytes: &[u8]) -> Result<Checked> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(StudioError::limit("Keep the case within 1 MiB."));
        }
        let document = parse_case(&self.key, bytes).map_err(invalid)?;
        if document.format != FORMAT {
            return Err(invalid("Open a critx.assurance-case/2 document."));
        }
        validate(
            &self.root,
            document,
            &self.key,
            sha256_digest(bytes).to_string(),
        )
        .map_err(invalid)
    }
}

impl Argument for Editor {
    fn recognizes(&self, bytes: &[u8]) -> bool {
        bytes.len() <= MAX_DOCUMENT_BYTES
            && parse_unique_json(bytes).is_ok_and(|v| v.get("format").is_some_and(|f| f == FORMAT))
    }

    fn inspect(&self, bytes: &[u8]) -> Result<ArgumentView> {
        let checked = self.checked(bytes)?;
        Ok(reading(&checked))
    }

    fn check(&self, bytes: &[u8]) -> Result<()> {
        self.checked(bytes).map(drop)
    }

    #[cfg(feature = "mutate")]
    fn editor(&self) -> Option<&dyn critx_review::studio::ArgumentEditor> {
        Some(self)
    }
}

fn reading(checked: &Checked) -> ArgumentView {
    let book =
        crate::assurance_projection::book(&checked.document_view()).map_err(|e| e.to_string());
    let model = json!({"case":checked.document.case,"nodes":checked.document.nodes,
        "links":checked.document.links,"impact":impact(checked),"sha256":checked.sha256});
    ArgumentView { model, book }
}

/// Package inspection compares retained originals, including unsaved edits.
/// It cannot install a successor or confer support from a missing binding.
#[derive(Debug)]
pub(crate) struct Reader;

impl critx_review::studio::CaseReader for Reader {
    fn inspect(
        &self,
        path: &critx_wire::Key,
        bytes: &[u8],
        lookup: &dyn Fn(&critx_wire::Key) -> Option<critx_wire::Bytes>,
    ) -> Result<ArgumentView> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(StudioError::limit("Keep the case within 1 MiB."));
        }
        let key = Path::new(path.as_str());
        let document = parse_case(key, bytes).map_err(invalid)?;
        if document.format != FORMAT {
            return Err(invalid("Open a critx.assurance-case/2 document."));
        }
        let mut gaps = 0;
        let mut affected = BTreeSet::new();
        let mut checked = super::validate_with(
            document,
            key,
            sha256_digest(bytes).to_string(),
            |node, path, digest, _| {
                let binding = critx_wire::Key::parse(&super::key_text(path))
                    .ok()
                    .and_then(|k| lookup(&k));
                if let Some(b) = binding
                    && digest.strip_prefix("sha256:") == Some(b.sha256.as_str())
                    && let Ok(n) = usize::try_from(b.byte_len)
                    && n <= super::MAX_EVIDENCE_BYTES
                {
                    return Ok(Some(n));
                }
                gaps += 1;
                affected.insert(node.id.clone());
                Ok(None)
            },
        )
        .map_err(invalid)?;
        // Keep the author's recorded status. Withhold the package check only
        // from goals that depend on an unavailable solution or citation.
        let mut unbound_goals = Vec::new();
        if gaps > 0 {
            super::impact::propagate(&checked.document, &mut affected);
            checked.complete = false;
            for id in affected {
                if let Some(supported) = checked.goal_support.get_mut(&id) {
                    *supported = false;
                    unbound_goals.push(id);
                }
            }
        }
        let mut view = reading(&checked);
        if let Some(fields) = view.model.as_object_mut() {
            fields.insert("binding_gaps".into(), json!(gaps));
            fields.insert("unbound_goals".into(), json!(unbound_goals));
        }
        Ok(view)
    }
    fn members(
        &self,
        path: &critx_wire::Key,
        bytes: &[u8],
        lookup: &dyn Fn(&critx_wire::Key) -> Option<Vec<u8>>,
    ) -> Result<Value> {
        super::set::overview(Path::new(path.as_str()), bytes, lookup).map_err(invalid)
    }
}
