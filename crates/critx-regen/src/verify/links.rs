//! Inspect connected `ReGen` DOMs and literal stylesheet references. Resolution
//! uses only inventory keys; even an absolute suite URL never selects a reader.
use super::Manual;
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use regen_core::{NeverCancel, contracts::Limits};
use regen_render::html::{self, DomNode, NodeValue};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

#[derive(Default)]
pub(super) struct Index {
    documents: BTreeMap<String, Document>,
    retained: usize,
    counts: Counts,
}

#[derive(Default)]
struct Document {
    ids: BTreeSet<String>,
    references: Vec<(String, bool)>,
}

#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Counts {
    verified_local: usize,
    verified_suite: usize,
    cross_manual: usize,
    external_not_fetched: usize,
    embedded: usize,
    stylesheet_context: usize,
}

impl Index {
    pub(super) fn index(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut document = Document::default();
        match critx_regen::site::media_type(&name.to_ascii_lowercase()) {
            "text/css" => self.css(&mut document, std::str::from_utf8(bytes)?)?,
            "text/html" | "image/svg+xml" => {
                let parsed = html::parse(
                    bytes,
                    "manual",
                    &html::ParsePolicy::document_recovery(),
                    &Limits::bounded(),
                    &NeverCancel,
                )?;
                self.visit(&mut document, parsed.tree(), true)?;
            }
            _ => return Ok(()),
        }
        self.documents.insert(name.to_owned(), document);
        Ok(())
    }

    fn charge(&mut self, value: &str) -> Result<()> {
        // Include storage for each row so a flood of tiny attributes is bounded too.
        self.retained += 128 + value.len();
        ensure!(
            self.retained <= 64 * 1024 * 1024,
            "reference index exceeds 64 MiB"
        );
        Ok(())
    }

    fn reference(&mut self, doc: &mut Document, raw: &str, navigation: bool) -> Result<()> {
        let raw = raw.trim_ascii();
        if raw.starts_with("data:") {
            ensure!(raw.contains(','), "invalid embedded URI");
            self.counts.embedded += 1;
        } else {
            ensure!(
                raw.len() <= 65536
                    && !raw.contains(['\\', '\u{fffd}'])
                    && !raw.chars().any(char::is_control),
                "unsafe or oversized reference"
            );
            self.charge(raw)?;
            doc.references.push((raw.to_owned(), navigation));
        }
        Ok(())
    }

    fn srcset(&mut self, doc: &mut Document, mut value: &str) -> Result<()> {
        loop {
            let candidate = value.trim_ascii_start();
            // A URL token extends to ASCII whitespace. Only trailing commas
            // terminate a descriptor-free candidate (including data URLs).
            let end = candidate
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(candidate.len());
            let (token, rest) = candidate.split_at(end);
            let url = token.trim_end_matches(',');
            ensure!(!url.is_empty(), "empty srcset candidate");
            self.reference(doc, url, false)?;
            if token.len() == url.len() {
                // In the descriptor tokenizer commas inside parentheses are data.
                let mut parens = false;
                let Some((_, next)) = rest.split_once(|c| match c {
                    '(' => {
                        parens = true;
                        false
                    }
                    ')' => {
                        parens = false;
                        false
                    }
                    _ => c == ',' && !parens,
                }) else {
                    return Ok(());
                };
                value = next;
            } else {
                value = rest;
            }
            if value.trim_ascii_start().is_empty() {
                return Ok(());
            }
        }
    }

    fn visit(&mut self, doc: &mut Document, node: &DomNode, collect_ids: bool) -> Result<()> {
        if let NodeValue::Element {
            local,
            namespace,
            attributes,
        } = &node.value
        {
            let tag = local.as_str();
            let attr = |key| {
                attributes
                    .iter()
                    .find(|(_, k, _)| k == key)
                    .map(|(_, _, v)| v.as_str())
            };
            ensure!(
                tag != "base"
                    && attr("srcdoc").is_none()
                    && !(tag == "meta"
                        && attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh"))),
                "ambient base, nested document or redirect"
            );
            let metadata = tag == "link"
                && attr("rel").is_some_and(|rel| {
                    rel.eq_ignore_ascii_case("canonical") || rel.eq_ignore_ascii_case("alternate")
                });
            for (ns, key, value) in attributes {
                match key.as_str() {
                    "id" | "name"
                        if collect_ids
                            && ns.is_empty()
                            && (key == "id"
                                || (tag == "a" && namespace == "http://www.w3.org/1999/xhtml")) =>
                    {
                        self.charge(value)?;
                        doc.ids.insert(value.clone());
                    }
                    "href" | "xlink:href" => self.reference(
                        doc,
                        value,
                        metadata || (matches!(tag, "a" | "area") && attr("download").is_none()),
                    )?,
                    "src" | "poster" | "data" | "action" | "formaction" | "data-search-index" => {
                        self.reference(doc, value, false)?;
                    }
                    "srcset" | "imagesrcset" => self.srcset(doc, value)?,
                    "style" | "fill" | "stroke" | "mask" | "filter" | "clip-path" | "cursor"
                    | "marker-start" | "marker-mid" | "marker-end" => self.css(doc, value)?,
                    _ => (),
                }
            }
            if tag == "style" {
                for child in &node.children {
                    if let NodeValue::Text { text } = &child.value {
                        self.css(doc, text)?;
                    }
                }
            }
        }
        for child in &node.children {
            self.visit(doc, child, collect_ids)?;
        }
        // A template's detached tree does not supply document fragment targets,
        // while its static references still belong to the verified closure.
        if let Some(template) = &node.template {
            self.visit(doc, template, false)?;
        }
        Ok(())
    }

    fn css(&mut self, doc: &mut Document, mut text: &str) -> Result<()> {
        // Only strings directly inside image-set() are image references.
        // Nested functions such as type("image/png") have their own grammar.
        let mut functions = Vec::new();
        while !text.is_empty() {
            text = spacing(text)?;
            if text.starts_with(['\'', '"']) {
                let (literal, rest) = quoted(text)?;
                if functions.last() == Some(&true) {
                    self.reference(doc, literal, false)?;
                }
                text = rest;
                continue;
            }
            let end = text
                .find(|c: char| !c.is_alphanumeric() && !"@_-".contains(c))
                .unwrap_or(text.len());
            let (word, rest) = text.split_at(end);
            text = rest;
            if word.eq_ignore_ascii_case("@import") {
                text = spacing(text)?;
                if text.starts_with(['\'', '"']) {
                    let (url, rest) = quoted(text)?;
                    self.reference(doc, url, false)?;
                    text = rest;
                }
            } else if word.eq_ignore_ascii_case("url")
                && let Some(value) = text.strip_prefix('(')
            {
                let value = spacing(value)?;
                let url;
                if value.starts_with(['\'', '"']) {
                    let (quoted_url, rest) = quoted(value)?;
                    url = quoted_url;
                    text = spacing(rest)?
                        .strip_prefix(')')
                        .context("malformed CSS URL")?;
                } else {
                    (url, text) = value.split_once(')').context("unterminated CSS URL")?;
                }
                self.reference(doc, url, false)?;
            } else if let Some(rest) = text.strip_prefix('(') {
                ensure!(functions.len() < 256, "CSS function nesting exceeds 256");
                functions.push(
                    word.eq_ignore_ascii_case("image-set")
                        || word.eq_ignore_ascii_case("-webkit-image-set"),
                );
                text = rest;
            } else if let Some(rest) = text.strip_prefix(')') {
                functions.pop();
                text = rest;
            } else if word.is_empty() {
                let mut chars = text.chars();
                ensure!(
                    chars.next() != Some('\\'),
                    "unsupported escaped CSS identifier"
                );
                text = chars.as_str();
            }
        }
        Ok(())
    }
}

fn spacing(mut text: &str) -> Result<&str> {
    loop {
        text = text.trim_ascii_start();
        let Some(comment) = text.strip_prefix("/*") else {
            return Ok(text);
        };
        (_, text) = comment
            .split_once("*/")
            .context("unterminated CSS comment")?;
    }
}

fn quoted(text: &str) -> Result<(&str, &str)> {
    let mut chars = text.char_indices();
    let (_, quote) = chars.next().context("missing CSS string")?;
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            return Ok((
                text.get(quote.len_utf8()..i)
                    .context("invalid CSS string")?,
                chars.as_str(),
            ));
        }
    }
    bail!("unterminated CSS string")
}

fn decode_path(path: &str) -> Result<std::borrow::Cow<'_, str>> {
    ensure!(
        !path.contains("%2F") && !path.contains("%2f"),
        "encoded separator"
    );
    Ok(percent_decode_str(path).decode_utf8()?)
}

pub(super) fn check(manual: &Manual, manuals: &[Manual]) -> Result<Counts> {
    let mut counts = manual.links.counts;
    for (name, doc) in &manual.links.documents {
        // A nonportable first segment makes an attempted escape visible even
        // when URL normalization would clamp parent steps at the file root.
        let base = Url::parse(&format!("file:///!/{name}"))?;
        for (i, (raw, navigation)) in doc.references.iter().enumerate() {
            resolve(manual, manuals, &base, raw, *navigation, &mut counts)
                .with_context(|| format!("{}: {name}: reference {}", manual.mount, i + 1))?;
        }
    }
    Ok(counts)
}

fn resolve(
    manual: &Manual,
    manuals: &[Manual],
    base: &Url,
    raw: &str,
    navigation: bool,
    counts: &mut Counts,
) -> Result<()> {
    let path = raw.split(['?', '#']).next().unwrap_or_default();
    ensure!(!path.starts_with("//"), "network-relative URL");
    let url = if path.starts_with('/') {
        ensure!(
            !manual.prefix.is_empty(),
            "root-relative URL in an offline manual"
        );
        Url::parse("https://critx.ai/")?.join(raw)?
    } else {
        base.join(raw)?
    };
    let fragment = url.fragment().unwrap_or_default();
    let (owner, mut target) = if url.scheme() == "file" {
        ensure!(
            !path.contains(['!', ':']),
            "absolute file URL or unsafe path"
        );
        let relative = url
            .path()
            .strip_prefix("/!/")
            .context("reference escapes the manual")?;
        counts.verified_local += 1;
        (manual, decode_path(relative)?.into_owned())
    } else {
        ensure!(
            matches!(url.scheme(), "http" | "https" | "mailto")
                && url.username().is_empty()
                && url.password().is_none(),
            "unsupported URL"
        );
        let suite =
            url.scheme() == "https" && url.host_str() == Some("critx.ai") && url.port().is_none();
        let route = suite.then(|| decode_path(url.path())).transpose()?;
        let local = route.as_deref().and_then(|path| {
            manuals.iter().find_map(|m| {
                let tail = path.strip_prefix(&m.mount)?;
                (tail.is_empty() || tail.starts_with('/')).then_some((m, tail))
            })
        });
        let Some((owner, suffix)) = local else {
            ensure!(
                navigation && (!path.starts_with('/') || raw == "/"),
                "external dependency or unknown absolute path"
            );
            counts.external_not_fetched += 1;
            return Ok(());
        };
        ensure!(
            navigation || (path.starts_with('/') && owner.mount == manual.mount),
            "remote rendering dependency"
        );
        counts.verified_suite += 1;
        counts.cross_manual += usize::from(owner.mount != manual.mount);
        (
            owner,
            format!(
                "{}{}",
                owner.prefix,
                suffix.strip_prefix('/').unwrap_or(suffix)
            ),
        )
    };
    if target.is_empty() || target.ends_with('/') {
        target.push_str("index.html");
    }
    ensure!(owner.files.contains(&target), "missing target");
    if !fragment.is_empty() {
        let media = critx_regen::site::media_type(&target.to_ascii_lowercase());
        if path.is_empty() && media == "text/css" {
            counts.verified_local -= 1;
            counts.stylesheet_context += 1;
        } else if let Some(doc) = owner.links.documents.get(&target) {
            ensure!(has_fragment(doc, media, fragment), "missing fragment");
        }
    }
    Ok(())
}

fn has_fragment(doc: &Document, media: &str, fragment: &str) -> bool {
    // Match WHATWG HTML "find a potential indicated element": raw ID before
    // percent-decoded ID, plus ASCII case-insensitive `#top` on HTML documents.
    doc.ids.contains(fragment)
        || (fragment.contains('%')
            && percent_decode_str(fragment)
                .decode_utf8()
                .is_ok_and(|decoded| doc.ids.contains(decoded.as_ref())))
        || (media == "text/html" && fragment.eq_ignore_ascii_case("top"))
}
