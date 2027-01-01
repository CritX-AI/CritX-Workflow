//! Pure Workflow-family mapping into the ordinary ReGen 2 site operation.
//! The CLI alone loads source bytes and installs the complete accepted inventory.
use crate::WorkflowMarkdownParser;
use anyhow::{Context, Result, ensure};
use regen_core::{ArtifactStorage, BindingStorage, NeverCancel, contracts::Limits};
use regen_render::site::{self, ResourceKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod search;

/// The final inventory excludes its own bytes.
pub const INVENTORY_FORMAT: &str = "critx-documentation-inventory/2";

/// Exact publisher input, inventoried separately from the page source.
pub const CASE_BOOK_INPUT: &str = "inputs/case-book.json";
const CASE_PAGE: &str = "content/en/pages/product-case.md";

/// Return the locale and page path for a source with a Markdown download.
#[must_use]
pub fn page_source(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix("content/")?.split_once("/pages/")
}

/// Exact caller-supplied bytes at a portable logical path; never a fetch URL.
#[derive(Debug)]
pub struct SourceFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Complete rendering products plus an independently recomputed final inventory.
/// `glossary` is the inventory's record of the glossary, with a glossary: its
/// identity and counts, what annotation did on each page and every form it
/// left unmarked rather than guess.
pub struct DocumentationSite {
    pub products: Vec<site::Product>,
    pub pages: usize,
    pub glossary: Option<serde_json::Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceConfig {
    site: site::Project,
    languages: Vec<SourceLanguage>,
    #[serde(default)]
    build: Build,
    #[serde(default)]
    profiles: BTreeMap<String, Profile>,
    /// Local-style component inside a separately verified aggregate, not an
    /// independently closed offline packet. Native deployed routing owns links
    /// beyond this explicit serving prefix; the aggregate owns their closure.
    #[serde(default)]
    composition_base_url: Option<String>,
    /// The owning workspace's real API portal in the composed documentation layout.
    #[serde(default)]
    api_reference: Option<String>,
    /// Exact sibling navigation destinations selected by the composing owner.
    /// These declare no resource bytes or fragment existence; the aggregate audits both.
    #[serde(default)]
    external_navigation: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceLanguage {
    code: String,
    name: String,
    #[serde(default = "ltr")]
    direction: String,
}
fn ltr() -> String {
    "ltr".into()
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Build {
    profile: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    extends: Option<String>,
    #[serde(default)]
    review: bool,
}
struct OwnedResource {
    name: String,
    kind: ResourceKind,
    artifact: ArtifactStorage,
    bytes: Vec<u8>,
}
fn profile(id: &str) -> Result<BindingStorage> {
    Ok(BindingStorage::new(
        id,
        "1.0.0",
        regen_core::sha256(regen_core::PROFILES_BYTES),
    )?)
}
fn capture(path: &str, kind: ResourceKind, bytes: Vec<u8>) -> Result<OwnedResource> {
    ensure!(
        regen_core::portable_path(path),
        "unsafe resource path: {path}"
    );
    let (media, selected) = match kind {
        ResourceKind::Template => ("text/x-tera", "tera-pinned-renderer"),
        ResourceKind::Data | ResourceKind::GeneratedData | ResourceKind::StaticInventory => {
            ("application/json", "json-rfc8259-unique-utf8")
        }
        _ => (media_type(path), "asset-inventory-and-opaque-copy"),
    };
    let id = format!("resource-{}", regen_core::sha256(path.as_bytes()));
    let artifact = ArtifactStorage::capture(
        &id,
        "documentation-resource",
        media,
        profile(selected)?,
        &bytes,
    )?;
    Ok(OwnedResource {
        name: path.into(),
        kind,
        artifact,
        bytes,
    })
}
fn views(resources: &[OwnedResource]) -> Vec<site::Resource<'_>> {
    resources
        .iter()
        .map(|r| site::Resource {
            name: &r.name,
            kind: r.kind,
            artifact: &r.artifact,
            bytes: &r.bytes,
        })
        .collect()
}
/// Infer only the media envelope; content is never normalized on a static copy.
pub fn media_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "svg" => "image/svg+xml",
        "json" | "webmanifest" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "html" => "text/html",
        "md" => "text/markdown",
        "toml" => "application/toml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Map source-owned Markdown, templates, locale data and exact static files;
/// predeclare output destinations, evaluate once, and verify every final product.
/// `static_files` destinations are final output-relative paths, including stable
/// shell paths and exact original artifact downloads. They are all caller-owned.
/// Native field locations refer to the exact normalized JSON data. Original
/// Markdown files remain selected inputs, not invented field-level spans.
pub fn render(
    parser: &WorkflowMarkdownParser,
    config_bytes: &[u8],
    source_files: Vec<SourceFile>,
    static_files: Vec<SourceFile>,
    selected_profile: Option<&str>,
    offline: bool,
) -> Result<DocumentationSite> {
    render_cancellable(
        parser,
        config_bytes,
        source_files,
        static_files,
        selected_profile,
        offline,
        &NeverCancel,
    )
}

/// The same mapping with cooperative cancellation for original-source dev sessions.
///
/// # Errors
/// Returns an error on cancellation, invalid source data or a rendering that
/// differs from its declared output inventory.
pub fn render_cancellable(
    parser: &WorkflowMarkdownParser,
    config_bytes: &[u8],
    source_files: Vec<SourceFile>,
    mut static_files: Vec<SourceFile>,
    selected_profile: Option<&str>,
    offline: bool,
    cancel: &dyn regen_core::Cancellation,
) -> Result<DocumentationSite> {
    let needs_example = source_files.iter().any(|file| {
        file.path.ends_with(".md")
            && file
                .bytes
                .windows(b":::native-showcase".len())
                .any(|text| text == b":::native-showcase")
    });
    let generated_parser;
    let parser = if needs_example
        && parser.showcase.is_none()
        && parser.identity.route_prefix == "/workflow"
    {
        let case = crate::showcase::workflow()?;
        let bytes = serde_json::to_vec(&case.showcase)?;
        generated_parser = parser.clone().with_showcase(bytes);
        &generated_parser
    } else {
        parser
    };
    if let Some(bytes) = &parser.showcase {
        let example = critx_wire::parse_unique_json(bytes)?;
        let artifacts = example["artifacts"]
            .as_array()
            .context("showcase artifacts missing")?;
        ensure!(
            artifacts.len() <= 32,
            "showcase artifact population exceeds bound"
        );
        let prefix = if offline {
            String::new()
        } else {
            format!("{}/assets/", parser.identity.route_prefix.trim_matches('/'))
        };
        ensure!(
            !artifacts
                .iter()
                .any(|a| a["id"] == "review-application-json"),
            "review applications are served by the review studio"
        );
        for artifact in artifacts {
            let id = artifact["id"]
                .as_str()
                .context("showcase artifact ID missing")?;
            let text = artifact["content"]
                .as_str()
                .context("showcase artifact content missing")?;
            ensure!(
                artifact["sha256"] == regen_core::sha256(text.as_bytes()),
                "showcase content digest differs"
            );
            static_files.push(SourceFile {
                path: format!("{prefix}showcase/{}.txt", regen_core::sha256(id.as_bytes())),
                bytes: text.as_bytes().to_vec(),
            });
        }
    }
    // Example projects carry their illustration as exact bytes; it is published as an
    // image file, so the page never treats supplied SVG as markup.
    if let Some(projects) = parser
        .projects
        .as_ref()
        .and_then(serde_json::Value::as_array)
    {
        ensure!(
            projects.len() <= 8,
            "example project population exceeds bound"
        );
        let prefix = if offline {
            String::new()
        } else {
            format!("{}/assets/", parser.identity.route_prefix.trim_matches('/'))
        };
        for project in projects {
            let id = project["id"]
                .as_str()
                .context("example project id missing")?;
            ensure!(
                !id.is_empty()
                    && id.len() <= 64
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
                "example project id is invalid"
            );
            let svg = project["image"]["svg"]
                .as_str()
                .context("example project image missing")?;
            ensure!(
                svg.len() <= 512 * 1024
                    && project["image"]["sha256"] == regen_core::sha256(svg.as_bytes()),
                "example project image is oversized or differs from its digest"
            );
            static_files.push(SourceFile {
                path: format!("{prefix}showcase/project-{id}.svg"),
                bytes: svg.as_bytes().to_vec(),
            });
        }
    }
    let source: SourceConfig = toml::from_str(std::str::from_utf8(config_bytes)?)
        .context("invalid source-owned regen.toml")?;
    let composed = source.composition_base_url.is_some();
    ensure!(
        !composed || offline,
        "composed documentation requires local-style rendering"
    );
    ensure!(
        source
            .api_reference
            .as_deref()
            .is_none_or(|reference| composed && reference == "../api/index.html"),
        "API navigation requires a composed ../api/index.html portal"
    );
    ensure!(
        composed || source.external_navigation.is_empty(),
        "sibling navigation declarations require explicit composition"
    );
    if let Some(selected) = selected_profile.or(source.build.profile.as_deref()) {
        let mut chain = BTreeSet::new();
        let mut current = Some(selected);
        while let Some(name) = current {
            ensure!(
                chain.insert(name),
                "documentation profile inheritance cycle"
            );
            let p = source
                .profiles
                .get(name)
                .context("unknown documentation profile")?;
            ensure!(
                !p.review,
                "interactive ReGen 1 review profiles are not documentation generation"
            );
            current = p.extends.as_deref();
        }
    }
    let mut resources = Vec::new();
    let mut pages = Vec::new();
    let mut search = search::Index::default();
    let mut descriptions = BTreeMap::new();
    let mut languages = Vec::new();
    let mut explorers: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut annotations = Vec::new();
    let mut diagnostics = Vec::new();
    let mut source_downloads = Vec::new();
    let case = source_files
        .iter()
        .find(|file| file.path == CASE_BOOK_INPUT)
        .map(|file| case_figure(&file.bytes, parser, cancel))
        .transpose()
        .context("--case-book requires a native regen.diagram/1 GSN book")?;
    for file in source_files {
        if cancel.is_cancelled() {
            return Err(regen_core::Error::new(
                regen_core::contracts::Disposition::Cancelled,
                "documentation_cancelled",
                "cancelled",
            )
            .into());
        }
        ensure!(
            names.insert(file.path.clone()),
            "duplicate source resource: {}",
            file.path
        );
        let mut source_destination = (file.path == CASE_BOOK_INPUT).then(|| {
            if offline {
                file.path.clone()
            } else {
                format!(
                    "{}/{}",
                    parser.identity.route_prefix.trim_matches('/'),
                    file.path
                )
            }
        });
        if let Some(template) = file.path.strip_prefix("templates/") {
            resources.push(capture(template, ResourceKind::Template, file.bytes)?);
            continue;
        }
        if let Some((language, page)) = page_source(&file.path) {
            ensure!(
                page.ends_with(".md"),
                "unsupported page source: {}",
                file.path
            );
            let id = page
                .strip_suffix(".md")
                .context("Markdown suffix missing")?;
            let mut mapped = parser.parse(&file.path, id, std::str::from_utf8(&file.bytes)?)?;
            if let Some(record) = mapped.terms.take() {
                for ((text, entries), occurrences) in &record.ambiguous {
                    diagnostics.push(serde_json::json!({"kind":"ambiguous_form","page":file.path,
                        "text":text,"entries":entries,"occurrences":occurrences}));
                }
                annotations.push(serde_json::json!({"page":file.path,"terms":record.terms,
                    "references":record.references,"protected":record.protected,"entries":record.entries.len()}));
            }
            let data = format!("mapped/{}.json", file.path);
            let slug = mapped.slug.clone().unwrap_or_else(|| {
                if id == "index" {
                    String::new()
                } else {
                    id.into()
                }
            });
            if let Some(fragment) = &case
                && language == "en"
                && (file.path == CASE_PAGE || slug == "product-case")
            {
                ensure!(
                    file.path == CASE_PAGE && slug == "product-case",
                    "--case-book: reserve the product-case slug for {CASE_PAGE}; check {}",
                    file.path
                );
                let Some(serde_json::Value::String(body)) = mapped.data.get_mut("body_html") else {
                    anyhow::bail!("--case-book requires a Markdown page at {CASE_PAGE}");
                };
                body.push_str(fragment);
            }
            let download = format!("sources/{}", file.path);
            let (href, destination) = if offline {
                let root = mapped
                    .data
                    .get("offline_root")
                    .and_then(serde_json::Value::as_str)
                    .context("offline page source requires offline parser context")?;
                (format!("{root}{download}"), download)
            } else {
                let destination = format!(
                    "{}/{download}",
                    parser.identity.route_prefix.trim_matches('/')
                );
                (format!("/{destination}"), destination)
            };
            mapped
                .data
                .insert("source_href".into(), serde_json::Value::String(href));
            mapped.data.insert(
                "source_path".into(),
                serde_json::Value::String(format!("docs/{}", file.path)),
            );
            mapped.data.insert(
                "source_bytes".into(),
                serde_json::Value::from(file.bytes.len()),
            );
            mapped.data.insert(
                "source_sha256".into(),
                serde_json::Value::String(regen_core::sha256(&file.bytes)),
            );
            mapped.data.insert(
                "planned_route".into(),
                serde_json::Value::String(if slug.is_empty() {
                    "index.html".into()
                } else {
                    format!("{slug}/index.html")
                }),
            );
            source_destination = Some(destination);
            bind_api_reference(&mut mapped, source.api_reference.as_deref())?;
            search.bind(
                &mut mapped,
                &slug,
                language,
                &source.site.default_language,
                offline,
            );
            if let Some(families) = mapped
                .data
                .get("artifact_families")
                .and_then(serde_json::Value::as_array)
            {
                for family in families {
                    let key = (
                        language.to_owned(),
                        family
                            .as_str()
                            .context("invalid generated artifact family")?
                            .to_owned(),
                    );
                    let parent = (slug.clone(), mapped.title.clone());
                    explorers
                        .entry(key)
                        .and_modify(|selected| {
                            if parent.0 < selected.0 {
                                selected.clone_from(&parent);
                            }
                        })
                        .or_insert(parent);
                }
            }
            let translation_id = format!("page-{}", regen_core::sha256(id.as_bytes()));
            let bytes = serde_json::to_vec(&mapped)?;
            // Navigation is shared across the mount. Match exact destinations,
            // so a child page with its parent's nav id cannot replace its outcome.
            if language == source.site.default_language {
                descriptions.insert(slug.clone(), mapped.description);
            }
            pages.push(site::Page {
                order: None,
                translation_id,
                language: language.into(),
                slug,
                template: mapped.template,
                data: data.clone(),
                file: None,
                media_type: None,
            });
            resources.push(capture(&data, ResourceKind::Data, bytes)?);
        }
        if let Some(destination) = source_destination {
            source_downloads.push((destination, resources.len()));
        }
        resources.push(capture(&file.path, ResourceKind::Original, file.bytes)?);
    }
    ensure!(
        case.is_none() || names.contains(CASE_PAGE),
        "--case-book requires {CASE_PAGE} with the product-case slug"
    );
    for ((language, family), (parent_slug, parent_title)) in explorers {
        for mut mapped in parser.artifact_pages(&family, &parent_slug, &parent_title)? {
            bind_api_reference(&mut mapped, source.api_reference.as_deref())?;
            let slug = mapped
                .slug
                .as_ref()
                .context("generated artifact page requires a route")?
                .clone();
            let data = format!("mapped/generated/{language}/{slug}.json");
            mapped.data.insert(
                "planned_route".into(),
                serde_json::Value::String(format!("{slug}/index.html")),
            );
            search.bind(
                &mut mapped,
                &slug,
                &language,
                &source.site.default_language,
                offline,
            );
            let bytes = serde_json::to_vec(&mapped)?;
            pages.push(site::Page {
                order: None,
                translation_id: format!("page-{}", regen_core::sha256(slug.as_bytes())),
                language: language.clone(),
                slug,
                template: mapped.template,
                data: data.clone(),
                file: None,
                media_type: None,
            });
            resources.push(capture(&data, ResourceKind::Data, bytes)?);
        }
    }
    for language in source.languages {
        let path = format!("content/{}/site.yaml", language.code);
        let raw = resources
            .iter()
            .find(|r| r.name == path)
            .context("missing locale site.yaml")?;
        let value = crate::yaml_value(&raw.bytes).context("invalid locale YAML")?;
        let data = format!("locales/{}.json", language.code);
        resources.push(capture(
            &data,
            ResourceKind::Data,
            serde_json::to_vec(&value)?,
        )?);
        languages.push(site::Language {
            code: language.code,
            name: language.name,
            direction: language.direction,
            data,
        });
    }
    resources.push(capture("shared.json", ResourceKind::Data, b"{}".to_vec())?);
    resources.push(capture(
        "documentation.json",
        ResourceKind::GeneratedData,
        serde_json::to_vec(&parser.shared_context_with_descriptions(&descriptions)?)?,
    )?);
    resources.push(capture(
        "source-regen.toml",
        ResourceKind::Original,
        config_bytes.to_vec(),
    )?);
    let mut external = Vec::new();
    let mut static_entries = Vec::new();
    let mut destinations = BTreeSet::new();
    for (destination, index) in &source_downloads {
        ensure!(
            destinations.insert(destination.clone()),
            "duplicate page source destination"
        );
        static_entries.push(site::StaticEntry {
            destination: destination.clone(),
            artifact: resources[*index].artifact.clone(),
            fragments: Vec::new(),
        });
    }
    for file in static_files {
        ensure!(
            destinations.insert(file.path.clone()),
            "duplicate static destination"
        );
        let resource = capture(
            &format!("static/{}", file.path),
            ResourceKind::Asset,
            file.bytes,
        )?;
        let fragments = static_fragments(&file.path, &resource.artifact, &resource.bytes, cancel)?;
        static_entries.push(site::StaticEntry {
            destination: file.path.clone(),
            artifact: resource.artifact.clone(),
            fragments,
        });
        external.push((file.path, resource));
    }
    let inventory = site::StaticInventory {
        format: "regen.site-static-inventory/1".into(),
        entries: static_entries,
    };
    resources.push(capture(
        "static-inventory.json",
        ResourceKind::StaticInventory,
        serde_json::to_vec(&inventory)?,
    )?);
    // Native manual capacity is explicit and delivered as a planned asset.
    // Its ceiling is not an eager allocation or an OS memory guard.
    let limits = Limits::native_documentation();
    resources.push(capture(
        "documentation-capacity.json",
        ResourceKind::Asset,
        serde_json::to_vec(&serde_json::json!({
            "format": "critx.documentation-capacity/1",
            "limits": limits
        }))?,
    )?);
    // Include the configuration's stable invocation identity itself. The ID is
    // independent of its content hash; no recursive digest binding is invented.
    let config_id = "critx-documentation-site-config";
    let trusted_safe_inputs = std::iter::once(config_id.to_owned())
        .chain(
            resources
                .iter()
                .filter(|r| {
                    matches!(
                        r.kind,
                        ResourceKind::Template | ResourceKind::Data | ResourceKind::GeneratedData
                    )
                })
                .map(|r| r.artifact.id().to_owned()),
        )
        .collect();
    let serving_base_url = if composed {
        source.composition_base_url
    } else if offline {
        None
    } else {
        let (scheme, tail) = source
            .site
            .base_url
            .split_once("://")
            .context("invalid canonical URL")?;
        Some(format!(
            "{scheme}://{}/",
            tail.split('/').next().context("canonical host missing")?
        ))
    };
    let site_id = format!(
        "critx-docs-{}",
        regen_core::sha256(parser.identity.route_prefix.as_bytes())
    );
    let config = site::Config {
        format: "regen.site-config/1".into(),
        site_id,
        site: source.site,
        languages,
        pages,
        shared: "shared.json".into(),
        assets: vec![site::Asset {
            resource: "documentation-capacity.json".into(),
            destination: "assets/documentation-capacity.json".into(),
        }],
        mode: if offline && !composed {
            site::Mode::Offline
        } else {
            site::Mode::Deployed
        },
        adapted_origins: Vec::new(),
        root_context: Some("documentation.json".into()),
        trusted_safe_inputs,
        static_inventory: Some("static-inventory.json".into()),
        mount: if offline {
            String::new()
        } else {
            parser.identity.route_prefix.trim_matches('/').into()
        },
        external_navigation: source.external_navigation,
        serving_base_url,
        data_formats: Default::default(),
        use_components: Vec::new(),
        library_context: None,
        files: Vec::new(),
        images: Vec::new(),
        asset_addresses: site::AssetAddresses::Stable,
        minify: site::Minify::default(),
    };
    let config_bytes = serde_json::to_vec(&config)?;
    let configuration = ArtifactStorage::capture(
        config_id,
        "site-configuration",
        "application/json",
        profile("json-rfc8259-unique-utf8")?,
        &config_bytes,
    )?;
    let refs = views(&resources);
    let source = site::Resource {
        name: "site-config.json",
        kind: ResourceKind::Data,
        artifact: &configuration,
        bytes: &config_bytes,
    };
    let (plan, mut products) = if parser.inspect_sources {
        let generation = site::Generation::inspection(&limits, site::GenerationMode::Full);
        let plan = site::plan_outputs_with(&config, &refs, &generation)?;
        (
            plan,
            site::inspect(source, &refs, &generation, cancel)?.products,
        )
    } else {
        let plan = site::plan_outputs(&config, &refs, &limits)?;
        (plan, site::render(source, &refs, &limits, cancel)?.products)
    };
    ensure!(
        plan.len() == products.len(),
        "incomplete site output inventory"
    );
    for (planned, product) in plan.iter().zip(&products) {
        ensure!(
            planned.destination == product.destination
                && planned.id == product.artifact.id()
                && planned.media_type == product.artifact.media_type()
                && planned.profile == *product.artifact.profile(),
            "site output differs from its predeclared identity"
        );
        product.artifact.verify(&product.bytes)?;
    }
    if let Some(fragment) = case {
        // A custom shell can omit or repeat the body. Refuse either result
        // before installing a manual that purports to include the argument.
        let destination = if offline {
            "product-case/index.html".to_owned()
        } else {
            format!("{}/product-case/index.html", config.mount)
        };
        let page = products
            .iter()
            .find(|product| product.destination == destination)
            .context("--case-book: missing rendered product-case page")?;
        ensure!(
            std::str::from_utf8(&page.bytes)?.matches(&fragment).count() == 1,
            "--case-book: render the product-case page body exactly once"
        );
    }
    // Both the editable and the embedded shell ship the same search client.
    // Derive its data only after validating the native render, before adding
    // external HTML or sealing the complete installation inventory.
    let client = if offline {
        "regen-search.js".to_owned()
    } else {
        format!("{}/assets/regen-search.js", config.mount)
    };
    if destinations.contains(&client) {
        let index = search.product(&products, &config.mount, cancel)?;
        ensure!(
            !destinations
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&index.destination))
                && !products
                    .iter()
                    .any(|p| p.destination.eq_ignore_ascii_case(&index.destination)),
            "reserved search index destination"
        );
        products.push(index);
    }
    for (destination, resource) in external {
        resource.artifact.verify(&resource.bytes)?;
        products.push(site::Product {
            destination,
            artifact: resource.artifact,
            bytes: resource.bytes,
        });
    }
    drop(refs);
    // Move retained original source bytes into their declared downloads; do not
    // normalize Markdown or duplicate every original buffer during rendering.
    let mut downloads = source_downloads.into_iter().peekable();
    for (index, resource) in resources.into_iter().enumerate() {
        if let Some((destination, _)) = downloads.next_if(|(_, selected)| *selected == index) {
            resource.artifact.verify(&resource.bytes)?;
            products.push(site::Product {
                destination,
                artifact: resource.artifact,
                bytes: resource.bytes,
            });
        }
    }
    products.sort_by(|a, b| a.destination.cmp(&b.destination));
    #[derive(Serialize)]
    struct Entry<'a> {
        destination: &'a str,
        artifact: &'a ArtifactStorage,
    }
    let inventory: Vec<_> = products
        .iter()
        .map(|p| Entry {
            destination: &p.destination,
            artifact: &p.artifact,
        })
        .collect();
    let mut record = serde_json::json!({"format":INVENTORY_FORMAT,
        "configuration":configuration,"files":inventory,"inventory_self":"excluded_to_avoid_recursive_digest",
        "domain_acceptance":false,"external_authority":false});
    // The glossary, as ReGen's guide builder records it: identity and counts, the
    // page it fills, what annotation did on each page and every form left unmarked.
    let glossary = parser.glossary().map(|glossary| {
        let mut summary = glossary.terms().summary();
        // The shell's assets: beside the pages offline, below the mount's assets/ hosted.
        let assets = if offline { String::new() } else { format!("{}/assets/", parser.identity.route_prefix.trim_matches('/')) };
        summary["page"] = parser.glossary_page().map_or(serde_json::Value::Null, |route| serde_json::json!({"route":route}));
        summary["data"] = serde_json::json!({"resource":"regen-terms-data.js","destination":format!("{assets}regen-terms-data.js"),
            "format":regen_render::terms::DATA_FORMAT});
        summary["matching"] = serde_json::json!("leftmost, then longest; whole words; abbreviations and case-exact entries as written, other forms by per-character Unicode lowercase; never inside code, links, headings, image text, table heads or navigation actions");
        summary["annotations"] = serde_json::json!(annotations);
        summary["diagnostics"] = serde_json::json!(diagnostics);
        summary
    });
    if let Some(glossary) = &glossary {
        record["glossary"] = glossary.clone();
    }
    let bytes = serde_json::to_vec_pretty(&record)?;
    ensure!(
        !products.iter().any(|p| p
            .destination
            .split('/')
            .next()
            .is_some_and(|part| part.eq_ignore_ascii_case("regen-manifest.json"))),
        "reserved final inventory destination"
    );
    let artifact = ArtifactStorage::capture(
        "critx-documentation-final-inventory",
        "final-inventory",
        "application/json",
        profile("json-rfc8259-unique-utf8")?,
        &bytes,
    )?;
    products.push(site::Product {
        destination: "regen-manifest.json".into(),
        artifact,
        bytes,
    });
    Ok(DocumentationSite {
        products,
        pages: config.pages.len(),
        glossary,
    })
}

fn case_figure(
    bytes: &[u8],
    parser: &WorkflowMarkdownParser,
    cancel: &dyn regen_core::Cancellation,
) -> Result<String> {
    let limits = Limits::bounded();
    let book = regen_render::diagram::decode(bytes, &limits, cancel)?;
    ensure!(
        book.views
            .iter()
            .all(|view| matches!(view.layout, regen_render::diagram::Layout::AssuranceCase {})),
        "use the assurance_case layout for every view"
    );
    let html = crate::documentation::render_book(
        book,
        "product-argument",
        1,
        parser.identity.diagram_palette().as_ref(),
        &limits,
        cancel,
    )?;
    Ok(String::from_utf8(html)?)
}

fn bind_api_reference(page: &mut crate::DocumentationPage, reference: Option<&str>) -> Result<()> {
    if let Some(reference) = reference {
        let root = page
            .data
            .get("offline_root")
            .and_then(serde_json::Value::as_str)
            .context("composed API navigation requires offline parser context")?;
        page.data.insert(
            "docs_api_href".into(),
            serde_json::Value::String(format!("{root}{reference}")),
        );
    }
    Ok(())
}

fn static_fragments(
    path: &str,
    artifact: &ArtifactStorage,
    bytes: &[u8],
    cancel: &dyn regen_core::Cancellation,
) -> Result<Vec<String>> {
    use regen_render::html;
    if !matches!(media_type(path), "text/html" | "image/svg+xml") {
        return Ok(Vec::new());
    }
    // Inventory only connected fragment names. The existing lean native sink
    // avoids a full source-trace DOM for large self-contained review documents,
    // excludes inert template fragments and retains real legacy a[name] targets.
    Ok(html::fragment_identifiers(
        bytes,
        artifact.id(),
        &html::ParsePolicy::document_recovery(),
        &Limits::bounded(),
        cancel,
    )?
    .identifiers)
}

#[cfg(test)]
mod tests {
    use super::*;
    const CONFIG: &str = "[site]\ntitle='Example'\nbase_url='https://critx.ai/workflow'\ndefault_language='en'\n[[languages]]\ncode='en'\nname='English'\n";
    fn sources(template: &str, markdown: &str) -> Vec<SourceFile> {
        [
            ("templates/page.html", template),
            ("content/en/site.yaml", "suite: Example"),
            ("content/en/pages/index.md", markdown),
        ]
        .into_iter()
        .map(|(path, text)| SourceFile {
            path: path.into(),
            bytes: text.as_bytes().to_vec(),
        })
        .collect()
    }
    fn navigation_hrefs(bytes: &[u8]) -> Result<Vec<String>> {
        use regen_render::html::{self, DomNode, NodeValue};
        fn visit(node: &DomNode, links: &mut Vec<String>) {
            if let NodeValue::Element {
                local, attributes, ..
            } = &node.value
                && local == "a"
            {
                links.extend(
                    attributes
                        .iter()
                        .filter(|(_, name, _)| name == "href")
                        .map(|(_, _, value)| value.clone()),
                );
            }
            for child in &node.children {
                visit(child, links);
            }
        }
        let parsed = html::parse(
            bytes,
            "observed-page",
            &html::ParsePolicy::document_recovery(),
            &Limits::bounded(),
            &NeverCancel,
        )?;
        let mut links = Vec::new();
        visit(parsed.tree(), &mut links);
        Ok(links)
    }
    #[test]
    fn a_supplied_example_cannot_install_an_active_review_application() -> Result<()> {
        let mut case = crate::showcase::workflow()?;
        case.showcase["artifacts"][0]["id"] = serde_json::json!("review-application-json");
        let parser = WorkflowMarkdownParser::without_glossary()
            .for_offline()
            .with_showcase(serde_json::to_vec(&case.showcase)?);
        let markdown =
            "+++\ntitle='Review'\ndescription='Review'\nslug=''\n+++\n:::native-showcase\n:::\n";
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources("<html></html>", markdown),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn native_example_downloads_are_exact_and_planned_at_each_page_depth() -> Result<()> {
        let original = "<&\r\nΔ";
        let id = "native-result";
        let artifact_path = format!("showcase/{}.txt", regen_core::sha256(id.as_bytes()));
        let example = serde_json::json!({"format":"regen.static-showcase/1","title":"Native result",
            "summary":"Exact supplied content","artifacts":[{"id":id,"label":"Exact result","role":"evidence",
            "media_type":"text/plain","content":original,"sha256":regen_core::sha256(original.as_bytes())}],
            "relations":[],"notes":[]});
        let parser = WorkflowMarkdownParser::without_glossary()
            .for_offline()
            .with_showcase(serde_json::to_vec(&example)?);
        for slug in ["", "nested/view"] {
            let markdown = format!(
                "+++\ntitle='Native result'\ndescription='Inspect exact bytes'\nslug='{slug}'\n+++\n:::native-showcase\n:::\n"
            );
            let shell = "<!doctype html><html><body>{{ page.data.body_html | safe }}</body></html>";
            let mut originals = sources(shell, &markdown);
            if !slug.is_empty() {
                originals.last_mut().context("example source")?.path =
                    "content/en/pages/example.md".into();
                originals.push(SourceFile { path:"content/en/pages/index.md".into(),
                    bytes:b"+++\ntitle='Home'\ndescription='Native examples'\nslug=''\n+++\nNative examples.\n".to_vec() });
            }
            let result = render(
                &parser,
                CONFIG.as_bytes(),
                originals,
                Vec::new(),
                None,
                true,
            )?;
            assert_eq!(
                result
                    .products
                    .iter()
                    .find(|product| product.destination == artifact_path)
                    .context("planned exact artifact")?
                    .bytes,
                original.as_bytes()
            );
            let page_path = if slug.is_empty() {
                "index.html".into()
            } else {
                format!("{slug}/index.html")
            };
            let page = std::str::from_utf8(
                &result
                    .products
                    .iter()
                    .find(|product| product.destination == page_path)
                    .context("native page")?
                    .bytes,
            )?;
            let href = if slug.is_empty() {
                artifact_path.clone()
            } else {
                format!("../../{artifact_path}")
            };
            assert!(page.contains(&format!("href=\"{href}\"")));
        }
        Ok(())
    }
    #[test]
    fn page_source_download_retains_exact_bytes_and_refuses_shadowing() -> Result<()> {
        let source = "+++\r\ntitle='Résumé'\r\ndescription='Original bytes'\r\nslug=''\r\n+++\r\n## Source\r\n\r\nText with trailing space \t \r\n";
        let shell = "<!doctype html><html><body><a href=\"{{ page.data.source_href }}\" download>Source</a><code>{{ page.data.source_sha256 }}</code>{{ page.data.toc_html | safe }}{{ page.data.body_html | safe }}</body></html>";
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let result = render(
            &parser,
            CONFIG.as_bytes(),
            sources(shell, source),
            Vec::new(),
            None,
            true,
        )?;
        let original = result
            .products
            .iter()
            .find(|p| p.destination == "sources/content/en/pages/index.md")
            .context("original Markdown download")?;
        assert_eq!(original.bytes, source.as_bytes());
        let html = std::str::from_utf8(
            &result
                .products
                .iter()
                .find(|p| p.destination == "index.html")
                .context("rendered page")?
                .bytes,
        )?;
        assert!(html.contains(&regen_core::sha256(source.as_bytes())));
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources(shell, source),
                vec![SourceFile {
                    path: "sources/content/en/pages/index.md".into(),
                    bytes: b"shadow".to_vec()
                }],
                None,
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn api_navigation_requires_explicit_composition_and_keeps_source_downloads() -> Result<()> {
        let source = "+++\ntitle='API navigation'\ndescription='Explicit sibling portal'\nslug=''\n+++\nText";
        let shell = "<!doctype html><html><body>{% if page.data.docs_api_href is defined %}<a href=\"{{ page.data.docs_api_href }}\">API</a>{% endif %}{{ page.data.body_html | safe }}</body></html>";
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let standalone = render(
            &parser,
            CONFIG.as_bytes(),
            sources(shell, source),
            Vec::new(),
            None,
            true,
        )?;
        let html = &standalone
            .products
            .iter()
            .find(|p| p.destination == "index.html")
            .context("page")?
            .bytes;
        assert!(navigation_hrefs(html)?.is_empty());
        let invalid = format!("api_reference='../api/index.html'\n{CONFIG}");
        assert!(
            render(
                &parser,
                invalid.as_bytes(),
                sources(shell, source),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        let composed =
            format!("composition_base_url='https://example.invalid/workflow/manual/'\n{invalid}");
        let result = render(
            &parser,
            composed.as_bytes(),
            sources(shell, source),
            Vec::new(),
            None,
            true,
        )?;
        let html = &result
            .products
            .iter()
            .find(|p| p.destination == "index.html")
            .context("page")?
            .bytes;
        assert_eq!(
            navigation_hrefs(html)?
                .iter()
                .map(|href| href.strip_prefix("./").unwrap_or(href))
                .collect::<Vec<_>>(),
            vec!["../api/index.html"]
        );
        assert_eq!(
            result
                .products
                .iter()
                .find(|p| p.destination == "sources/content/en/pages/index.md")
                .context("composed source download")?
                .bytes,
            source.as_bytes()
        );
        Ok(())
    }

    #[test]
    fn composed_root_navigation_is_explicit_and_never_supplies_resource_bytes() -> Result<()> {
        let page = "+++\ntitle='Root entry'\ndescription='Owned siblings'\nslug=''\n+++\nText";
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let shell = "<!doctype html><html><body><a href=\"sibling/index.html#item\">Sibling</a></body></html>";
        let root = format!("composition_base_url='https://example.invalid/'\n{CONFIG}");
        assert!(
            render(
                &parser,
                root.as_bytes(),
                sources(shell, page),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        let declaration = "external_navigation=['sibling/index.html']\n";
        let composed = format!("{declaration}{root}");
        let result = render(
            &parser,
            composed.as_bytes(),
            sources(shell, page),
            Vec::new(),
            None,
            true,
        )?;
        assert!(
            !result
                .products
                .iter()
                .any(|product| product.destination == "sibling/index.html")
        );
        let html = &result
            .products
            .iter()
            .find(|product| product.destination == "index.html")
            .context("entry page")?
            .bytes;
        assert!(std::str::from_utf8(html)?.contains("sibling/index.html#item"));
        for invalid in [
            "<!doctype html><html><body><script src=\"sibling/index.html\"></script></body></html>",
            "<!doctype html><html><body><a href=\"missing/index.html\">Undeclared</a></body></html>",
        ] {
            assert!(
                render(
                    &parser,
                    composed.as_bytes(),
                    sources(invalid, page),
                    Vec::new(),
                    None,
                    true
                )
                .is_err()
            );
        }
        assert!(
            render(
                &parser,
                format!("{declaration}{CONFIG}").as_bytes(),
                sources(shell, page),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn offline_exact_static_inventory_and_escaped_title() -> Result<()> {
        let source = "+++\ntitle = '<img onerror=alert(1)>'\ndescription = 'A bounded document'\nslug = ''\n+++\nText";
        let shell = "<!doctype html><html><head><title>{{ page.title }}</title><link rel=\"stylesheet\" href=\"./empty.css\"></head><body>{{ page.data.body_html | safe }}</body></html>";
        let result = render(
            &WorkflowMarkdownParser::without_glossary().for_offline(),
            CONFIG.as_bytes(),
            sources(shell, source),
            vec![SourceFile {
                path: "empty.css".into(),
                bytes: Vec::new(),
            }],
            None,
            true,
        )?;
        let page = result
            .products
            .iter()
            .find(|p| p.destination == "index.html")
            .context("missing page")?;
        let html = std::str::from_utf8(&page.bytes)?;
        assert!(html.contains("&lt;img"));
        assert!(!html.contains("<img onerror"));
        assert!(
            result
                .products
                .iter()
                .any(|p| p.destination == "empty.css" && p.bytes.is_empty())
        );
        let inventory = result
            .products
            .iter()
            .find(|p| p.destination == "regen-manifest.json")
            .context("missing final inventory")?;
        let manifest: serde_json::Value = serde_json::from_slice(&inventory.bytes)?;
        assert_eq!(
            manifest["files"].as_array().unwrap().len() + 1,
            result.products.len()
        );
        Ok(())
    }
    #[test]
    fn composed_navigation_keeps_resource_and_standalone_boundaries() -> Result<()> {
        let page = "+++\ntitle='Example'\ndescription='Bounded'\nslug=''\n+++\nText";
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let shell = "<!doctype html><html><body><a href=\"../api/index.html#item\">Sibling API</a></body></html>";
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources(shell, page),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        let composed = format!("composition_base_url='https://example.invalid/guide/'\n{CONFIG}");
        let result = render(
            &parser,
            composed.as_bytes(),
            sources(shell, page),
            Vec::new(),
            None,
            true,
        )?;
        let html = &result
            .products
            .iter()
            .find(|p| p.destination == "index.html")
            .context("missing composed page")?
            .bytes;
        assert!(std::str::from_utf8(html)?.contains("href=\"../api/index.html#item\""));
        assert!(
            !result
                .products
                .iter()
                .any(|p| p.destination == "offline-packet.json")
        );
        for invalid in [
            "<a href=\"missing.html\">Missing component page</a>",
            "<script src=\"../api/script.js\"></script>",
        ] {
            assert!(
                render(
                    &parser,
                    composed.as_bytes(),
                    sources(invalid, page),
                    Vec::new(),
                    None,
                    true
                )
                .is_err()
            );
        }
        assert!(
            render(
                &parser,
                composed.as_bytes(),
                sources(shell, page),
                Vec::new(),
                None,
                false
            )
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn large_static_reviews_keep_connected_fragments_without_a_full_trace_dom() -> Result<()> {
        let page = "+++\ntitle='Review'\ndescription='Bounded static review'\nslug=''\n+++\n[Legacy target](/workflow/assets/review.html#legacy)\n";
        let mut review =
            b"<!doctype html><html><body><a name='legacy'></a><div id='visible'>".to_vec();
        review.extend(std::iter::repeat_n(b'x', 600_000));
        review.extend_from_slice(
            b"</div><template><p id='inert'>Not a document target</p></template></body></html>",
        );
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        let result = render(
            &parser,
            CONFIG.as_bytes(),
            sources(
                "<!doctype html><html><body>{{ page.data.body_html | safe }}</body></html>",
                page,
            ),
            vec![SourceFile {
                path: "assets/review.html".into(),
                bytes: review.clone(),
            }],
            None,
            true,
        )?;
        assert_eq!(
            result
                .products
                .iter()
                .find(|product| product.destination == "assets/review.html")
                .context("exact static review")?
                .bytes,
            review
        );
        let invalid = page.replace("#legacy", "#inert");
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources(
                    "<!doctype html><html><body>{{ page.data.body_html | safe }}</body></html>",
                    &invalid
                ),
                vec![SourceFile {
                    path: "assets/review.html".into(),
                    bytes: review
                }],
                None,
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn the_inventory_records_what_term_annotation_did() -> Result<()> {
        let glossary = serde_json::to_vec(
            &serde_json::json!({"format":"regen.glossary/1","id":"synthetic",
            "title":"Synthetic","language":"en","entries":[{"id":"evidence","term":"evidence","forms":{},
            "match":"auto","definition":"A bounded record.","domains":[],"level":"basic","related":[]}]}),
        )?;
        let parser = crate::parser_from_glossary_bytes(&glossary)?.for_offline();
        let page = "+++\ntitle='Example'\ndescription='Bounded'\nslug=''\n+++\nThe evidence, the `evidence` and the evidence.\n";
        let shell = "<!doctype html><html><body>{{ page.data.body_html | safe }}</body></html>";
        let result = render(
            &parser,
            CONFIG.as_bytes(),
            sources(shell, page),
            Vec::new(),
            None,
            true,
        )?;
        let html = std::str::from_utf8(
            &result
                .products
                .iter()
                .find(|p| p.destination == "index.html")
                .context("page")?
                .bytes,
        )?;
        assert!(html.contains("<p>The <span class=\"regen-term\" data-term=\"evidence\">evidence</span>, the <code>evidence</code> and"), "{html}");
        let inventory = result
            .products
            .iter()
            .find(|p| p.destination == "regen-manifest.json")
            .context("final inventory")?;
        let record: serde_json::Value = serde_json::from_slice(&inventory.bytes)?;
        let glossary = &record["glossary"];
        assert_eq!(
            (glossary["id"].as_str(), glossary["entries"].as_u64()),
            (Some("synthetic"), Some(1))
        );
        assert_eq!(
            glossary["annotations"],
            serde_json::json!([{"page":"content/en/pages/index.md","terms":2,"references":0,"protected":0,"entries":1}])
        );
        assert_eq!(glossary["diagnostics"], serde_json::json!([]));
        assert_eq!(glossary["data"]["destination"], "regen-terms-data.js");
        assert_eq!(result.glossary.as_ref(), Some(glossary));
        Ok(())
    }

    #[test]
    fn missing_resources_duplicate_outputs_and_bad_markdown_fail_closed() {
        let page = "+++\ntitle='Example'\ndescription='Bounded'\nslug=''\n+++\nText";
        let parser = WorkflowMarkdownParser::without_glossary().for_offline();
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources("<link rel=\"stylesheet\" href=\"missing.css\">", page),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources("<p>{{ page.title }}</p>", page),
                vec![SourceFile {
                    path: "index.html".into(),
                    bytes: Vec::new()
                }],
                None,
                true
            )
            .is_err()
        );
        assert!(
            render(
                &parser,
                CONFIG.as_bytes(),
                sources("<p>{{ page.title }}</p>", "+++\ntitle='unterminated"),
                Vec::new(),
                None,
                true
            )
            .is_err()
        );
    }
}
