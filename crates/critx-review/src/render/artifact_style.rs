//! Closed presentation data shared by review packets and documentation.
//!
//! Admission changes no evidence, assessment, authority or document population.
//! CSS and the source-owned Mineral/Verdigris palettes belong to the renderer.
use serde::{Deserialize, Serialize};

/// Material identity, independent of assessment and validation status colors.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactTheme {
    #[default]
    Hephaestus,
    Ares,
}

/// Supported styling directives; omitted fields retain their defaults.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArtifactStyle {
    pub theme: ArtifactTheme,
    /// Body measure in characters, inclusive range 64..=80; never a container cap.
    pub reading_measure: u8,
    /// Show static decorative header etching, without changing the release mark.
    pub etching: bool,
}

impl Default for ArtifactStyle {
    fn default() -> Self {
        Self {
            theme: ArtifactTheme::Hephaestus,
            reading_measure: 72,
            etching: false,
        }
    }
}

impl ArtifactStyle {
    /// Validate even programmatically constructed directives before rendering.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(64..=80).contains(&self.reading_measure) {
            return Err("style reading_measure must be between 64 and 80 characters");
        }
        Ok(())
    }
}
