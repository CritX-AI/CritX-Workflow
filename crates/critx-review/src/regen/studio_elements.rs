// SPDX-License-Identifier: Apache-2.0
//! Parser-backed Markdown sub-block targets. Padded table cells have HTML but no source target.
use super::{Draft, invalid};
use pulldown_cmark::{Event, Tag, TagEnd};
use regen_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{borrow::Cow, ops::Range};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Cell,
    Row,
    Item,
}

#[derive(Clone, Copy)]
enum Shape {
    Cell { row: usize },
    Row { width: usize, header: bool },
    Item { depth: usize },
}

pub(super) struct Element {
    pub(super) id: String,
    pub(super) kind: Kind,
    pub(super) bytes: Range<usize>,
    ordinal: usize,
    parent: Option<usize>,
    extent: Range<usize>,
    shape: Shape,
}

struct BlockElements {
    source: Vec<Element>,
    dom_count: usize,
}

#[derive(Default)]
pub(super) struct Index(Vec<BlockElements>);

fn horizontal(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

impl Index {
    pub(super) fn new(draft: &Draft<'_>) -> Self {
        let blocks = draft
            .blocks
            .iter()
            .map(|block| {
                let mut elements = Vec::new();
                let mut items = Vec::new();
                let (mut row, mut row_end, mut width, mut dom_count) = (0, 0, 0, 0);
                for (event, range) in &draft.events[block.events.clone()] {
                    let (kind, shape, bytes) = match event {
                        Event::Start(Tag::Table(alignments)) => {
                            width = alignments.len();
                            continue;
                        }
                        Event::Start(Tag::TableHead | Tag::TableRow) => {
                            row = elements.len();
                            row_end = range.end;
                            let header = matches!(event, Event::Start(Tag::TableHead));
                            let raw = draft.source[range.clone()].trim_end_matches(['\r', '\n']);
                            (
                                Kind::Row,
                                Shape::Row { width, header },
                                range.start..(range.start + raw.len()).min(block.bytes.end),
                            )
                        }
                        Event::Start(Tag::TableCell) => {
                            if range.is_empty() && range.start == row_end {
                                dom_count += 1;
                                continue;
                            }
                            let raw = &draft.source[range.clone()];
                            let content = raw.trim_start_matches(horizontal);
                            let start = range.end - content.len();
                            (
                                Kind::Cell,
                                Shape::Cell { row },
                                start..start + content.trim_end_matches(horizontal).len(),
                            )
                        }
                        Event::Start(Tag::Item) => {
                            let bytes = item_bytes(draft.source, range.clone());
                            (
                                Kind::Item,
                                Shape::Item {
                                    depth: items.len() + 1,
                                },
                                bytes,
                            )
                        }
                        Event::End(TagEnd::Item) => {
                            items.pop();
                            continue;
                        }
                        _ => continue,
                    };
                    dom_count += 1;
                    let parent = if kind == Kind::Cell {
                        Some(row)
                    } else {
                        items.last().copied()
                    };
                    if kind == Kind::Item {
                        items.push(elements.len());
                    }
                    elements.push(Element {
                        id: format!("{}-e{dom_count}", block.id),
                        kind,
                        bytes,
                        ordinal: dom_count,
                        parent,
                        extent: range.clone(),
                        shape,
                    });
                }
                BlockElements {
                    source: elements,
                    dom_count,
                }
            })
            .collect();
        Self(blocks)
    }

    pub(super) fn by_id(&self, block: usize, id: &str) -> Option<&Element> {
        let (_, index) = id.rsplit_once("-e")?;
        let ordinal = index.parse::<usize>().ok()?;
        let elements = &self.0[block].source;
        let element = &elements[elements
            .binary_search_by_key(&ordinal, |element| element.ordinal)
            .ok()?];
        (element.id == id).then_some(element)
    }

    pub(super) fn placed(
        &self,
        block: usize,
        bytes: &Range<usize>,
        kind: Option<Kind>,
    ) -> Option<&Element> {
        let elements = &self.0[block].source;
        let mut at = elements
            .partition_point(|element| element.bytes.start <= bytes.start)
            .checked_sub(1);
        while let Some(index) = at {
            let element = &elements[index];
            let matches = if let Some(kind) = kind {
                element.kind == kind && element.bytes == *bytes
            } else {
                bytes.end <= element.bytes.end
                    && (!bytes.is_empty()
                        || bytes.start < element.bytes.end
                        || element.bytes.is_empty())
            };
            if matches {
                return Some(element);
            }
            at = element.parent;
        }
        None
    }

    pub(super) fn view(&self, block: usize, source: &str) -> Vec<Value> {
        self.0[block].source.iter().map(|element| json!({
            "id": element.id, "kind": element.kind, "byte_start":element.bytes.start, "text": &source[element.bytes.clone()],
        })).collect()
    }

    // Only parser-generated open tags can match: draft HTML and attribute values have already been escaped.
    pub(super) fn html(&self, block: usize, html: String) -> String {
        let block = &self.0[block];
        if block.source.is_empty() {
            return html;
        }
        let mut tags = html.match_indices('<').filter_map(|(at, _)| {
            let rest = &html[at + 1..];
            [
                ("th", Kind::Cell),
                ("td", Kind::Cell),
                ("tr", Kind::Row),
                ("li", Kind::Item),
            ]
            .into_iter()
            .find_map(|(tag, kind)| {
                rest.strip_prefix(tag)
                    .filter(|tail| tail.starts_with([' ', '>']))
                    .map(|_| (at + 1 + tag.len(), kind))
            })
        });
        let mut out = String::with_capacity(html.len());
        let mut last = 0;
        let mut elements = block.source.iter().peekable();
        for ordinal in 1..=block.dom_count {
            let Some((at, kind)) = tags.next() else {
                return html;
            };
            let Some(element) = elements.next_if(|element| element.ordinal == ordinal) else {
                if kind != Kind::Cell {
                    return html;
                }
                continue;
            };
            if kind != element.kind {
                return html;
            }
            out.push_str(&html[last..at]);
            out.push_str(" data-studio-element=\"");
            out.push_str(&element.id);
            out.push('"');
            last = at;
        }
        if tags.next().is_some() {
            return html;
        }
        out.push_str(&html[last..]);
        out
    }

    pub(super) fn replacement<'a>(
        &self,
        source: &str,
        block: usize,
        element: &Element,
        text: &'a str,
    ) -> Result<Cow<'a, str>> {
        if element.kind != Kind::Item && text.contains(['\r', '\n']) {
            return Err(invalid("table edits must occupy a single line"));
        }
        let Shape::Cell { row } = element.shape else {
            return Ok(Cow::Borrowed(text));
        };
        let row = &self.0[block].source[row];
        let blank = text.trim_matches(horizontal).is_empty() && !element.bytes.is_empty();
        // Clearing a borderless edge needs an extra border pipe to keep an explicit empty cell.
        let left = blank
            && source[row.bytes.start..element.bytes.start]
                .trim_matches(horizontal)
                .is_empty();
        let right = blank
            && source[element.bytes.end..row.bytes.end]
                .trim_matches(horizontal)
                .is_empty();
        let escape = has_bare_pipe(text);
        let pad = text.ends_with('\\') && source[element.bytes.end..].starts_with('|');
        if !left && !right && !escape && !pad {
            return Ok(Cow::Borrowed(text));
        }
        let mut out = String::with_capacity(text.len() + 2);
        if left {
            out.push('|');
        }
        let mut backslash = false;
        for c in text.chars() {
            if c == '|' && !backslash {
                out.push('\\');
            }
            out.push(c);
            backslash = c == '\\';
        }
        if right {
            out.push('|');
        }
        if pad {
            out.push(' ');
        }
        Ok(Cow::Owned(out))
    }

    pub(super) fn validate_replacement(
        &self,
        before: &Draft<'_>,
        block: usize,
        element: &Element,
        after: &Draft<'_>,
        written: Range<usize>,
    ) -> Result<()> {
        let index = &after.index;
        let after_block = after.block_at(written.start);
        let new = index
            .0
            .get(after_block)
            .map_or(&[][..], |block| block.source.as_slice());
        let valid = match element.shape {
            Shape::Row { width, header } => {
                let old = source_columns(&before.source[element.bytes.clone()]);
                let count = source_columns(&after.source[written.clone()]);
                (old..=old.max(width)).contains(&count) && new.iter().any(|row| {
                    matches!(row.shape, Shape::Row { width: w, header: h } if w == width && h == header)
                        && row.bytes.start == written.start && written.end <= row.extent.end
                        && row.bytes.end == written.end.min(after.blocks[after_block].bytes.end)
                })
            }
            Shape::Cell { row } => {
                let old = &self.0[block].source;
                let old_row = &old[row];
                let column = element.ordinal - old_row.ordinal;
                new.iter().enumerate().any(|(r, row)| {
                    if !matches!((old_row.shape, row.shape), (Shape::Row { width: old_width, header: old_header }, Shape::Row { width, header }) if old_width == width && old_header == header)
                        || written.start < row.bytes.start || written.end > row.extent.end
                        || source_columns(&before.source[old_row.bytes.clone()]) != source_columns(&after.source[row.bytes.clone()]) {
                        return false;
                    }
                    new.get(r + column).is_some_and(|cell| {
                        matches!(cell.shape, Shape::Cell { row } if row == r)
                            && (cell.bytes.is_empty() || written.start <= cell.bytes.start && cell.bytes.end <= written.end)
                            && cell.extent.start <= written.end && written.start <= cell.extent.end
                    })
                })
            }
            Shape::Item { depth } => {
                let expected = item_bytes(after.source, written);
                let marker = item_marker(&before.source[element.bytes.clone()]);
                new.iter().any(|item| {
                    matches!(item.shape, Shape::Item { depth: d } if d == depth)
                        && item.bytes == expected
                        && marker.is_some()
                        && marker == item_marker(&after.source[item.bytes.clone()])
                })
            }
        };
        if valid {
            Ok(())
        } else {
            Err(invalid(match element.kind {
                Kind::Cell => "cell edit would change the table structure",
                Kind::Row => {
                    "row edit must preserve the table and its columns; escape literal pipes as \\|"
                }
                Kind::Item => "item edit must preserve its list marker, nesting and boundaries",
            }))
        }
    }
}

fn item_bytes(source: &str, range: Range<usize>) -> Range<usize> {
    let raw = &source[range.clone()];
    range.start
        ..range.start
            + raw
                .trim_end_matches(|c: char| c.is_ascii_whitespace())
                .len()
}

fn item_marker(raw: &str) -> Option<&str> {
    let body = raw.trim_start_matches(horizontal);
    let skip = raw.len() - body.len();
    let len = if body.starts_with(['-', '+', '*']) {
        1
    } else {
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || !body[digits..].starts_with(['.', ')']) {
            return None;
        }
        digits + 1
    };
    Some(&raw[..skip + len])
}

fn bare_pipes(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.match_indices('|')
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || text.as_bytes()[i - 1] != b'\\')
}

fn has_bare_pipe(text: &str) -> bool {
    bare_pipes(text).next().is_some()
}

fn source_columns(text: &str) -> usize {
    let text = text.trim_matches(horizontal);
    1 + bare_pipes(text)
        .filter(|&i| i != 0 && i + 1 != text.len())
        .count()
        - usize::from(text == "|")
}
