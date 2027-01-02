//! The Hephaestus workflow documentation source parser.
//!
//! Workflow pages are ordinary Markdown with TOML front matter and a deliberately
//! small set of structural directives.  The parser is intentionally a library
//! implementation: the dedicated binary supplies it to ReGen, while parity
//! tooling can use the same parser against any caller-supplied frozen source tree.

use anyhow::{Context, Result, bail, ensure};
use pulldown_cmark::{
    CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream, html::push_html,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[path = "structured.rs"]
mod structured;

pub use structured::{
    ArtifactCatalog, ArtifactRecord, ArtifactRelation, ArtifactSourceSpec, PreloadedArtifact,
    artifact_source_specs,
};
const DEFAULT_TEMPLATE: &str = "page.html";
/// Curated Carbon symbols, inlined once per page so `<use href="#…">` resolves
/// from a file as well as from a server. See `assets/documentation-ui/carbon/`.
/// The GitHub mark stays separate from the byte-pinned Carbon collection.
const ICON_SPRITE: &str = concat!(
    include_str!("../assets/documentation-ui/carbon/carbon.svg"),
    r#"<svg xmlns="http://www.w3.org/2000/svg" class="cx-symbols" width="0" height="0" aria-hidden="true" focusable="false"><symbol id="logo-github" viewBox="0 0 16 16" fill="currentColor"><path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82A7.65 7.65 0 0 1 8 3.86c.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z"/></symbol></svg>"#
);
/// Carbon pictograms an authored `points` row may name. They reach the page as
/// stylesheet masks, so a page body carries a name and no sprite reference.
const PICTOGRAM_MASKS: &str = include_str!("../assets/documentation-ui/carbon/carbon-masks.css");
/// Shared presentation for both declared and built-in guide groups.
#[derive(Clone, Copy)]
struct GuideGroup<'a> {
    id: &'a str,
    label: &'a str,
    icon: &'a str,
    pictogram: &'a str,
}

impl<'a> From<&'a NavigationGroup> for GuideGroup<'a> {
    fn from(group: &'a NavigationGroup) -> Self {
        Self {
            id: &group.id,
            label: &group.label,
            icon: &group.icon,
            pictogram: &group.pictogram,
        }
    }
}

/// Reading order for a manual that declares no `[[nav_group]]`.
const NAV_GROUPS: [GuideGroup<'static>; 4] = [
    GuideGroup {
        id: "start",
        label: "Start here",
        icon: "carbon-compass",
        pictogram: "carbon-pictogram-flow",
    },
    GuideGroup {
        id: "tools",
        label: "Use the tools",
        icon: "carbon-tools",
        pictogram: "carbon-pictogram-tools",
    },
    GuideGroup {
        id: "system",
        label: "Understand the system",
        icon: "carbon-concept",
        pictogram: "carbon-pictogram-data",
    },
    GuideGroup {
        id: "contribute",
        label: "Check and contribute",
        icon: "carbon-collaborate",
        pictogram: "carbon-pictogram-collaboration",
    },
];

fn nav_group(id: &str) -> usize {
    match id {
        "overview" | "workflows" | "change-review" | "getting-started" | "release-candidates"
        | "demo" | "scenarios" => 0,
        "domains" | "protocols" | "explore" | "glossary" => 2,
        "contributing" | "review-design" | "testing" | "assumptions" | "assessment" => 3,
        _ => 1,
    }
}

/// Source-owned identity and navigation for one generated documentation mount.
///
/// The parser and ReGen shell remain shared between named documentation
/// mounts.  A source supplies only this small identity boundary and its own
/// content/assets; the default preserves the Hephaestus workflow mount.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentationIdentity {
    pub short_name: String,
    /// The release's name. It is the identity the masthead and overview show;
    /// version numbers are stated separately in `versions`.
    pub release_name: String,
    pub home_label: String,
    pub nav_title: String,
    pub slogan: String,
    pub source_url: String,
    pub online_url: String,
    pub route_prefix: String,
    pub logo_label: String,
    pub animated_asset: String,
    pub static_asset: String,
    pub mono_asset: String,
    /// Optional source-owned SVG. Other mounts keep the shared corporate tile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_asset: Option<String>,
    /// Release identity the shared shell presents; `mineral` is the corporate shell.
    #[serde(default)]
    pub theme: DocumentationTheme,
    /// Optional source-owned CSS asset layered over the shared documentation shell.
    #[serde(default)]
    pub stylesheet: Option<String>,
    /// Related publications available to consumers of the shared identity.
    #[serde(default)]
    pub related: Vec<RelatedManual>,
    /// Version statements supplied separately from the release name.
    #[serde(default)]
    pub versions: Vec<VersionStatement>,
    /// Guide groups in reading order. A manual that declares any names one for
    /// every `nav` entry; a manual that declares none keeps the built-in groups.
    #[serde(default)]
    pub nav_group: Vec<NavigationGroup>,
    #[serde(default)]
    pub nav: Vec<NavigationItem>,
    /// The route of the page that holds the glossary (`:::glossary`). Term
    /// references and term help link its entries. A manual without one marks
    /// terms for hints only and refuses an explicit term reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glossary_page: Option<String>,
}

/// Closed set of release identities the shared shell can present.
///
/// Each selects one token context in the shell stylesheet and one literal
/// diagram palette. Identity colours are presentation, never a result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentationTheme {
    /// CritX.AI 2026 Mineral with the native default diagram palette.
    #[default]
    Mineral,
    /// The Routed Forge: steel rails with a bounded ember signal.
    Hephaestus,
    /// The transparent net: silver, blue and green strands.
    Ares,
}

impl DocumentationTheme {
    /// The `data-context` value the shell stylesheet keys on.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mineral => "mineral",
            Self::Hephaestus => "hephaestus",
            Self::Ares => "ares",
        }
    }

    /// Mid-tone identity hues; native rendering derives both appearances.
    fn diagram_palette(self) -> Option<Value> {
        let (id, title, colors) = match self {
            Self::Mineral => return None,
            Self::Hephaestus => (
                "hephaestus-routed-forge",
                "Hephaestus forge steel and ember",
                ["#B5622F", "#5B6B7A", "#3D8286", "#9C7A3C"],
            ),
            Self::Ares => (
                "ares-inverse-net",
                "Ares⁻¹ net blue, green and silver",
                ["#3F7DB6", "#2F8B67", "#5F7688", "#4A8A9A"],
            ),
        };
        Some(
            json!({"format":"regen.diagram-palette/1","id":id,"title":title,
            "design":{"kind":"literal","colors":colors},"by":"type","tint":14,
            "swatches":[],"rules":[],"manual":[]}),
        )
    }
}

/// One explicit version statement identifying the subject and
/// its value, such as a protocol release, a package version or a supported release.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VersionStatement {
    pub label: String,
    pub value: String,
}

/// One other manual offered from the masthead.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedManual {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationItem {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub route: String,
    /// The declared `[[nav_group]]` this entry is listed under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// One guide group a manual declares: the step of the reader's path it names,
/// its list icon and the page-kind pictogram of its pages. Both symbols come
/// from the curated Carbon sprite.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationGroup {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub pictogram: String,
}

impl DocumentationIdentity {
    /// Parse and validate a source-owned identity TOML document.
    pub fn from_toml_bytes(bytes: &[u8]) -> Result<Self> {
        let identity: Self =
            toml::from_str(std::str::from_utf8(bytes).context("identity must be UTF-8")?)
                .context("invalid documentation identity TOML")?;
        identity.validate()?;
        Ok(identity)
    }

    /// Validate the bounded route, asset and navigation fields used by the shell.
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("short_name", &self.short_name),
            ("release_name", &self.release_name),
            ("home_label", &self.home_label),
            ("nav_title", &self.nav_title),
            ("slogan", &self.slogan),
            ("source_url", &self.source_url),
            ("online_url", &self.online_url),
            ("logo_label", &self.logo_label),
        ] {
            ensure!(!value.trim().is_empty(), "identity {name} is required");
        }
        ensure!(
            self.route_prefix.starts_with('/')
                && !self.route_prefix.ends_with('/')
                && !self.route_prefix.contains("..")
                && self.route_prefix.is_ascii(),
            "identity route_prefix must be an ASCII absolute path without traversal"
        );
        ensure!(
            self.source_url.starts_with("https://") && self.online_url.starts_with("https://"),
            "identity source_url and online_url must use HTTPS"
        );
        for (name, asset) in [
            ("animated_asset", &self.animated_asset),
            ("static_asset", &self.static_asset),
            ("mono_asset", &self.mono_asset),
        ] {
            ensure!(
                !asset.is_empty()
                    && asset.is_ascii()
                    && !asset.contains('/')
                    && !asset.contains('\\')
                    && !asset.contains(".."),
                "identity {name} must be a portable asset filename"
            );
        }
        if let Some(icon) = &self.favicon_asset {
            ensure!(
                std::path::Path::new(icon)
                    .extension()
                    .is_some_and(|ext| ext == "svg")
                    && !icon.starts_with('.')
                    && !icon.contains("..")
                    && icon
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)),
                "identity favicon must be a portable SVG asset filename"
            );
        }
        if let Some(stylesheet) = &self.stylesheet {
            ensure!(
                stylesheet.ends_with(".css")
                    && !stylesheet.starts_with('.')
                    && !stylesheet.contains("..")
                    && stylesheet
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)),
                "identity stylesheet must be a portable CSS asset filename"
            );
        }
        for manual in &self.related {
            ensure!(
                !manual.label.trim().is_empty() && manual.url.starts_with("https://"),
                "identity related manuals require a label and an HTTPS url"
            );
        }
        ensure!(
            (1..=4).contains(&self.versions.len()),
            "identity requires one to four version statements"
        );
        for statement in &self.versions {
            ensure!(
                [&statement.label, &statement.value]
                    .into_iter()
                    .all(|text| {
                        !text.trim().is_empty()
                            && text.chars().count() <= 80
                            && !text.chars().any(char::is_control)
                    }),
                "identity version statements require a short label and value"
            );
        }
        ensure!(!self.nav.is_empty(), "identity navigation is required");
        let mut group_ids = BTreeSet::new();
        for group in &self.nav_group {
            ensure!(
                !group.id.trim().is_empty() && !group.label.trim().is_empty(),
                "identity navigation groups require id and label"
            );
            ensure!(
                group_ids.insert(group.id.as_str()),
                "identity navigation group ids must be unique"
            );
            for symbol in [&group.icon, &group.pictogram] {
                ensure!(
                    symbol.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'-')
                        && ICON_SPRITE.contains(&format!("<symbol id=\"{symbol}\"")),
                    "identity navigation group symbols must name a curated Carbon symbol"
                );
            }
        }
        let mut ids = BTreeSet::new();
        for item in &self.nav {
            ensure!(
                match &item.group {
                    Some(group) => group_ids.contains(group.as_str()),
                    None => group_ids.is_empty(),
                },
                "identity navigation entries name a declared group exactly when groups are declared"
            );
            ensure!(
                !item.id.trim().is_empty() && !item.label.trim().is_empty(),
                "identity navigation entries require id and label"
            );
            ensure!(
                ids.insert(item.id.clone()),
                "identity navigation ids must be unique"
            );
            ensure!(
                item.route.is_empty() || portable_route(&item.route),
                "identity navigation routes must be portable relative paths"
            );
        }
        ensure!(
            self.glossary_page.as_deref().is_none_or(portable_route),
            "identity glossary_page must be the portable relative route of a page"
        );
        Ok(())
    }
}

/// A nonempty route below a mount: ASCII segments without traversal.
fn portable_route(route: &str) -> bool {
    route.is_ascii()
        && !route.starts_with('/')
        && !route.ends_with('/')
        && !route.contains("..")
        && !route.contains('\\')
        && !route.split('/').any(|part| part.is_empty())
}

/// Split a release name into its stem and a trailing exponent, so the shell can
/// set a name such as Ares⁻¹ with a real superscript from the heading face.
/// The exponent is returned in its base characters (`−1`); a name without
/// trailing Unicode superscripts has an empty exponent.
fn release_name_parts(name: &str) -> (&str, String) {
    const SUPERSCRIPTS: [(char, char); 13] = [
        ('⁰', '0'),
        ('¹', '1'),
        ('²', '2'),
        ('³', '3'),
        ('⁴', '4'),
        ('⁵', '5'),
        ('⁶', '6'),
        ('⁷', '7'),
        ('⁸', '8'),
        ('⁹', '9'),
        ('⁺', '+'),
        ('⁻', '−'),
        ('ⁿ', 'n'),
    ];
    let base = |character: char| {
        SUPERSCRIPTS
            .iter()
            .find(|(superscript, _)| *superscript == character)
            .map(|(_, base)| *base)
    };
    let stem = name.trim_end_matches(|character| base(character).is_some());
    if stem.trim().is_empty() {
        return (name, String::new());
    }
    (stem, name[stem.len()..].chars().filter_map(base).collect())
}

impl DocumentationIdentity {
    /// The identity's literal `regen.diagram-palette/1`, when its theme has one.
    /// A diagram book that carries its own palette keeps it.
    pub fn diagram_palette(&self) -> Option<Value> {
        self.theme.diagram_palette()
    }

    /// Keep both groups and their entries in the manual's reading order.
    fn nav_groups(&self) -> Vec<(GuideGroup<'_>, Vec<&NavigationItem>)> {
        if self.nav_group.is_empty() {
            let mut members: [Vec<&NavigationItem>; 4] = Default::default();
            for item in &self.nav {
                members[nav_group(&item.id)].push(item);
            }
            return NAV_GROUPS.into_iter().zip(members).collect();
        }
        self.nav_group
            .iter()
            .map(|group| {
                let items = self
                    .nav
                    .iter()
                    .filter(|item| item.group.as_deref() == Some(group.id.as_str()))
                    .collect();
                (GuideGroup::from(group), items)
            })
            .collect()
    }

    fn group_for(&self, item: &NavigationItem) -> Option<GuideGroup<'_>> {
        if self.nav_group.is_empty() {
            return NAV_GROUPS.get(nav_group(&item.id)).copied();
        }
        self.nav_group
            .iter()
            .find(|group| item.group.as_deref() == Some(group.id.as_str()))
            .map(GuideGroup::from)
    }

    /// The navigation entry a page belongs to and whether the page is that entry.
    /// An authored `nav` id wins; otherwise the longest matching route prefix.
    fn nav_section(&self, nav: &str, slug: &str) -> Option<(&NavigationItem, bool)> {
        let slug = slug.trim_matches('/');
        let item = self.nav.iter().find(|item| item.id == nav).or_else(|| {
            self.nav
                .iter()
                .filter(|item| {
                    slug.strip_prefix(item.route.as_str())
                        .is_some_and(|rest| !item.route.is_empty() && rest.starts_with('/'))
                        || slug == item.route
                })
                .max_by_key(|item| item.route.len())
        })?;
        Some((item, item.route == slug))
    }
}

impl Default for DocumentationIdentity {
    fn default() -> Self {
        Self {
            short_name: "Workflow".to_owned(),
            release_name: "Hephaestus".to_owned(),
            home_label: "Hephaestus workflow documentation home".to_owned(),
            nav_title: "Workflow documentation".to_owned(),
            slogan: "Forging trust into autonomous workflows.".to_owned(),
            source_url: "https://github.com/CritX-AI/CritX-Workflow".to_owned(),
            online_url: "https://critx.ai/workflow/".to_owned(),
            route_prefix: "/workflow".to_owned(),
            logo_label: "Hephaestus: routed integrated forge".to_owned(),
            animated_asset: "hephaestus-animated.svg".to_owned(),
            static_asset: "hephaestus-static.svg".to_owned(),
            mono_asset: "hephaestus-mono.svg".to_owned(),
            favicon_asset: None,
            theme: DocumentationTheme::default(),
            stylesheet: None,
            related: Vec::new(),
            nav_group: Vec::new(),
            versions: vec![
                VersionStatement {
                    label: "Hephaestus protocol release".to_owned(),
                    value: "0.1.0".to_owned(),
                },
                VersionStatement {
                    label: "Workflow packages".to_owned(),
                    value: env!("CARGO_PKG_VERSION").to_owned(),
                },
            ],
            nav: vec![
                NavigationItem {
                    id: "overview".to_owned(),
                    label: "Overview".to_owned(),
                    route: String::new(),
                    group: None,
                },
                NavigationItem {
                    id: "getting-started".to_owned(),
                    label: "Getting started".to_owned(),
                    route: "getting-started".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "agents".to_owned(),
                    label: "Agent installation".to_owned(),
                    route: "agents".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "domains".to_owned(),
                    label: "Engineering domains".to_owned(),
                    route: "domains".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "protocols".to_owned(),
                    label: "Protocols".to_owned(),
                    route: "protocols".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "glossary".to_owned(),
                    label: "Glossary".to_owned(),
                    route: "glossary".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "reference".to_owned(),
                    label: "CLI & formats".to_owned(),
                    route: "reference".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "contributing".to_owned(),
                    label: "Contribute".to_owned(),
                    route: "contributing".to_owned(),
                    group: None,
                },
                NavigationItem {
                    id: "review-design".to_owned(),
                    label: "Review design".to_owned(),
                    route: "review-design".to_owned(),
                    group: None,
                },
            ],
            glossary_page: None,
        }
    }
}

/// The machine glossary: a `regen.glossary/1` document, decoded and validated
/// by ReGen's terms library, which also recognises its terms in prose, writes
/// the glossary page and the browser data. The digest of the exact bytes
/// identifies it in notes and in the build record.
#[derive(Clone, Debug)]
pub struct Glossary {
    digest: String,
    terms: Arc<regen_render::terms::Glossary>,
}

impl Glossary {
    /// Decode the exact bytes under the manual's capacity and hash them.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        #[cfg(feature = "historical-reproduction")]
        if let Some(reading) = historical::glossary(bytes)? {
            return Ok(Self {
                digest: format!("sha256:{}", regen_core::sha256(bytes)),
                terms: Arc::new(decode_glossary(&reading)?),
            });
        }
        let terms = decode_glossary(bytes)?;
        Ok(Self {
            digest: format!("sha256:{}", terms.sha256()),
            terms: Arc::new(terms),
        })
    }

    /// SHA-256 with the `sha256:` label used by workflow notes.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Number of validated entries.
    pub fn len(&self) -> usize {
        self.terms.entries().len()
    }

    /// Whether no terms were supplied (always false: a glossary has an entry).
    pub fn is_empty(&self) -> bool {
        self.terms.entries().is_empty()
    }

    /// The decoded glossary: entries, forms, domains, matcher and browser data.
    pub fn terms(&self) -> &regen_render::terms::Glossary {
        &self.terms
    }

    /// Whether `id` is an anchor of the glossary page: an entry, a domain or
    /// the group of entries without one.
    fn anchors(&self, id: &str) -> bool {
        self.terms.entry(id).is_some()
            || self.terms.domains().iter().any(|domain| domain.id == id)
            || id == regen_render::terms::OTHER_TERMS
    }
}

fn decode_glossary(bytes: &[u8]) -> Result<regen_render::terms::Glossary> {
    regen_render::terms::Glossary::decode(
        bytes,
        &regen_core::contracts::Limits::native_documentation(),
        &regen_core::NeverCancel,
    )
    .context("invalid workflow glossary")
}

/// Frozen glossaries from before `regen.glossary/1`, read only to reproduce
/// their inputs with the original digests. Each entry becomes an explicit
/// entry: a frozen glossary fills its page and never marks prose.
#[cfg(feature = "historical-reproduction")]
mod historical {
    use anyhow::Result;
    use serde::Deserialize;
    use serde_json::{Value, json};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Frozen {
        format: String,
        version: Value,
        entries: Vec<FrozenEntry>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FrozenEntry {
        id: String,
        term: String,
        #[serde(default)]
        aliases: Vec<String>,
        definition: String,
        #[serde(default)]
        related: Vec<String>,
        #[serde(default)]
        #[allow(
            dead_code,
            reason = "a frozen source list has no regen.glossary/1 member"
        )]
        source_references: Vec<String>,
    }

    /// The `regen.glossary/1` reading of a frozen Workflow glossary, or `None`
    /// for any other bytes.
    pub(super) fn glossary(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        let Ok(frozen) = serde_json::from_slice::<Frozen>(bytes) else {
            return Ok(None);
        };
        let known = match (frozen.format.as_str(), &frozen.version) {
            ("critx-workflow-glossary/v1", Value::Number(version)) => version.as_u64() == Some(1),
            ("critx-workflow-glossary/hephaestus", Value::String(version)) => {
                version == "Hephaestus"
            }
            _ => false,
        };
        if !known {
            return Ok(None);
        }
        let entries: Vec<Value> = frozen
            .entries
            .into_iter()
            .map(|entry| {
                json!({"id": entry.id, "term": entry.term, "forms": {"aliases": entry.aliases},
                    "match": "explicit", "definition": entry.definition, "domains": [],
                    "level": "basic", "related": entry.related})
            })
            .collect();
        Ok(Some(serde_json::to_vec(&json!({
            "format": "regen.glossary/1", "id": "critx-workflow-frozen",
            "title": "Frozen Workflow glossary", "language": "en", "entries": entries
        }))?))
    }
}

/// Interpreted Workflow-family page data, prior to ReGen site assembly.
#[derive(Clone, Debug, Serialize)]
pub struct DocumentationPage {
    pub title: String,
    pub description: String,
    pub template: String,
    pub slug: Option<String>,
    pub data: BTreeMap<String, Value>,
    /// What term annotation did on this page, with a glossary: marks,
    /// references and every form left unmarked rather than guessed. A build
    /// record, not template data.
    #[serde(skip)]
    pub terms: Option<regen_render::terms::Record>,
}

/// A statically configured Markdown parser shared by workflow-family mounts.
#[derive(Clone, Debug, Default)]
pub struct WorkflowMarkdownParser {
    glossary: Option<Glossary>,
    artifacts: Option<ArtifactCatalog>,
    offline: bool,
    pub(super) inspect_sources: bool,
    pub(super) identity: DocumentationIdentity,
    animated_svg: Option<String>,
    pub(super) showcase: Option<Vec<u8>>,
    /// Image-first example projects computed by the mount's owner; see `native-projects`.
    pub(super) projects: Option<Value>,
    chains: BTreeMap<String, String>,
    /// Where a route prefix of another mount is served in this build, as the examples set
    /// declares it: a location relative to this manual's root, or an absolute URL.
    pub(super) project_locations: BTreeMap<String, String>,
}

impl WorkflowMarkdownParser {
    /// Construct a parser with the machine glossary used by `:::glossary` and
    /// `:::note glossary=true` directives.
    pub fn new(glossary: Glossary) -> Self {
        Self {
            glossary: Some(glossary),
            ..Self::without_glossary()
        }
    }

    /// Construct a parser with a preloaded artifact catalog and no glossary.
    pub fn with_artifacts(artifacts: ArtifactCatalog) -> Self {
        Self {
            artifacts: Some(artifacts),
            ..Self::without_glossary()
        }
    }

    /// Attach a preloaded artifact catalog to this parser.
    pub fn with_artifact_catalog(mut self, artifacts: ArtifactCatalog) -> Self {
        self.artifacts = Some(artifacts);
        self
    }

    /// The machine glossary whose terms these pages mark, if any.
    pub fn glossary(&self) -> Option<&Glossary> {
        self.glossary.as_ref()
    }

    /// The route of the page that holds the glossary, from the identity.
    pub fn glossary_page(&self) -> Option<&str> {
        self.identity.glossary_page.as_deref()
    }

    /// Construct a parser for pages that do not use glossary directives.
    pub fn without_glossary() -> Self {
        Self {
            glossary: None,
            artifacts: None,
            offline: false,
            inspect_sources: false,
            identity: DocumentationIdentity::default(),
            animated_svg: None,
            showcase: None,
            projects: None,
            chains: BTreeMap::new(),
            project_locations: BTreeMap::new(),
        }
    }

    /// Apply a validated source-owned documentation identity and mount.
    pub fn with_identity(mut self, identity: DocumentationIdentity) -> Self {
        self.identity = identity;
        self
    }

    /// Render the same pages with links that work from a standalone file copy.
    pub fn for_offline(mut self) -> Self {
        self.offline = true;
        self
    }

    /// Bind the native source index and page reports for a private editor session.
    #[cfg(feature = "dev")]
    #[must_use]
    pub fn with_source_inspection(mut self) -> Self {
        self.inspect_sources = true;
        self
    }

    /// Embed the source-owned animated release mark in each page.
    ///
    /// Static and monochrome projections remain file-backed fallbacks so
    /// generated pages avoid duplicating their IDs and remain small enough for
    /// offline reading.
    pub fn with_animated_svg(mut self, animated_svg: impl Into<String>) -> Self {
        self.animated_svg = Some(animated_svg.into());
        self
    }

    /// Attach a downstream owner's natively computed static example, never a command.
    ///
    /// The input is one `regen.static-showcase/1` lineage, or a
    /// `critx-documentation-examples/1` set that carries that lineage together
    /// with the owner's computed example projects.
    pub fn with_showcase(mut self, bytes: Vec<u8>) -> Self {
        match critx_wire::parse_unique_json(&bytes) {
            Ok(mut set) if set["format"] == "critx-documentation-examples/1" => {
                self.projects = Some(set["projects"].take());
                if let Some(locations) = set["locations"].as_object() {
                    self.project_locations = locations
                        .iter()
                        .filter_map(|(route, location)| {
                            Some((route.clone(), location.as_str()?.to_owned()))
                        })
                        .collect();
                }
                self.showcase = serde_json::to_vec(&set["showcase"]).ok();
            }
            _ => self.showcase = Some(bytes),
        }
        self
    }

    /// Only validated, locally rendered chains can contribute markup to the article.
    ///
    /// # Errors
    /// Returns an error if the conversion diagram cannot be rendered for this manual.
    pub fn with_chain(mut self, id: &str, chain: &crate::example_chain::Chain) -> Result<Self> {
        let section = chain
            .section(true, false, self.identity.diagram_palette())
            .with_context(|| format!("cannot draw the conversions for {id}"))?;
        self.chains.insert(id.to_owned(), section);
        Ok(self)
    }

    /// Whether a project set was supplied, including an explicitly empty set.
    #[must_use]
    pub fn has_projects(&self) -> bool {
        self.projects.is_some()
    }

    /// Attach the illustrated entries for `native-projects`.
    pub fn with_projects(mut self, projects: Value) -> Self {
        self.projects = Some(projects);
        self
    }

    /// Interpret one exact UTF-8 Markdown source. This is a domain mapping, not
    /// a generic parser registry or filesystem operation. Site-wide identity
    /// and navigation are supplied once by `shared_context`, not copied per page.
    pub fn parse(&self, relative_path: &str, id: &str, text: &str) -> Result<DocumentationPage> {
        parse_page(self, relative_path, id, text)
    }

    /// One source-owned root context for the whole documentation site.
    /// Its generated fields do not assert locations in original Markdown.
    pub fn shared_context(&self) -> Result<Value> {
        self.shared_context_with_descriptions(&BTreeMap::new())
    }

    pub(super) fn shared_context_with_descriptions(
        &self,
        descriptions: &BTreeMap<String, String>,
    ) -> Result<Value> {
        self.identity.validate()?;
        // Partition once: per-page filtering multiplies template observations
        // without adding source information or changing navigation semantics.
        let groups = self.identity.nav_groups();
        // Reading order is the displayed order, so previous/next match the list.
        let order: Vec<&NavigationItem> = groups
            .iter()
            .flat_map(|(_, items)| items.iter().copied())
            .collect();
        let neighbour = |item: Option<&&NavigationItem>| {
            item.map(|item| {
                json!({"label": item.label, "label_html": protect_nonbreakable_html_text(&item.label),
                    "route": item.route})
            })
        };
        let mut position = 0usize;
        let groups: Vec<Value> = groups
            .iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(group, items)| {
                let items: Vec<Value> = items
                    .iter()
                    .map(|item| {
                        let previous = position.checked_sub(1).and_then(|index| order.get(index));
                        let next = order.get(position + 1);
                        position += 1;
                        json!({"id": item.id, "label": item.label, "route": item.route,
                            "label_html": protect_nonbreakable_html_text(&item.label),
                            "description": descriptions.get(&item.route).map_or("", String::as_str),
                            "previous": neighbour(previous), "next": neighbour(next)})
                    })
                    .collect();
                json!({"id": group.id, "label": group.label, "icon": group.icon,
                    "label_html": protect_nonbreakable_html_text(group.label),
                    "pictogram": group.pictogram, "items": items})
            })
            .collect();
        let (release_stem, release_exponent) = release_name_parts(&self.identity.release_name);
        Ok(serde_json::json!({
            "docs_animated_svg": self.animated_svg.as_deref().unwrap_or_default(),
            "docs_animated_asset": self.identity.animated_asset,
            "docs_icon_sprite": ICON_SPRITE,
            "docs_static_asset": self.identity.static_asset,
            "docs_mono_asset": self.identity.mono_asset,
            "docs_favicon_asset": self.identity.favicon_asset.as_deref().unwrap_or("identity/r1-tile.svg"),
            "docs_theme": self.identity.theme.as_str(),
            "docs_short_name": self.identity.short_name,
            "docs_release_name": self.identity.release_name,
            "docs_release_stem": release_stem,
            "docs_release_exponent": release_exponent,
            "docs_versions": self.identity.versions,
            "docs_home_label": self.identity.home_label,
            "docs_nav_title": self.identity.nav_title,
            "docs_slogan": self.identity.slogan,
            "docs_source_url": self.identity.source_url,
            "docs_online_url": format!("{}/", self.identity.online_url.trim_end_matches('/')),
            "docs_logo_label": self.identity.logo_label,
            "docs_related": self.identity.related,
            "docs_nav_groups": groups,
        }))
    }

    pub(crate) fn artifact_pages(
        &self,
        family: &str,
        parent_slug: &str,
        parent_title: &str,
    ) -> Result<Vec<DocumentationPage>> {
        let Some(catalog) = &self.artifacts else {
            return Ok(Vec::new());
        };
        catalog
            .detail_pages(family, parent_slug, parent_title)?
            .into_iter()
            .map(|detail| {
                let parent_url = format!(
                    "{}/{}/",
                    self.identity.route_prefix.trim_end_matches('/'),
                    detail.parent_slug
                );
                let front = BTreeMap::from([
                    ("title", detail.title.as_str()),
                    ("description", detail.description.as_str()),
                    ("template", "page.html"),
                    ("slug", detail.slug.as_str()),
                    ("nav", "explore"),
                    ("parent_url", parent_url.as_str()),
                    ("parent_title", detail.parent_title.as_str()),
                    ("crumb", detail.title.as_str()),
                ]);
                let source = format!("+++\n{}+++\n", toml::to_string(&front)?);
                let mut page = self.parse(
                    &format!("generated/{}.md", detail.slug),
                    &detail.slug,
                    &source,
                )?;
                page.data
                    .insert("body_html".into(), Value::String(detail.body_html));
                Ok(page)
            })
            .collect()
    }
}

fn parse_page(
    parser: &WorkflowMarkdownParser,
    relative_path: &str,
    id: &str,
    text: &str,
) -> Result<DocumentationPage> {
    let identity = &parser.identity;
    let offline = parser.offline;
    identity.validate()?;
    let (front, body) = split_front_matter(text)
        .with_context(|| format!("{}: invalid workflow Markdown front matter", relative_path))?;
    let mut metadata = parse_metadata(front)
        .with_context(|| format!("{relative_path}: invalid workflow page metadata"))?;
    let blocks = parse_blocks(body)
        .with_context(|| format!("{}: invalid workflow directive structure", relative_path))?;
    let page_slug = metadata
        .slug
        .as_deref()
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id));
    let artifact_href_prefix = offline_root(page_slug);
    let offline_root = offline.then_some(artifact_href_prefix.as_str());
    let asset_root = offline_root
        .map(|root| format!("{root}identity/"))
        .unwrap_or_else(|| format!("{}/assets/identity/", identity.route_prefix));
    let stylesheet_url = identity.stylesheet.as_ref().map(|name| {
        offline_root
            .as_ref()
            .map(|root| format!("{root}{name}"))
            .unwrap_or_else(|| format!("{}/assets/{name}", identity.route_prefix))
    });
    let component_heading_level = metadata
        .data
        .get("component_heading_level")
        .map(|value| {
            value
                .as_u64()
                .context("component_heading_level must be an integer")
        })
        .transpose()?
        .unwrap_or(3);
    ensure!(
        (1..=4).contains(&component_heading_level),
        "component_heading_level must be between 1 and 4"
    );
    // Terms: the entries that apply on this page, whose context path is the
    // mount and the source path (`workflow/content/en/pages/protocols.md`),
    // and the way from this page to the glossary page.
    let terms = parser.glossary.as_ref().map(|glossary| Terms {
        page: glossary.terms().page(&format!(
            "{}/{relative_path}",
            identity.route_prefix.trim_matches('/')
        )),
        glossary: glossary_href(identity, page_slug, offline_root),
        quiet: 0,
        own: None,
        record: regen_render::terms::Record::default(),
    });
    let mut context = RenderContext {
        glossary: parser.glossary.as_ref(),
        terms,
        artifacts: parser.artifacts.as_ref(),
        showcase: parser.showcase.as_deref(),
        projects: parser.projects.as_ref(),
        chains: &parser.chains,
        project_locations: &parser.project_locations,
        ids: BTreeSet::from(["main".to_owned()]),
        reserved_ids: authored_ids(&blocks),
        heading_counter: 0,
        section_level: 1,
        diagram_counter: 0,
        diagram_palette: identity.diagram_palette(),
        component_heading_level: component_heading_level as u8,
        toc_html: String::new(),
        artifact_families: BTreeSet::new(),
        offline_root,
        route_prefix: &identity.route_prefix,
        artifact_href_prefix: &artifact_href_prefix,
    };
    // The shell renders the map once all destination pages have been parsed.
    // Split at the directive itself, never at a sentinel in authored HTML.
    let mut parts = blocks.split(|block| {
        matches!(block, Block::Directive(d) if d.name == "guide-map" && d.children.is_empty())
    });
    let body_html = render_blocks(parts.next().unwrap_or_default(), &mut context)
        .with_context(|| format!("{relative_path}: cannot render workflow Markdown"))?;
    if let Some(after) = parts.next() {
        ensure!(
            parts.next().is_none(),
            "{relative_path}: duplicate guide-map"
        );
        for (group, items) in identity.nav_groups() {
            if !items.is_empty() {
                let id = format!("map-{}", group.id);
                ensure!(
                    valid_id(&id) && context.ids.insert(id.clone()),
                    "{relative_path}: invalid or duplicate map heading {id:?}"
                );
            }
        }
        metadata.data.insert(
            "docs_after_guide_map_html".into(),
            Value::String(
                render_blocks(after, &mut context).with_context(|| {
                    format!("{relative_path}: cannot render text after guide-map")
                })?,
            ),
        );
    }
    // What the term component reads on this page: the glossary page, where the
    // manual has one, and the auto entries that do not apply here.
    let terms = context.terms.map(|terms| {
        let mut value = json!({"exclude": terms.page.excluded().join(" ")});
        if let Some(glossary) = terms.glossary {
            value["glossary"] = Value::String(glossary);
        }
        metadata.data.insert("terms".to_owned(), value);
        terms.record
    });
    metadata.data.insert(
        "title_html".to_owned(),
        Value::String(protect_nonbreakable_html_text(&metadata.title)),
    );
    metadata
        .data
        .insert("toc_html".to_owned(), Value::String(context.toc_html));
    metadata.data.insert(
        "artifact_families".into(),
        serde_json::to_value(context.artifact_families)?,
    );
    metadata
        .data
        .insert("offline".to_owned(), Value::Bool(offline));
    if let Some(root) = offline_root {
        metadata
            .data
            .insert("offline".to_owned(), Value::Bool(true));
        if let Some(parent_url) = metadata.data.get("parent_url").and_then(Value::as_str) {
            metadata.data.insert(
                "offline_parent_url".to_owned(),
                Value::String(
                    offline_href(parent_url, root, &identity.route_prefix)
                        .unwrap_or_else(|| parent_url.to_owned()),
                ),
            );
        }
        // This complete source-owned element is the executable context. Only
        // the computed ../ prefix varies; authored front matter cannot supply it.
        metadata.data.insert(
            "offline_script".to_owned(),
            Value::String(format!("<script src=\"{root}workflow.js\" defer></script>")),
        );
        metadata.data.insert(
            "offline_root".to_owned(),
            Value::String(artifact_href_prefix),
        );
    }
    if let Some(id) = metadata.data.get("flagship").and_then(Value::as_str)
        && let Some(projects) = parser.projects.as_ref().and_then(Value::as_array)
        && let Some(reading) = projects
            .iter()
            .find(|p| p["id"] == id)
            .and_then(|p| p.get("reading"))
        && !reading.is_null()
    {
        // Project readings can also come from a supplied showcase. Only the
        // native renderer can produce the trusted HTML slot.
        let mut reading = reading.clone();
        if let Some(trace) = reading.get_mut("trace") {
            let book = trace
                .as_object_mut()
                .and_then(|t| t.remove("book"))
                .context("project trace requires a diagram book")?;
            let mut palette = identity.diagram_palette();
            if let Some(palette) = &mut palette {
                // The default categorical hash can map two states to the same
                // swatch. Fix their roles while keeping the manual's colors.
                palette["rules"] = json!([
                    {"id":"requirement","target":"node","label":"Requirement",
                     "when":{"op":"eq","field":"type","value":"input"},"paint":{"kind":"slot","slot":1}},
                    {"id":"gap","target":"node","label":"Evidence gap",
                     "when":{"op":"eq","field":"state","value":"missing"},"paint":{"kind":"slot","slot":0}},
                    {"id":"observed","target":"node","label":"Recorded check",
                     "when":{"op":"eq","field":"state","value":"observed"},"paint":{"kind":"slot","slot":2}}
                ]);
            }
            let fragment = render_diagram(
                &serde_json::to_vec(&book)?,
                "test-trace",
                1,
                palette.as_ref(),
            )?;
            metadata.data.insert(
                "docs_trace_html".into(),
                String::from_utf8(fragment)?.into(),
            );
        }
        metadata.data.insert("docs_project".into(), reading);
    }
    let nav = metadata
        .data
        .get("nav")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let section = identity.nav_section(nav, page_slug);
    metadata.data.insert(
        "docs_nav_section".to_owned(),
        Value::String(section.map(|(item, _)| item.id.clone()).unwrap_or_default()),
    );
    metadata.data.insert(
        "docs_nav_here".to_owned(),
        Value::Bool(section.is_some_and(|(_, here)| here)),
    );
    // A detail page inherits the group of the same entry the sidebar marks.
    let group = section.and_then(|(item, _)| identity.group_for(item));
    metadata.data.insert(
        "docs_nav_group".to_owned(),
        Value::String(group.map_or("", |group| group.id).to_owned()),
    );
    metadata.data.insert(
        "docs_page_pictogram".to_owned(),
        Value::String(group.map_or("", |group| group.pictogram).to_owned()),
    );
    let static_url = format!("{asset_root}{}", identity.static_asset);
    let mono_url = format!("{asset_root}{}", identity.mono_asset);
    metadata
        .data
        .insert("docs_static_url".to_owned(), Value::String(static_url));
    metadata
        .data
        .insert("docs_mono_url".to_owned(), Value::String(mono_url));
    metadata.data.insert(
        "docs_stylesheet_url".to_owned(),
        Value::String(stylesheet_url.unwrap_or_default()),
    );
    if let Some(raw_assurance) = metadata.data.get("assurance") {
        let items = raw_assurance.as_array().with_context(|| {
            format!("{relative_path}: front matter assurance must be an array of claim tags")
        })?;
        ensure!(
            !items.is_empty() && items.len() <= 16,
            "{relative_path}: front matter assurance requires 1 to 16 claim tags"
        );
        let default_case = match identity.route_prefix.as_str() {
            "/cert" => "critx-cert",
            _ => "critx-workflow",
        };
        let mut seen = BTreeSet::new();
        let mut links = Vec::with_capacity(items.len());
        for entry in items {
            let tag = entry.as_str().with_context(|| {
                format!("{relative_path}: assurance claim tag must be a string")
            })?;
            ensure!(
                valid_assurance_tag(tag),
                "{relative_path}: invalid assurance claim tag {tag:?}"
            );
            let full_id = if tag.contains(':') {
                tag.to_owned()
            } else {
                format!("{default_case}:{tag}")
            };
            ensure!(
                seen.insert(full_id.clone()),
                "{relative_path}: duplicate assurance claim tag {tag:?}"
            );
            links.push(json!({
                "id": full_id,
                "label": tag,
                "href": format!("https://critx.ai/assurance/#argument-map-node-{full_id}"),
            }));
        }
        metadata
            .data
            .insert("docs_assurance_links".to_owned(), Value::Array(links));
    }
    metadata
        .data
        .insert("body_html".to_owned(), Value::String(body_html));
    if let Some(glossary) = parser.glossary.as_ref() {
        metadata.data.insert(
            "glossary_sha256".to_owned(),
            Value::String(glossary.digest.clone()),
        );
    }
    Ok(DocumentationPage {
        title: metadata.title,
        description: metadata.description,
        template: metadata.template,
        slug: metadata.slug,
        data: metadata.data,
        terms,
    })
}

/// The glossary page as seen from the page with `slug`: empty on it, the
/// mount's route in a hosted build and the local file in an offline one;
/// `None` in a manual without a glossary page.
fn glossary_href(
    identity: &DocumentationIdentity,
    slug: &str,
    offline_root: Option<&str>,
) -> Option<String> {
    let route = identity.glossary_page.as_deref()?;
    if slug.trim_matches('/') == route {
        return Some(String::new());
    }
    let hosted = format!("{}/{route}/", identity.route_prefix);
    Some(match offline_root {
        Some(root) => offline_href(&hosted, root, &identity.route_prefix).unwrap_or(hosted),
        None => hosted,
    })
}

fn offline_root(slug: &str) -> String {
    let depth = slug
        .split('/')
        .filter(|segment| !segment.is_empty())
        .count();
    if depth == 0 {
        "./".to_owned()
    } else {
        "../".repeat(depth)
    }
}

fn strip_site_origin(url: &str) -> &str {
    url.strip_prefix("https://critx.ai")
        .filter(|suffix| suffix.starts_with('/'))
        .unwrap_or(url)
}

fn offline_href(url: &str, root: &str, route_prefix: &str) -> Option<String> {
    let url = strip_site_origin(url);
    let (without_fragment, fragment) = url
        .split_once('#')
        .map_or((url, None), |(path, fragment)| (path, Some(fragment)));
    let (path, query) = without_fragment
        .split_once('?')
        .map_or((without_fragment, None), |(path, query)| {
            (path, Some(query))
        });
    let Some(route) = path
        .strip_prefix(route_prefix)
        .filter(|suffix| suffix.is_empty() || suffix.starts_with('/'))
        .map(|route| route.trim_matches('/'))
    else {
        return (url.starts_with('/') && !url.starts_with("//"))
            .then(|| format!("https://critx.ai{url}"));
    };
    let mut local = String::with_capacity(root.len() + route.len() + 16);
    local.push_str(root);
    if route.is_empty() {
        local.push_str("index.html");
    } else {
        local.push_str(route);
        // Explicit file downloads retain their filename; only page routes gain
        // the offline index. A trailing slash still denotes a dotted page slug.
        if path.ends_with('/')
            || !route
                .rsplit('/')
                .next()
                .is_some_and(|part| part.contains('.'))
        {
            local.push_str("/index.html");
        }
    }
    if let Some(query) = query {
        local.push('?');
        local.push_str(query);
    }
    if let Some(fragment) = fragment {
        local.push('#');
        local.push_str(fragment);
    }
    Some(local)
}

fn parser_owned_data_key(key: &str) -> bool {
    matches!(
        key,
        "body_html"
            | "route"
            | "title_html"
            | "artifact_families"
            | "offline"
            | "offline_root"
            | "offline_script"
            | "offline_parent_url"
            | "glossary_sha256"
            | "terms"
            | "toc_html"
            | "source_href"
            | "source_path"
            | "source_bytes"
            | "source_sha256"
            | "planned_route"
            | "docs_api_href"
            | "docs_animated_svg"
            | "docs_animated_asset"
            | "docs_static_url"
            | "docs_mono_url"
            | "docs_stylesheet_url"
            | "docs_artifact_style"
            | "docs_short_name"
            | "docs_release_name"
            | "docs_release_stem"
            | "docs_release_exponent"
            | "docs_versions"
            | "docs_home_label"
            | "docs_nav_title"
            | "docs_slogan"
            | "docs_source_url"
            | "docs_online_url"
            | "docs_logo_label"
            | "docs_static_asset"
            | "docs_mono_asset"
            | "docs_favicon_asset"
            | "docs_theme"
            | "docs_related"
            | "docs_nav_groups"
            | "docs_nav_group"
            | "docs_after_guide_map_html"
            | "docs_nav_section"
            | "docs_nav_here"
            | "docs_page_pictogram"
            | "docs_project"
            | "docs_trace_html"
            | "docs_icon_sprite"
            | "docs_assurance_links"
    )
}

fn valid_assurance_tag(tag: &str) -> bool {
    let (case, node) = tag.split_once(':').map_or(("", tag), |(c, n)| (c, n));
    let valid_case = !tag.contains(':')
        || (case.len() <= 32
            && case.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && case
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    let valid_node = !node.is_empty()
        && node.len() <= 48
        && node.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && node
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid_case && valid_node
}

struct PageMetadata {
    title: String,
    description: String,
    template: String,
    slug: Option<String>,
    data: BTreeMap<String, Value>,
}

fn parse_metadata(front: &str) -> Result<PageMetadata> {
    let value: toml::Value = toml::from_str(front).context("front matter must be TOML")?;
    let mut table = match value {
        toml::Value::Table(table) => table,
        _ => bail!("front matter must be a TOML table"),
    };
    let title = take_string(&mut table, "title")?.unwrap_or_default();
    ensure!(!title.trim().is_empty(), "front matter title is required");
    let description = take_string(&mut table, "description")?.unwrap_or_default();
    ensure!(
        !description.trim().is_empty(),
        "front matter description is required"
    );
    let template =
        take_string(&mut table, "template")?.unwrap_or_else(|| DEFAULT_TEMPLATE.to_owned());
    ensure!(
        portable_template(&template),
        "front matter template must be a relative .html path: {template:?}"
    );
    let slug = match table.remove("slug") {
        None => None,
        Some(toml::Value::String(value)) => Some(value),
        Some(other) => bail!("front matter slug must be a string, got {other:?}"),
    };

    let mut data = BTreeMap::new();
    for (key, value) in table {
        ensure!(!parser_owned_data_key(&key), "{key} is a parser-owned key");
        ensure!(
            valid_data_key(&key),
            "invalid front matter data key {key:?}"
        );
        data.insert(
            key,
            serde_json::to_value(value).context("cannot convert front matter value")?,
        );
    }
    Ok(PageMetadata {
        title,
        description,
        template,
        slug,
        data,
    })
}

fn take_string(
    table: &mut toml::map::Map<String, toml::Value>,
    key: &str,
) -> Result<Option<String>> {
    match table.remove(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value)),
        Some(other) => bail!("front matter {key} must be a string, got {other:?}"),
    }
}

fn split_front_matter(text: &str) -> Result<(&str, &str)> {
    let first_end = text.find('\n').unwrap_or(text.len());
    let first = text[..first_end].trim_end_matches('\r');
    ensure!(first == "+++", "front matter must begin with +++");
    let offset = if first_end < text.len() {
        first_end + 1
    } else {
        first_end
    };
    let remainder = &text[offset..];
    let mut cursor = 0usize;
    for line in remainder.split_inclusive('\n') {
        let marker = line.trim_end_matches(['\r', '\n']);
        if marker == "+++" {
            let front = &remainder[..cursor];
            let body_start = cursor + line.len();
            return Ok((front, &remainder[body_start..]));
        }
        cursor += line.len();
    }
    bail!("front matter closing +++ is missing")
}

#[derive(Debug)]
enum Block {
    Markdown(String),
    Directive(Directive),
}

#[derive(Debug)]
struct Directive {
    name: String,
    attrs: BTreeMap<String, String>,
    children: Vec<Block>,
}

fn parse_blocks(text: &str) -> Result<Vec<Block>> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (blocks, next, closed) = parse_block_range(&lines, 0, 0)?;
    ensure!(!closed && next == lines.len(), "unexpected directive close");
    Ok(blocks)
}

fn parse_block_range(
    lines: &[&str],
    mut index: usize,
    depth: usize,
) -> Result<(Vec<Block>, usize, bool)> {
    ensure!(depth <= 64, "workflow directives exceed 64 nesting levels");
    let mut blocks = Vec::new();
    let mut markdown = String::new();
    let mut fence: Option<(char, usize)> = None;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim_end_matches(['\r', '\n']).trim_end();
        if let Some(marker) = fence {
            markdown.push_str(line);
            if is_fence_close(line, marker) {
                fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(marker) = fence_marker(line) {
            fence = Some(marker);
            markdown.push_str(line);
            index += 1;
            continue;
        }
        if trimmed == ":::" {
            flush_markdown(&mut blocks, &mut markdown);
            return Ok((blocks, index + 1, true));
        }
        if let Some(header) = trimmed.strip_prefix(":::") {
            flush_markdown(&mut blocks, &mut markdown);
            let (name, attrs) = parse_directive_header(header.trim())?;
            let (children, next, closed) = parse_block_range(lines, index + 1, depth + 1)?;
            ensure!(closed, "directive {name:?} is missing closing :::");
            blocks.push(Block::Directive(Directive {
                name,
                attrs,
                children,
            }));
            index = next;
            continue;
        }
        markdown.push_str(line);
        index += 1;
    }
    ensure!(fence.is_none(), "unclosed fenced code block");
    flush_markdown(&mut blocks, &mut markdown);
    Ok((blocks, index, false))
}

fn flush_markdown(blocks: &mut Vec<Block>, markdown: &mut String) {
    if !markdown.trim().is_empty() {
        blocks.push(Block::Markdown(std::mem::take(markdown)));
    } else {
        markdown.clear();
    }
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 || trimmed.starts_with('\t') {
        return None;
    }
    let marker = trimmed.chars().next()?;
    let length = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    if (marker == '`' || marker == '~')
        && length >= 3
        && (marker != '`' || !trimmed[length..].contains('`'))
    {
        Some((marker, length))
    } else {
        None
    }
}

fn is_fence_close(line: &str, (marker, minimum): (char, usize)) -> bool {
    let trimmed = line.trim_end_matches(['\r', '\n']).trim_start_matches(' ');
    let indentation = line.trim_end_matches(['\r', '\n']).len() - trimmed.len();
    let length = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    indentation <= 3
        && length >= minimum
        && trimmed[length..]
            .chars()
            .all(|character| character == ' ' || character == '\t')
}

fn parse_directive_header(header: &str) -> Result<(String, BTreeMap<String, String>)> {
    let mut tokens = tokenize_header(header)?;
    ensure!(!tokens.is_empty(), "directive name is required");
    let mut name = tokens.remove(0);
    name.make_ascii_lowercase();
    ensure!(
        directive_names().contains(&name.as_str()),
        "unknown workflow directive"
    );
    let allowed: &[&str] = match name.as_str() {
        "heading" => &["level", "id"],
        "note" => &["glossary"],
        "actions" => &["primary"],
        "points" => &["compact"],
        "list" => &["ordered", "compact", "inline"],
        "table" => &["caption"],
        "details" => &["summary"],
        "journey" => &["title"],
        "domains" => &["legend", "default"],
        "domain" => &["id", "label", "panel", "title", "default"],
        "artifacts" => &["family"],
        "native-projects" => &["lineage", "only", "engineering", "integrations"],
        "project-chain" => &["id"],
        "project-note" => &["kind"],
        _ => &[],
    };
    let mut attrs = BTreeMap::new();
    for token in tokens {
        let (key, value) = match token.split_once('=') {
            Some((key, value)) => (key.to_owned(), value.to_owned()),
            None => (token, "true".to_owned()),
        };
        ensure!(
            allowed.contains(&key.as_str()),
            "unsupported attribute for workflow directive {name}"
        );
        ensure!(
            attrs.insert(key.clone(), value).is_none(),
            "duplicate directive attribute {key}"
        );
    }
    Ok((name, attrs))
}

fn tokenize_header(header: &str) -> Result<Vec<String>> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    for character in header.chars() {
        if escaped {
            current.push(character);
            escaped = false;
        } else if character == '\\' && quote.is_some() {
            escaped = true;
        } else if let Some(expected) = quote {
            if character == expected {
                quote = None;
            } else {
                current.push(character);
            }
        } else if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character.is_ascii_whitespace() {
            if !current.is_empty() {
                result.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    ensure!(
        !escaped && quote.is_none(),
        "unterminated directive attribute quote"
    );
    if !current.is_empty() {
        result.push(current);
    }
    Ok(result)
}

struct RenderContext<'a> {
    glossary: Option<&'a Glossary>,
    /// Term annotation of this page, with a glossary.
    terms: Option<Terms<'a>>,
    artifacts: Option<&'a ArtifactCatalog>,
    showcase: Option<&'a [u8]>,
    projects: Option<&'a Value>,
    chains: &'a BTreeMap<String, String>,
    project_locations: &'a BTreeMap<String, String>,
    ids: BTreeSet<String>,
    reserved_ids: BTreeSet<&'a str>,
    heading_counter: usize,
    section_level: u8,
    diagram_counter: usize,
    diagram_palette: Option<Value>,
    component_heading_level: u8,
    toc_html: String,
    artifact_families: BTreeSet<String>,
    offline_root: Option<&'a str>,
    route_prefix: &'a str,
    artifact_href_prefix: &'a str,
}

fn authored_ids(blocks: &[Block]) -> BTreeSet<&str> {
    fn collect<'a>(blocks: &'a [Block], ids: &mut BTreeSet<&'a str>) {
        for block in blocks {
            if let Block::Directive(directive) = block {
                if let Some(id) = directive.attrs.get("id") {
                    ids.insert(id.as_str());
                }
                collect(&directive.children, ids);
            }
        }
    }
    let mut ids = BTreeSet::new();
    collect(blocks, &mut ids);
    ids
}

impl RenderContext<'_> {
    fn heading_id(&mut self) -> String {
        loop {
            self.heading_counter += 1;
            let id = format!("doc-heading-{}", self.heading_counter);
            if !self.reserved_ids.contains(id.as_str())
                && !self.glossary.is_some_and(|glossary| glossary.anchors(&id))
                && self.ids.insert(id.clone())
            {
                return id;
            }
        }
    }

    /// Render with term annotation off: a heading, a navigation action or the
    /// term a row defines. An explicit term reference there still refuses.
    fn quiet<T>(&mut self, render: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if let Some(terms) = self.terms.as_mut() {
            terms.quiet += 1;
        }
        let result = render(self);
        if let Some(terms) = self.terms.as_mut() {
            terms.quiet -= 1;
        }
        result
    }

    fn toc_start(&mut self, id: &str, level: u8) {
        self.toc_html.push_str("<a href=\"#");
        escape_html_into(&mut self.toc_html, id, false);
        self.toc_html.push('"');
        if level == 3 {
            self.toc_html.push_str(" class=\"doc-section-child\"");
        }
        self.toc_html.push('>');
    }
}

fn render_blocks(blocks: &[Block], context: &mut RenderContext<'_>) -> Result<String> {
    let outer_level = context.section_level;
    let mut rendered = String::new();
    for block in blocks {
        let html = match block {
            Block::Markdown(markdown) => render_markdown(
                markdown,
                context.offline_root,
                context.route_prefix,
                Some(context),
            )?,
            Block::Directive(directive) => render_directive(directive, context)?,
        };
        if !html.is_empty() {
            if !rendered.is_empty() {
                rendered.push('\n');
            }
            rendered.push_str(&html);
        }
    }
    context.section_level = outer_level;
    Ok(rendered)
}

/// Admit the original bytes before applying the manual's presentation. `ReGen`
/// owns the native frame, its inspector and the static reading of every view.
fn render_diagram(
    source: &[u8],
    scope: &str,
    parent_level: u8,
    palette: Option<&Value>,
) -> Result<Vec<u8>> {
    let limits = regen_core::contracts::Limits::bounded();
    let book = regen_render::diagram::decode(source, &limits, &regen_core::NeverCancel)?;
    render_book(
        book,
        scope,
        parent_level,
        palette,
        &limits,
        &regen_core::NeverCancel,
    )
}

pub(super) fn render_book(
    mut book: regen_render::diagram::Book,
    scope: &str,
    parent_level: u8,
    palette: Option<&Value>,
    limits: &regen_core::contracts::Limits,
    cancel: &dyn regen_core::Cancellation,
) -> Result<Vec<u8>> {
    let single_graph = match book.views.as_slice() {
        [view] if !matches!(view.layout, regen_render::diagram::Layout::AssuranceCase {}) => {
            Some(view)
        }
        _ => None,
    };
    ensure!(
        book.interactive != Some(false) || single_graph.is_some(),
        "diagram {}: GSN arguments and multi-view books require navigation; omit interactive or set it to true",
        book.id
    );
    if book.palette.is_none() {
        book.palette = palette.map(Deserialize::deserialize).transpose()?;
    }
    if let Some(view) = single_graph
        && (book.interactive == Some(false) || (book.interactive.is_none() && is_static_view(view)))
    {
        // Inline previews use the book id for SVG references and palette rules.
        // The same authored fence can occur more than once on the page.
        scope.clone_into(&mut book.id);
        let palette = book
            .palette
            .as_ref()
            .unwrap_or(regen_render::diagram::default_palette());
        let svg = regen_render::diagram::render_inline_preview(&book, palette, limits, cancel)?;
        let mut figure = String::from("<figure class=\"rgd-static\">");
        figure.push_str(std::str::from_utf8(&svg)?);
        figure.push_str("<figcaption><strong>");
        escape_html_into(&mut figure, &book.title, false);
        figure.push_str("</strong>");
        for text in std::iter::once(&book.description)
            .chain((view.description != book.description).then_some(&view.description))
            .chain(&view.notes)
            .filter(|text| !text.is_empty())
        {
            figure.push_str("<p>");
            escape_html_into(&mut figure, text, false);
            figure.push_str("</p>");
        }
        figure.push_str("</figcaption></figure>");
        ensure!(
            u64::try_from(figure.len())? <= limits.output_bytes,
            "static diagram exceeds output limit"
        );
        return Ok(figure.into_bytes());
    }
    Ok(regen_render::diagram::render_book_fragment_at(
        &book,
        scope,
        None,
        &regen_render::viewport::Context::default(),
        parent_level,
        limits,
        cancel,
    )?)
}

// Without an explicit choice, keep the inspector for structured data, child
// views and descriptions. Plain graph roles and state bands are visible in the drawing.
fn is_static_view(view: &regen_render::diagram::View) -> bool {
    use regen_render::diagram::NodeData;
    view.nodes.iter().all(|node| {
        node.child.is_none()
            && node.description.is_empty()
            && node.notes.is_empty()
            && matches!(
                node.data,
                NodeData::Component { .. }
                    | NodeData::Start {}
                    | NodeData::End {}
                    | NodeData::Step {}
                    | NodeData::Decision {}
                    | NodeData::Merge {}
                    | NodeData::State { .. }
            )
    }) && view.edges.iter().all(|edge| {
        edge.description.is_empty()
            && edge.notes.is_empty()
            && edge.before.is_none()
            && edge.after.is_none()
    })
}

fn render_exploration(
    bytes: &[u8],
    scope: &str,
    offline_root: Option<&str>,
    route_prefix: &str,
    heading_level: u8,
    limits: &regen_core::contracts::Limits,
) -> Result<Vec<u8>> {
    // Parse before transforming: a duplicate key must never disappear through
    // normalization. The enclosing original Markdown remains untouched.
    let normalized = if let Some(root) = offline_root {
        let mut value = critx_wire::parse_unique_json(bytes)?;
        fn rewrite(value: &mut Value, root: &str, route_prefix: &str) -> bool {
            let mut changed = false;
            match value {
                Value::Object(fields) => {
                    if let Some(Value::String(href)) = fields.get_mut("href")
                        && let Some(mapped) = offline_href(href, root, route_prefix)
                    {
                        *href = mapped;
                        changed = true;
                    }
                    for value in fields.values_mut() {
                        changed |= rewrite(value, root, route_prefix);
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        changed |= rewrite(item, root, route_prefix);
                    }
                }
                _ => {}
            }
            changed
        }
        if rewrite(&mut value, root, route_prefix) {
            Some(serde_json::to_vec(&value)?)
        } else {
            None
        }
    } else {
        None
    };
    Ok(regen_render::exploration::render_fragment_with_context(
        normalized.as_deref().unwrap_or(bytes),
        scope,
        &regen_render::viewport::Context::default(),
        heading_level,
        limits,
        &regen_core::NeverCancel,
    )?)
}

const NOBR_START: &str = "<span class=\"cx-nobr\">";

fn is_nobr(destination: &str) -> bool {
    matches!(destination, "nobr" | "nobr:")
}

fn identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Match a complete short name at the start of a word, including its closing punctuation.
fn nonbreakable_token(text: &str) -> Option<&str> {
    let tail = if let Some(version) = text.strip_prefix("C++") {
        match version.as_bytes() {
            [b'0'..=b'9', b'0'..=b'9', ..] => version.get(2..)?,
            _ => version,
        }
    } else if let Some(number) = text.strip_prefix("AoU-") {
        number.strip_prefix(|c| matches!(c, '1'..='6'))?
    } else if let Some(range) = text.strip_prefix('V') {
        let level = |c| matches!(c, '1'..='5');
        range
            .strip_prefix(level)?
            .strip_prefix("–V")?
            .strip_prefix(level)?
    } else {
        [
            "g++",
            "clang++",
            "libc++",
            "libstdc++",
            "Ares⁻¹",
            "S-CORE",
            "SHA-256",
            "UTF-8",
            "UTF-16",
        ]
        .into_iter()
        .find_map(|name| text.strip_prefix(name))?
    };
    if tail.starts_with(identifier_char) || tail.starts_with('+') {
        return None;
    }
    let tail = tail.trim_start_matches([',', '.', ':', ';', ')', ']', '!', '?']);
    text.get(..text.len() - tail.len())
}

/// Only the matched spellings above can go directly into the span. The caller
/// escapes intervening text unless it already came from the term renderer.
fn wrap_nonbreakable_text(text: &str, plain: fn(&mut String, &str)) -> Option<String> {
    let mut output = String::new();
    let mut cursor = 0;
    for (start, c) in text.char_indices() {
        if !c.is_ascii_alphabetic() || start < cursor || text[..start].ends_with(identifier_char) {
            continue;
        }
        if let Some(token) = nonbreakable_token(&text[start..]) {
            plain(&mut output, &text[cursor..start]);
            output.push_str(NOBR_START);
            output.push_str(token);
            output.push_str("</span>");
            cursor = start + token.len();
        }
    }
    if cursor == 0 {
        return None;
    }
    plain(&mut output, &text[cursor..]);
    Some(output)
}

fn protected_prose(text: &str) -> Option<String> {
    wrap_nonbreakable_text(text, |out, part| escape_html_into(out, part, false))
}

/// Accept raw label text only. Attributes and search data keep the original spelling.
fn protect_nonbreakable_html_text(text: &str) -> String {
    protected_prose(text).unwrap_or_else(|| html_escape(text))
}

/// `ReGen` gives us an entire annotated run, including the escaped prose between
/// its term marks. Only touch text, never the generated tags or their attributes.
fn protect_annotated_text(html: &str) -> String {
    let mut output = String::with_capacity(html.len());
    for part in html.split_inclusive('>') {
        let (text, tag) = part.split_at(part.find('<').unwrap_or(part.len()));
        if let Some(protected) = wrap_nonbreakable_text(text, String::push_str) {
            output.push_str(&protected);
        } else {
            output.push_str(text);
        }
        output.push_str(tag);
    }
    output
}

/// Keep authored spans whole without nesting automatic marks. Code blocks and
/// image descriptions must stay literal, and inline code stays with the Markdown writer.
#[derive(Default)]
struct InlineText {
    literal_depth: usize,
    /// Inside a nobr label, whether it contains any nonblank text or code.
    authored: Option<bool>,
}

impl InlineText {
    fn render(&mut self, event: &mut Event<'_>, toc: Option<&mut String>) -> Result<()> {
        let markup: Option<pulldown_cmark::CowStr<'_>> = match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. }) => {
                self.literal_depth += 1;
                None
            }
            Event::End(TagEnd::CodeBlock | TagEnd::Image) => {
                self.literal_depth -= 1;
                None
            }
            _ if self.literal_depth != 0 => None,
            Event::Start(Tag::Link { dest_url, .. }) if is_nobr(dest_url) => {
                self.authored = Some(false);
                Some(NOBR_START.into())
            }
            Event::End(TagEnd::Link) if self.authored.is_some() => {
                ensure!(
                    self.authored.take() == Some(true),
                    "nobr needs a nonempty label"
                );
                Some("</span>".into())
            }
            Event::Text(text) | Event::Code(text) if self.authored.is_some() => {
                if !text.trim().is_empty() {
                    self.authored = Some(true);
                }
                None
            }
            Event::HardBreak if self.authored.is_some() => Some(" ".into()),
            Event::Text(text) => protected_prose(text).map(Into::into),
            _ => None,
        };
        if let Some(html) = markup {
            if let Some(toc) = toc {
                toc.push_str(&html);
            }
            *event = Event::InlineHtml(html);
        } else if let Some(toc) = toc {
            // Contents links flatten inline code to plain text and omit nested links.
            match event {
                Event::Code(text) if self.authored.is_none() => {
                    toc.push_str(&protect_nonbreakable_html_text(text));
                }
                Event::Text(text) | Event::Code(text) => escape_html_into(toc, text, false),
                Event::SoftBreak | Event::HardBreak => toc.push(' '),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Term annotation on one page, with ReGen's terms library: the entries that
/// apply on the page, the way to the glossary page and what annotation did.
struct Terms<'a> {
    page: regen_render::terms::Page<'a>,
    /// The glossary page from this page: empty on it, `None` in a manual without one.
    glossary: Option<String>,
    /// Depth of rendering whose text is never annotated (see `RenderContext::quiet`).
    quiet: usize,
    /// The entry whose own body is rendered: its forms stay unmarked there.
    own: Option<&'a str>,
    record: regen_render::terms::Record,
}

impl Terms<'_> {
    /// One run of prose as escaped HTML with inert term marks and explicit
    /// references, or `None` to keep the parser's own rendering. Without a
    /// glossary page an explicit reference has nowhere to lead and refuses.
    fn annotate(&mut self, text: &str) -> Result<Option<String>> {
        let glossary = match self.glossary.as_deref() {
            Some(glossary) => glossary,
            None => {
                for piece in regen_render::terms::references(text)? {
                    if let regen_render::terms::Piece::Reference { id, display } = piece {
                        bail!(
                            "[[{id}|{display}]]: an explicit term reference needs the manual's glossary page (glossary_page in identity.toml)"
                        );
                    }
                }
                ""
            }
        };
        let links = regen_render::terms::Links { glossary };
        Ok(match self.own {
            Some(own) => self
                .page
                .annotate_own(text, &links, &mut self.record, own)?,
            None => self.page.annotate(text, &links, &mut self.record)?,
        })
    }

    /// The entry a link names when it leads to an entry of the glossary page.
    fn reference(&self, target: &str) -> Option<String> {
        let glossary = self.glossary.as_deref()?;
        let (path, fragment) = target.split_once('#')?;
        (path == glossary && self.page.glossary().entry(fragment).is_some())
            .then(|| fragment.to_owned())
    }
}

/// Markdown containers whose text is annotated, and those whose text never is.
#[derive(Default)]
struct TermContexts {
    /// Fenced or indented code: its text is neither annotated nor checked.
    code: usize,
    /// Headings, links, image text and table heads: not annotated, and an
    /// explicit reference there refuses rather than showing its markup.
    quiet: usize,
}

impl TermContexts {
    fn enter(&mut self, tag: &Tag<'_>) {
        match tag {
            Tag::CodeBlock(_) => self.code += 1,
            Tag::Heading { .. }
            | Tag::Link { .. }
            | Tag::Image { .. }
            | Tag::TableHead
            | Tag::MetadataBlock(_) => self.quiet += 1,
            _ => (),
        }
    }

    fn leave(&mut self, tag: &TagEnd) {
        match tag {
            TagEnd::CodeBlock => self.code = self.code.saturating_sub(1),
            TagEnd::Heading(_)
            | TagEnd::Link
            | TagEnd::Image
            | TagEnd::TableHead
            | TagEnd::MetadataBlock(_) => self.quiet = self.quiet.saturating_sub(1),
            _ => (),
        }
    }
}

/// Mark the terms of one Markdown block's events as ReGen's guide builder
/// does: each run of prose text (text and soft breaks between inline markup)
/// becomes escaped HTML with inert term marks and explicit references, and a
/// link to an entry of the glossary page becomes a term reference. Code,
/// headings, links, image text and table heads are never annotated.
fn annotate_events<'e>(events: Vec<Event<'e>>, terms: &mut Terms<'_>) -> Result<Vec<Event<'e>>> {
    fn flush<'e>(
        run: &mut Vec<Event<'e>>,
        text: &mut String,
        out: &mut Vec<Event<'e>>,
        terms: &mut Terms<'_>,
    ) -> Result<()> {
        if run.is_empty() {
            return Ok(());
        }
        match terms.annotate(text)? {
            Some(html) => {
                out.push(Event::InlineHtml(protect_annotated_text(&html).into()));
                run.clear();
            }
            None => out.append(run),
        }
        text.clear();
        Ok(())
    }
    let mut out = Vec::with_capacity(events.len());
    let mut contexts = TermContexts::default();
    let mut run = Vec::new();
    let mut text = String::new();
    // Text of a heading, link, image or table head, merged as the parser split it.
    let mut quiet = String::new();
    for event in events {
        let prose = contexts.code == 0 && contexts.quiet == 0 && terms.quiet == 0;
        match &event {
            Event::Text(value) if prose => {
                text.push_str(value);
                run.push(event);
                continue;
            }
            Event::SoftBreak if prose && !run.is_empty() => {
                text.push('\n');
                run.push(event);
                continue;
            }
            Event::Text(value) if contexts.code == 0 => quiet.push_str(value),
            _ => {
                ensure!(
                    !holds_reference(&quiet),
                    "an explicit term reference is not admitted in a heading, link, image text, table head or navigation action: \"{quiet}\"; write the term plainly"
                );
                quiet.clear();
            }
        }
        flush(&mut run, &mut text, &mut out, terms)?;
        let reference = match &event {
            Event::Start(Tag::Link { dest_url, .. }) => terms.reference(dest_url),
            _ => None,
        };
        match (event, reference) {
            (
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }),
                Some(id),
            ) => {
                contexts.quiet += 1;
                terms.record.references += 1;
                let mut html = String::from("<a class=\"regen-term-ref\" data-term=\"");
                html.push_str(&id);
                html.push_str("\" href=\"");
                regen_render::terms::escape_attribute(&mut html, &dest_url);
                if !title.is_empty() {
                    html.push_str("\" title=\"");
                    regen_render::terms::escape_attribute(&mut html, &title);
                }
                html.push_str("\">");
                terms.record.entries.insert(id);
                out.push(Event::InlineHtml(html.into()));
            }
            (Event::Start(tag), _) => {
                contexts.enter(&tag);
                out.push(Event::Start(tag));
            }
            (Event::End(tag), _) => {
                contexts.leave(&tag);
                out.push(Event::End(tag));
            }
            (other, _) => out.push(other),
        }
    }
    ensure!(
        !holds_reference(&quiet),
        "an explicit term reference is not admitted in a heading, link, image text, table head or navigation action: \"{quiet}\"; write the term plainly"
    );
    flush(&mut run, &mut text, &mut out, terms)?;
    Ok(out)
}

/// Whether text that is never annotated holds an explicit reference, or one
/// that starts but is malformed. Brackets that start no reference are text.
fn holds_reference(text: &str) -> bool {
    text.contains("[[")
        && regen_render::terms::references(text).map_or(true, |pieces| {
            pieces
                .iter()
                .any(|piece| matches!(piece, regen_render::terms::Piece::Reference { .. }))
        })
}

fn render_markdown(
    markdown: &str,
    offline_root: Option<&str>,
    route_prefix: &str,
    mut navigation: Option<&mut RenderContext<'_>>,
) -> Result<String> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(markdown, options);
    let mut invalid: Option<String> = None;
    let mut diagram: Option<(String, String, &'static str)> = None;
    let mut diagram_error = None;
    // A fence in a language ReGen's highlighter knows is held whole: its language,
    // the info string's first word, its text and whether it held only text.
    let mut code: Option<(regen_render::syntax::Language, String, String, bool)> = None;
    // `[text](term:ID)` is an explicit term reference: the glossary that must
    // name ID and the glossary page it leads to, where the manual has one.
    let term_links = navigation
        .as_ref()
        .and_then(|context| context.terms.as_ref())
        .map(|terms| (terms.page.glossary(), terms.glossary.clone()));
    let events = parser
        .map_while(|mut event| {
            invalid = match &event {
                Event::Html(_) | Event::InlineHtml(_) => Some(
                    "raw HTML is not allowed in workflow Markdown; use a documented directive"
                        .to_owned(),
                ),
                Event::Start(Tag::Link { dest_url, .. }) if is_nobr(dest_url) => None,
                Event::Start(Tag::Link { dest_url, .. }) if dest_url.starts_with("term:") => {
                    match &term_links {
                        None => Some(format!("{dest_url}: this manual names no glossary")),
                        Some((_, None)) => Some(format!(
                            "{dest_url}: a term reference needs the manual's glossary page (glossary_page in identity.toml)"
                        )),
                        Some((glossary, Some(_)))
                            if glossary.entry(&dest_url["term:".len()..]).is_none() =>
                        {
                            Some(format!("{dest_url} names no glossary entry"))
                        }
                        Some(_) => None,
                    }
                }
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. })
                    if !safe_markdown_url(dest_url) =>
                {
                    Some("unsafe or unsupported Markdown URL scheme".to_owned())
                }
                _ => None,
            };
            if invalid.is_some() {
                return None;
            }
            if let Some(root) = offline_root
                && let Event::Start(Tag::Image { dest_url, .. }) = &mut event
            {
                // The offline publisher installs the mount's assets at the manual root.
                // Validate only the file path and preserve the original query and fragment.
                if let Some(asset) = strip_site_origin(dest_url)
                    .strip_prefix(route_prefix)
                    .and_then(|path| path.strip_prefix("/assets/"))
                {
                    let path = asset.split(['?', '#']).next().unwrap_or_default();
                    if !regen_core::portable_path(path) {
                        invalid = Some(format!(
                            "invalid offline image under {route_prefix}/assets/; use a portable relative file path"
                        ));
                        return None;
                    }
                    *dest_url = format!("{root}{asset}").into();
                } else if let Some(href) = offline_href(dest_url, root, route_prefix) {
                    *dest_url = href.into();
                }
            }
            Some(event)
        })
        .fuse()
        .map(|event| match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) if dest_url.starts_with("term:") => {
                let glossary = term_links
                    .as_ref()
                    .and_then(|(_, glossary)| glossary.as_deref())
                    .unwrap_or_default();
                Event::Start(Tag::Link {
                    link_type,
                    dest_url: format!("{glossary}#{}", &dest_url["term:".len()..]).into(),
                    title,
                    id,
                })
            }
            event => event,
        })
        .map(|event| match (offline_root, event) {
            (
                Some(root),
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }),
            ) => {
                let dest_url = offline_href(dest_url.as_ref(), root, route_prefix)
                    .map_or(dest_url, Into::into);
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                })
            }
            (_, event) => event,
        })
        .filter_map(|mut event| {
            if let Some((_, _, text, whole)) = code.as_mut() {
                match event {
                    Event::Text(part) => { text.push_str(&part); return None; }
                    Event::End(TagEnd::CodeBlock) => {
                        let (language, word, text, whole) = code.take().expect("active highlighted fence");
                        return Some(Event::Html(highlighted_fence(language, &word, &text, whole).into()));
                    }
                    _ => { *whole = false; return None; }
                }
            }
            if let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = &event
                && let Some(language) = regen_render::syntax::Language::from_info(info) {
                code = Some((language, info.split(' ').next().unwrap_or("").to_owned(), String::new(), true));
                return None;
            }
            if let Some((_, body, _)) = diagram.as_mut() {
                match event {
                    Event::Text(text) => {
                        if diagram_error.is_none() {
                            if body.len().saturating_add(text.len()) > 1_048_576 {
                                diagram_error = Some(anyhow::anyhow!("native component input exceeds 1 MiB"));
                            } else {
                                body.push_str(&text);
                            }
                        }
                        return None;
                    }
                    Event::End(TagEnd::CodeBlock) => {
                        let (scope, body, component) = diagram.take().expect("active native component fence");
                        let exploration = component == "regen-exploration";
                        if diagram_error.is_some() {
                            return None;
                        }
                        let limits = regen_core::contracts::Limits::bounded();
                        let rendered = if component == "regen-showcase" {
                            // A lineage a generated page carries inline: exact content, digest-checked
                            // by the renderer, with no separate download.
                            regen_render::showcase::render_fragment(body.as_bytes(), &scope, &limits, &regen_core::NeverCancel)
                                .map_err(anyhow::Error::from)
                        } else if exploration {
                            let heading_level = navigation.as_ref().map_or(3, |context| context.component_heading_level);
                            render_exploration(body.as_bytes(), &scope, offline_root, route_prefix, heading_level, &limits)
                        } else {
                            let host = navigation.as_deref();
                            render_diagram(
                                body.as_bytes(), &scope,
                                host.map_or(1, |context| context.section_level),
                                host.and_then(|context| context.diagram_palette.as_ref()),
                            )
                        }.and_then(|bytes| String::from_utf8(bytes).context("native component fragment must be UTF-8"));
                        return match rendered {
                            Ok(html) => Some(Event::Html(html.into())),
                            Err(error) => {
                                diagram_error = Some(error.context("invalid native component fence"));
                                None
                            }
                        };
                    }
                    _ => {
                        diagram_error = Some(anyhow::anyhow!("unexpected event inside native component fence"));
                        return None;
                    }
                }
            }
            if let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language))) = &event
                && matches!(language.as_ref(), "regen-diagram" | "regen-exploration" | "regen-showcase") {
                let component = match language.as_ref() {
                    "regen-exploration" => "regen-exploration", "regen-showcase" => "regen-showcase", _ => "regen-diagram",
                };
                let scope = if let Some(context) = navigation.as_deref_mut() {
                    context.diagram_counter += 1;
                    format!("doc-component-{}", context.diagram_counter)
                } else {
                    diagram_error = Some(anyhow::anyhow!("native component requires a page Markdown block"));
                    String::new()
                };
                diagram = Some((scope, String::new(), component));
                return None;
            }
            if let Some(context) = navigation.as_deref_mut()
                && let Event::Start(Tag::Heading { level, id, .. }) = &mut event {
                context.section_level = *level as u8;
                *id = Some(context.heading_id().into());
            }
            Some(event)
        })
        .flat_map(|event| match event {
            Event::Start(Tag::Table(alignment)) => [
                Some(Event::Html("<div class=\"table-scroll\" tabindex=\"0\" role=\"region\" aria-label=\"Table (scroll horizontally)\">".into())),
                Some(Event::Start(Tag::Table(alignment))),
            ],
            Event::End(TagEnd::Table) => [
                Some(Event::End(TagEnd::Table)),
                Some(Event::Html("</div>".into())),
            ],
            event => [Some(event), None],
        }.into_iter().flatten());
    // Merge text split by Markdown escapes and entities only after bounded
    // native fences have consumed their own input.
    let mut events: Vec<Event<'_>> = TextMergeStream::new(events).collect();
    if let Some(reason) = invalid {
        bail!(reason);
    }
    if let Some(error) = diagram_error {
        return Err(error);
    }
    if let Some(terms) = navigation
        .as_deref_mut()
        .and_then(|context| context.terms.as_mut())
    {
        events = annotate_events(events, terms)?;
    }
    let mut inline = InlineText::default();
    let mut in_toc_heading = false;
    for event in &mut events {
        if let Some(context) = navigation.as_deref_mut() {
            match event {
                Event::Start(Tag::Heading {
                    level,
                    id: Some(id),
                    ..
                }) if matches!(*level as u8, 2 | 3) => {
                    context.toc_start(id, *level as u8);
                    in_toc_heading = true;
                }
                Event::End(TagEnd::Heading(_)) if in_toc_heading => {
                    context.toc_html.push_str("</a>");
                    in_toc_heading = false;
                }
                _ => {}
            }
        }
        let toc = navigation.as_deref_mut().filter(|_| in_toc_heading);
        inline.render(event, toc.map(|context| &mut context.toc_html))?;
    }
    let mut html = String::new();
    push_html(&mut html, events.into_iter());
    // ReGen's pages deliberately do not retain a fence's synthetic terminal
    // newline. Internal code newlines and spaces remain untouched.
    while html.ends_with("\n") {
        html.pop();
    }
    html = html.replace("\n</code>", "</code>");
    html = html.replace("<pre>", "<pre tabindex=\"0\">");
    Ok(html)
}
/// A fenced block in a known language, classified by ReGen's highlighter. A block above
/// the highlighter's bounds keeps the plain rendering pulldown-cmark gives it.
fn highlighted_fence(
    language: regen_render::syntax::Language,
    word: &str,
    text: &str,
    whole: bool,
) -> String {
    let mut html = format!("<pre><code class=\"language-{}\"", html_escape(word));
    match regen_render::syntax::highlight(language, text).filter(|_| whole) {
        Some(classified) => {
            html.push_str(&format!(" data-syntax=\"{}\">", language.name()));
            html.push_str(&classified);
        }
        None => {
            html.push('>');
            escape_html_into(&mut html, text, false);
        }
    }
    html.push_str("</code></pre>\n");
    html
}

fn safe_markdown_url(value: &str) -> bool {
    if value
        .chars()
        .any(|character| character.is_control() || character == '\\')
    {
        return false;
    }
    let first = value.split(['/', '?', '#']).next().unwrap_or("");
    match first.split_once(':') {
        Some((scheme, _)) => ["http", "https", "mailto"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed)),
        None => true,
    }
}

fn render_showcase(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    ensure!(
        directive.children.is_empty(),
        "native-showcase accepts no authored body"
    );
    let generated;
    let bytes = if let Some(bytes) = context.showcase {
        bytes
    } else {
        ensure!(
            context.route_prefix == "/workflow",
            "this mount requires its owner's --showcase input"
        );
        generated = serde_json::to_vec(&crate::showcase::workflow()?.showcase)?;
        &generated
    };
    context.diagram_counter += 1;
    let mut adapted = critx_wire::parse_unique_json(bytes)?;
    for artifact in adapted
        .get_mut("artifacts")
        .and_then(Value::as_array_mut)
        .context("showcase artifacts missing")?
    {
        ensure!(
            artifact.get("href").is_none(),
            "showcase download paths are owned by this adapter; omit href"
        );
        let id = artifact
            .get("id")
            .and_then(Value::as_str)
            .context("showcase artifact ID missing")?;
        let root = if context.artifact_href_prefix == "./" {
            ""
        } else {
            context.artifact_href_prefix
        };
        let directory = if context.offline_root.is_some() {
            ""
        } else {
            "assets/"
        };
        let href = format!(
            "{root}{directory}showcase/{}.txt",
            regen_core::sha256(id.as_bytes())
        );
        artifact
            .as_object_mut()
            .context("showcase artifact")?
            .insert("href".into(), href.into());
    }
    let fragment = String::from_utf8(regen_render::showcase::render_fragment(
        &serde_json::to_vec(&adapted)?,
        &format!("doc-showcase-{}", context.diagram_counter),
        &regen_core::contracts::Limits::bounded(),
        &regen_core::NeverCancel,
    )?)?;
    Ok(fragment)
}

fn render_directive(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    match directive.name.as_str() {
        "heading" => render_heading(directive, context),
        "lead" | "slogan" | "note" => render_paragraph_directive(directive, context),
        "actions" => render_actions(directive, context),
        "guide-map" => bail!("guide-map must be an empty top-level directive"),
        "points" => render_points(directive, context),
        "flow" => render_list_class(directive, context, "doc-flow", "ol"),
        "index" => render_list_class(directive, context, "doc-index", "ul"),
        "chain" => render_list_class(directive, context, "engineering-chain", "ol"),
        "table" => render_table(directive, context),
        "details" => render_details(directive, context),
        "journey" => render_journey(directive, context),
        "native-showcase" => render_showcase(directive, context),
        "native-projects" => render_projects(directive, context),
        "project-chain" => {
            ensure!(
                context.ids.insert("chain".to_owned()),
                "one project chain per page"
            );
            let id = directive
                .attrs
                .get("id")
                .context("project-chain needs id")?;
            if let Some(chain) = context.chains.get(id) {
                Ok(chain.clone())
            } else if context.route_prefix == "/cert" && context.chains.is_empty() {
                if directive.children.is_empty() {
                    Ok("<div id=\"chain\"></div>".to_owned())
                } else {
                    Ok(format!(
                        "<section id=\"chain\">{}</section>",
                        render_blocks(&directive.children, context)?
                    ))
                }
            } else {
                bail!("missing measured chain for {id}")
            }
        }
        "project-note" => project_note(directive, context),
        "definitions" => render_definitions(directive, context),
        "domains" => render_domains(directive, context),
        "glossary" => render_glossary(directive, context),
        "artifacts" => {
            let html = structured::render_artifacts(
                directive,
                context.artifacts,
                &mut context.ids,
                context.artifact_href_prefix,
            )?;
            context.artifact_families.insert(
                directive
                    .attrs
                    .get("family")
                    .context("missing artifact family")?
                    .clone(),
            );
            Ok(html)
        }
        "list" => render_list(directive, context),
        name => bail!("unsupported workflow directive {name}"),
    }
}

/// Example projects, image first. Each mount supplies its own situation
/// and destination for the illustration. `lineage=true` gives every
/// project its own section with the lineage that records the computation, and
/// `only=<id>` selects one project for a page of its own. Without that input,
/// or without the selected project, the authored body is rendered instead.
fn render_projects(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    use std::fmt::Write as _;
    let lineage = parse_bool(directive.attrs.get("lineage"))?;
    let engineering = parse_bool(directive.attrs.get("engineering"))?;
    let integrations = parse_bool(directive.attrs.get("integrations"))?;
    ensure!(!(engineering && integrations), "select one project group");
    let only = directive.attrs.get("only");
    ensure!(
        only.is_none_or(|id| valid_id(id)),
        "native-projects only= names one project id"
    );
    let supplied = context
        .projects
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    ensure!(
        supplied.len() <= 8,
        "native-projects accepts at most eight projects"
    );
    let projects: Vec<&Value> = supplied
        .iter()
        .filter(|project| only.is_none_or(|id| project["id"] == id.as_str()))
        .filter(|project| {
            !(engineering || integrations)
                || project
                    .get("engineering")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| {
                        project
                            .pointer("/reading/acts")
                            .is_some_and(Value::is_array)
                    })
                    == engineering
        })
        .collect();
    if projects.is_empty() {
        // A manual whose examples arrive as another owner's data says where they come from.
        // One that ships its projects has no such sentence and cannot be built without them.
        ensure!(
            !directive.children.is_empty(),
            "this page shows the example projects: supply them (the Workflow manual reads examples/projects/corpus, or --atlas-root)"
        );
        return render_blocks(&directive.children, context);
    }
    let root = if context.artifact_href_prefix == "./" {
        ""
    } else {
        context.artifact_href_prefix
    };
    let directory = if context.offline_root.is_some() {
        ""
    } else {
        "assets/"
    };
    let text = |value: &Value, what: &str| -> Result<String> {
        let text = value
            .as_str()
            .with_context(|| format!("example project {what} missing"))?;
        ensure!(
            text.len() <= 2048 && !text.chars().any(char::is_control),
            "example project {what} is oversized or carries controls"
        );
        Ok(html_escape(text))
    };
    let mut output = String::from(if lineage {
        "<div class=\"doc-audits\">"
    } else {
        "<ul class=\"doc-projects\" role=\"list\">"
    });
    for project in projects {
        let id = project["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .context("example project id is invalid")?;
        let title = text(&project["title"], "title")?;
        let title = wrap_nonbreakable_text(&title, String::push_str).unwrap_or(title);
        let (offline_root, route_prefix, locations) = (
            context.offline_root,
            context.route_prefix,
            context.project_locations,
        );
        let local = |href: &Value| -> Result<String> {
            let href = href
                .as_str()
                .filter(|href| safe_markdown_url(href))
                .context("example project link is missing or unsafe")?;
            // A route of another mount is served where the examples set declares it: beside this
            // manual in a combined tree, or at an absolute address for a manual read on its own.
            if let Some((rest, location)) = locations.iter().find_map(|(route, location)| {
                href.strip_prefix(route.as_str())
                    .map(|rest| (rest, location))
            }) {
                ensure!(
                    safe_markdown_url(location)
                        && !location.contains(['?', '#'])
                        && location.ends_with('/'),
                    "example location is unsafe"
                );
                let (path, tail) = rest
                    .find(['?', '#'])
                    .map_or((rest, ""), |at| rest.split_at(at));
                let page = if path.is_empty() || path.ends_with('/') {
                    format!("{path}index.html")
                } else {
                    path.to_owned()
                };
                let base = if location.contains("://") {
                    String::new()
                } else {
                    root.to_owned()
                };
                return Ok(html_escape(&format!("{base}{location}{page}{tail}")));
            }
            Ok(html_escape(
                &offline_root
                    .and_then(|root| offline_href(href, root, route_prefix))
                    .unwrap_or_else(|| href.to_owned()),
            ))
        };
        let mut links = Vec::new();
        for link in project["links"]
            .as_array()
            .context("example project links missing")?
        {
            links.push((local(&link["href"])?, text(&link["label"], "link label")?));
        }
        ensure!(
            links.len() <= 4,
            "an example project carries at most four onward links"
        );
        let width = project
            .pointer("/image/width")
            .and_then(Value::as_u64)
            .unwrap_or(1000);
        let height = project
            .pointer("/image/height")
            .and_then(Value::as_u64)
            .unwrap_or(600);
        let image = format!(
            "<img class=\"doc-project__image\" src=\"{}\" alt=\"{}\" width=\"{width}\" height=\"{height}\" decoding=\"async\">",
            html_escape(&format!("{root}{directory}showcase/project-{id}.svg")),
            text(&project["image"]["alt"], "image description")?
        );
        // Only the pinned integrations have implementation languages. Neither
        // the host tools nor a similarly named downstream project imply one.
        let languages: &[&str] = match (project.get("engineering"), id) {
            (Some(Value::Bool(false)), "isolette") => &["Rust"],
            (Some(Value::Bool(false)), "cfs-monitor") => &["C"],
            (Some(Value::Bool(false)), "fprime-health") => &["C++"],
            (Some(Value::Bool(false)), "score-delivery") => &["Rust", "C++"],
            _ => &[],
        };
        let mut copy = String::new();
        if !lineage {
            let href = local(&project["href"])?;
            if !languages.is_empty() {
                copy.push_str("<div class=\"doc-project__header\">");
            }
            write!(
                copy,
                "<h3 class=\"doc-project__title\"><a href=\"{href}\">{title}</a></h3>"
            )?;
            if !languages.is_empty() {
                copy.push_str("<span class=\"doc-project__languages\">");
                for language in languages {
                    write!(
                        copy,
                        "<span class=\"doc-project__language\" data-language=\"{language}\">{}</span>",
                        protect_nonbreakable_html_text(language)
                    )?;
                }
                copy.push_str("</span></div>");
            }
        }
        if (lineage || languages.is_empty())
            && project["kicker"]
                .as_str()
                .is_some_and(|kicker| !kicker.is_empty())
        {
            write!(
                copy,
                "<p class=\"doc-project__kind\">{}</p>",
                text(&project["kicker"], "kind")?
            )?;
        }
        let situation = format!(
            "<p class=\"doc-project__situation\">{}</p>",
            text(&project["situation"], "situation")?
        );
        copy.push_str(&situation);
        let facts = project["facts"]
            .as_array()
            .context("example project facts missing")?;
        ensure!(
            facts.len() <= 6,
            "an example project carries at most six facts"
        );
        if !facts.is_empty() {
            copy.push_str("<dl class=\"doc-project__facts\">");
            for fact in facts {
                copy.push_str(&format!(
                    "<div><dt>{}</dt><dd>{}</dd></div>",
                    text(&fact["label"], "fact label")?,
                    text(&fact["value"], "fact")?
                ));
            }
            copy.push_str("</dl>");
        }
        let onward = if links.is_empty() {
            String::new()
        } else {
            format!(
                "<p class=\"doc-project__links\">{}</p>",
                links
                    .iter()
                    .map(|(href, label)| format!("<a href=\"{href}\">{label}</a>"))
                    .collect::<Vec<_>>()
                    .join("")
            )
        };
        if lineage {
            ensure!(
                context.ids.insert(id.to_owned()),
                "duplicate structural id {id}"
            );
            context.toc_start(id, 2);
            context.toc_html.push_str(&title);
            context.toc_html.push_str("</a>");
            context.diagram_counter += 1;
            let fragment = String::from_utf8(
                regen_render::showcase::render_fragment(
                    &serde_json::to_vec(&project["showcase"])?,
                    &format!("doc-project-{}", context.diagram_counter),
                    &regen_core::contracts::Limits::bounded(),
                    &regen_core::NeverCancel,
                )
                .context("invalid example project lineage")?,
            )?;
            output.push_str(&format!("<section class=\"doc-audit\" aria-labelledby=\"{id}\"><h2 id=\"{id}\">{title}</h2><div class=\"doc-audit__lead\">{image}<div class=\"doc-project__copy\">{copy}{onward}</div></div>{fragment}</section>"));
        } else {
            write!(
                output,
                "<li class=\"doc-project\">{image}<div class=\"doc-project__copy\">{copy}</div></li>"
            )?;
        }
    }
    output.push_str(if lineage { "</div>" } else { "</ul>" });
    Ok(output)
}

fn project_note(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let kind = directive
        .attrs
        .get("kind")
        .context("project-note needs kind")?;
    ensure!(
        matches!(kind.as_str(), "measurement" | "judgment"),
        "unknown project note"
    );
    let body = render_blocks(&directive.children, context)?;
    Ok(format!("<aside class=\"project-{kind}\">{body}</aside>"))
}

fn render_heading(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let level = directive
        .attrs
        .get("level")
        .map(String::as_str)
        .unwrap_or("2");
    let level: u8 = level.parse().context("heading level must be an integer")?;
    ensure!(
        (1..=6).contains(&level),
        "heading level must be between 1 and 6"
    );
    context.section_level = level;
    // A heading is never annotated, as in ReGen's guides.
    let content = context.quiet(|context| render_inline_children(directive, context))?;
    let id = match directive.attrs.get("id") {
        Some(id) => {
            ensure!(valid_id(id), "invalid heading id {id:?}");
            ensure!(
                context.ids.insert(id.clone()),
                "duplicate structural id {id}"
            );
            id.clone()
        }
        None => context.heading_id(),
    };
    if matches!(level, 2 | 3) {
        context.toc_start(&id, level);
        for block in &directive.children {
            if let Block::Markdown(markdown) = block {
                let options = Options::ENABLE_TABLES
                    | Options::ENABLE_STRIKETHROUGH
                    | Options::ENABLE_TASKLISTS;
                let mut inline = InlineText::default();
                for mut event in TextMergeStream::new(Parser::new_ext(markdown, options)) {
                    inline.render(&mut event, Some(&mut context.toc_html))?;
                }
            }
        }
        context.toc_html.push_str("</a>");
    }
    Ok(format!(
        "<h{level} id=\"{}\">{content}</h{level}>",
        html_escape(&id)
    ))
}

fn render_paragraph_directive(
    directive: &Directive,
    context: &mut RenderContext<'_>,
) -> Result<String> {
    let class = match directive.name.as_str() {
        "lead" => "doc-lead",
        "slogan" => "doc-slogan",
        "note" => "doc-note",
        _ => unreachable!(),
    };
    let body = render_blocks(&directive.children, context)?;
    let paragraph = one_paragraph(&body)
        .context("paragraph directive must contain exactly one Markdown paragraph")?;
    if directive.name == "note" && parse_bool(directive.attrs.get("glossary"))? {
        let glossary = context
            .glossary
            .context("glossary=true requires a machine glossary")?;
        Ok(format!(
            "<p class=\"{class}\" data-glossary-sha256=\"{}\">{paragraph}</p>",
            html_escape(glossary.digest())
        ))
    } else {
        Ok(format!("<p class=\"{class}\">{paragraph}</p>"))
    }
}

fn render_actions(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    ensure!(
        directive
            .children
            .iter()
            .all(|block| matches!(block, Block::Markdown(_))),
        "actions accepts a Markdown list only"
    );
    // Actions are navigation, not prose: never annotated.
    let body = context.quiet(|context| render_blocks(&directive.children, context))?;
    let items = body
        .strip_prefix("<ul>")
        .and_then(|list| list.strip_suffix("</ul>"))
        .context("actions must contain a Markdown list")?;
    let mut html = format!("<div class=\"doc-actions\">{items}</div>");
    if parse_bool(directive.attrs.get("primary"))? {
        html = html.replacen("<a ", "<a class=\"button button--primary\" ", 1);
    }
    Ok(html
        .replace("<li>", "")
        .replace("</li>", "")
        .replace(">\n<", "><"))
}

/// Two to four pictogram points: `pictogram :: **Title** One or two sentences.`
/// The pictogram is a decorative Carbon mask the stylesheet resolves by name;
/// the title and text carry the meaning.
fn render_points(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    ensure!(
        directive
            .children
            .iter()
            .all(|block| matches!(block, Block::Markdown(_))),
        "points accepts Markdown lines only"
    );
    let mut rows = Vec::new();
    for block in &directive.children {
        let Block::Markdown(text) = block else {
            unreachable!()
        };
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let (pictogram, body) = line
                .split_once(" :: ")
                .context("point lines use `pictogram :: **Title** text`")?;
            let pictogram = pictogram.trim();
            ensure!(
                !pictogram.is_empty()
                    && pictogram.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'-')
                    && PICTOGRAM_MASKS.contains(&format!("[data-pictogram=\"{pictogram}\"]")),
                "unknown point pictogram {pictogram:?}"
            );
            let body = render_row(body.trim(), context)?;
            ensure!(
                body.starts_with("<strong>") && !body.ends_with("</strong>"),
                "a point starts with a **title** followed by its text"
            );
            rows.push(format!(
                "<li><span class=\"cx-pictogram-art\" data-art-paint=\"gradient\" data-pictogram=\"{pictogram}\" aria-hidden=\"true\"></span><p>{body}</p></li>"
            ));
        }
    }
    ensure!(
        (2..=4).contains(&rows.len()),
        "points requires two to four rows"
    );
    let class = if parse_bool(directive.attrs.get("compact"))? {
        "doc-points doc-points--compact"
    } else {
        "doc-points"
    };
    Ok(format!(
        "<ul class=\"{class}\" role=\"list\">{}</ul>",
        rows.join("\n")
    ))
}

fn render_list_class(
    directive: &Directive,
    context: &mut RenderContext<'_>,
    class: &str,
    tag: &str,
) -> Result<String> {
    let body = coerce_list_tag(
        render_blocks(&directive.children, context)?,
        tag,
        &directive.name,
    )?;
    let from = format!("<{tag}>");
    let mut output = body.replacen(&from, &format!("<{tag} class=\"{class}\">"), 1);
    output.truncate(output.len() - tag.len() - 3);
    output.push_str(&format!("</{tag}>"));
    output = decorate_list_items(output, class);
    if class == "engineering-chain" {
        output = output.replace(">\n<", "><");
    }
    Ok(output)
}

fn decorate_list_items(body: String, class: &str) -> String {
    if class != "doc-flow" && class != "doc-index" {
        return body;
    }
    let mut output = String::with_capacity(body.len() + 64);
    let mut cursor = 0usize;
    while let Some(offset) = body[cursor..].find("<li>") {
        let start = cursor + offset;
        output.push_str(&body[cursor..start + 4]);
        let content_start = start + 4;
        let Some(end_offset) = body[content_start..].find("</li>") else {
            return body;
        };
        let end = content_start + end_offset;
        let content = &body[content_start..end];
        if class == "doc-flow" {
            if let Some(strong_end) = content.find("</strong>") {
                let split = strong_end + "</strong>".len();
                output.push_str(&content[..split]);
                if split < content.len() {
                    output.push_str("<span>");
                    output.push_str(&content[split..]);
                    output.push_str("</span>");
                }
            } else {
                output.push_str(content);
            }
        } else if let Some(separator) = content.find(" :: ") {
            output.push_str(&content[..separator]);
            output.push_str("<p>");
            output.push_str(&content[separator + 4..]);
            output.push_str("</p>");
        } else {
            output.push_str(content);
        }
        output.push_str("</li>");
        cursor = end + "</li>".len();
    }
    output.push_str(&body[cursor..]);
    output
}

fn render_list(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let ordered = parse_bool(directive.attrs.get("ordered"))?;
    let compact = parse_bool(directive.attrs.get("compact"))?;
    let inline = parse_bool(directive.attrs.get("inline"))?;
    let tag = if ordered { "ol" } else { "ul" };
    let mut html = coerce_list_tag(render_blocks(&directive.children, context)?, tag, "list")?;
    if compact || inline {
        let opening = format!("<{tag}>");
        html = html.replacen(&format!("{opening}\n"), &opening, 1);
        let closing = format!("</{tag}>");
        if html.ends_with(&format!("\n{closing}")) {
            html.truncate(html.len() - closing.len() - 1);
            html.push_str(&closing);
        }
    }
    if inline {
        html = html.replace("</li>\n<li>", "</li><li>");
    }
    Ok(html)
}

fn coerce_list_tag(mut body: String, tag: &str, name: &str) -> Result<String> {
    let expected_open = format!("<{tag}>");
    let expected_close = format!("</{tag}>");
    if body.starts_with(&expected_open) && body.ends_with(&expected_close) {
        return Ok(body);
    }
    let other = if tag == "ol" { "ul" } else { "ol" };
    let other_open = format!("<{other}>");
    let other_close = format!("</{other}>");
    ensure!(
        body.starts_with(&other_open) && body.ends_with(&other_close),
        "{name} must contain a Markdown list"
    );
    body = body.replacen(&other_open, &expected_open, 1);
    body.truncate(body.len() - other_close.len());
    body.push_str(&expected_close);
    Ok(body)
}

fn render_table(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let body = render_blocks(&directive.children, context)?;
    ensure!(
        body.contains("<table>"),
        "table directive must contain a Markdown pipe table"
    );
    let table = body;
    let caption = directive
        .attrs
        .get("caption")
        .map(|value| format!("<caption>{}</caption>", html_escape(value)))
        .unwrap_or_default();
    let table = if caption.is_empty() {
        table
    } else {
        table.replacen("<table>", &format!("<table>{caption}"), 1)
    };
    Ok(table)
}

fn render_details(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let summary = directive
        .attrs
        .get("summary")
        .context("details requires summary=\"...\"")?;
    ensure!(
        !summary.trim().is_empty(),
        "details summary cannot be empty"
    );
    let body = render_blocks(&directive.children, context)?;
    Ok(format!(
        "<details><summary>{}</summary>{body}</details>",
        html_escape(summary)
    ))
}

fn render_journey(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let title = directive
        .attrs
        .get("title")
        .context("journey requires title=\"...\"")?;
    ensure!(!title.trim().is_empty(), "journey title cannot be empty");
    ensure!(
        (2..=8).contains(&directive.children.len()),
        "journey requires two to eight steps"
    );
    context.diagram_counter += 1;
    let scope = format!("doc-journey-{}", context.diagram_counter);
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut panels = String::new();
    let outer_level = std::mem::replace(&mut context.section_level, 4);
    for (index, child) in directive.children.iter().enumerate() {
        let Block::Directive(step) = child else {
            bail!("journey accepts details steps only");
        };
        ensure!(step.name == "details", "journey accepts details steps only");
        let label = step
            .attrs
            .get("summary")
            .context("journey step requires summary")?;
        ensure!(
            !label.trim().is_empty(),
            "journey step summary cannot be empty"
        );
        let id = format!("step-{}", index + 1);
        let label_compact: String = label.chars().take(80).collect();
        let kind = if index == 0 {
            "start"
        } else if index + 1 == directive.children.len() {
            "end"
        } else {
            "step"
        };
        nodes.push(json!({"id":id,"label":label_compact,"description":"Inspect this step's complete authored detail and exact commands in the adjacent panel.","data":{"kind":kind}}));
        if index > 0 {
            edges.push(json!({"id":format!("next-{index}"),"from":format!("step-{index}"),"to":id,"label":"then"}));
        }
        panels.push_str(&format!(
            "<section data-journey-step=\"{id}\" id=\"{scope}-{id}\"><h4>{}</h4>{}</section>",
            html_escape(label),
            render_blocks(&step.children, context)?
        ));
    }
    context.section_level = outer_level;
    let title_compact: String = title.chars().take(60).collect();
    let book = json!({"format":"regen.diagram/1","id":scope,"title":title_compact,
        "interactive":true,
        "description":"Authored process explanation; navigation does not execute commands or record review.",
        "root":"process","views":[{"id":"process","title":title_compact,"description":"Select a step for its complete source-linked detail.",
            "size":"fit","layout":{"kind":"flowchart","direction":"right"},"nodes":nodes,"edges":edges}]});
    let diagram = String::from_utf8(render_diagram(
        &serde_json::to_vec(&book)?,
        &scope,
        3,
        context.diagram_palette.as_ref(),
    )?)?;
    Ok(format!(
        "<section class=\"doc-journey\" data-doc-journey><h3>{}</h3><p>Select a process step to inspect its detail. Commands are an optional transcript; browser navigation runs nothing.</p>{diagram}<div class=\"doc-journey-detail\" data-journey-panels>{panels}</div><button type=\"button\" data-journey-transcript hidden>Show complete transcript</button></section>",
        html_escape(title)
    ))
}

fn render_definitions(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    ensure!(
        directive
            .children
            .iter()
            .all(|block| matches!(block, Block::Markdown(_))),
        "definitions accepts Markdown lines only"
    );
    let mut rows = Vec::new();
    for block in &directive.children {
        let Block::Markdown(text) = block else {
            unreachable!()
        };
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let (term, definition) = line
                .split_once("::")
                .or_else(|| line.split_once(" — "))
                .context("definition lines use `term :: definition`")?;
            ensure!(
                !term.trim().is_empty() && !definition.trim().is_empty(),
                "definition term and body are required"
            );
            // The row's term is what it defines, never a mark; its definition is prose.
            let term = context.quiet(|context| render_row(term.trim(), context))?;
            let definition = render_row(definition.trim(), context)?;
            rows.push(format!("<dt>{term}</dt><dd>{definition}</dd>"));
        }
    }
    ensure!(!rows.is_empty(), "definitions requires at least one row");
    Ok(format!("<dl>{}</dl>", rows.join("\n")))
}

fn render_domains(directive: &Directive, context: &mut RenderContext<'_>) -> Result<String> {
    let mut domains = Vec::new();
    for block in &directive.children {
        match block {
            Block::Directive(item) if item.name == "domain" => domains.push(item),
            Block::Markdown(markdown) => ensure!(
                markdown.trim().is_empty(),
                "domains contains unsupported Markdown"
            ),
            Block::Directive(_) => bail!("domains contains unsupported directive"),
        }
    }
    ensure!(
        !domains.is_empty(),
        "domains requires one or more nested domain directives"
    );
    let mut marked_default = None;
    for domain in &domains {
        if parse_bool(domain.attrs.get("default"))? {
            ensure!(marked_default.is_none(), "domains has multiple defaults");
            marked_default = Some(
                domain
                    .attrs
                    .get("id")
                    .context("default domain requires id")?,
            );
        }
    }
    let requested_default = directive.attrs.get("default");
    ensure!(
        requested_default.is_none()
            || marked_default.is_none()
            || requested_default == marked_default,
        "domains has conflicting defaults"
    );
    let default_id = requested_default
        .or(marked_default)
        .or_else(|| domains.first().and_then(|domain| domain.attrs.get("id")))
        .context("domains needs a default id or a first domain id")?;
    ensure!(
        domains
            .iter()
            .any(|domain| domain.attrs.get("id") == Some(default_id)),
        "domains default does not name a domain"
    );
    let mut controls = Vec::with_capacity(domains.len());
    let mut panels = Vec::with_capacity(domains.len());
    for domain in &domains {
        let id = domain
            .attrs
            .get("id")
            .context("domain requires id")?
            .clone();
        let panel = domain
            .attrs
            .get("panel")
            .cloned()
            .unwrap_or_else(|| format!("{id}-plan"));
        let title_id = domain
            .attrs
            .get("title")
            .cloned()
            .unwrap_or_else(|| format!("{id}-title"));
        let label = domain.attrs.get("label").context("domain requires label")?;
        ensure!(
            valid_id(&id) && valid_id(&panel) && valid_id(&title_id),
            "domain ids must be portable HTML ids"
        );
        ensure!(
            context.ids.insert(id.clone()) && context.ids.insert(panel.clone()),
            "duplicate domain structural id"
        );
        ensure!(
            !context.ids.contains(&title_id),
            "duplicate domain title id {title_id}"
        );
        let checked = if id.as_str() == default_id.as_str() {
            " checked"
        } else {
            ""
        };
        controls.push(format!("<span class=\"domain-option\"><input type=\"radio\" name=\"domain\" id=\"{}\"{} aria-controls=\"{}\"><label for=\"{}\">{}</label></span>", html_escape(&id), checked, html_escape(&panel), html_escape(&id), html_escape(label)));
        let body = render_blocks(&domain.children, context)?;
        ensure!(
            context.ids.contains(&title_id),
            "domain title must name an explicit heading in its body"
        );
        panels.push(format!(
            "<section class=\"domain-panel\" id=\"{}\" aria-labelledby=\"{}\">\n{}\n</section>",
            html_escape(&panel),
            html_escape(&title_id),
            body
        ));
    }
    let legend = directive
        .attrs
        .get("legend")
        .cloned()
        .unwrap_or_else(|| "Inspect a worked plan".to_owned());
    Ok(format!(
        "<div class=\"domain-compare\">\n<fieldset class=\"domain-picker\"><legend>{}</legend>\n{}\n</fieldset>\n{}</div>",
        html_escape(&legend),
        controls.join("\n"),
        panels.join("\n")
    ))
}

/// The glossary page: ReGen's rendering of the machine glossary, entries
/// grouped by their first domain, each `<div id="ID" data-regen-term-entry="ID">`
/// with its forms, level, domains, source and related entries, so that every
/// link and explicit reference to `glossary/#ID` has its target and the term
/// component can offer each entry's own choice. A topic list and an index of
/// terms and abbreviations precede it.
fn render_glossary<'a>(directive: &Directive, context: &mut RenderContext<'a>) -> Result<String> {
    ensure!(
        directive.children.is_empty(),
        "glossary is a leaf directive"
    );
    let glossary: &'a Glossary = context
        .glossary
        .context("glossary directive requires a machine glossary")?;
    ensure!(
        context
            .terms
            .as_ref()
            .and_then(|terms| terms.glossary.as_deref())
            == Some(""),
        "the glossary directive belongs on the manual's glossary page: name its route as glossary_page in identity.toml"
    );
    let terms = glossary.terms();
    // Entry bodies first, with this manual's Markdown and its own forms unmarked.
    let mut bodies = BTreeMap::new();
    for entry in terms.entries() {
        if let Some(markdown) = &entry.body {
            let html = render_entry_body(markdown, &entry.id, context)
                .with_context(|| format!("glossary entry {} body", entry.id))?;
            bodies.insert(entry.id.as_str(), html);
        }
    }
    let (offline_root, route_prefix) = (context.offline_root, context.route_prefix);
    let mut body = |entry: &regen_render::terms::Entry, _: &str| -> regen_core::Result<String> {
        Ok(bodies.get(entry.id.as_str()).cloned().unwrap_or_default())
    };
    let mut source = |_: &regen_render::terms::Entry,
                      source: &regen_render::terms::Source|
     -> regen_core::Result<String> {
        Ok(manual_href(&source.href, offline_root, route_prefix))
    };
    let page = &context.terms.as_ref().context("glossary page terms")?.page;
    let rendered = terms
        .render_page(
            page,
            regen_render::terms::PageParts {
                body: &mut body,
                source: &mut source,
            },
        )
        .context("cannot render the glossary page")?;
    for anchor in &rendered.anchors {
        ensure!(
            !context.reserved_ids.contains(anchor.as_str()) && context.ids.insert(anchor.clone()),
            "duplicate glossary structural id {anchor}"
        );
    }
    let mut topics = String::new();
    for heading in &rendered.headings {
        context.toc_start(&heading.id, 2);
        context
            .toc_html
            .push_str(&protect_nonbreakable_html_text(&heading.title));
        context.toc_html.push_str("</a>");
        topics.push_str(&format!(
            "<li><a href=\"#{}\">{}</a></li>",
            html_escape(&heading.id),
            html_escape(&heading.title)
        ));
    }
    if let Some(page) = context.terms.as_mut() {
        page.record.add(&rendered.record);
    }
    // Every term and abbreviation, alphabetically, each leading to its entry.
    let mut index: Vec<(String, String, String)> = Vec::new();
    for entry in terms.entries() {
        index.push((
            entry.display().to_lowercase(),
            entry.id.clone(),
            html_escape(&entry.display()),
        ));
        for abbreviation in &entry.forms.abbreviations {
            index.push((
                abbreviation.to_lowercase(),
                entry.id.clone(),
                format!(
                    "{}: {}",
                    html_escape(abbreviation),
                    html_escape(&entry.term)
                ),
            ));
        }
    }
    index.sort();
    let index: String = index
        .iter()
        .map(|(_, id, label)| format!("<li><a href=\"#{}\">{label}</a></li>", html_escape(id)))
        .collect();
    let topics = if topics.is_empty() {
        String::new()
    } else {
        format!("<nav aria-label=\"Glossary topics\"><ul>{topics}</ul></nav>\n")
    };
    Ok(format!(
        "{topics}<details class=\"doc-glossary-index\"><summary>Find an individual term</summary><ul>{index}</ul></details>\n{}",
        rendered.html
    ))
}

/// An entry's Markdown body on the glossary page: this manual's Markdown,
/// annotated with the entry's own forms unmarked. A body holds no heading and
/// no component: the entry is its heading.
fn render_entry_body<'a>(
    markdown: &str,
    own: &'a str,
    context: &mut RenderContext<'a>,
) -> Result<String> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Heading { .. }) => {
                bail!("a glossary entry body holds no heading; the entry is its heading")
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language)))
                if language.starts_with("regen-") =>
            {
                bail!("a glossary entry body holds no component fence")
            }
            _ => (),
        }
    }
    let previous = context
        .terms
        .as_mut()
        .and_then(|terms| terms.own.replace(own));
    let html = render_markdown(
        markdown,
        context.offline_root,
        context.route_prefix,
        Some(context),
    );
    if let Some(terms) = context.terms.as_mut() {
        terms.own = previous;
    }
    html
}

/// A link written as an absolute URL of this site, as the manual writes its
/// own links: a page of this mount becomes its route, or offline its local
/// file; any other link stays as given.
fn manual_href(href: &str, offline_root: Option<&str>, route_prefix: &str) -> String {
    match offline_root {
        Some(root) => offline_href(href, root, route_prefix).unwrap_or_else(|| href.to_owned()),
        None => href
            .strip_prefix("https://critx.ai")
            .filter(|path| {
                path.strip_prefix(route_prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .unwrap_or(href)
            .to_owned(),
    }
}

fn render_inline_children(
    directive: &Directive,
    context: &mut RenderContext<'_>,
) -> Result<String> {
    let body = render_blocks(&directive.children, context)?;
    one_paragraph(&body).or_else(|_| {
        ensure!(!body.contains('<'), "heading body must be inline Markdown");
        Ok(body)
    })
}

/// One line of inline Markdown in a directive row (a point, a definition),
/// rendered and annotated as prose of this page.
fn render_row(markdown: &str, context: &mut RenderContext<'_>) -> Result<String> {
    let html = render_markdown(
        markdown,
        context.offline_root,
        context.route_prefix,
        Some(context),
    )?;
    one_paragraph(&html).or_else(|_| Ok(html))
}

fn one_paragraph(html: &str) -> Result<String> {
    ensure!(
        html.starts_with("<p>") && html.ends_with("</p>"),
        "expected exactly one paragraph"
    );
    Ok(html[3..html.len() - 4].to_owned())
}

fn parse_bool(value: Option<&String>) -> Result<bool> {
    match value {
        None => Ok(false),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => bail!("expected true or false, got {value:?}"),
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn valid_data_key(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn portable_template(value: &str) -> bool {
    !value.is_empty()
        && value.ends_with(".html")
        && !value.starts_with('/')
        && !value.contains("..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/'))
}

pub(crate) fn html_escape(value: &str) -> String {
    escape_html(value, false)
}

fn html_escape_literal(value: &str) -> String {
    escape_html(value, true)
}

fn escape_html(value: &str, preserve_whitespace: bool) -> String {
    let mut output = String::with_capacity(value.len());
    escape_html_into(&mut output, value, preserve_whitespace);
    output
}

fn escape_html_into(output: &mut String, value: &str, preserve_whitespace: bool) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#x27;"),
            ' ' if preserve_whitespace => output.push_str("&#32;"),
            '\t' if preserve_whitespace => output.push_str("&#9;"),
            '\n' if preserve_whitespace => output.push_str("&#10;"),
            '\r' if preserve_whitespace => output.push_str("&#13;"),
            '\u{000c}' if preserve_whitespace => output.push_str("&#12;"),
            _ => output.push(character),
        }
    }
}

/// Convenience helper used by the dedicated binary and parity tools.
pub fn parser_from_glossary_bytes(bytes: &[u8]) -> Result<WorkflowMarkdownParser> {
    Ok(WorkflowMarkdownParser::new(Glossary::from_json_bytes(
        bytes,
    )?))
}

/// Construct a parser from exact glossary, catalog and selected source bytes.
pub fn parser_from_glossary_and_artifacts_bytes(
    glossary_bytes: &[u8],
    catalog_bytes: &[u8],
    resources: Vec<PreloadedArtifact>,
) -> Result<WorkflowMarkdownParser> {
    let glossary = Glossary::from_json_bytes(glossary_bytes)?;
    let artifacts = ArtifactCatalog::from_preloaded(catalog_bytes, resources)?;
    Ok(WorkflowMarkdownParser::new(glossary).with_artifact_catalog(artifacts))
}

/// Return the parser's fixed authoring vocabulary for documentation tooling.
pub fn directive_names() -> &'static [&'static str] {
    &[
        "heading",
        "lead",
        "slogan",
        "note",
        "actions",
        "guide-map",
        "points",
        "flow",
        "index",
        "chain",
        "list",
        "table",
        "details",
        "journey",
        "native-showcase",
        "native-projects",
        "project-chain",
        "project-note",
        "definitions",
        "domains",
        "domain",
        "glossary",
        "artifacts",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(body: &str) -> String {
        format!("+++\ntitle = \"Example\"\ndescription = \"A bounded example.\"\n+++\n{body}")
    }

    fn parse(parser: &WorkflowMarkdownParser, text: &str) -> Result<DocumentationPage> {
        parser.parse("example.md", "example", text)
    }

    #[test]
    fn offline_file_downloads_are_not_rewritten_as_page_routes() {
        assert_eq!(
            offline_href(
                "/workflow/demo/atlas/capture-manifest.json",
                "../",
                "/workflow"
            ),
            Some("../demo/atlas/capture-manifest.json".into())
        );
        assert_eq!(
            offline_href(
                "/workflow/demo/atlas/original/source.html.bin",
                "../",
                "/workflow"
            ),
            Some("../demo/atlas/original/source.html.bin".into())
        );
        assert_eq!(
            offline_href("/workflow/releases/0.1.0/", "../", "/workflow"),
            Some("../releases/0.1.0/index.html".into())
        );
    }

    #[test]
    fn offline_images_map_only_portable_assets_of_the_current_mount() -> Result<()> {
        for mount in ["/workflow", "/cert"] {
            for origin in ["", "https://critx.ai"] {
                let render = |asset: &str| {
                    render_markdown(
                        &format!("Before ![gauge]({origin}{mount}/assets/{asset}) after"),
                        Some("../../"),
                        mount,
                        None,
                    )
                };
                for asset in [
                    "ranks/v1.svg",
                    "ranks/v1.svg?size=2#dial",
                    "ranks/v1.svg#dial",
                ] {
                    let html = render(asset)?;
                    assert!(html.contains(&format!("src=\"../../{asset}\"")), "{html}");
                }
                for asset in [
                    "",
                    "?size=2",
                    "#dial",
                    "../x.svg",
                    "ranks/",
                    "ranks//v1.svg",
                    "ranks/%2e.svg",
                ] {
                    let error = render(asset)
                        .err()
                        .context("accepted an invalid image path")?;
                    assert!(
                        error.to_string().contains("invalid offline image"),
                        "{error}"
                    );
                }
            }
        }
        let html = render_markdown(
            "![](/cert/assets/ranks/v1.svg) ![](https://critx.ai.example/workflow/assets/a.svg)",
            Some("../"),
            "/workflow",
            None,
        )?;
        assert!(html.contains("src=\"https://critx.ai/cert/assets/ranks/v1.svg\""));
        assert!(html.contains("src=\"https://critx.ai.example/workflow/assets/a.svg\""));
        Ok(())
    }

    #[test]
    fn exploration_technical_departures_follow_the_owning_offline_mapping() -> Result<()> {
        let fixture = serde_json::json!({
            "format":"regen.exploration/1","id":"departure","title":"Synthetic",
            "summary":"Read only","boundary":"No authority",
            "moments":[{"id":"first","title":"First","brief":"Read","detail":"Inspect","clue":"Bounded",
                "technical":{"label":"Reference","href":"/workflow/reference/"}}],
            "exercises":[],"comparisons":[]
        });
        let original = fixture.to_string();
        let rendered = render_exploration(
            original.as_bytes(),
            "offline",
            Some("../../../"),
            "/workflow",
            3,
            &regen_core::contracts::Limits::bounded(),
        )?;
        assert!(std::str::from_utf8(&rendered)?.contains("href=\"../../../reference/index.html\""));
        let duplicate = format!("{{\"id\":\"duplicate\",{}", &original[1..]);
        assert!(
            render_exploration(
                duplicate.as_bytes(),
                "offline",
                Some("../../../"),
                "/workflow",
                3,
                &regen_core::contracts::Limits::bounded()
            )
            .is_err()
        );
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let page = parser.parse("demo.md","demo/scenarios/example",
            &format!("+++\ntitle='Synthetic'\ndescription='Read only'\nslug='demo/scenarios/example'\n+++\n```regen-exploration\n{original}\n```\n"))?;
        assert!(
            page.data["body_html"]
                .as_str()
                .context("exploration body")?
                .contains("href=\"../../../reference/index.html\"")
        );
        let home = format!(
            "+++\ntitle='Synthetic home'\ndescription='Read only'\nslug=''\n+++\n```regen-exploration\n{original}\n```\n"
        );
        let sources=vec![
            crate::site::SourceFile{path:"templates/page.html".into(),
                bytes:b"<!doctype html><html><body>{{ page.data.body_html | safe }}</body></html>".to_vec()},
            crate::site::SourceFile{path:"content/en/site.yaml".into(),bytes:b"suite: Synthetic".to_vec()},
            crate::site::SourceFile{path:"content/en/pages/index.md".into(),bytes:home.as_bytes().to_vec()},
            crate::site::SourceFile{path:"content/en/pages/reference.md".into(),
                bytes:b"+++\ntitle='Reference'\ndescription='Reference'\nslug='reference'\n+++\nA local reference.\n".to_vec()},
        ];
        let rendered=crate::site::render(&parser,
            b"[site]\ntitle='Synthetic'\nbase_url='https://critx.ai/workflow'\ndefault_language='en'\n[[languages]]\ncode='en'\nname='English'\n",
            sources,Vec::new(),None,true)?;
        assert_eq!(rendered.pages, 2);
        let home_product = rendered
            .products
            .iter()
            .find(|product| product.destination == "index.html")
            .context("native exploration homepage")?;
        assert!(
            std::str::from_utf8(&home_product.bytes)?.contains("href=\"./reference/index.html\"")
        );
        let original_product = rendered
            .products
            .iter()
            .find(|product| product.destination == "sources/content/en/pages/index.md")
            .context("exact original exploration Markdown")?;
        assert_eq!(original_product.bytes, home.as_bytes());
        Ok(())
    }

    fn diagram_fixture() -> String {
        serde_json::json!({
            "format":"regen.diagram/1", "id":"example", "title":"Example",
            "interactive":true,
            "description":"Supplied description, not observed execution", "root":"overview",
            "views":[{
                "id":"overview", "title":"Read a source", "description":"Read-only example",
                "size":"fit",
                "layout":{"kind":"flowchart"},
                "nodes":[
                    {"id":"start","label":"Start","data":{"kind":"start"}},
                    {"id":"read","label":"Read <source>","description":"<script>not executable</script>","data":{"kind":"step"}},
                    {"id":"end","label":"End","data":{"kind":"end"}}
                ],
                "edges":[{"id":"first","from":"start","to":"read"},{"id":"last","from":"read","to":"end"}]
            }]
        }).to_string()
    }

    #[test]
    fn static_mode_refuses_assurance_cases() -> Result<()> {
        let book = serde_json::from_slice(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/examples/projects/corpus/isolette/argument.json"
        )))?;
        check_required_navigation(book)
    }

    #[test]
    fn static_mode_refuses_multi_view_books() -> Result<()> {
        check_required_navigation(json!({
            "format":"regen.diagram/1", "id":"layers", "title":"Layers",
            "description":"Inspect the component.", "root":"overview",
            "views":[
                {"id":"overview", "title":"Overview", "description":"Select the reader.",
                 "layout":{"kind":"architecture"},
                 "nodes":[{"id":"reader","label":"Reader","child":"detail"}]},
                {"id":"detail", "title":"Detail", "description":"Inspect the parser.",
                 "layout":{"kind":"architecture"},
                 "nodes":[{"id":"parser","label":"Parser"}]}
            ]
        }))
    }

    fn check_required_navigation(mut book: Value) -> Result<()> {
        let render = |book: &Value| render_diagram(&serde_json::to_vec(book)?, "check", 1, None);
        let html = String::from_utf8(render(&book)?)?;
        assert!(html.contains("data-rgd-initial") && html.contains("data-rgd-view"));
        book.as_object_mut()
            .context("diagram book")?
            .insert("interactive".into(), json!(false));
        let error = render(&book).err().context("lost diagram navigation")?;
        assert!(error.to_string().contains("require navigation"), "{error}");
        Ok(())
    }

    #[test]
    fn explicitly_static_diagram_can_describe_its_nodes() -> Result<()> {
        let mut book: Value = serde_json::from_str(&diagram_fixture())?;
        book.as_object_mut()
            .context("diagram book")?
            .insert("interactive".into(), json!(false));
        let html = String::from_utf8(render_diagram(
            &serde_json::to_vec(&book)?,
            "check",
            1,
            None,
        )?)?;
        assert!(html.contains("<figure class=\"rgd-static\">") && html.contains("<svg"));
        assert!(!html.contains("<button") && !html.contains("data-rgd-initial"));
        Ok(())
    }

    #[test]
    fn static_diagrams_preserve_notes_and_keep_detail_views_interactive() -> Result<()> {
        let mut book: Value = serde_json::from_str(&diagram_fixture())?;
        let fields = book.as_object_mut().context("diagram book")?;
        fields.remove("interactive");
        fields.insert("title".into(), json!("Read <source>"));
        let view = book.pointer_mut("/views/0").context("diagram view")?;
        view.pointer_mut("/nodes/1")
            .and_then(Value::as_object_mut)
            .context("diagram node")?
            .insert("description".into(), json!(""));
        view.as_object_mut()
            .context("diagram view")?
            .insert("notes".into(), json!(["Keep <originals> & compare."]));
        let fence = format!("```regen-diagram\n{book}\n```\n");
        let parser = WorkflowMarkdownParser::without_glossary();
        let page = parse(&parser, &source(&fence.repeat(2)))?;
        let body = body(&page)?;
        assert_eq!(body.matches("<figure class=\"rgd-static\">").count(), 2);
        assert!(body.contains("<svg") && body.contains("doc-component-2"));
        assert!(body.contains("<figcaption><strong>Read &lt;source&gt;</strong>"));
        assert!(body.contains("Keep &lt;originals&gt; &amp; compare."));
        assert!(!body.contains("data-rgd-initial") && !body.contains("<button"));

        book.pointer_mut("/views/0/edges/0")
            .and_then(Value::as_object_mut)
            .context("diagram edge")?
            .insert("notes".into(), json!(["Inspect this route."]));
        let body = String::from_utf8(render_diagram(
            &serde_json::to_vec(&book)?,
            "check",
            1,
            None,
        )?)?;
        assert!(!body.contains("rgd-static"));
        assert!(body.contains("Inspect this route."));
        Ok(())
    }

    #[test]
    fn repeated_diagram_fences_keep_unique_semantic_fragments_without_inline_runtime() -> Result<()>
    {
        use regen_render::html::{self, DomNode, NodeValue};
        fn visit(node: &DomNode, ids: &mut BTreeSet<String>, svgs: &mut usize) {
            if let NodeValue::Element {
                local, attributes, ..
            } = &node.value
            {
                assert_ne!(
                    local, "script",
                    "diagram text must not introduce executable content"
                );
                if local == "svg" {
                    *svgs += 1;
                }
                for (_, name, value) in attributes {
                    if name == "id" {
                        assert!(
                            ids.insert(value.clone()),
                            "duplicate diagram/page id {value}"
                        );
                    }
                }
            }
            for child in &node.children {
                visit(child, ids, svgs);
            }
        }
        let fence = format!("```regen-diagram\n{}\n```\n", diagram_fixture());
        let text = source(&format!(
            "{fence}\n:::details summary=\"Another reading\"\n{fence}:::\n"
        ));
        let parser = WorkflowMarkdownParser::without_glossary();
        let page = parse(&parser, &text)?;
        let body = body(&page)?;
        let document = html::parse(
            body.as_bytes(),
            "diagram-page",
            &html::ParsePolicy::document_recovery(),
            &regen_core::contracts::Limits::bounded(),
            &regen_core::NeverCancel,
        )?;
        let mut ids = BTreeSet::new();
        let mut svgs = 0;
        visit(document.tree(), &mut ids, &mut svgs);
        assert_eq!(svgs, 2);
        assert_eq!(
            page.data["body_html"],
            parse(&parser, &text)?.data["body_html"]
        );
        assert!(
            parse(
                &parser,
                &source(&format!("{fence}\n<script>alert(1)</script>\n"))
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn diagram_views_follow_the_enclosing_section_not_a_closed_disclosure() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let fence = format!("```regen-diagram\n{}\n```\n", diagram_fixture());
        let page = parse(
            &parser,
            &source(&format!(
                "{fence}\n## Source\n\n:::details summary=\"Inside\"\n:::heading level=3 id=example\nRecord\n:::\n{fence}:::\n\
             :::journey title=\"Inspect\"\n:::details summary=\"Select\"\n{fence}:::\n\
             :::details summary=\"Compare\"\n{fence}:::\n:::\n{fence}"
            )),
        )?;
        let body = page
            .data
            .get("body_html")
            .and_then(Value::as_str)
            .context("diagram HTML")?;
        let levels = body
            .split("Read a source</h")
            .skip(1)
            .filter_map(|tail| tail.chars().next());
        assert!(levels.eq(['2', '4', '5', '5', '3']));
        Ok(())
    }

    #[test]
    fn diagram_admission_is_explicit_and_invalid_data_does_not_become_code() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        for json in [
            "{}",
            "{\"format\":\"regen.diagram/1\",\"import\":\"local.json\"}",
        ] {
            assert!(
                parse(
                    &parser,
                    &source(&format!("```regen-diagram\n{json}\n```\n"))
                )
                .is_err()
            );
        }
        let excessive = format!("```regen-diagram\n{}\n```\n", " ".repeat(1_048_577));
        assert!(parse(&parser, &source(&excessive)).is_err());
        for language in ["json", "mermaid", "regen-diagram extra"] {
            let page = parse(&parser, &source(&format!("```{language}\n{{}}\n```\n")))?;
            let body = page.data["body_html"]
                .as_str()
                .context("literal fence HTML")?;
            assert!(body.contains("<code"));
            assert!(!body.contains("<svg"));
        }
        Ok(())
    }

    #[test]
    fn fences_in_known_languages_are_highlighted() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let page = parse(
            &parser,
            &source("```sh\nregen check --json # c\n```\n\n```cobol\nDISPLAY 1 < 2\n```\n"),
        )?;
        let body = page.data["body_html"].as_str().context("fence HTML")?;
        assert!(body.contains("<pre tabindex=\"0\"><code class=\"language-sh\" data-syntax=\"sh\"><span class=\"tk-fn\">regen</span> check <span class=\"tk-flag\">--json</span> <span class=\"tk-comment\"># c</span></code></pre>"), "{body}");
        assert!(
            body.contains(
                "<pre tabindex=\"0\"><code class=\"language-cobol\">DISPLAY 1 &lt; 2</code></pre>"
            ),
            "{body}"
        );
        Ok(())
    }

    #[test]
    fn ordinary_and_captioned_tables_keep_one_keyboard_scroll_region() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let table = "| Source | Evidence |\n| --- | --- |\n| Exact bytes | Observed result |\n";
        for body in [
            table.to_owned(),
            format!(":::table caption=\"Selected material\"\n{table}:::\n"),
        ] {
            let page = parse(&parser, &source(&body))?;
            let html = page.data["body_html"].as_str().context("table HTML")?;
            assert_eq!(html.matches("class=\"table-scroll\"").count(), 1);
            assert!(html.contains("tabindex=\"0\" role=\"region\""));
            assert!(html.contains("<td>Exact bytes</td>"));
            assert!(html.ends_with("</div>"));
        }
        Ok(())
    }

    #[test]
    fn journeys_preserve_step_order_and_reject_ambiguous_structure() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let body = ":::journey title=\"Inspect <source>\"\n:::details summary=\"Select\"\nKeep original bytes.\n:::\n:::details summary=\"Review\"\n[Inspect](https://example.test/source)\n:::\n:::\n";
        let page = parse(&parser, &source(body))?;
        let html = page.data["body_html"].as_str().context("journey HTML")?;
        assert!(html.contains("Inspect &lt;source&gt;"));
        assert!(
            html.find("Keep original bytes.").unwrap()
                < html.find("https://example.test/source").unwrap()
        );
        assert!(html.contains("data-rgd"));
        assert!(html.contains("data-journey-step=\"step-1\""));
        assert!(!html.contains("<ol><li><details>"));
        assert!(parse(&parser, &source(&body.replace("title=", "titel="))).is_err());
        assert!(parse(&parser, &source(":::journey title=\"Empty\"\n:::\n")).is_err());
        assert!(parse(&parser, &source(":::journey title=\"Mixed\"\nText\n:::details summary=\"Step\"\nBody\n:::\n:::\n")).is_err());
        let excess = format!(
            ":::journey title=\"Too long\"\n{}:::\n",
            ":::details summary=\"Step\"\nBody\n:::\n".repeat(9)
        );
        assert!(parse(&parser, &source(&excess)).is_err());
        Ok(())
    }

    #[test]
    fn assurance_tags_resolve_before_duplicate_detection() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let page = |tags: &str| {
            let text = source("Body").replace("title =", &format!("assurance = {tags}\ntitle ="));
            parse(&parser, &text)
        };
        let parsed = page(r#"["G29","assurance:Recipes"]"#)?;
        let links = parsed
            .data
            .get("docs_assurance_links")
            .context("assurance links")?;
        assert_eq!(
            links.pointer("/0/id").context("link id")?,
            "critx-workflow:G29"
        );
        assert_eq!(
            links.pointer("/1/href").context("link href")?,
            "https://critx.ai/assurance/#argument-map-node-assurance:Recipes"
        );
        for tags in [
            r#"["G29","critx-workflow:G29"]"#,
            r#"[":G29"]"#,
            r#"["G1#"]"#,
            "[]",
        ] {
            assert!(page(tags).is_err());
        }
        Ok(())
    }

    #[test]
    fn project_readings_cannot_supply_a_rendered_trace() -> Result<()> {
        let page = "+++\ntitle = \"Evidence\"\ndescription = \"Scope\"\nflagship = \"lab\"\n+++\n";
        let parser = |trace| {
            WorkflowMarkdownParser::without_glossary()
                .with_projects(json!([{"id":"lab","reading":{"trace":trace}}]))
        };
        assert!(parse(&parser(json!({"figure":"<em>unexamined</em>"})), page).is_err());
        let book: Value = serde_json::from_str(&diagram_fixture())?;
        let native = parser(json!({"book":book,"figure":"<em>unexamined</em>"}));
        let result = parse(&native, page)?;
        let figure = result
            .data
            .get("docs_trace_html")
            .and_then(Value::as_str)
            .context("missing trace")?;
        assert!(figure.contains("Read a source") && !figure.contains("unexamined"));
        assert!(parse(&native, &page.replace("flagship =", "docs_trace_html =")).is_err());
        Ok(())
    }

    #[test]
    fn project_groups_keep_the_unspecified_mount_with_its_own_examples() -> Result<()> {
        let project = |id: &str, reading: Value| {
            serde_json::json!({
                "id": id, "title": id, "href": format!("/workflow/examples/{id}/"),
                "image": {"alt": id}, "situation": "Compare", "facts": [], "links": [],
                "reading": reading, "kicker": "Example"
            })
        };
        let parser = WorkflowMarkdownParser::without_glossary().with_projects(Value::Array(vec![
            project("flight", serde_json::json!({"acts": [{}]})),
            project("delivery", Value::Null),
        ]));
        for (filter, flight, delivery) in [
            ("engineering=true", true, false),
            ("integrations=true", false, true),
            ("", true, true),
        ] {
            let page = parse(
                &parser,
                &source(&format!(":::native-projects {filter}\n:::\n")),
            )?;
            let html = page
                .data
                .get("body_html")
                .and_then(Value::as_str)
                .context("project list")?;
            assert!(!html.contains("data-language="));
            assert_eq!(html.contains("href=\"/workflow/examples/flight/\""), flight);
            assert_eq!(
                html.contains("href=\"/workflow/examples/delivery/\""),
                delivery
            );
        }
        for invalid in ["engineering=true integrations=true", "only=missing"] {
            assert!(
                parse(
                    &parser,
                    &source(&format!(":::native-projects {invalid}\n:::\n"))
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn static_examples_require_downstream_owner_and_keep_exact_download_links() -> Result<()> {
        let text = source(":::native-showcase\n:::\n");
        let identity = DocumentationIdentity {
            route_prefix: "/cert".into(),
            ..Default::default()
        };
        let parser = WorkflowMarkdownParser::without_glossary().with_identity(identity);
        let error =
            parse(&parser, &text).expect_err("CERT cannot synthesize another owner's result");
        assert!(format!("{error:#}").contains("--showcase"));
        let case = crate::showcase::workflow()?;
        let parser = parser
            .with_showcase(serde_json::to_vec(&case.showcase)?)
            .for_offline();
        let page = parse(&parser, &text)?;
        let html = page.data["body_html"]
            .as_str()
            .context("static example HTML")?;
        assert!(html.contains("Download exact artifact"));
        assert!(html.contains("showcase/"));
        assert!(html.contains("Required review units"));
        assert!(!html.contains("href=\"/"));
        Ok(())
    }

    #[test]
    fn nonbreakable_names_keep_punctuation_and_word_boundaries() {
        let names = "C++ C++11 C++14 C++17 C++20 C++23 C++26 g++ clang++ libc++ libstdc++
                     Ares⁻¹ S-CORE SHA-256 UTF-8 UTF-16 V1–V5 V2–V4 AoU-1 AoU-2 AoU-3 AoU-4 AoU-5 AoU-6";
        for token in names.split_whitespace() {
            assert_eq!(
                protect_nonbreakable_html_text(&format!("({token}).")),
                format!("(<span class=\"cx-nobr\">{token}).</span>")
            );
        }
        let literal = "xC++ C++200 C+++ _clang++ UTF-80 S-COREs SHA-256x AoU-7 AoU-12 V1–V6 a+b";
        assert_eq!(protect_nonbreakable_html_text(literal), literal);
        assert_eq!(
            protect_nonbreakable_html_text("<C++: & g++;>"),
            "&lt;<span class=\"cx-nobr\">C++:</span> &amp; <span class=\"cx-nobr\">g++;</span>&gt;"
        );
    }

    #[test]
    fn nonbreakable_text_skips_term_markup_and_preserves_escaped_text() {
        let link = r#"<a class="regen-term-ref" href="/UTF-8/#term" title="C++">"#;
        assert_eq!(
            protect_annotated_text(&format!("{link}C++</a> &amp; UTF-8.")),
            format!(
                "{link}<span class=\"cx-nobr\">C++</span></a> &amp; <span class=\"cx-nobr\">UTF-8.</span>"
            )
        );
    }

    #[test]
    fn nonbreakable_route_labels_reach_navigation_titles_contents_and_prose() -> Result<()> {
        let label = "Verification routes for C, C++, and Rust";
        let marked = "Verification routes for C, <span class=\"cx-nobr\">C++,</span> and Rust";
        let mut identity = grouped_identity();
        identity.nav_group.first_mut().context("guide group")?.label = "C++ & <tools>".into();
        identity
            .nav
            .iter_mut()
            .find(|item| item.id == "getting-started")
            .context("guide between neighbours")?
            .label = label.into();
        let parser = WorkflowMarkdownParser::without_glossary().with_identity(identity);
        let context = parser.shared_context()?;
        let groups = context
            .get("docs_nav_groups")
            .context("navigation groups")?;
        assert_eq!(
            groups.pointer("/0/label").context("group label")?,
            "C++ & <tools>"
        );
        assert_eq!(
            groups
                .pointer("/0/label_html")
                .context("group label_html")?,
            "<span class=\"cx-nobr\">C++</span> &amp; &lt;tools&gt;"
        );
        for path in ["/0/items/1", "/0/items/0/next", "/1/items/0/previous"] {
            let item = groups.pointer(path).context("navigation item")?;
            assert_eq!(item.get("label").and_then(Value::as_str), Some(label));
            assert_eq!(item.get("label_html").and_then(Value::as_str), Some(marked));
        }
        let text = source(&format!(
            "## {label}\n\n{label}\n\n:::heading level=3 id=routes\n{label}\n:::\n"
        ))
        .replace("Example", label);
        let page = parse(&parser, &text)?;
        assert_eq!(page.title, label);
        assert_eq!(
            page.data.get("title_html").and_then(Value::as_str),
            Some(marked)
        );
        assert_eq!(contents(&page)?.matches(marked).count(), 2);
        assert_eq!(body(&page)?.matches(marked).count(), 3);
        assert!(
            parse(
                &parser,
                &text.replace("title =", "title_html = '<script>'\ntitle =")
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn authored_nobr_keeps_inline_code_and_never_creates_a_link() -> Result<()> {
        let text = source(
            "## [C++ ABI](nobr)\n\n:::heading level=3 id=abi\n[C++ ABI](nobr:)\n:::\n\n[Use `C++<T>` & Rust](nobr:)\n",
        );
        for parser in [
            WorkflowMarkdownParser::without_glossary(),
            terms_parser(Some("glossary"), "/workflow")?.for_offline(),
        ] {
            let page = parse(&parser, &text)?;
            let html = body(&page)?;
            for output in [html, contents(&page)?] {
                assert_eq!(
                    output
                        .matches("<span class=\"cx-nobr\">C++ ABI</span>")
                        .count(),
                    2,
                    "{output}"
                );
                assert!(!output.contains("href=\"nobr"));
            }
            assert!(html.contains(
                "<span class=\"cx-nobr\">Use <code>C++&lt;T&gt;</code> &amp; Rust</span>"
            ));
            assert!(!html.contains("<a "));
            for bad in [
                "[](nobr)",
                "[   ](nobr:)",
                "[x](nobr:bad)",
                "[<b>x</b>](nobr)",
            ] {
                assert!(parse(&parser, &source(bad)).is_err(), "{bad}");
            }
        }
        Ok(())
    }

    #[test]
    fn nonbreakable_prose_preserves_terms_unicode_and_literal_contexts() -> Result<()> {
        let parser = terms_parser(Some("glossary"), "/workflow")?;
        let literal = "one\u{a0}two non\u{2011}breaking word\u{2060}joiner";
        let page = parse(
            &parser,
            &source(&format!(
                "## `S-CORE`\n\nThe evidence for C++, {literal}.\n\n[C&#43;+](term:evidence) ![C++](UTF-8.svg) `C++`\n\n    C++\n\n```text\nC++\n```\n"
            )),
        )?;
        let html = body(&page)?;
        assert!(html.contains("<code>S-CORE</code>"));
        assert!(contents(&page)?.contains("<span class=\"cx-nobr\">S-CORE</span>"));
        assert!(html.contains("<span class=\"regen-term\" data-term=\"evidence\">evidence</span> for <span class=\"cx-nobr\">C++,</span>"));
        assert!(html.contains(literal));
        assert!(html.contains(
            "href=\"/workflow/glossary/#evidence\"><span class=\"cx-nobr\">C++</span></a>"
        ));
        assert!(html.contains("src=\"UTF-8.svg\" alt=\"C++\""));
        assert!(html.contains("<code>C++</code>"));
        assert_eq!(html.matches("cx-nobr").count(), 2, "{html}");
        Ok(())
    }

    #[test]
    fn native_contents_links_keep_authored_ids_and_escape_inline_labels() -> Result<()> {
        let text = source(
            "## Repeat `<tag>`\n\n:::heading level=3 id=doc-heading-1\nAuthor **keeps** [link](https://example.test/)\n:::\n\n## Repeat `<tag>`\n",
        );
        let page = parse(&WorkflowMarkdownParser::without_glossary(), &text)?;
        let body = page.data["body_html"].as_str().context("body")?;
        let toc = page.data["toc_html"].as_str().context("native contents")?;
        let targets: Vec<_> = toc
            .split("href=\"#")
            .skip(1)
            .map(|link| link.split('"').next().expect("fragment"))
            .collect();
        assert_eq!(targets.len(), 3);
        assert_eq!(targets.iter().copied().collect::<BTreeSet<_>>().len(), 3);
        assert!(targets.contains(&"doc-heading-1"));
        for target in targets {
            assert!(body.contains(&format!("id=\"{target}\"")));
        }
        assert!(toc.contains("&lt;tag&gt;"));
        assert!(!toc.contains("<tag>"));
        assert!(!toc.contains("https://example.test/"));
        assert!(
            parse(
                &WorkflowMarkdownParser::without_glossary(),
                &text.replacen("title =", "toc_html = '<script>bad()</script>'\ntitle =", 1),
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn offline_links_preserve_fragments_and_literal_code() -> Result<()> {
        let text = "+++\ntitle = \"Review\"\ndescription = \"Local review.\"\nslug = \"reference/review\"\n+++\n[Home](/workflow/#intro) [Guide](https://critx.ai/workflow/agents/) [Site](/research/)\n\n`/workflow/#intro`\n";
        let parsed = parse(
            &WorkflowMarkdownParser::without_glossary().for_offline(),
            text,
        )?;
        let body = parsed.data["body_html"]
            .as_str()
            .context("rendered body missing")?;
        assert!(body.contains("href=\"../../index.html#intro\""));
        assert!(body.contains("href=\"../../agents/index.html\""));
        assert!(body.contains("href=\"https://critx.ai/research/\""));
        assert!(body.contains("<code>/workflow/#intro</code>"));
        Ok(())
    }

    #[test]
    fn custom_mount_rewrites_only_its_route_in_offline_pages() -> Result<()> {
        let identity = DocumentationIdentity {
            short_name: "CERT".to_owned(),
            release_name: "CERT".to_owned(),
            route_prefix: "/cert".to_owned(),
            online_url: "https://critx.ai/cert".to_owned(),
            source_url: "https://github.com/CritX-AI/CritX-CERT".to_owned(),
            nav_title: "CERT documentation".to_owned(),
            nav: vec![
                NavigationItem {
                    id: "overview".to_owned(),
                    label: "Overview".to_owned(),
                    route: String::new(),
                    group: None,
                },
                NavigationItem {
                    id: "reference".to_owned(),
                    label: "CLI and modes".to_owned(),
                    route: "reference".to_owned(),
                    group: None,
                },
            ],
            ..DocumentationIdentity::default()
        };
        let parser = WorkflowMarkdownParser::without_glossary()
            .with_identity(identity)
            .for_offline();
        assert_eq!(
            parser
                .shared_context()?
                .get("docs_online_url")
                .and_then(Value::as_str),
            Some("https://critx.ai/cert/")
        );
        let text = "+++\ntitle = \"Detail\"\ndescription = \"A bounded detail.\"\nslug = \"reference/detail\"\n+++\n[CERT](/cert/#intro) [Workflow](/workflow/reference/)\n";
        let parsed = parse(&parser, text)?;
        let body = parsed.data["body_html"]
            .as_str()
            .context("rendered body missing")?;
        assert!(body.contains("href=\"../../index.html#intro\""));
        assert!(body.contains("href=\"https://critx.ai/workflow/reference/\""));
        Ok(())
    }

    fn identity_toml(extra: &str) -> String {
        format!(
            "short_name = \"CERT\"\nrelease_name = \"Ares\"\nhome_label = \"CERT home\"\nnav_title = \"CERT documentation\"\nslogan = \"A bounded slogan.\"\nsource_url = \"https://example.test/source\"\nonline_url = \"https://example.test/cert/\"\nroute_prefix = \"/cert\"\nlogo_label = \"Woven net\"\nanimated_asset = \"net-animated.svg\"\nstatic_asset = \"net-static.svg\"\nmono_asset = \"net-mono.svg\"\n{extra}\n[[versions]]\nlabel = \"CERT package\"\nvalue = \"0.2.0\"\n[[nav]]\nid = \"overview\"\nlabel = \"Overview\"\nroute = \"\"\n"
        )
    }

    #[test]
    fn identity_theme_is_a_closed_set_with_a_mineral_default() -> Result<()> {
        let unthemed = DocumentationIdentity::from_toml_bytes(identity_toml("").as_bytes())?;
        assert_eq!(unthemed.theme, DocumentationTheme::Mineral);
        assert!(unthemed.diagram_palette().is_none());
        assert_eq!(
            DocumentationIdentity::default().theme,
            DocumentationTheme::Mineral
        );
        for (name, theme) in [
            ("mineral", DocumentationTheme::Mineral),
            ("hephaestus", DocumentationTheme::Hephaestus),
            ("ares", DocumentationTheme::Ares),
        ] {
            let identity = DocumentationIdentity::from_toml_bytes(
                identity_toml(&format!("theme = \"{name}\"")).as_bytes(),
            )?;
            assert_eq!(identity.theme, theme);
            assert_eq!(
                identity.diagram_palette().is_some(),
                theme != DocumentationTheme::Mineral
            );
            assert!(toml::to_string(&identity)?.contains(&format!("theme = \"{name}\"")));
            let context = WorkflowMarkdownParser::without_glossary()
                .with_identity(identity)
                .shared_context()?;
            assert_eq!(
                context.get("docs_theme").and_then(Value::as_str),
                Some(name)
            );
            assert_eq!(
                context.get("docs_animated_asset").and_then(Value::as_str),
                Some("net-animated.svg")
            );
            assert_eq!(
                context.get("docs_static_asset").and_then(Value::as_str),
                Some("net-static.svg")
            );
            assert_eq!(
                context.get("docs_mono_asset").and_then(Value::as_str),
                Some("net-mono.svg")
            );
            assert_eq!(
                context.get("docs_favicon_asset").and_then(Value::as_str),
                Some("identity/r1-tile.svg")
            );
            assert_eq!(
                context.get("docs_release_name").and_then(Value::as_str),
                Some("Ares")
            );
            assert_eq!(
                context.get("docs_logo_label").and_then(Value::as_str),
                Some("Woven net")
            );
        }
        for rejected in [
            "theme = \"forge\"",
            "theme = \"Hephaestus\"",
            "theme = 1",
            "favicon_asset = '../outside.svg'",
            "favicon_asset = 'asset.html'",
            "themes = \"ares\"",
        ] {
            assert!(
                DocumentationIdentity::from_toml_bytes(identity_toml(rejected).as_bytes()).is_err(),
                "accepted identity with {rejected}"
            );
        }
        Ok(())
    }

    #[test]
    fn versions_are_metadata_and_the_release_name_stands_alone() -> Result<()> {
        let identity = DocumentationIdentity::from_toml_bytes(identity_toml("").as_bytes())?;
        let context = WorkflowMarkdownParser::without_glossary()
            .with_identity(identity)
            .shared_context()?;
        assert_eq!(
            context.get("docs_versions").context("versions")?,
            &serde_json::json!([
            {"label": "CERT package", "value": "0.2.0"}])
        );
        assert!(context.get("docs_version").is_none());
        assert_eq!(
            context.get("docs_release_stem").and_then(Value::as_str),
            Some("Ares")
        );
        assert_eq!(
            context.get("docs_release_exponent").and_then(Value::as_str),
            Some("")
        );
        let default = WorkflowMarkdownParser::without_glossary().shared_context()?;
        assert_eq!(
            default.get("docs_versions").context("versions")?,
            &serde_json::json!([
            {"label": "Hephaestus protocol release", "value": "0.1.0"},
            {"label": "Workflow packages", "value": env!("CARGO_PKG_VERSION")}])
        );
        let statement = "[[versions]]\nlabel = \"CERT package\"\nvalue = \"0.2.0\"\n";
        let second =
            "[[versions]]\nlabel = \"Supported Workflow release\"\nvalue = \"Hephaestus\"\n";
        let two = identity_toml("").replace(statement, &format!("{statement}{second}"));
        assert_eq!(
            DocumentationIdentity::from_toml_bytes(two.as_bytes())?
                .versions
                .len(),
            2
        );
        for rejected in [
            identity_toml("version = \"0.2.0\""),
            identity_toml("").replace(statement, ""),
            identity_toml("").replace(statement, &statement.repeat(5)),
            identity_toml("").replace("value = \"0.2.0\"", "value = \" \""),
            identity_toml("").replace("label = \"CERT package\"", "name = \"CERT package\""),
            identity_toml("").replace(
                "0.2.0\"\n[[nav]]",
                &format!("{}\"\n[[nav]]", "9".repeat(81)),
            ),
        ] {
            assert!(
                DocumentationIdentity::from_toml_bytes(rejected.as_bytes()).is_err(),
                "accepted identity {rejected}"
            );
        }
        assert_eq!(release_name_parts("Ares⁻¹"), ("Ares", "−1".to_owned()));
        assert_eq!(
            release_name_parts("Hephaestus"),
            ("Hephaestus", String::new())
        );
        assert_eq!(release_name_parts("M²"), ("M", "2".to_owned()));
        assert_eq!(release_name_parts("⁻¹"), ("⁻¹", String::new()));
        let ares =
            identity_toml("").replace("release_name = \"Ares\"", "release_name = \"Ares⁻¹\"");
        let context = WorkflowMarkdownParser::without_glossary()
            .with_identity(DocumentationIdentity::from_toml_bytes(ares.as_bytes())?)
            .shared_context()?;
        assert_eq!(
            context.get("docs_release_name").and_then(Value::as_str),
            Some("Ares⁻¹")
        );
        assert_eq!(
            context.get("docs_release_stem").and_then(Value::as_str),
            Some("Ares")
        );
        assert_eq!(
            context.get("docs_release_exponent").and_then(Value::as_str),
            Some("−1")
        );
        Ok(())
    }

    #[test]
    fn points_pair_a_known_pictogram_with_a_titled_statement() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let rows = "contract :: **Define** Fix the outcome first.\nmeter :: **Measure** Count what was [examined](/workflow/change-review/).\n";
        let page = parse(&parser, &source(&format!(":::points\n{rows}:::\n")))?;
        assert_eq!(
            page.data["body_html"],
            concat!(
                "<ul class=\"doc-points\" role=\"list\">",
                "<li><span class=\"cx-pictogram-art\" data-art-paint=\"gradient\" data-pictogram=\"contract\" aria-hidden=\"true\"></span>",
                "<p><strong>Define</strong> Fix the outcome first.</p></li>\n",
                "<li><span class=\"cx-pictogram-art\" data-art-paint=\"gradient\" data-pictogram=\"meter\" aria-hidden=\"true\"></span>",
                "<p><strong>Measure</strong> Count what was <a href=\"/workflow/change-review/\">examined</a>.</p></li></ul>"
            )
        );
        let compact = parse(&parser, &source(&format!(":::points compact\n{rows}:::\n")))?;
        assert!(
            compact.data["body_html"]
                .as_str()
                .context("body")?
                .starts_with("<ul class=\"doc-points doc-points--compact\" role=\"list\">")
        );
        // Every pictogram the stylesheet can paint is one the kit generated.
        for name in [
            "contract",
            "inspect-data",
            "meter",
            "human-in-the-loop",
            "link",
            "audit-trail",
            "list-checkbox",
            "read-only",
        ] {
            assert!(
                PICTOGRAM_MASKS.contains(&format!("[data-pictogram=\"{name}\"]")),
                "missing {name}"
            );
        }
        assert!(!ICON_SPRITE.contains("carbon-pictogram-contract"));
        for rejected in [
            rows.replace("contract ::", "anvil ::"),
            rows.replace("contract ::", "Contract ::"),
            rows.replace("**Define** ", ""),
            rows.replace(" Fix the outcome first.", ""),
            "contract :: **Define** Fix the outcome first.\n".to_owned(),
            rows.repeat(3),
            rows.replace(" :: ", " — "),
        ] {
            assert!(
                parse(&parser, &source(&format!(":::points\n{rejected}:::\n"))).is_err(),
                "accepted points {rejected}"
            );
        }
        assert!(parse(&parser, &source(&format!(":::points primary\n{rows}:::\n"))).is_err());
        Ok(())
    }

    #[test]
    fn related_manuals_are_labelled_https_destinations() -> Result<()> {
        let related =
            "[[related]]\nlabel = \"Workflow manual\"\nurl = \"https://critx.ai/workflow/\"\n";
        let identity = DocumentationIdentity::from_toml_bytes(identity_toml(related).as_bytes())?;
        let context = WorkflowMarkdownParser::without_glossary()
            .with_identity(identity)
            .shared_context()?;
        assert_eq!(
            context["docs_related"],
            serde_json::json!([
            {"label": "Workflow manual", "url": "https://critx.ai/workflow/"}])
        );
        for rejected in [
            related.replace("https://", "http://"),
            related.replace("https://critx.ai/workflow/", "javascript:alert(1)"),
            related.replace("Workflow manual", " "),
            related.replace("label =", "title ="),
        ] {
            assert!(
                DocumentationIdentity::from_toml_bytes(identity_toml(&rejected).as_bytes())
                    .is_err(),
                "accepted related manual {rejected}"
            );
        }
        Ok(())
    }

    /// The required identity fields of a manual, before its navigation tables.
    const IDENTITY_TOML: &str = "short_name = \"Guide\"\nrelease_name = \"Guide\"\nhome_label = \"Guide home\"\nnav_title = \"Guide\"\nslogan = \"A guide.\"\nsource_url = \"https://example.test/source\"\nonline_url = \"https://example.test/\"\nroute_prefix = \"/guide\"\nlogo_label = \"Guide\"\nanimated_asset = \"animated.svg\"\nstatic_asset = \"static.svg\"\nmono_asset = \"mono.svg\"\n[[versions]]\nlabel = \"Guide\"\nvalue = \"1\"\n";

    fn grouped_identity() -> DocumentationIdentity {
        let item = |id: &str, group: &str| NavigationItem {
            id: id.to_owned(),
            label: format!("Guide {id}"),
            route: if id == "overview" {
                String::new()
            } else {
                id.to_owned()
            },
            group: Some(group.to_owned()),
        };
        let group = |id: &str, label: &str, icon: &str, pictogram: &str| NavigationGroup {
            id: id.to_owned(),
            label: label.to_owned(),
            icon: icon.to_owned(),
            pictogram: pictogram.to_owned(),
        };
        DocumentationIdentity {
            nav_group: vec![
                group(
                    "understand",
                    "Understand",
                    "carbon-compass",
                    "carbon-pictogram-flow",
                ),
                group(
                    "features",
                    "Features for reliable engineering",
                    "carbon-tools",
                    "carbon-pictogram-tools",
                ),
                group("unused", "Unused", "carbon-book", "carbon-pictogram-data"),
                group(
                    "lookup",
                    "Look things up",
                    "carbon-book",
                    "carbon-pictogram-data",
                ),
            ],
            // Entries are declared out of group order: groups lead, then entry order.
            nav: vec![
                item("reference", "lookup"),
                item("overview", "understand"),
                item("context", "features"),
                item("getting-started", "understand"),
                item("review", "features"),
            ],
            ..DocumentationIdentity::default()
        }
    }

    #[test]
    fn workflow_guide_groups_have_distinct_icons_and_pictograms() -> Result<()> {
        let identity = DocumentationIdentity::from_toml_bytes(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/docs/identity.toml"
        )))?;
        let mut icons = BTreeSet::new();
        let mut pictograms = BTreeSet::new();
        assert_eq!(identity.nav_group.len(), 6);
        for group in &identity.nav_group {
            assert!(icons.insert(&group.icon), "repeated icon in {}", group.id);
            assert!(
                pictograms.insert(&group.pictogram),
                "repeated pictogram in {}",
                group.id
            );
        }
        Ok(())
    }

    #[test]
    fn guide_map_reserves_its_headings_and_rendered_html() {
        let parser = WorkflowMarkdownParser::without_glossary();
        for invalid in [
            ":::guide-map\nText\n:::\n",
            ":::guide-map\n:::\n:::guide-map\n:::\n",
            ":::guide-map\n:::\n:::heading id=map-start\nDuplicate\n:::\n",
            ":::details summary=Read\n:::guide-map\n:::\n:::\n",
        ] {
            assert!(parse(&parser, &source(invalid)).is_err(), "{invalid}");
        }
        let authored =
            "+++\ntitle='Map'\ndescription='Tasks'\ndocs_after_guide_map_html='<b>Text</b>'\n+++\n";
        assert!(parse(&parser, authored).is_err());
    }

    fn check_navigation_groups(context: &Value) -> Result<()> {
        let groups = context
            .get("docs_nav_groups")
            .and_then(Value::as_array)
            .context("navigation groups")?;
        let labels: Vec<_> = groups
            .iter()
            .map(|group| {
                group
                    .get("label")
                    .and_then(Value::as_str)
                    .context("group label")
            })
            .collect::<Result<_>>()?;
        assert_eq!(
            labels,
            [
                "Understand",
                "Features for reliable engineering",
                "Look things up"
            ],
            "an empty group is omitted"
        );
        let lookup = groups.get(2).context("lookup group")?;
        assert_eq!(
            lookup.get("icon").and_then(Value::as_str),
            Some("carbon-book")
        );
        assert_eq!(lookup.get("id").and_then(Value::as_str), Some("lookup"));
        assert_eq!(
            lookup.get("pictogram").and_then(Value::as_str),
            Some("carbon-pictogram-data")
        );
        let pages: Vec<_> = groups
            .iter()
            .map(|group| {
                group
                    .get("items")
                    .and_then(Value::as_array)
                    .context("group items")
            })
            .collect::<Result<_>>()?;
        let items: Vec<_> = pages.into_iter().flatten().collect();
        let ids: Vec<_> = items
            .iter()
            .map(|item| item.get("id").and_then(Value::as_str).context("page id"))
            .collect::<Result<_>>()?;
        assert_eq!(
            ids,
            [
                "overview",
                "getting-started",
                "context",
                "review",
                "reference"
            ]
        );
        let first = items.first().context("first page")?;
        let last = items.last().context("last page")?;
        assert_eq!(
            first.get("description").context("description")?,
            "Find the right tool."
        );
        assert_eq!(
            last.get("description").context("description")?,
            "Compare records."
        );
        assert!(
            first.get("previous").is_none_or(Value::is_null)
                && last.get("next").is_none_or(Value::is_null)
        );
        for [left, right] in items.array_windows() {
            assert_eq!(
                left.pointer("/next/route").context("next route")?,
                right.get("route").context("route")?
            );
            assert_eq!(
                right.pointer("/previous/label").context("previous label")?,
                left.get("label").context("label")?
            );
        }
        Ok(())
    }

    #[test]
    fn declared_navigation_groups_set_labels_order_neighbours_and_pictogram() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary().with_identity(grouped_identity());
        let context = parser.shared_context_with_descriptions(&BTreeMap::from([
            (String::new(), "Find the right tool.".to_owned()),
            ("reference".to_owned(), "Compare records.".to_owned()),
        ]))?;
        check_navigation_groups(&context)?;
        let page = |front: &str| {
            parse(
                &parser,
                &format!(
                    "+++\ntitle = \"Example\"\ndescription = \"A bounded example.\"\n{front}+++\nBody.\n"
                ),
            )
        };
        for (front, section, group, pictogram) in [
            (
                "slug = \"context\"\nnav = \"context\"\n",
                "context",
                "features",
                "carbon-pictogram-tools",
            ),
            (
                "slug = \"reference/review\"\n",
                "reference",
                "lookup",
                "carbon-pictogram-data",
            ),
            (
                "slug = \"\"\nnav = \"overview\"\n",
                "overview",
                "understand",
                "carbon-pictogram-flow",
            ),
            ("slug = \"elsewhere\"\n", "", "", ""),
        ] {
            let data = page(front)?.data;
            assert_eq!(data["docs_nav_section"], section, "{front}");
            assert_eq!(
                data.get("docs_nav_group").context("navigation group")?,
                group,
                "{front}"
            );
            assert_eq!(data["docs_page_pictogram"], pictogram, "{front}");
        }
        let declared = format!(
            "{IDENTITY_TOML}[[nav_group]]\nid = \"understand\"\nlabel = \"Understand\"\nicon = \"carbon-compass\"\npictogram = \"carbon-pictogram-flow\"\n[[nav]]\nid = \"overview\"\nlabel = \"Overview\"\ngroup = \"understand\"\n"
        );
        let parsed = DocumentationIdentity::from_toml_bytes(declared.as_bytes())?;
        let groups = parsed.nav_groups();
        let (group, items) = groups.first().context("declared group")?;
        assert_eq!(group.label, "Understand");
        assert_eq!(items.first().context("declared item")?.id, "overview");
        Ok(())
    }

    #[test]
    fn undeclared_navigation_groups_keep_the_built_in_grouping() -> Result<()> {
        let identity = DocumentationIdentity::default();
        assert!(
            identity.nav_group.is_empty() && identity.nav.iter().all(|item| item.group.is_none())
        );
        let labels: Vec<_> = identity
            .nav_groups()
            .iter()
            .map(|(group, _)| group.label)
            .collect();
        assert_eq!(labels, NAV_GROUPS.map(|group| group.label));
        // An identity file without groups parses to the same built-in grouping.
        let undeclared = format!(
            "{IDENTITY_TOML}[[nav]]\nid = \"overview\"\nlabel = \"Overview\"\n[[nav]]\nid = \"glossary\"\nlabel = \"Glossary\"\nroute = \"glossary\"\n"
        );
        let parsed = DocumentationIdentity::from_toml_bytes(undeclared.as_bytes())?;
        assert!(parsed.nav_group.is_empty());
        assert_eq!(
            parsed
                .group_for(parsed.nav.first().context("first page")?)
                .context("overview")?
                .pictogram,
            "carbon-pictogram-flow"
        );
        assert_eq!(
            parsed
                .group_for(parsed.nav.get(1).context("second page")?)
                .context("glossary")?
                .pictogram,
            "carbon-pictogram-data"
        );
        let grouped: Vec<_> = parsed
            .nav_groups()
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(group, _)| group.label)
            .collect();
        assert_eq!(grouped, ["Start here", "Understand the system"]);
        // Declared and undeclared grouping never mix, and symbols stay inside the sprite.
        let mut mixed = identity.clone();
        mixed.nav[0].group = Some("understand".to_owned());
        assert!(mixed.validate().is_err(), "a group needs its declaration");
        let mut partial = grouped_identity();
        partial.nav[0].group = None;
        assert!(
            partial.validate().is_err(),
            "declared groups cover every entry"
        );
        let mut unknown = grouped_identity();
        unknown.nav[0].group = Some("elsewhere".to_owned());
        assert!(unknown.validate().is_err());
        let mut symbol = grouped_identity();
        symbol.nav_group[0].icon = "carbon-absent".to_owned();
        assert!(symbol.validate().is_err());
        let mut duplicate = grouped_identity();
        duplicate.nav_group[1].id = "understand".to_owned();
        assert!(duplicate.validate().is_err());
        Ok(())
    }

    #[test]
    fn navigation_groups_follow_reading_order_and_pages_know_their_section() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let context = parser.shared_context()?;
        let groups = context
            .get("docs_nav_groups")
            .and_then(Value::as_array)
            .context("navigation groups")?;
        let labels: Vec<_> = groups
            .iter()
            .map(|group| group["label"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Start here",
                "Use the tools",
                "Understand the system",
                "Check and contribute"
            ]
        );
        let sprite = context["docs_icon_sprite"]
            .as_str()
            .context("icon sprite")?;
        for (group, expected) in groups.iter().zip(NAV_GROUPS) {
            assert_eq!(group["id"], expected.id);
            assert_eq!(group["pictogram"], expected.pictogram);
            for symbol in [expected.icon, expected.pictogram, "carbon-information"] {
                assert!(
                    sprite.contains(&format!("<symbol id=\"{symbol}\"")),
                    "missing {symbol}"
                );
            }
        }
        assert_eq!(groups[1]["icon"], "carbon-tools");
        let items: Vec<&Value> = groups
            .iter()
            .flat_map(|group| group["items"].as_array().unwrap())
            .collect();
        let ids: Vec<_> = items
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "overview",
                "getting-started",
                "agents",
                "reference",
                "domains",
                "protocols",
                "glossary",
                "contributing",
                "review-design"
            ]
        );
        assert!(items[0]["previous"].is_null() && items[items.len() - 1]["next"].is_null());
        for pair in items.windows(2) {
            assert_eq!(pair[0]["next"]["route"], pair[1]["route"]);
            assert_eq!(pair[0]["next"]["label"], pair[1]["label"]);
            assert_eq!(pair[1]["previous"]["route"], pair[0]["route"]);
        }
        let page = |front: &str| {
            parse(
                &parser,
                &format!(
                    "+++\ntitle = \"Example\"\ndescription = \"A bounded example.\"\n{front}+++\nBody.\n"
                ),
            )
        };
        for (front, section, here, pictogram) in [
            (
                "slug = \"reference\"\nnav = \"reference\"\n",
                "reference",
                true,
                "carbon-pictogram-tools",
            ),
            (
                "slug = \"\"\nnav = \"overview\"\n",
                "overview",
                true,
                "carbon-pictogram-flow",
            ),
            (
                "slug = \"reference/review\"\nnav = \"\"\n",
                "reference",
                false,
                "carbon-pictogram-tools",
            ),
            (
                "slug = \"reference/review\"\n",
                "reference",
                false,
                "carbon-pictogram-tools",
            ),
            (
                "slug = \"domains/linux\"\nnav = \"glossary\"\n",
                "glossary",
                false,
                "carbon-pictogram-data",
            ),
            ("slug = \"references\"\n", "", false, ""),
            ("slug = \"elsewhere\"\nnav = \"unlisted\"\n", "", false, ""),
        ] {
            let data = page(front)?.data;
            assert_eq!(data["docs_nav_section"], section, "{front}");
            assert_eq!(data["docs_nav_here"], here, "{front}");
            assert_eq!(data["docs_page_pictogram"], pictogram, "{front}");
        }
        // Page bodies stay free of sprite references, so any template can host them.
        let note = parse(&parser, &source(":::note\nKeep the exact bytes.\n:::\n"))?;
        assert_eq!(
            note.data["body_html"],
            "<p class=\"doc-note\">Keep the exact bytes.</p>"
        );
        assert!(page("docs_nav_section = \"overview\"\n").is_err());
        assert!(page("docs_nav_group = \"start\"\n").is_err());
        assert_eq!(
            page("slug = \"reference/review\"\n")?
                .data
                .get("docs_nav_group")
                .context("navigation group")?,
            "tools"
        );
        assert!(page("docs_theme = \"ares\"\n").is_err());
        Ok(())
    }

    #[test]
    fn identity_palette_colours_only_books_without_their_own() -> Result<()> {
        let themed = |theme| {
            WorkflowMarkdownParser::without_glossary().with_identity(DocumentationIdentity {
                theme,
                ..DocumentationIdentity::default()
            })
        };
        let body = |parser: &WorkflowMarkdownParser, text: &str| -> Result<String> {
            Ok(parse(parser, &source(text))?.data["body_html"]
                .as_str()
                .context("body")?
                .to_owned())
        };
        let fence = format!("```regen-diagram\n{}\n```\n", diagram_fixture());
        let journey = ":::journey title=\"Inspect\"\n:::details summary=\"Select\"\nKeep bytes.\n:::\n:::details summary=\"Review\"\nRead.\n:::\n:::\n";
        let mut own: Value = serde_json::from_str(&diagram_fixture())?;
        own["palette"] = serde_json::json!({"format":"regen.diagram-palette/1","id":"authored",
            "title":"Authored","design":{"kind":"literal","colors":["#385F86"]},"by":"type",
            "tint":12,"swatches":[],"rules":[],"manual":[]});
        let own = format!("```regen-diagram\n{own}\n```\n");
        let mineral = themed(DocumentationTheme::Mineral);
        assert_eq!(
            body(&mineral, &fence)?,
            body(&WorkflowMarkdownParser::without_glossary(), &fence)?
        );
        let mut seen = BTreeSet::from([body(&mineral, &fence)?]);
        for theme in [DocumentationTheme::Hephaestus, DocumentationTheme::Ares] {
            let parser = themed(theme);
            let palette = parser
                .identity
                .diagram_palette()
                .context("identity palette")?;
            let title = palette["title"].as_str().context("palette title")?;
            let html = body(&parser, &fence)?;
            assert!(
                html.contains("<svg") && html.contains(&html_escape(title)),
                "{theme:?} fence"
            );
            assert!(
                seen.insert(html),
                "{theme:?} fence repeats another identity's colours"
            );
            assert!(
                body(&parser, journey)?.contains(&html_escape(title)),
                "{theme:?} journey"
            );
            assert_ne!(body(&parser, journey)?, body(&mineral, journey)?);
            assert_eq!(body(&parser, &own)?, body(&mineral, &own)?);
            let duplicate = fence.replacen("{", "{\"id\":\"duplicate\",", 1);
            assert!(parse(&parser, &source(&duplicate)).is_err());
        }
        Ok(())
    }

    #[test]
    fn identity_stylesheet_rejects_paths_and_non_css_assets() {
        let mut identity = DocumentationIdentity::default();
        for value in [
            "../theme.css",
            "/theme.css",
            "nested/theme.css",
            "nested\\theme.css",
            "theme.css?remote=1",
            "theme\".css",
            ".theme.css",
            "theme.svg",
        ] {
            identity.stylesheet = Some(value.to_owned());
            assert!(
                identity
                    .validate()
                    .unwrap_err()
                    .to_string()
                    .contains("stylesheet"),
                "accepted unsafe identity stylesheet: {value}"
            );
        }
    }

    #[test]
    fn historical_glossary_requires_explicit_reproduction_build() -> Result<()> {
        let frozen: [&[u8]; 2] = [
            br#"{"format":"critx-workflow-glossary/v1","version":1,"entries":[{"id":"critx","term":"CritX","definition":"Synthetic frozen term."}]}"#,
            br#"{"format":"critx-workflow-glossary/hephaestus","version":"Hephaestus","entries":[{"id":"route","term":"route","aliases":["process route"],"definition":"Synthetic frozen term.","related":[],"source_references":["https://critx.ai/workflow/"]}]}"#,
        ];
        for bytes in frozen {
            let result = Glossary::from_json_bytes(bytes);
            if cfg!(feature = "historical-reproduction") {
                let glossary = result?;
                assert_eq!(
                    glossary.digest(),
                    format!("sha256:{}", regen_core::sha256(bytes))
                );
                // A frozen glossary fills its page and never marks prose.
                assert!(
                    glossary
                        .terms()
                        .entries()
                        .iter()
                        .all(|entry| entry.matching == regen_render::terms::Matching::Explicit)
                );
            } else {
                assert!(result.is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn longer_fences_preserve_shorter_fences_and_directive_text() -> Result<()> {
        let parsed = parse(
            &WorkflowMarkdownParser::without_glossary(),
            &source("````\n```\n:::note\nliteral\n:::\n````\n"),
        )?;
        assert_eq!(
            parsed.data["body_html"],
            "<pre tabindex=\"0\"><code>```\n:::note\nliteral\n:::</code></pre>"
        );
        Ok(())
    }

    #[test]
    fn indented_code_does_not_activate_directives() -> Result<()> {
        let parsed = parse(
            &WorkflowMarkdownParser::without_glossary(),
            &source("    :::note\n    literal\n    :::\n"),
        )?;
        assert_eq!(
            parsed.data["body_html"],
            "<pre tabindex=\"0\"><code>:::note\nliteral\n:::</code></pre>"
        );
        Ok(())
    }

    #[test]
    fn invalid_attributes_and_parser_owned_metadata_are_rejected() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let valid = source(":::heading level=3\nHeading\n:::\n");
        assert!(parse(&parser, &valid.replace("level=3", "levle=3")).is_err());
        for key in ["body_html", "source_path", "source_bytes", "planned_route"] {
            let shadow = valid.replacen("title =", &format!("{key} = \"override\"\ntitle ="), 1);
            assert!(parse(&parser, &shadow).is_err(), "{key}");
        }
        Ok(())
    }

    #[test]
    fn unsafe_links_cannot_turn_markdown_into_browser_code() -> Result<()> {
        let parser = WorkflowMarkdownParser::without_glossary();
        let valid = source("[Read](https://example.test/)\n");
        assert_eq!(
            parse(&parser, &valid)?.data["body_html"],
            "<p><a href=\"https://example.test/\">Read</a></p>"
        );
        assert!(parse(&parser, &source("[Run](javascript:alert(1))\n")).is_err());
        Ok(())
    }

    #[test]
    fn glossary_ids_participate_in_page_wide_uniqueness() -> Result<()> {
        let ids = [
            "critx",
            "route",
            "mission-contract",
            "mxo-role",
            "xpl-source",
            "review-unit",
            "design-goal",
            "candidate",
        ];
        let entries: Vec<Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id, "term": id, "forms": {}, "match": "explicit",
                    "definition": "Synthetic definition.", "domains": [], "level": "basic", "related": []
                })
            })
            .collect();
        let glossary = serde_json::to_vec(&serde_json::json!({
            "format": "regen.glossary/1", "id": "synthetic", "title": "Synthetic", "language": "en",
            "entries": entries
        }))?;
        let parser = parser_from_glossary_bytes(&glossary)?.with_identity(DocumentationIdentity {
            glossary_page: Some("example".to_owned()),
            ..DocumentationIdentity::default()
        });
        let valid = source(":::heading id=additional\nIntroduction\n:::\n:::glossary\n:::\n");
        let parsed = parse(&parser, &valid)?;
        let html = parsed.data["body_html"]
            .as_str()
            .context("missing rendered body")?;
        assert!(html.contains("id=\"additional\"") && html.contains("id=\"critx\""));
        assert!(parse(&parser, &valid.replace("id=additional", "id=critx")).is_err());
        Ok(())
    }

    #[test]
    fn directive_nesting_is_bounded() {
        let mut body = ":::details summary=\"Nested\"\n".repeat(65);
        body.push_str("Body\n");
        body.push_str(&":::\n".repeat(65));
        assert!(parse(&WorkflowMarkdownParser::without_glossary(), &source(&body)).is_err());
    }

    /// A small `regen.glossary/1` glossary: an auto term, an abbreviated term
    /// with a body and a source, an explicit status word, a protected phrase
    /// and one word in two senses, one sense per manual.
    fn terms_parser(
        glossary_page: Option<&str>,
        route_prefix: &str,
    ) -> Result<WorkflowMarkdownParser> {
        let glossary = serde_json::to_vec(&serde_json::json!({
            "format": "regen.glossary/1", "id": "synthetic", "title": "Synthetic glossary", "language": "en",
            "domains": [{"id": "evidence-and-proof", "label": "Evidence and proof"}],
            "protected": ["trust roots"],
            "entries": [
                {"id": "evidence", "term": "evidence", "forms": {}, "match": "auto",
                    "definition": "A bounded record linked to a `claim`.", "domains": ["evidence-and-proof"],
                    "level": "basic", "related": ["assumption-of-use"]},
                {"id": "assumption-of-use", "term": "assumption of use",
                    "forms": {"plural": ["assumptions of use"], "abbreviations": ["AoU"], "abbreviation_plurals": ["AoUs"]},
                    "match": "auto", "definition": "A condition to make true before relying on [[evidence|evidence]].",
                    "body": "Each assumption of use is checked against the setup; see [the protocols](/workflow/protocols/).",
                    "domains": ["evidence-and-proof"], "level": "basic", "related": ["evidence"],
                    "source": {"label": "Protocols", "href": "https://critx.ai/workflow/protocols/"}},
                {"id": "outcome-fulfilled", "term": "fulfilled", "qualifier": "Mission Outcome", "forms": {},
                    "match": "explicit", "definition": "A terminal outcome.", "domains": [], "level": "intermediate", "related": []},
                {"id": "root", "term": "root", "forms": {"plural": ["roots"]}, "match": "auto", "contexts": ["!cert/**"],
                    "definition": "Where an examination starts.", "domains": [], "level": "specialist", "related": []},
                {"id": "root-of-cert", "term": "root", "qualifier": "of a closure", "forms": {"plural": ["roots"]},
                    "match": "auto", "contexts": ["cert/**"], "definition": "A file a closure starts from.",
                    "domains": [], "level": "specialist", "related": []}
            ]
        }))?;
        Ok(
            parser_from_glossary_bytes(&glossary)?.with_identity(DocumentationIdentity {
                route_prefix: route_prefix.to_owned(),
                glossary_page: glossary_page.map(str::to_owned),
                ..DocumentationIdentity::default()
            }),
        )
    }

    fn body(page: &DocumentationPage) -> Result<&str> {
        page.data
            .get("body_html")
            .and_then(Value::as_str)
            .context("rendered body")
    }

    fn contents(page: &DocumentationPage) -> Result<&str> {
        page.data
            .get("toc_html")
            .and_then(Value::as_str)
            .context("contents")
    }

    #[test]
    fn prose_carries_inert_term_marks_and_explicit_references() -> Result<()> {
        let parser = terms_parser(Some("glossary"), "/workflow")?;
        let page = parse(
            &parser,
            &source(
                "Check each AoU: the evidence and the assumptions of use, as [[outcome-fulfilled|fulfilled]] requires.\n\nKeep your trust roots; the roots of a [packet](term:assumption-of-use).\n",
            ),
        )?;
        let html = body(&page)?;
        assert_eq!(
            html,
            "<p>Check each <span class=\"regen-term\" data-term=\"assumption-of-use\">AoU</span>: the <span class=\"regen-term\" data-term=\"evidence\">evidence</span> and the <span class=\"regen-term\" data-term=\"assumption-of-use\">assumptions of use</span>, as <a class=\"regen-term-ref\" data-term=\"outcome-fulfilled\" href=\"/workflow/glossary/#outcome-fulfilled\">fulfilled</a> requires.</p>\n<p>Keep your trust roots; the <span class=\"regen-term\" data-term=\"root\">roots</span> of a <a class=\"regen-term-ref\" data-term=\"assumption-of-use\" href=\"/workflow/glossary/#assumption-of-use\">packet</a>.</p>"
        );
        // What the component reads: the glossary page and the auto entry that does not apply here.
        assert_eq!(
            page.data["terms"],
            serde_json::json!({"glossary": "/workflow/glossary/", "exclude": "root-of-cert"})
        );
        let record = page.terms.as_ref().context("term record")?;
        assert_eq!(
            (record.terms, record.references, record.protected),
            (4, 2, 1)
        );
        assert!(record.ambiguous.is_empty());
        // Offline, the same references lead to the local glossary file.
        let offline = parse(
            &parser.clone().for_offline(),
            &source("See [[evidence|evidence]].\n"),
        )?;
        assert!(
            body(&offline)?.contains("href=\"../glossary/index.html#evidence\""),
            "{}",
            body(&offline)?
        );
        assert_eq!(offline.data["terms"]["glossary"], "../glossary/index.html");
        Ok(())
    }

    #[test]
    fn code_headings_links_and_actions_stay_unmarked_and_refuse_references() -> Result<()> {
        let parser = terms_parser(Some("glossary"), "/workflow")?;
        let page = parse(
            &parser,
            &source(
                "## The evidence\n\n`evidence` and\n\n```text\nevidence\n```\n\n[evidence](https://example.test/) | x\n\n| evidence |\n| --- |\n| evidence |\n\n:::heading level=2\nMore evidence\n:::\n:::actions\n- [Open](/workflow/) evidence\n:::\n",
            ),
        )?;
        let html = body(&page)?;
        assert_eq!(html.matches("class=\"regen-term\"").count(), 1, "{html}");
        assert!(
            html.contains(
                "<td><span class=\"regen-term\" data-term=\"evidence\">evidence</span></td>"
            ),
            "{html}"
        );
        for refused in [
            "## The [[evidence|evidence]]\n",
            "[the [[evidence|evidence]]](https://example.test/)\n",
            ":::heading level=2\n[[evidence|Evidence]]\n:::\n",
            // A pipe inside a table cell is escaped, as GFM requires.
            "| [[evidence\\|evidence]] |\n| --- |\n| x |\n",
            "A [[unknown|word]].\n",
            "A [[evidence|]].\n",
            "[x](term:unknown)\n",
        ] {
            assert!(parse(&parser, &source(refused)).is_err(), "{refused}");
        }
        // Brackets that start no reference are text, as in TOML's [[keys.command]].
        let page = parse(
            &parser,
            &source("A [[evidence]] table.\n\n## The [[keys.command]] table\n"),
        )?;
        assert!(body(&page)?.starts_with("<p>A [[<span class=\"regen-term\" data-term=\"evidence\">evidence</span>]] table.</p>"), "{}", body(&page)?);
        Ok(())
    }

    #[test]
    fn a_manual_without_a_glossary_page_marks_terms_without_links() -> Result<()> {
        let parser = terms_parser(None, "/cert")?;
        let page = parse(&parser, &source("The roots and the evidence.\n"))?;
        assert_eq!(
            body(&page)?,
            "<p>The <span class=\"regen-term\" data-term=\"root-of-cert\">roots</span> and the <span class=\"regen-term\" data-term=\"evidence\">evidence</span>.</p>"
        );
        assert_eq!(page.data["terms"], serde_json::json!({"exclude": "root"}));
        assert!(parse(&parser, &source("A [[evidence|record]].\n")).is_err());
        assert!(parse(&parser, &source("A [record](term:evidence).\n")).is_err());
        assert!(parse(&parser, &source(":::glossary\n:::\n")).is_err());
        Ok(())
    }

    #[test]
    fn the_glossary_page_gives_every_entry_its_anchor_and_choice_target() -> Result<()> {
        let parser = terms_parser(Some("example"), "/workflow")?;
        let page = parse(&parser, &source("The terms.\n\n:::glossary\n:::\n"))?;
        let html = body(&page)?;
        for id in [
            "evidence",
            "assumption-of-use",
            "outcome-fulfilled",
            "root",
            "root-of-cert",
        ] {
            assert_eq!(
                html.matches(&format!(
                    "<div class=\"regen-glossary-entry\" id=\"{id}\" data-regen-term-entry=\"{id}\""
                ))
                .count(),
                1,
                "{id}"
            );
        }
        // Domains are the page's sections; the entries without one follow under Other terms.
        assert!(
            html.contains("<h2 id=\"evidence-and-proof\">Evidence and proof</h2>")
                && html.contains("<h2 id=\"other-terms\">Other terms</h2>"),
            "{html}"
        );
        assert!(
            page.data["toc_html"]
                .as_str()
                .is_some_and(|toc| toc.contains("href=\"#evidence-and-proof\""))
        );
        // On the glossary page references lead to its own entries; a body keeps its own forms unmarked.
        assert!(
            html.contains(
                "<a class=\"regen-term-ref\" data-term=\"evidence\" href=\"#evidence\">evidence</a>"
            ),
            "{html}"
        );
        assert!(html.contains("<p>Each assumption of use is checked against the setup; see <a href=\"/workflow/protocols/\">the protocols</a>.</p>"), "{html}");
        assert!(
            html.contains("Defined in <a href=\"/workflow/protocols/\">Protocols</a>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"#assumption-of-use\">AoU: assumption of use</a>"),
            "{html}"
        );
        assert_eq!(page.data["terms"]["glossary"], "");
        // An authored id that an entry or domain also names refuses.
        assert!(
            parse(
                &parser,
                &source(":::heading id=evidence-and-proof\nTopics\n:::\n:::glossary\n:::\n")
            )
            .is_err()
        );
        Ok(())
    }
}
