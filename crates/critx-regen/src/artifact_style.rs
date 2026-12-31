//! Closed presentation directives shared by generated review and documentation HTML.
//!
//! No authored text is interpolated into CSS. These directives never change
//! evidence, assessment, authority, controls or document population.

use critx_review::artifact_style::{ArtifactStyle, ArtifactTheme};
use std::fmt::Write as _;

/// The shared, static artifact skin (including paper and accessibility fallbacks).
pub const FOUNDATION_CSS: &str = concat!(
    include_str!("../assets/review-ui/theme.css"),
    "\n/* Original font licenses for this self-contained artifact.\n",
    include_str!("../assets/review-ui/licenses/space-grotesk-OFL.txt"),
    "\n",
    include_str!("../assets/review-ui/licenses/exo-2-OFL.txt"),
    "\n*/\n",
    include_str!("../assets/artifact-theme.css"),
);

/// Emit only fixed rules, fixed palettes and a validated integer. No CSS,
/// URLs, HTML, script or free-form selectors are accepted from the source.
/// Screen-only directives cannot override print or forced-color fallbacks.
pub fn css(style: &ArtifactStyle) -> Result<String, &'static str> {
    style.validate()?;
    let palette = match style.theme {
        ArtifactTheme::Hephaestus => {
            "--artifact-deep:#101216;--artifact-plane:#191d20;--artifact-surface:#26262f;--artifact-raised:#26262f;--artifact-accent:#ff914d;--artifact-hot:#ffbd7d;--artifact-link:#e39a62;--artifact-link-hot:#edb58f;--artifact-silver:#bdb9c9;"
        }
        ArtifactTheme::Ares => {
            "--artifact-deep:#101216;--artifact-plane:#191d20;--artifact-surface:#26262f;--artifact-raised:#26262f;--artifact-accent:#74b9f4;--artifact-hot:#c3e5f4;--artifact-link:#91b9d4;--artifact-link-hot:#c4dbe9;--artifact-silver:#bdb9c9;"
        }
    };
    let mut css = String::with_capacity(palette.len() + 200);
    // Writing to String is infallible.
    let _ = write!(
        css,
        "@media screen and (forced-colors: none){{:root,.workflow-doc{{{palette}--measure:{}ch;--doc-measure:{}ch;}}",
        style.reading_measure, style.reading_measure
    );
    if !style.etching {
        css.push_str(".surface-network{display:none!important;}");
    }
    css.push('}');
    Ok(css)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styling_is_closed_and_cannot_inject_css_or_script() -> Result<(), &'static str> {
        for input in [
            r#"{"theme":"</style><script>alert(1)</script>"}"#,
            r#"{"reading_measure":"72; background:url(https://example.com)"}"#,
            r#"{"css":"body{display:none}"}"#,
            r#"{"etching":"false"}"#,
            r#"{"reading_measure":256}"#,
        ] {
            assert!(serde_json::from_str::<ArtifactStyle>(input).is_err());
        }
        for measure in [0, 63, 81, 255] {
            let style = ArtifactStyle {
                reading_measure: measure,
                ..ArtifactStyle::default()
            };
            assert!(css(&style).is_err());
        }
        Ok(())
    }

    const TOKENS: &str = include_str!("../assets/documentation-ui/identity-tokens.json");
    const IDENTITIES: &str = include_str!("../assets/documentation-ui/release-identities.css");

    /// A token name of the record resolved to its value for one theme and appearance.
    fn token(record: &serde_json::Value, theme: &str, appearance: &str, name: &str) -> String {
        let found = record["themes"][theme][appearance][name]
            .as_str()
            .or_else(|| record["foundation"][appearance][name].as_str())
            .unwrap_or_else(|| panic!("{name} is not a token of {theme} or the foundation"));
        found.to_ascii_lowercase()
    }

    #[test]
    fn review_packet_palettes_take_the_identity_tokens() {
        let record: serde_json::Value = serde_json::from_str(TOKENS).expect("token record");
        let roles = record["roles"]["packet"].as_object().expect("packet roles");
        for (theme, name) in [
            (ArtifactTheme::Hephaestus, "hephaestus"),
            (ArtifactTheme::Ares, "ares"),
        ] {
            let emitted = css(&ArtifactStyle {
                theme,
                ..ArtifactStyle::default()
            })
            .expect("closed style");
            let mut seen = 0;
            for (property, role) in roles
                .iter()
                .filter(|(property, _)| property.starts_with("artifact-"))
            {
                let expected = token(&record, name, "dark", role.as_str().expect("role name"));
                assert!(
                    emitted.contains(&format!("--{property}:{expected};")),
                    "{name} packet {property} is not {role} ({expected}): {emitted}"
                );
                seen += 1;
            }
            assert_eq!(seen, 9, "every palette entry has a role");
        }
        // The static foundation is the default (Hephaestus) palette.
        for (property, role) in roles
            .iter()
            .filter(|(property, _)| property.starts_with("artifact-"))
        {
            let expected = token(
                &record,
                "hephaestus",
                "dark",
                role.as_str().expect("role name"),
            );
            assert!(
                FOUNDATION_CSS.contains(&format!("--{property}: {expected};")),
                "foundation {property}"
            );
        }
    }

    #[test]
    fn shell_interaction_roles_take_the_identity_tokens() {
        let record: serde_json::Value = serde_json::from_str(TOKENS).expect("token record");
        let block = |selector: &str| {
            let start = IDENTITIES
                .find(&format!("{selector} {{"))
                .unwrap_or_else(|| panic!("{selector}"));
            let rest = &IDENTITIES[start..];
            rest[..rest.find('}').expect("block end")].to_owned()
        };
        let both = ":root.cx-brand:is([data-context=\"hephaestus\"], [data-context=\"ares\"])";
        let dark = block(both);
        let light = block(&format!("{both}[data-theme=\"light\"]"));
        for role in [
            "action",
            "action-hover",
            "action-ink",
            "focus",
            "context-ink",
            "context-bright",
        ] {
            let dark_token = record["roles"]["dark"][role].as_str().expect("dark role");
            let light_token = record["roles"]["light"][role].as_str().expect("light role");
            assert!(
                dark.contains(&format!("--{role}: var(--{dark_token});")),
                "{role} in {dark}"
            );
            if light_token != dark_token {
                assert!(
                    light.contains(&format!("--{role}: var(--{light_token});")),
                    "light {role} in {light}"
                );
            } else {
                assert!(
                    !light.contains(&format!("--{role}:")),
                    "light overrides {role}: {light}"
                );
            }
            // The roles never fall back to the corporate Mineral materials.
            for theme in ["hephaestus", "ares"] {
                for appearance in ["dark", "light"] {
                    let value = token(
                        &record,
                        theme,
                        appearance,
                        record["roles"][appearance][role].as_str().expect("role"),
                    );
                    let generic = record["generic"][appearance]
                        .as_object()
                        .expect("generic values");
                    assert!(
                        generic
                            .values()
                            .all(|other| other.as_str() != Some(value.as_str())),
                        "{theme} {appearance} {role} resolves to a generic value"
                    );
                }
            }
        }
        // Each material context defines exactly the recorded values.
        for theme in ["hephaestus", "ares"] {
            for (appearance, selector) in [
                ("dark", format!(":root.cx-brand[data-context=\"{theme}\"]")),
                (
                    "light",
                    format!(":root.cx-brand[data-context=\"{theme}\"][data-theme=\"light\"]"),
                ),
            ] {
                let declared = block(&selector);
                for (name, value) in record["themes"][theme][appearance]
                    .as_object()
                    .expect("theme tokens")
                {
                    assert!(
                        declared
                            .contains(&format!("--{name}: {};", value.as_str().expect("value"))),
                        "{theme} {appearance} {name}"
                    );
                }
            }
        }
        assert!(
            !IDENTITIES.contains("var(--verdigris") && !IDENTITIES.contains("var(--fluorite"),
            "release identities reference a corporate material"
        );
    }
}
