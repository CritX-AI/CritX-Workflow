//! Build the offline `ReGen` search index from the final article DOMs. Static
//! downloads and review HTML are separate products, never guide passages.
use super::capture;
use anyhow::{Context, Result, ensure};
use regen_core::{Cancellation, contracts::Limits};
use regen_render::{
    html::{self, DomNode, NodeValue},
    site::{Product, ResourceKind},
};
use std::collections::BTreeMap;

// The installed manual reader admits at most 8 MiB per file.
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Index {
    // Relative installed filename -> (navigation route, authored title).
    pages: BTreeMap<String, (String, String)>,
}

impl Index {
    pub(super) fn bind(
        &mut self,
        page: &mut crate::DocumentationPage,
        slug: &str,
        language: &str,
        default_language: &str,
        offline: bool,
    ) {
        let mut route = String::new();
        if language != default_language {
            route.push_str(language);
            route.push('/');
        }
        if !slug.is_empty() {
            route.push_str(slug);
            route.push('/');
        }
        let filename = format!("{route}index.html");
        if offline {
            route.clone_from(&filename);
        }
        page.data.insert("route".into(), route.clone().into());
        self.pages.insert(filename, (route, page.title.clone()));
    }

    pub(super) fn product(
        &self,
        products: &[Product],
        mount: &str,
        cancel: &dyn Cancellation,
    ) -> Result<Product> {
        let prefix = if mount.is_empty() {
            String::new()
        } else {
            format!("{mount}/")
        };
        let destination = format!("{prefix}assets/regen-search-data.js");
        let rendered: BTreeMap<_, _> = products
            .iter()
            .filter_map(|product| {
                product
                    .destination
                    .strip_prefix(&prefix)
                    .map(|name| (name, product))
            })
            .collect();
        let mut script = String::from("window.RegenGuideIndex = [");
        for (index, (file, (route, title))) in self.pages.iter().enumerate() {
            let page = rendered
                .get(file.as_str())
                .with_context(|| format!("missing rendered search page {file}"))?;
            let document = html::parse(
                &page.bytes,
                page.artifact.id(),
                &html::ParsePolicy::document_recovery(),
                &Limits::bounded(),
                cancel,
            )?;
            let mut rows = Vec::new();
            passages(document.tree(), false, false, &mut rows);
            ensure!(!rows.is_empty(), "missing searchable article in {file}");
            if index != 0 {
                script.push(',');
            }
            // Serialize text as data, including any code samples containing markup.
            let entry = serde_json::to_string(&(route, title, rows))?.replace('<', "\\u003c");
            ensure!(
                entry.len() + 3 <= MAX_BYTES.saturating_sub(script.len()),
                "manual search index exceeds 8 MiB"
            );
            script.push_str(&entry);
        }
        script.push_str("];\n");
        let asset = capture(&destination, ResourceKind::Asset, script.into_bytes())?;
        Ok(Product {
            destination,
            artifact: asset.artifact,
            bytes: asset.bytes,
        })
    }
}

// The live reader replaces static summaries, layout copies and diagram navigation.
// Keep passage candidates in sync with regen-search.js, including repeated text.
fn skip(node: &DomNode) -> bool {
    matches!(&node.value, NodeValue::Element { local, attributes, .. }
        if matches!(local.as_str(), "script" | "style" | "template" | "svg" | "nav" | "footer")
            || attributes.iter().any(|(_, name, value)| name == "class"
                && value.split_ascii_whitespace().any(|class| matches!(class,
                    "code-tools" | "doc-assurance-menu" | "trial-fallback"
                        | "rgd-description" | "rgd-map-bar" | "rgd-budget" | "rgd-parents"
                        | "rgd-role-key" | "rgd-case-key"))))
}

fn text_content(node: &DomNode, text: &mut String) {
    match &node.value {
        NodeValue::Text { text: part } => text.push_str(part),
        NodeValue::Element { local, .. } if local == "br" => text.push(' '),
        _ if !skip(node) => {
            for child in &node.children {
                text_content(child, text);
            }
        }
        _ => {}
    }
}

fn passages(
    node: &DomNode,
    parent_main: bool,
    mut article: bool,
    rows: &mut Vec<(String, String)>,
) {
    if skip(node) {
        return;
    }
    let mut main = false;
    if let NodeValue::Element {
        local, attributes, ..
    } = &node.value
    {
        main = local == "main";
        article |= local == "article"
            && (parent_main
                || attributes.iter().any(|(_, name, value)| {
                    name == "class"
                        && value
                            .split_ascii_whitespace()
                            .any(|class| class == "workflow-content")
                }));
        if article
            && matches!(
                local.as_str(),
                "h1" | "h2" | "h3" | "h4" | "p" | "li" | "td" | "dt" | "dd" | "pre"
            )
        {
            let mut text = String::new();
            text_content(node, &mut text);
            if !text.trim().is_empty() {
                rows.push((local.clone(), text));
            }
            // A paragraph inside a list item belongs to the same passage.
            return;
        }
    }
    for child in &node.children {
        passages(child, main, article, rows);
    }
}
