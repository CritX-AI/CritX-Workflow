//! Pure CritX mappings over explicitly selected ReGen capabilities.
//! No ambient filesystem, provider, SQL or network discovery occurs here.

#[cfg(feature = "render")]
pub mod artifact_style;
#[cfg(feature = "database")]
pub mod database;
#[cfg(feature = "render")]
mod documentation;
#[cfg(feature = "render")]
pub mod example_chain;
pub mod requirements;
#[cfg(feature = "render")]
pub mod review_ui;
#[cfg(feature = "render")]
pub mod showcase;
#[cfg(feature = "render")]
pub mod site;
#[cfg(feature = "transformation")]
pub mod transformation;

/// Source-owned selection of exact generic README/reference readings.
///
/// Paths are relative to the selected Workflow checkout.
#[cfg(feature = "render")]
pub const REFERENCE_MANUAL_MAPPING_JSON: &[u8] = include_bytes!("../assets/reference-manuals.json");

#[cfg(feature = "render")]
pub use documentation::{
    ArtifactCatalog, ArtifactRecord, ArtifactRelation, ArtifactSourceSpec, DocumentationIdentity,
    DocumentationPage, Glossary, NavigationItem, PreloadedArtifact, WorkflowMarkdownParser,
    artifact_source_specs, directive_names, parser_from_glossary_and_artifacts_bytes,
    parser_from_glossary_bytes,
};

/// Decode the JSON-compatible YAML subset under the renderer's ordinary node and expansion limits.
#[cfg(feature = "render")]
pub fn yaml_value(bytes: &[u8]) -> anyhow::Result<serde_json::Value> {
    let limits = regen_core::contracts::Limits::bounded();
    let document = regen_formats::yaml::Document::parse(bytes, &limits)?;
    Ok(critx_wire::parse_bounded_json(
        &document.to_json_checked(&limits, &regen_core::NeverCancel)?,
        Default::default(),
    )?)
}
