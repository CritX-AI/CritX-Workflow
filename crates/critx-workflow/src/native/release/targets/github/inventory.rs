//! The hosted job's inventory. The digest covers the supplied file, including its final newline.
use super::{Hosted, err, valid_version};
use critx_wire::Digest;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub key: String,
    pub length: u64,
    pub sha256: String,
    #[serde(default)]
    pub reproducible: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Child {
    ReleaseDraft {
        id: String,
        tag: String,
        title: String,
        notes: String,
    },
    ReleaseAsset {
        id: String,
        file: String,
    },
    ReleasePublish {
        id: String,
    },
    Image {
        id: String,
        file: String,
        reference: String,
        manifest_digest: Digest,
    },
    Crate {
        id: String,
        file: String,
        name: String,
        version: String,
        cksum: String,
    },
}
impl Child {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::ReleaseDraft { id, .. }
            | Self::ReleaseAsset { id, .. }
            | Self::ReleasePublish { id }
            | Self::Image { id, .. }
            | Self::Crate { id, .. } => id,
        }
    }
    #[must_use]
    pub fn file(&self) -> Option<&str> {
        match self {
            Self::ReleaseAsset { file, .. }
            | Self::Image { file, .. }
            | Self::Crate { file, .. } => Some(file),
            _ => None,
        }
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    repository: String,
    version: String,
    commit: String,
    files: Vec<FileEntry>,
    children: Vec<Child>,
}
#[derive(Debug)]
pub struct Inventory {
    pub version: String,
    pub files: BTreeMap<String, FileEntry>,
    pub children: Vec<Child>,
}
impl Inventory {
    /// Reject mismatched or ambiguous identities before deriving a destination or request from them.
    /// # Errors
    /// The file differs from its seal, or its child order, fields or file bindings are invalid.
    pub fn read(bytes: &[u8], record: &Hosted) -> Result<Self, String> {
        if bytes.len() > 1024 * 1024
            || super::hex(&Digest::from_bytes(bytes)) != record.inventory_sha256
        {
            return Err("the exact inventory file differs from its seal".into());
        }
        let d: Document = serde_json::from_slice(bytes).map_err(err)?;
        if d.format != "regen.release-inventory/1"
            || d.repository != record.repository
            || d.commit != record.commit
            || d.commit.len() != 40
            || !super::commit_ok(&d.commit)
            || !valid_version(&d.version)
            || d.children.is_empty()
            || d.files.is_empty()
        {
            return Err("bind the inventory to the sealed repository, version and commit".into());
        }
        let mut files = BTreeMap::new();
        for f in d.files {
            super::super::cargo_adapter::segment(&f.key, "inventory file")?;
            Digest::parse(&format!("sha256:{}", f.sha256)).map_err(err)?;
            if f.key == "inventory.json" || files.insert(f.key.clone(), f).is_some() {
                return Err("duplicate or reserved inventory file".into());
            }
        }
        let mut ids = BTreeSet::new();
        let mut used = BTreeSet::new();
        let mut rank = 0;
        let tag = format!("v{}", d.version);
        for c in &d.children {
            if !ids.insert(c.id()) {
                return Err(format!("repeated child {}", c.id()));
            }
            let f = c
                .file()
                .map(|k| {
                    if !used.insert(k) {
                        return Err(format!("two children use {k}"));
                    }
                    files
                        .get(k)
                        .ok_or_else(|| format!("missing inventory file {k}"))
                })
                .transpose()?;
            let (order, valid) = match c {
                Child::ReleaseDraft { id, tag: t, .. } => (1, id == "release-draft" && t == &tag),
                Child::ReleaseAsset { id, file } => (
                    2,
                    ids.contains("release-draft") && id == &format!("asset:{file}"),
                ),
                Child::ReleasePublish { id } => {
                    (3, ids.contains("release-draft") && id == "release-publish")
                }
                Child::Image { id, reference, .. } => {
                    (4, id == "image" && reference.ends_with(&format!(":{tag}")))
                }
                Child::Crate {
                    id,
                    name,
                    version,
                    file,
                    cksum,
                } => (
                    5,
                    valid_version(version)
                        && super::super::cargo_adapter::segment(name, "crate name").is_ok()
                        && id == &format!("crate:{name}@{version}")
                        && file == &format!("{name}-{version}.crate")
                        && f.is_some_and(|f| f.sha256 == *cksum),
                ),
            };
            if order < rank
                || !valid
                || f.is_some_and(|f| {
                    f.reproducible && !matches!(c, Child::ReleaseAsset { .. } | Child::Crate { .. })
                })
            {
                return Err(format!("invalid or out-of-order child {}", c.id()));
            }
            rank = order;
        }
        if used.len() != files.len() {
            return Err("an inventory file belongs to no child".into());
        }
        Ok(Self {
            version: d.version,
            files,
            children: d.children,
        })
    }
}
