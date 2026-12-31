use anyhow::{Context, Result, bail, ensure};
use critx_wire::parse_unique_json;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use super::{Directive, html_escape, html_escape_literal};

#[path = "structured/pages.rs"]
mod pages;

const CATALOG_FORMAT: &str = "critx-doc-artifacts/1";
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_RESOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_RESOURCE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ARTIFACTS: usize = 512;
const MAX_TREE_NODES: usize = 16 * 1024;
const MAX_TREE_DEPTH: usize = 64;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_PATH_BYTES: usize = 1024;

/// A source file loaded before Markdown parsing begins.
#[derive(Clone, Debug)]
pub struct PreloadedArtifact {
    /// Catalog artifact identity.
    pub id: String,
    /// Exact source bytes; these are never normalized or rewritten.
    pub bytes: Vec<u8>,
}

impl PreloadedArtifact {
    /// Pair an artifact identity with its exact selected bytes.
    pub fn new(id: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            id: id.into(),
            bytes: bytes.into(),
        }
    }
}

/// A validated catalog record.
#[derive(Clone, Debug)]
pub struct ArtifactRecord {
    pub id: String,
    pub label: String,
    pub family: String,
    pub kind: String,
    pub source: String,
    pub summary: String,
    pub boundary: String,
    pub schema: Option<String>,
}

/// A declared relation between selected records.
#[derive(Clone, Debug)]
pub struct ArtifactRelation {
    pub source: String,
    pub target: String,
    pub label: String,
}

/// One source path required by a catalog.
#[derive(Clone, Debug)]
pub struct ArtifactSourceSpec {
    pub id: String,
    pub source: String,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    format: String,
    artifacts: Vec<RawArtifact>,
    #[serde(default)]
    relations: Vec<RawRelation>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArtifact {
    id: String,
    label: String,
    family: String,
    kind: String,
    source: String,
    summary: String,
    boundary: String,
    #[serde(default)]
    schema: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRelation {
    source: String,
    target: String,
    label: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SourceExtension {
    Json,
    Yaml,
    Text,
    Xml,
}

impl SourceExtension {
    fn download_suffix(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Text => "txt",
            Self::Xml => "xml",
        }
    }
}

#[derive(Clone, Debug)]
struct ArtifactResource {
    value: Option<Value>,
    extension: SourceExtension,
    sha256: String,
}

/// A duplicate-safe bounded catalog with all selected resources preloaded.
#[derive(Clone, Debug)]
pub struct ArtifactCatalog {
    records: BTreeMap<String, ArtifactRecord>,
    resources: BTreeMap<String, ArtifactResource>,
    relations: Vec<ArtifactRelation>,
    layouts: BTreeMap<String, pages::Layout>,
}

pub(super) struct DetailPage {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub body_html: String,
    pub parent_slug: String,
    pub parent_title: String,
}

impl ArtifactCatalog {
    /// Parse a catalog and bind each selected source to caller-supplied bytes.
    pub fn from_preloaded(catalog_bytes: &[u8], resources: Vec<PreloadedArtifact>) -> Result<Self> {
        ensure!(
            catalog_bytes.len() <= MAX_CATALOG_BYTES,
            "artifact catalog exceeds 8 MiB"
        );
        let raw = parse_catalog(catalog_bytes)?;
        let (records, relations) = validate_catalog(raw)?;
        ensure!(
            resources.len() <= MAX_ARTIFACTS,
            "artifact resource count exceeds 512"
        );
        let mut supplied = BTreeMap::new();
        for resource in resources {
            ensure!(
                valid_id(&resource.id),
                "invalid preloaded artifact id {:?}",
                resource.id
            );
            ensure!(
                supplied
                    .insert(resource.id.clone(), resource.bytes)
                    .is_none(),
                "duplicate preloaded artifact id {}",
                resource.id
            );
        }
        let mut loaded = BTreeMap::new();
        let mut total = 0usize;
        for (id, record) in &records {
            let bytes = supplied
                .remove(id)
                .with_context(|| format!("catalog artifact {id} has no preloaded source bytes"))?;
            ensure!(
                bytes.len() <= MAX_RESOURCE_BYTES,
                "artifact {id} exceeds 8 MiB"
            );
            total = total
                .checked_add(bytes.len())
                .context("artifact resources exceed the aggregate byte bound")?;
            ensure!(
                total <= MAX_RESOURCE_TOTAL_BYTES,
                "artifact resources exceed 64 MiB"
            );
            let extension = source_extension(&record.source)?;
            let value = match extension {
                SourceExtension::Json => Some(parse_unique_json(&bytes).map_err(|error| {
                    anyhow::anyhow!("artifact {id} has invalid or duplicate-key JSON: {error}")
                })?),
                SourceExtension::Yaml => Some(crate::yaml_value(&bytes).with_context(|| {
                    format!("artifact {id} YAML is not bounded JSON-compatible data")
                })?),
                SourceExtension::Text | SourceExtension::Xml => {
                    ensure!(
                        record.kind == "source",
                        "structured artifact {} must use JSON or YAML",
                        record.id
                    );
                    None
                }
            };
            if let Some(value) = &value {
                let mut nodes = 0;
                validate_value_bounds(value, 0, &mut nodes)?;
            }
            loaded.insert(
                id.clone(),
                ArtifactResource {
                    sha256: format!("sha256:{:x}", Sha256::digest(&bytes)),
                    value,
                    extension,
                },
            );
        }
        ensure!(
            supplied.is_empty(),
            "preloaded resources contain an artifact not selected by the catalog"
        );
        let layouts = loaded
            .iter()
            .map(|(id, resource)| Ok((id.clone(), pages::Layout::new(resource.value.as_ref())?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        Ok(Self {
            records,
            resources: loaded,
            relations,
            layouts,
        })
    }

    /// Alias naming the catalog's JSON wire format.
    pub fn from_json_bytes(
        catalog_bytes: &[u8],
        resources: Vec<PreloadedArtifact>,
    ) -> Result<Self> {
        Self::from_preloaded(catalog_bytes, resources)
    }

    /// Return all records in deterministic order.
    pub fn records(&self) -> impl Iterator<Item = &ArtifactRecord> {
        self.records.values()
    }

    /// Return exact manifest-declared relations.
    pub fn relations(&self) -> &[ArtifactRelation] {
        &self.relations
    }

    /// Return source specifications needed to construct this catalog.
    pub fn source_specs(&self) -> impl Iterator<Item = ArtifactSourceSpec> + '_ {
        self.records.values().map(|record| ArtifactSourceSpec {
            id: record.id.clone(),
            source: record.source.clone(),
            kind: record.kind.clone(),
        })
    }

    pub(super) fn detail_pages(
        &self,
        family: &str,
        parent_slug: &str,
        parent_title: &str,
    ) -> Result<Vec<DetailPage>> {
        let mut result = Vec::new();
        for record in self
            .records
            .values()
            .filter(|record| record.family == family)
        {
            let count = self.layouts[&record.id].parts.len();
            for part in 0..count {
                let slug = pages::slug(&record.id, part);
                let prefix = super::offline_root(&slug);
                let tree = pages::tree(record, self, part, &prefix)?;
                let title = if count == 1 {
                    record.label.clone()
                } else {
                    format!("{} — part {} of {count}", record.label, part + 1)
                };
                let mut links = Vec::new();
                if part > 0 {
                    links.push(format!(
                        "<a href=\"{}{}/index.html\">Artifact index</a>",
                        prefix,
                        pages::slug(&record.id, 0)
                    ));
                    links.push(format!(
                        "<a rel=\"prev\" href=\"{}{}/index.html\">Previous part</a>",
                        prefix,
                        pages::slug(&record.id, part - 1)
                    ));
                }
                if part + 1 < count {
                    links.push(format!(
                        "<a rel=\"next\" href=\"{}{}/index.html\">Next part</a>",
                        prefix,
                        pages::slug(&record.id, part + 1)
                    ));
                }
                let navigation = if links.is_empty() {
                    String::new()
                } else {
                    format!(
                        "<nav aria-label=\"Artifact parts\"><p>{}</p></nav>",
                        links.join(", ")
                    )
                };
                let body_html = format!(
                    "<section class=\"structured-explorer model-console\" data-structured-explorer data-explorer-family=\"{}\"><div data-structured-tools hidden><label>Filter fields on this page <input type=\"search\" data-structured-filter></label><button type=\"button\" data-structured-filter-clear>Clear</button><span data-structured-filter-count aria-live=\"polite\"></span></div>{navigation}<section data-structured-panel=\"{}\" id=\"artifact-{}\">{}<div class=\"structured-tree\">{tree}</div></section>{navigation}</section>",
                    html_escape(&record.family),
                    html_escape(&record.id),
                    html_escape(&record.id),
                    render_metadata(record, self, &prefix, None),
                );
                result.push(DetailPage {
                    slug,
                    title,
                    description: record.summary.clone(),
                    body_html,
                    parent_slug: if part == 0 {
                        parent_slug.into()
                    } else {
                        pages::slug(&record.id, 0)
                    },
                    parent_title: if part == 0 {
                        parent_title.into()
                    } else {
                        record.label.clone()
                    },
                });
            }
        }
        Ok(result)
    }
}

/// Read catalog metadata without reading any source file.
pub fn artifact_source_specs(catalog_bytes: &[u8]) -> Result<Vec<ArtifactSourceSpec>> {
    ensure!(
        catalog_bytes.len() <= MAX_CATALOG_BYTES,
        "artifact catalog exceeds 8 MiB"
    );
    let raw = parse_catalog(catalog_bytes)?;
    let (records, _) = validate_catalog(raw)?;
    Ok(records
        .values()
        .map(|record| ArtifactSourceSpec {
            id: record.id.clone(),
            source: record.source.clone(),
            kind: record.kind.clone(),
        })
        .collect())
}

fn parse_catalog(bytes: &[u8]) -> Result<RawCatalog> {
    let value = parse_unique_json(bytes)
        .map_err(|error| anyhow::anyhow!("invalid or duplicate-key artifact catalog: {error}"))?;
    serde_json::from_value(value).context("artifact catalog does not match its closed format")
}

fn validate_catalog(
    raw: RawCatalog,
) -> Result<(BTreeMap<String, ArtifactRecord>, Vec<ArtifactRelation>)> {
    ensure!(
        raw.format == CATALOG_FORMAT,
        "unsupported artifact catalog format"
    );
    ensure!(
        raw.artifacts.len() <= MAX_ARTIFACTS,
        "artifact catalog contains more than 512 artifacts"
    );
    let mut records = BTreeMap::new();
    for raw in raw.artifacts {
        ensure!(valid_id(&raw.id), "invalid artifact id {:?}", raw.id);
        for (field, value) in [
            ("label", raw.label.as_str()),
            ("summary", raw.summary.as_str()),
            ("boundary", raw.boundary.as_str()),
        ] {
            validate_text(value, field)?;
        }
        ensure!(
            valid_family(&raw.family),
            "unsupported artifact family {:?}",
            raw.family
        );
        ensure!(
            valid_kind(&raw.kind),
            "unsupported artifact kind {:?}",
            raw.kind
        );
        validate_source_path(&raw.source)?;
        if let Some(schema) = &raw.schema {
            ensure!(valid_id(schema), "invalid schema artifact id {:?}", schema);
        }
        ensure!(
            records
                .insert(
                    raw.id.clone(),
                    ArtifactRecord {
                        id: raw.id,
                        label: raw.label,
                        family: raw.family,
                        kind: raw.kind,
                        source: raw.source,
                        summary: raw.summary,
                        boundary: raw.boundary,
                        schema: raw.schema,
                    }
                )
                .is_none(),
            "duplicate artifact id"
        );
    }
    let mut relations = Vec::with_capacity(raw.relations.len());
    let mut relation_keys = BTreeSet::new();
    for raw in raw.relations {
        ensure!(
            records.contains_key(&raw.source),
            "relation names unknown source {}",
            raw.source
        );
        ensure!(
            records.contains_key(&raw.target),
            "relation names unknown target {}",
            raw.target
        );
        validate_text(&raw.label, "relation.label")?;
        ensure!(
            relation_keys.insert((raw.source.clone(), raw.target.clone(), raw.label.clone())),
            "duplicate artifact relation"
        );
        relations.push(ArtifactRelation {
            source: raw.source,
            target: raw.target,
            label: raw.label,
        });
    }
    for record in records.values() {
        if let Some(schema) = &record.schema {
            let schema_record = records.get(schema).with_context(|| {
                format!(
                    "artifact {} references unknown schema {}",
                    record.id, schema
                )
            })?;
            ensure!(
                schema_record.kind == "schema",
                "artifact {} schema {} is not a schema artifact",
                record.id,
                schema
            );
        }
    }
    Ok((records, relations))
}

fn validate_text(value: &str, field: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{field} must not be empty");
    ensure!(value.len() <= MAX_TEXT_BYTES, "{field} exceeds 64 KiB");
    ensure!(
        !value
            .chars()
            .any(|character| character.is_control() || (0x7f..=0x9f).contains(&(character as u32))),
        "{field} contains a control character"
    );
    Ok(())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-')
        && !value.contains("--")
}

fn valid_family(value: &str) -> bool {
    matches!(value, "pcx" | "mxo" | "xpl" | "critx" | "cert")
}

fn valid_kind(value: &str) -> bool {
    matches!(
        value,
        "example" | "schema" | "model" | "catalog" | "result" | "source"
    )
}

// Hidden and private-name components are a deliberate public-selection boundary.
// Callers must publish a visible, reviewed copy instead of weakening this check.
fn validate_source_path(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= MAX_PATH_BYTES,
        "unsafe artifact source path"
    );
    ensure!(
        !value.starts_with('/') && !value.starts_with('\\'),
        "artifact source path must be relative"
    );
    ensure!(
        !value
            .bytes()
            .any(|byte| byte == 0 || byte.is_ascii_control() || byte == b'\\'),
        "artifact source path contains an unsafe character"
    );
    let mut count = 0;
    for component in value.split('/') {
        ensure!(
            !component.is_empty() && component != "." && component != "..",
            "unsafe artifact source path"
        );
        ensure!(
            !component.starts_with('.'),
            "hidden artifact source paths are not selected"
        );
        ensure!(
            !matches!(
                component,
                "private"
                    | "priv"
                    | "secret"
                    | "secrets"
                    | "target"
                    | ".pcx"
                    | ".runtime"
                    | ".critique"
            ),
            "private artifact source paths are not selected"
        );
        ensure!(
            component
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')),
            "artifact source path contains an unsupported component"
        );
        count += 1;
    }
    ensure!(count > 0, "artifact source path is empty");
    Ok(())
}

fn source_extension(source: &str) -> Result<SourceExtension> {
    let extension = source
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .context("artifact source must have a supported extension")?;
    match extension.as_str() {
        "json" => Ok(SourceExtension::Json),
        "yaml" | "yml" => Ok(SourceExtension::Yaml),
        "txt" => Ok(SourceExtension::Text),
        "xml" => Ok(SourceExtension::Xml),
        _ => bail!("artifact source must use .json, .yaml, .yml, .xml, or .txt"),
    }
}

fn validate_value_bounds(value: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
    ensure!(
        depth <= MAX_TREE_DEPTH,
        "artifact value exceeds 64 nesting levels"
    );
    *nodes = nodes
        .checked_add(1)
        .context("artifact value exceeds the node bound")?;
    ensure!(
        *nodes <= MAX_TREE_NODES,
        "artifact value exceeds 16384 nodes"
    );
    match value {
        Value::Array(values) => {
            for child in values {
                validate_value_bounds(child, depth + 1, nodes)?;
            }
        }
        Value::Object(values) => {
            for (key, child) in values {
                validate_text(key, "artifact object key")?;
                validate_value_bounds(child, depth + 1, nodes)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
    Ok(())
}

pub(super) fn render_artifacts(
    directive: &Directive,
    catalog: Option<&ArtifactCatalog>,
    ids: &mut BTreeSet<String>,
    href_prefix: &str,
) -> Result<String> {
    ensure!(
        directive.children.is_empty(),
        "artifacts is a leaf directive"
    );
    let family = directive
        .attrs
        .get("family")
        .context("artifacts requires family=...")?;
    ensure!(
        valid_family(family),
        "unsupported artifact family {family:?}"
    );
    let catalog = catalog.context("artifacts directive requires a preloaded artifact catalog")?;
    let selected: Vec<&ArtifactRecord> = catalog
        .records
        .values()
        .filter(|record| record.family == *family)
        .collect();
    ensure!(
        !selected.is_empty(),
        "artifact catalog has no records for family {family}"
    );
    let root_id = format!("structured-explorer-{family}");
    ensure!(
        ids.insert(root_id.clone()),
        "duplicate structured explorer id {root_id}"
    );
    let selected_ids: BTreeSet<&str> = selected.iter().map(|record| record.id.as_str()).collect();
    let mut controls = Vec::with_capacity(selected.len());
    let mut panels = Vec::with_capacity(selected.len());
    for record in &selected {
        let panel_id = format!("artifact-{}", record.id);
        ensure!(
            ids.insert(panel_id.clone()),
            "duplicate artifact panel id {panel_id}"
        );
        controls.push(format!(
            "<li><a data-structured-subject=\"{}\" href=\"#{}\"><strong>{}</strong></a></li>",
            html_escape(&record.id),
            html_escape(&panel_id),
            html_escape(&record.label)
        ));
        panels.push(render_panel(record, catalog, href_prefix)?);
    }
    let mut relations = Vec::new();
    for relation in &catalog.relations {
        if !selected_ids.contains(relation.source.as_str()) {
            continue;
        }
        let source = catalog
            .records
            .get(&relation.source)
            .expect("validated relation source");
        let target = catalog
            .records
            .get(&relation.target)
            .expect("validated relation target");
        let target_html = if selected_ids.contains(relation.target.as_str()) {
            format!(
                "<a href=\"#artifact-{}\">{}</a>",
                html_escape(&target.id),
                html_escape(&target.label)
            )
        } else {
            format!("<span>{}</span>", html_escape(&target.label))
        };
        relations.push(format!("<li data-source=\"{}\" data-target=\"{}\" data-label=\"{}\"><a href=\"#artifact-{}\">{}</a> <span aria-hidden=\"true\">→</span> {} <span class=\"structured-relation-label\">{}</span></li>", html_escape(&relation.source), html_escape(&relation.target), html_escape(&relation.label), html_escape(&source.id), html_escape(&source.label), target_html, html_escape(&relation.label)));
    }
    let relations_html = if relations.is_empty() {
        String::new()
    } else {
        format!(
            "<section class=\"structured-relations\" aria-label=\"Declared relations\"><h3>Declared relations</h3><ul data-structured-relations>{}</ul></section>",
            relations.join("\n")
        )
    };
    Ok(format!(
        "<section class=\"structured-explorer model-console\" data-structured-explorer data-explorer-family=\"{}\" id=\"{}\"><div data-structured-tools hidden><label>Filter artifact titles <input type=\"search\" data-structured-filter></label><button type=\"button\" data-structured-filter-clear>Clear</button><span data-structured-filter-count aria-live=\"polite\"></span></div><nav class=\"structured-subjects\" aria-label=\"{} artifacts\"><ul>{}</ul></nav><div class=\"structured-panels\">{}</div>{}</section>",
        html_escape(family),
        html_escape(&root_id),
        html_escape(family),
        controls.join("\n"),
        panels.join("\n"),
        relations_html
    ))
}

fn render_panel(
    record: &ArtifactRecord,
    catalog: &ArtifactCatalog,
    href_prefix: &str,
) -> Result<String> {
    let explore_href = pages::href(catalog, &record.id, "", href_prefix);
    Ok(format!(
        "<details data-structured-panel=\"{}\" id=\"artifact-{}\"><summary><strong>{}</strong> <span class=\"structured-kind\">{}</span></summary>{}</details>",
        html_escape(&record.id),
        html_escape(&record.id),
        html_escape(&record.label),
        html_escape(&record.kind),
        render_metadata(record, catalog, href_prefix, Some(&explore_href)),
    ))
}

fn render_metadata(
    record: &ArtifactRecord,
    catalog: &ArtifactCatalog,
    href_prefix: &str,
    explore_href: Option<&str>,
) -> String {
    let explore = explore_href.map_or_else(String::new, |href| {
        format!(
            "<a href=\"{}\">Explore every field</a> | ",
            html_escape(href)
        )
    });
    let resource = &catalog.resources[&record.id];
    let download = format!(
        "{href_prefix}artifacts/{}.{}",
        record.id,
        resource.extension.download_suffix()
    );
    let schema = record
        .schema
        .as_ref()
        .map(|schema| {
            format!(
                "<p class=\"structured-schema\">Schema: <a href=\"{}\">{}</a></p>",
                html_escape(&pages::href(catalog, schema, "", href_prefix)),
                html_escape(schema),
            )
        })
        .unwrap_or_default();
    format!(
        "<div class=\"structured-metadata\"><p>{}</p><p>Source: <code>{}</code></p><p>SHA-256: <code>{}</code></p><p class=\"structured-boundary\">{}</p>{schema}</div><p class=\"structured-download\">{explore}<a href=\"{}\">Open exact source</a> | <a download href=\"{}\">Download exact source</a></p>",
        html_escape(&record.summary),
        html_escape(&record.source),
        html_escape(&resource.sha256),
        html_escape(&record.boundary),
        html_escape(&download),
        html_escape(&download),
    )
}

fn render_value(
    value: &Value,
    pointer: &str,
    label: &str,
    record: &ArtifactRecord,
    schema: Option<(&str, &Value)>,
    depth: usize,
    links: (&ArtifactCatalog, &str),
) -> Result<String> {
    ensure!(
        depth <= MAX_TREE_DEPTH,
        "artifact value exceeds 64 nesting levels"
    );
    let id = pointer_id(&record.id, pointer);
    match value {
        Value::Object(values) => {
            let mut children = Vec::with_capacity(values.len());
            for (key, child) in values {
                let child_pointer = pointer_join(pointer, key);
                children.push(render_value(
                    child,
                    &child_pointer,
                    key,
                    record,
                    schema,
                    depth + 1,
                    links,
                )?);
            }
            let empty = if values.is_empty() {
                "<p class=\"structured-empty\">Empty object</p>"
            } else {
                ""
            };
            let leaf = if values.is_empty() {
                " data-structured-leaf=\"true\""
            } else {
                ""
            };
            Ok(format!(
                "<details class=\"structured-node structured-object\" data-structured-pointer=\"{}\"{} id=\"{}\"><summary><span class=\"structured-key\"><code>{}</code></span> <span class=\"structured-type\">object</span> <span class=\"structured-count\">{}</span></summary><div class=\"structured-children\">{}{}</div></details>",
                html_escape(pointer),
                leaf,
                html_escape(&id),
                html_escape_literal(label),
                values.len(),
                empty,
                children.join("\n")
            ))
        }
        Value::Array(values) => {
            let mut children = Vec::with_capacity(values.len());
            for (index, child) in values.iter().enumerate() {
                let child_pointer = pointer_join(pointer, &index.to_string());
                children.push(render_value(
                    child,
                    &child_pointer,
                    &format!("[{index}]"),
                    record,
                    schema,
                    depth + 1,
                    links,
                )?);
            }
            let empty = if values.is_empty() {
                "<p class=\"structured-empty\">Empty array</p>"
            } else {
                ""
            };
            let leaf = if values.is_empty() {
                " data-structured-leaf=\"true\""
            } else {
                ""
            };
            Ok(format!(
                "<details class=\"structured-node structured-array\" data-structured-pointer=\"{}\"{} id=\"{}\"><summary><span class=\"structured-key\"><code>{}</code></span> <span class=\"structured-type\">array</span> <span class=\"structured-count\">{}</span></summary><div class=\"structured-children\">{}{}</div></details>",
                html_escape(pointer),
                leaf,
                html_escape(&id),
                html_escape_literal(label),
                values.len(),
                empty,
                children.join("\n")
            ))
        }
        Value::Null => Ok(render_scalar(&id, pointer, label, "null", "null", None)),
        Value::Bool(value) => Ok(render_scalar(
            &id,
            pointer,
            label,
            "boolean",
            if *value { "true" } else { "false" },
            None,
        )),
        Value::Number(value) => Ok(render_scalar(
            &id,
            pointer,
            label,
            "number",
            &value.to_string(),
            None,
        )),
        Value::String(value) => {
            let reference = if label == "$ref" {
                Some(render_ref(value, schema, links)?)
            } else {
                None
            };
            Ok(render_scalar(
                &id,
                pointer,
                label,
                "string",
                value,
                reference.as_deref(),
            ))
        }
    }
}

fn render_scalar(
    id: &str,
    pointer: &str,
    label: &str,
    kind: &str,
    value: &str,
    reference: Option<&str>,
) -> String {
    format!(
        "<div class=\"structured-node structured-scalar\" data-structured-pointer=\"{}\" data-structured-leaf=\"true\" id=\"{}\"><span class=\"structured-key\"><code>{}</code></span> <span class=\"structured-type\">{}</span> <code class=\"structured-value\">{}</code>{}</div>",
        html_escape(pointer),
        html_escape(id),
        html_escape_literal(label),
        html_escape(kind),
        html_escape_literal(value),
        reference.unwrap_or_default()
    )
}

fn render_ref(
    value: &str,
    schema: Option<(&str, &Value)>,
    links: (&ArtifactCatalog, &str),
) -> Result<String> {
    let escaped = html_escape_literal(value);
    if !value.starts_with('#') {
        return Ok(format!(
            "<span class=\"structured-ref\">External/native schema reference: <code>{escaped}</code></span>"
        ));
    }
    let Some((schema_id, schema_value)) = schema else {
        return Ok(format!(
            "<span class=\"structured-ref\">Unresolved local schema reference: <code>{escaped}</code></span>"
        ));
    };
    let Some(pointer) = decode_local_ref(value) else {
        return Ok(format!(
            "<span class=\"structured-ref\">Unresolved local schema reference: <code>{escaped}</code></span>"
        ));
    };
    if schema_value.pointer(&pointer).is_some() {
        let href = pages::href(links.0, schema_id, &pointer, links.1);
        Ok(format!(
            "<a class=\"structured-ref\" href=\"{}\">Local schema reference: <code>{}</code></a>",
            html_escape(&href),
            escaped
        ))
    } else {
        Ok(format!(
            "<span class=\"structured-ref\">Unresolved local schema reference: <code>{escaped}</code></span>"
        ))
    }
}

fn decode_local_ref(value: &str) -> Option<Cow<'_, str>> {
    let fragment = value.strip_prefix('#')?;
    let pointer = if fragment.as_bytes().contains(&b'%') {
        let mut decoded = Vec::with_capacity(fragment.len());
        let mut bytes = fragment.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                decoded.push((high * 16 + low) as u8);
            } else {
                decoded.push(byte);
            }
        }
        Cow::Owned(String::from_utf8(decoded).ok()?)
    } else {
        Cow::Borrowed(fragment)
    };
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return None;
    }
    // URI decoding must preserve RFC6901 token escapes for Value::pointer.
    for token in pointer.split('/').skip(1) {
        let mut bytes = token.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
                return None;
            }
        }
    }
    Some(pointer)
}

fn pointer_join(pointer: &str, token: &str) -> String {
    let token = token.replace('~', "~0").replace('/', "~1");
    format!("{pointer}/{token}")
}

fn pointer_id(artifact_id: &str, pointer: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let suffix_len = if pointer.is_empty() {
        4
    } else {
        pointer.len() * 2
    };
    let mut id = String::with_capacity(artifact_id.len() + 12 + suffix_len);
    id.push_str("artifact-");
    id.push_str(artifact_id);
    id.push_str("-p-");
    if pointer.is_empty() {
        id.push_str("root");
    } else {
        for &byte in pointer.as_bytes() {
            id.push(char::from(HEX[usize::from(byte >> 4)]));
            id.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic_catalog(source: &str, kind: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "format": CATALOG_FORMAT,
            "artifacts": [{"id":"example","label":"Example","family":"pcx","kind":kind,"source":source,"summary":"Summary","boundary":"Boundary"}],
            "relations": []
        })).expect("test catalog")
    }

    #[test]
    fn rejects_unsafe_paths_and_duplicate_keys() {
        let catalog = basic_catalog("../secret.json", "example");
        assert!(
            ArtifactCatalog::from_preloaded(
                &catalog,
                vec![PreloadedArtifact::new("example", b"{}".to_vec())]
            )
            .is_err()
        );
        assert!(
            parse_catalog(br#"{"format":"critx-doc-artifacts/1","format":"other","artifacts":[]}"#)
                .is_err()
        );
    }

    #[test]
    fn rejects_duplicate_json_and_yaml_keys() {
        let catalog = basic_catalog("example.json", "example");
        assert!(
            ArtifactCatalog::from_preloaded(
                &catalog,
                vec![PreloadedArtifact::new(
                    "example",
                    br#"{"a":1,"a":2}"#.to_vec()
                )]
            )
            .is_err()
        );
        let catalog = basic_catalog("example.yaml", "example");
        assert!(
            ArtifactCatalog::from_preloaded(
                &catalog,
                vec![PreloadedArtifact::new("example", b"a: 1\na: 2\n".to_vec())]
            )
            .is_err()
        );
    }

    #[test]
    fn preserves_scalar_pointers_and_escapes_untrusted_values() -> Result<()> {
        let catalog = serde_json::to_vec(&serde_json::json!({
            "format": CATALOG_FORMAT,
            "artifacts": [
                {"id":"example","label":"Example","family":"pcx","kind":"example","source":"example.json","summary":"Summary","boundary":"Boundary","schema":"schema"},
                {"id":"schema","label":"Schema","family":"pcx","kind":"schema","source":"schema.json","summary":"Schema","boundary":"Boundary"}
            ], "relations": []
        }))?;
        let catalog = ArtifactCatalog::from_preloaded(&catalog, vec![
            PreloadedArtifact::new("example", br##"{"false":false,"null":null,"empty":[],"object":{},"long":"<unsafe>","$ref":"#/$defs/name"}"##.to_vec()),
            PreloadedArtifact::new("schema", br#"{"$defs":{"name":{"type":"string"}}}"#.to_vec()),
        ])?;
        let example = catalog
            .records()
            .find(|r| r.id == "example")
            .context("missing example record")?;
        let panel = render_panel(example, &catalog, "../")?;
        assert!(panel.contains(concat!(
            r#"<p class="structured-download"><a href="../artifacts/explore/example/index.html#artifact-example-p-root">Explore every field</a> | "#,
            r#"<a href="../artifacts/example.json">Open exact source</a> | <a download href="../artifacts/example.json">Download exact source</a></p>"#
        )));
        let html = catalog
            .detail_pages("pcx", "reference/pcx", "PCX")?
            .into_iter()
            .find(|page| page.slug == "artifacts/explore/example")
            .expect("example detail")
            .body_html;
        assert!(html.contains("data-structured-pointer=\"/false\""));
        assert!(html.contains("data-structured-pointer=\"/null\""));
        assert!(html.contains("&lt;unsafe&gt;"));
        assert!(!html.contains("Explore every field"));
        Ok(())
    }

    #[test]
    fn schema_artifacts_resolve_their_own_local_references() -> Result<()> {
        let catalog = ArtifactCatalog::from_preloaded(
            &basic_catalog("schema.json", "schema"),
            vec![PreloadedArtifact::new(
                "example",
                br##"{"$defs":{"name":{"type":"string"}},"$ref":"#/$defs/name"}"##.to_vec(),
            )],
        )?;
        let html = catalog
            .detail_pages("pcx", "reference/pcx", "PCX")?
            .remove(0)
            .body_html;
        let target = "artifact-example-p-2f24646566732f6e616d65";
        assert!(html.contains(&format!(
            "href=\"../../../artifacts/explore/example/index.html#{target}\""
        )));
        assert!(html.contains(&format!("id=\"{target}\"")));
        Ok(())
    }

    #[test]
    fn paginated_artifacts_retain_every_original_leaf_and_cross_page_reference() -> Result<()> {
        let mut definitions = serde_json::Map::new();
        for index in 0..800 {
            definitions.insert(
                format!("field{index:04}"),
                serde_json::json!({"type":"string","description":"x".repeat(512)}),
            );
        }
        let source = serde_json::to_vec(
            &serde_json::json!({"$defs":definitions,"$ref":"#/$defs/field0799"}),
        )?;
        let catalog = ArtifactCatalog::from_preloaded(
            &basic_catalog("schema.json", "schema"),
            vec![PreloadedArtifact::new("example", source)],
        )?;
        let pages = catalog.detail_pages("pcx", "reference/pcx", "PCX")?;
        for index in 0..800 {
            let pointer = format!("data-structured-pointer=\"/$defs/field{index:04}/description\"");
            assert_eq!(
                pages
                    .iter()
                    .map(|page| page.body_html.matches(&pointer).count())
                    .sum::<usize>(),
                1,
                "{pointer}"
            );
        }
        let target = "artifact-example-p-2f24646566732f6669656c6430373939";
        let owner = pages
            .iter()
            .find(|page| page.body_html.contains(&format!("id=\"{target}\"")))
            .expect("last definition owner");
        let referring = pages
            .iter()
            .find(|page| page.body_html.contains("data-structured-pointer=\"/$ref\""))
            .expect("reference owner");
        assert_ne!(owner.slug, referring.slug);
        assert!(
            referring
                .body_html
                .contains(&format!("{}/index.html#{target}", owner.slug))
        );
        Ok(())
    }

    #[test]
    fn resolves_fragment_pointers_without_double_decoding_tokens() {
        let schema = serde_json::json!({"$defs": {"a/b~c": {"type": "string"}, "": false}});
        let pointer = decode_local_ref("#/%24defs/a~1b~0c").expect("valid fragment");
        assert_eq!(pointer, "/$defs/a~1b~0c");
        assert_eq!(
            schema.pointer(&pointer),
            Some(&serde_json::json!({"type": "string"}))
        );
        assert_eq!(
            schema.pointer(&decode_local_ref("#/$defs/").expect("empty key")),
            Some(&Value::Bool(false))
        );
        assert!(decode_local_ref("#/broken~2token").is_none());
        assert!(decode_local_ref("#/%FF").is_none());
        assert!(serde_json::json!([false, true]).pointer("/01").is_none());
    }

    #[test]
    fn rejects_depth_and_resource_bounds() {
        let catalog = basic_catalog("example.json", "example");
        assert!(
            ArtifactCatalog::from_preloaded(
                &catalog,
                vec![PreloadedArtifact::new(
                    "example",
                    vec![b' '; MAX_RESOURCE_BYTES + 1]
                )]
            )
            .is_err()
        );
        let mut value = "[".repeat(MAX_TREE_DEPTH + 1);
        value.push('0');
        value.push_str(&"]".repeat(MAX_TREE_DEPTH + 1));
        assert!(
            ArtifactCatalog::from_preloaded(
                &catalog,
                vec![PreloadedArtifact::new("example", value.into_bytes())]
            )
            .is_err()
        );
    }
}
