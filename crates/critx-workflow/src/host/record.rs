//! The one install record: what an installation wrote, from which sources and
//! with which tools. `check` compares against it and `uninstall` removes
//! exactly what it lists.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub format: String,
    pub installer: Installer,
    /// Absolute project root; every other path is relative to it.
    pub root: String,
    pub scope: String,
    pub hosts: Vec<String>,
    /// Directory holding this record, the backups and the host plugin files.
    pub state: String,
    pub sources: Vec<Source>,
    pub tools: Vec<Tool>,
    /// Files this installation created; removed whole on uninstall.
    pub files: Vec<FileEntry>,
    /// Directories this installation created; removed on uninstall when empty.
    pub directories: Vec<String>,
    /// Files this installation changed without owning them.
    pub edits: Vec<Edit>,
    pub registrations: Vec<Registration>,
    /// Targets that already held exactly the planned bytes: verified, never
    /// written or removed by this installation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub present: Vec<FileEntry>,
    /// The arguments of the installation, so `check --fix` can rebuild it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestRecord>,
}

/// The arguments `install` ran with.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestRecord {
    pub hosts: Vec<String>,
    pub tools: String,
    pub sources: BTreeMap<String, String>,
    pub state: String,
    pub critic_model: String,
    pub permissions: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Installer {
    pub name: String,
    pub version: String,
    pub release: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub name: String,
    pub path: String,
    /// `HEAD` of the checkout, when `git` reports one.
    pub commit: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tool {
    pub name: String,
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub version: Option<String>,
    /// Feature name to `present`, `absent` or the reason it was not observed.
    pub features: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileEntry {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    /// Where the bytes came from: a source file or an embedded template.
    pub origin: String,
    /// Someone else's earlier bytes, kept beside the record, when `--fix`
    /// replaced a deviating target; uninstall puts them back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    pub path: String,
    pub existed: bool,
    /// Exact earlier bytes, kept beside the record, when the file existed.
    pub backup: Option<String>,
    pub before_sha256: Option<String>,
    pub after_sha256: String,
    pub added: Vec<Addition>,
}

/// One value this installation added to a JSON file it does not own.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Addition {
    /// Object keys from the document root to the array or map that received `value`.
    pub pointer: Vec<String>,
    /// Map key, when the container is a map; absent for an array element.
    pub key: Option<String>,
    pub value: Value,
    /// The member this addition replaced under `--fix`; restored on removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Value>,
    /// Taken out by `host disable`; `host enable` puts it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Registration {
    pub host: String,
    pub register: Vec<String>,
    pub unregister: Vec<String>,
    /// Whether `install --apply` ran `register` and it succeeded.
    pub applied: bool,
    /// Unregistered by `host disable herdr`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

impl Record {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let value = super::read_json(path)?;
        if value["format"] != super::RECORD_FORMAT {
            return Err(format!(
                "{} is not a {} record",
                path.display(),
                super::RECORD_FORMAT
            ));
        }
        serde_json::from_value(value).map_err(|error| {
            format!(
                "{} does not match the record format: {error}",
                path.display()
            )
        })
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        super::pretty(&serde_json::to_value(self).unwrap_or(Value::Null))
    }

    /// Whether this installation owns `path` (a created file).
    pub(crate) fn owns(&self, path: &str) -> bool {
        self.files.iter().any(|file| file.path == path)
    }
}
