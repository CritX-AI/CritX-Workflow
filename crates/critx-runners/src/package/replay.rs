//! Only the closure shared by the sender's stage inventories may enter a Cargo replay.
use super::{Cell, sender};
use crate::{
    Result, catalog,
    files::{Files, binding, body, key},
    invalid, needed,
};
use critx_wire::{Bytes, Limits, Sha256Hex};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const OVERLAY: &str = "effective-overlay.toml";
pub(super) fn cargo_input(k: &str) -> bool {
    k.starts_with("source/") || k.starts_with("overlay/") || k == OVERLAY
}

pub(super) fn forbidden_path(key: &str) -> bool {
    let folded = key.to_ascii_lowercase();
    let path = Path::new(&folded);
    path.ends_with(".cargo/config.toml")
        || path.ends_with(".cargo/config")
        || folded
            .split('/')
            .any(|p| matches!(p, ".git" | ".dd-12" | "host-overlay.toml"))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Overlay {
    patch: BTreeMap<String, BTreeMap<String, Provider>>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    package: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Replay<'a> {
    pub files: &'a Files,
    pub cargo_inputs: Vec<Bytes>,
    cell: &'a Cell,
}
impl<'a> Replay<'a> {
    pub(super) fn new(files: &'a Files, cell: &'a Cell, l: &Limits) -> Result<Self> {
        let mut inputs = None;
        let mut cargo = None;
        for stage in &cell.stages {
            let tool = catalog::tool(&stage.stage_id)?;
            if tool.data_only {
                continue;
            }
            if tool.executable != "cargo" || !tool.inputs.values().any(|v| v == "workspace") {
                return Err(invalid(format!(
                    "installed offline Cargo definition required: {}",
                    tool.id
                )));
            }
            let identity = (&stage.version, &stage.tool_sha256);
            if cargo.replace(identity).is_some_and(|p| p != identity) {
                return Err(invalid("Cargo stages require different installed tools"));
            }
            let run = sender(files, stage.selection_run.as_str(), l)?;
            let mut selected =
                critx_wire::read_inventory(body(files, run.inputs.key.as_str())?, l)?;
            selected.retain(|b| cargo_input(b.key.as_str()));
            if let Some(first) = &inputs {
                if first != &selected {
                    return Err(invalid("Cargo inputs differ between stages"));
                }
            } else {
                for b in &selected {
                    let k = b.key.as_str();
                    if forbidden_path(k) {
                        return Err(invalid(format!(
                            "remove package Cargo or checkout configuration: {k}"
                        )));
                    }
                    if binding(k, body(files, k)?)? != *b {
                        return Err(invalid(format!("stage input binding mismatch: {k}")));
                    }
                }
                let sources =
                    critx_wire::read_inventory(body(files, "workspace-inventory.json")?, l)?;
                if sources.iter().ne(selected
                    .iter()
                    .filter(|b| b.key.as_str().starts_with("source/")))
                {
                    return Err(invalid("workspace inventory differs from stage sources"));
                }
                for key in ["source/Cargo.toml", "source/Cargo.lock"] {
                    if !contains(&selected, key) {
                        return Err(needed(key));
                    }
                }
                inputs = Some(selected);
            }
        }
        Ok(Self {
            files,
            cargo_inputs: inputs.unwrap_or_default(),
            cell,
        })
    }
    pub fn match_tool(&self, id: &str, digest: &Sha256Hex, version: &str) -> Result<()> {
        if !self
            .cell
            .stages
            .iter()
            .any(|s| s.stage_id == id && &s.tool_sha256 == digest && s.version == version)
        {
            return Err(invalid(format!(
                "install the matching tool version and digest for {id}"
            )));
        }
        Ok(())
    }
    pub fn cargo_config(&self, work: &Path) -> Result<String> {
        let overlay = if contains(&self.cargo_inputs, OVERLAY) {
            let bytes = body(self.files, OVERLAY)?;
            super::portable_cargo_config(bytes)?;
            toml::from_str::<Overlay>(
                std::str::from_utf8(bytes).map_err(|error| invalid(error.to_string()))?,
            )
            .map_err(|error| {
                invalid(format!(
                    "expected only portable Cargo patch mappings: {}",
                    error.message()
                ))
            })?
        } else {
            Overlay::default()
        };
        for (registry, providers) in &overlay.patch {
            for (name, p) in providers {
                if !crate::dispatch::cargo_name(registry)
                    || !crate::dispatch::cargo_name(name)
                    || p.package
                        .as_deref()
                        .is_some_and(|s| !crate::dispatch::cargo_name(s))
                    || !p.path.starts_with(&format!("overlay/{registry}/"))
                    || !contains(&self.cargo_inputs, &format!("{}/Cargo.toml", key(&p.path)?))
                {
                    return Err(invalid("expected a staged Cargo patch provider"));
                }
            }
        }
        let patch = toml::to_string(&overlay).map_err(|e| invalid(e.to_string()))?;
        let vendor = toml::Value::String(
            work.join("vendor")
                .to_str()
                .ok_or_else(|| invalid("vendor path encoding"))?
                .into(),
        );
        Ok(format!(
            "{patch}\n[source.crates-io]\nreplace-with='vendored'\n[source.vendored]\ndirectory={vendor}\n"
        ))
    }
}

fn contains(entries: &[Bytes], key: &str) -> bool {
    entries
        .binary_search_by(|b| b.key.as_str().cmp(key))
        .is_ok()
}
