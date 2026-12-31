//! The renderer owns block HTML. The matching parser offset stream supplies editable leaf ranges.
use super::*;
use pulldown_cmark::{Event, Options, Parser};
use std::ops::Range;
#[path = "../regen/studio_elements.rs"]
mod elements;
pub(super) struct Draft<'a> {
    pub source: &'a str,
    plain: bool,
    blocks: Vec<Block>,
    events: Vec<(Event<'a>, Range<usize>)>,
    index: elements::Index,
}
struct Block {
    id: String,
    bytes: Range<usize>,
    events: Range<usize>,
    html: String,
    section: Option<String>,
}
impl<'a> Draft<'a> {
    pub fn file(path: &Key, bytes: &'a [u8]) -> Result<Self> {
        match documents::content(path, bytes) {
            documents::Content::Markdown(source) => Self::parse(source),
            documents::Content::Code(source) => Ok(Self::plain(source, bytes.len(), false)),
            documents::Content::Binary(_) => Ok(Self::plain("", bytes.len(), true)),
        }
    }

    pub fn text(path: &Key, bytes: &'a [u8]) -> Result<Self> {
        let draft = Self::file(path, bytes)?;
        if draft.binary() {
            return Err(invalid(
                "Choose a text file for editing or agent assistance.",
            ));
        }
        Ok(draft)
    }

    fn plain(source: &'a str, length: usize, binary: bool) -> Self {
        let mut blocks = Vec::new();
        let mut start = 0;
        let mut line = 1;
        loop {
            let end = if binary {
                length
            } else {
                let limit = source.floor_char_boundary((start + 8192).min(length));
                let chunk = source.get(start..limit).unwrap_or_default();
                let mut lines = chunk.match_indices('\n');
                let stop = lines.by_ref().nth(63).map(|(i, _)| i + 1);
                let size = stop
                    .or_else(|| {
                        (limit < length)
                            .then(|| chunk.rfind('\n').map(|i| i + 1))
                            .flatten()
                    })
                    .unwrap_or(chunk.len());
                start + size
            };
            blocks.push(Block {
                id: if binary {
                    "b1".into()
                } else {
                    format!("c{}", blocks.len() + 1)
                },
                bytes: start..end,
                events: line..line,
                html: String::new(),
                section: None,
            });
            if end == length {
                break;
            }
            line += source
                .get(start..end)
                .unwrap_or_default()
                .matches('\n')
                .count();
            start = end;
        }
        Self {
            source,
            plain: true,
            blocks,
            events: Vec::new(),
            index: elements::Index::default(),
        }
    }

    fn binary(&self) -> bool {
        self.plain && self.blocks.first().is_some_and(|b| b.id == "b1")
    }

    pub fn parse(source: &'a str) -> Result<Self> {
        let mut blocks = Vec::new();
        templates::render_blocks(source, &regen_core::NeverCancel, |b| {
            blocks.push(Block {
                id: b.id.into(),
                bytes: b.bytes,
                events: 0..0,
                html: b.html,
                section: b.section.map(str::to_owned),
            })
        })?;
        let opts =
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        let events: Vec<_> = Parser::new_ext(source, opts).into_offset_iter().collect();
        let mut start = 0;
        let mut depth = 0;
        let mut block = blocks.iter_mut();
        for (i, (e, _)) in events.iter().enumerate() {
            match e {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => (),
            };
            if depth == 0 {
                block
                    .next()
                    .ok_or_else(|| invalid("Block boundary mismatch"))?
                    .events = start..i + 1;
                start = i + 1;
            }
        }
        if block.next().is_some() {
            return Err(invalid("Block boundary mismatch"));
        }
        let mut d = Self {
            source,
            plain: false,
            blocks,
            events,
            index: Default::default(),
        };
        d.index = elements::Index::new(&d);
        Ok(d)
    }
    fn block_at(&self, pos: usize) -> usize {
        self.blocks
            .partition_point(|b| b.bytes.start <= pos)
            .saturating_sub(1)
    }
    fn lookup(&self, id: &str) -> Result<(usize, Option<&elements::Element>)> {
        let (block, el) = id.split_once("-e").map_or((id, false), |(b, _)| (b, true));
        let i = block
            .strip_prefix(['b', 'c'])
            .and_then(|s| s.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| self.blocks.get(i).is_some_and(|b| b.id == block))
            .ok_or_else(|| invalid("Unknown draft block"))?;
        Ok((
            i,
            if el && self.plain {
                return Err(invalid("Text blocks have no Markdown elements"));
            } else if el {
                Some(
                    self.index
                        .by_id(i, id)
                        .ok_or_else(|| invalid("Unknown draft element"))?,
                )
            } else {
                None
            },
        ))
    }
    pub fn range(&self, id: &str) -> Result<Range<usize>> {
        if id == "document" {
            return Ok(0..self
                .blocks
                .last()
                .filter(|_| self.binary())
                .map_or(self.source.len(), |b| b.bytes.end));
        }
        if self.plain
            && !self.binary()
            && let Some(span) = id.strip_prefix('s')
        {
            let (start, end) = span
                .split_once('-')
                .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
                .filter(|&(a, b)| self.source.get(a..b).is_some())
                .ok_or_else(|| invalid("Select a valid UTF-8 byte range"))?;
            return Ok(start..end);
        }
        let (i, el) = self.lookup(id)?;
        Ok(el.map_or_else(|| self.blocks[i].bytes.clone(), |e| e.bytes.clone()))
    }
    pub fn anchor(&self, id: &str, sub: &Subject) -> Result<Anchor> {
        let range = self.range(id)?;
        if self.binary() {
            return Ok(Anchor {
                document: sub.path.clone(),
                revision: sub.original.clone(),
                target: Target::Span {
                    span: Span {
                        start: 0,
                        end: sub.original.byte_len,
                    },
                },
            });
        }
        Ok(Anchor {
            document: sub.path.clone(),
            revision: sub.original.clone(),
            target: Target::Element {
                id: id.into(),
                sha256: critx_wire::sha256_hex(self.source[range.clone()].as_bytes()),
                span: Span {
                    start: range.start as u64,
                    end: range.end as u64,
                },
            },
        })
    }
    pub fn position(&self, r: &Range<usize>) -> Option<(&str, Option<&str>, &str)> {
        let i = self.block_at(r.start);
        let b = self.blocks.get(i)?;
        let last = &self.blocks[self.block_at(r.end.saturating_sub(1).max(r.start))];
        if self.plain {
            return Some((&b.id, None, &last.id));
        }
        Some((
            self.index
                .placed(i, r, None)
                .map_or(b.id.as_str(), |e| &e.id),
            b.section.as_deref(),
            &last.id,
        ))
    }
    pub fn view(&self) -> Vec<Value> {
        if self.plain {
            return self.blocks.iter().map(|b| json!({
                "id": b.id, "start": b.bytes.start, "end": b.bytes.end, "line": b.events.start,
                "text": self.source.get(b.bytes.clone()).unwrap_or_default(), "elements": []
            })).collect();
        }
        self.blocks.iter().enumerate().map(|(i,b)|json!({"id":b.id,"section":b.section,"start":b.bytes.start,"html":self.index.html(i,b.html.clone()),"text":self.source[b.bytes.clone()],"elements":self.index.view(i,self.source)})).collect()
    }
    pub fn replacement(&self, id: &str, text: &str) -> Result<String> {
        if self.plain {
            self.range(id)?;
            return Ok(text.into());
        }
        if id == "document" {
            return Ok(text.into());
        }
        let (i, el) = self.lookup(id)?;
        let Some(el) = el else { return Ok(text.into()) };
        let s = self.index.replacement(self.source, i, el, text)?;
        let mut after = self.source.to_owned();
        after.replace_range(el.bytes.clone(), &s);
        let next = Self::parse_owned_check(
            self,
            i,
            el,
            &after,
            el.bytes.start..el.bytes.start + s.len(),
        );
        next?;
        Ok(s.into_owned())
    }
    fn parse_owned_check(
        &self,
        i: usize,
        el: &elements::Element,
        after: &str,
        written: Range<usize>,
    ) -> Result<()> {
        let next = Draft::parse(after)?;
        self.index.validate_replacement(self, i, el, &next, written)
    }
}
#[cfg(test)]
#[path = "../regen/studio_elements_tests.rs"]
mod tests;
