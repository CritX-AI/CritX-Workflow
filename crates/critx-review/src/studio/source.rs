//! Presentation only. Targets always refer to the unmodified UTF-8 bytes.
use super::{Span, Value, json};
use regen_render::syntax::{Language, highlight as tokenize};

pub(super) fn highlight(path: &str, blocks: &mut [Value]) {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return;
    };
    // ReGen has no dedicated C, Lean or stylesheet scanner. Use shared
    // punctuation, literal and comment conventions for those reading views.
    let language = match ext.to_ascii_lowercase().as_str() {
        "xml" | "svg" | "xhtml" | "htm" => Language::Html,
        "c" | "h" | "cpp" | "hpp" | "cc" | "cxx" | "lean" => Language::Rust,
        "css" | "scss" => Language::TypeScript,
        suffix => match Language::from_info(suffix) {
            Some(lang) => lang,
            None => return,
        },
    };
    // Each chunk has at most 64 lines / 8192 bytes. Bound total added markup.
    let mut left = 8 << 20;
    for block in blocks {
        if let Some(text) = block.get("text").and_then(Value::as_str)
            && let Some(html) = tokenize(language, text)
        {
            if html.len() > left {
                break;
            }
            left -= html.len();
            if let Some(fields) = block.as_object_mut() {
                fields.insert("syntax".into(), Value::String(html));
            }
        }
    }
}

struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}
impl<'a> Lines<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Some(Self { text, starts })
    }
    fn context(&self, n: usize) -> Option<&str> {
        let start = *self.starts.get(n)?;
        let end = self.starts.get(n + 1).copied().unwrap_or(self.text.len());
        self.text
            .get(start..end)
            .filter(|s| !s.is_empty() && s.len() <= 2048)
    }
    fn passage(&self, span: &Span, added: bool) -> Option<Value> {
        let range = span.range(self.text.len())?;
        let line = self.starts.partition_point(|&i| i <= range.start);
        let last = self.starts.partition_point(|&i| i < range.end);
        let mut before = (line.saturating_sub(3)..line.saturating_sub(1))
            .rev()
            .map_while(|i| self.context(i))
            .collect::<Vec<_>>();
        before.reverse();
        let after = (last..last + 2)
            .map_while(|i| self.context(i))
            .collect::<Vec<_>>();
        Some(json!({"added":added,"span":span,"line":line,"last":last,
            "text":self.text.get(range)?,"before":before,"after":after}))
    }

    // Split the 256 KiB / 2,000 changed-line preview evenly between the
    // baseline and current text. Explicit review spans always stay intact.
    fn fallback(&self, start: usize, suffix: usize, added: bool) -> Option<Value> {
        let at = self.text.len() - suffix;
        let end = self
            .starts
            .get(self.starts.partition_point(|&i| i < at))
            .copied()
            .unwrap_or(self.text.len());
        if end <= start {
            return None;
        }
        let first = self.starts.partition_point(|&i| i < start);
        let line_limit = self.starts.get(first + 1_000).copied().unwrap_or(end);
        let shown = self
            .text
            .floor_char_boundary(end.min(line_limit).min(start.saturating_add(128 << 10)));
        let span = Span {
            start: start as u64,
            end: shown as u64,
        };
        let mut row = self.passage(&span, added)?;
        if shown < end {
            // The following lines still belong to the change, not its context.
            let fields = row.as_object_mut()?;
            fields.remove("after");
            fields.insert("truncated".into(), Value::Bool(true));
        }
        Some(row)
    }
}

pub(super) fn hunks(changes: &[(bool, Span)], bytes: &[u8], old: &[u8]) -> Value {
    let (Some(current), Some(previous)) = (Lines::new(bytes), Lines::new(old)) else {
        return Value::Null;
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = changes
        .iter()
        .filter(|(added, span)| seen.insert((*added, span.start, span.end)))
        .filter_map(|(added, span)| if *added { &current } else { &previous }.passage(span, *added))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        // Whole-document units have no spans. Exclude unchanged outer lines
        // without dropping CRs or mistaking a final newline for unchanged text.
        let preceding = old.iter().zip(bytes).take_while(|(a, b)| a == b).count();
        let start = old
            .get(..preceding)
            .and_then(|s| s.iter().rposition(|&b| b == b'\n'))
            .map_or(0, |i| i + 1);
        let suffix = old
            .iter()
            .rev()
            .zip(bytes.iter().rev())
            .take(old.len().min(bytes.len()) - start)
            .take_while(|(a, b)| a == b)
            .count();
        for (added, lines) in [(false, &previous), (true, &current)] {
            if let Some(row) = lines.fallback(start, suffix, added) {
                rows.push(row);
            }
        }
    }
    Value::Array(rows)
}

#[test]
fn whole_document_preview_limits_lines_and_preserves_utf8_offsets() {
    let old = format!("head\n{}", "old\n".repeat(1_001));
    let current = format!("head\nx{}", "é".repeat(65_536));
    let rows = hunks(&[], current.as_bytes(), old.as_bytes());
    assert_eq!(rows.pointer("/0/last"), Some(&json!(1_001)));
    assert_eq!(rows.pointer("/0/text"), Some(&json!("old\n".repeat(1_000))));
    assert_eq!(rows.pointer("/1/span/end"), Some(&json!(5 + 131_071)));
    assert_eq!(
        rows.pointer("/1/text"),
        Some(&json!(format!("x{}", "é".repeat(65_535))))
    );
    for row in rows.as_array().into_iter().flatten() {
        assert_eq!(row.get("truncated"), Some(&Value::Bool(true)));
        assert!(row.get("after").is_none());
    }
}
