//! Bounded line-oriented presentation of a baseline; not a byte-identity check.
use serde_json::{Value, json};
const MAX_DIFF_LINES: usize = 256;
const MAX_DIFF_BYTES: usize = 128 * 1024;
const MAX_DIFF_TEXT_BYTES: usize = 2048;
const DIFF_ENVELOPE_BYTES: usize = br#"{"status":"changed","truncated":false,"lines":[]}"#.len();
const MAX_DIFF_CELLS: usize = 200_000;
fn bounded_diff_text(value: &str) -> String {
    let mut end = value.len().min(MAX_DIFF_TEXT_BYTES);
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut result = value[..end].to_string();
    if end < value.len() {
        result.push('…');
    }
    result
}

fn diff_line(
    kind: &str,
    old_line: Option<usize>,
    new_line: Option<usize>,
    text: &str,
) -> (Value, bool) {
    (
        json!({
            "kind": kind,
            "old_line": old_line,
            "new_line": new_line,
            "text": bounded_diff_text(text),
        }),
        text.len() > MAX_DIFF_TEXT_BYTES,
    )
}

fn push_diff_line(lines: &mut Vec<Value>, bytes: &mut usize, value: Value) -> bool {
    let size = value.to_string().len() + usize::from(!lines.is_empty());
    if lines.len() >= MAX_DIFF_LINES || size > MAX_DIFF_BYTES.saturating_sub(*bytes) {
        return false;
    }
    *bytes += size;
    lines.push(value);
    true
}

fn replacement_diff(old: &[&str], new: &[&str]) -> Value {
    let mut lines = Vec::new();
    let mut bytes = DIFF_ENVELOPE_BYTES;
    let mut truncated = false;
    for (index, line) in old.iter().enumerate().take(MAX_DIFF_LINES / 2) {
        let (value, line_truncated) = diff_line("removed", Some(index + 1), None, line);
        truncated |= line_truncated;
        if !push_diff_line(&mut lines, &mut bytes, value) {
            truncated = true;
            break;
        }
    }
    if old.len() > MAX_DIFF_LINES / 2 {
        truncated = true;
    }
    for (index, line) in new.iter().enumerate().take(MAX_DIFF_LINES / 2) {
        let (value, line_truncated) = diff_line("added", None, Some(index + 1), line);
        truncated |= line_truncated;
        if !push_diff_line(&mut lines, &mut bytes, value) {
            truncated = true;
            break;
        }
    }
    if new.len() > MAX_DIFF_LINES / 2 {
        truncated = true;
    }
    json!({ "status": "changed", "truncated": truncated, "lines": lines })
}

/// Compute a bounded line diff. Dynamic programming is used only for a small
/// matrix; larger inputs receive a bounded replacement view instead of an
/// avoidable quadratic allocation or runtime.
pub fn diff_lines(old_text: &str, new_text: &str) -> Value {
    let old: Vec<&str> = old_text.lines().collect();
    let new: Vec<&str> = new_text.lines().collect();
    if old == new {
        return json!({ "status": "unchanged", "truncated": false, "lines": [] });
    }
    if old.len().saturating_mul(new.len()) > MAX_DIFF_CELLS {
        return replacement_diff(&old, &new);
    }

    let width = new.len() + 1;
    let mut lcs = vec![0u32; (old.len() + 1) * width];
    for old_index in (0..old.len()).rev() {
        for new_index in (0..new.len()).rev() {
            let index = old_index * width + new_index;
            lcs[index] = if old[old_index] == new[new_index] {
                1 + lcs[(old_index + 1) * width + new_index + 1]
            } else {
                lcs[(old_index + 1) * width + new_index].max(lcs[old_index * width + new_index + 1])
            };
        }
    }

    let mut old_index = 0usize;
    let mut new_index = 0usize;
    let mut lines = Vec::new();
    let mut bytes = DIFF_ENVELOPE_BYTES;
    let mut truncated = false;
    while old_index < old.len() || new_index < new.len() {
        let (value, line_truncated) =
            if old_index < old.len() && new_index < new.len() && old[old_index] == new[new_index] {
                let value = diff_line(
                    "context",
                    Some(old_index + 1),
                    Some(new_index + 1),
                    old[old_index],
                );
                old_index += 1;
                new_index += 1;
                value
            } else if new_index < new.len()
                && (old_index == old.len()
                    || lcs[old_index * width + new_index + 1]
                        >= lcs[(old_index + 1) * width + new_index])
            {
                let value = diff_line("added", None, Some(new_index + 1), new[new_index]);
                new_index += 1;
                value
            } else {
                let value = diff_line("removed", Some(old_index + 1), None, old[old_index]);
                old_index += 1;
                value
            };
        truncated |= line_truncated;
        if !push_diff_line(&mut lines, &mut bytes, value) {
            truncated = true;
            break;
        }
    }
    if old_index < old.len() || new_index < new.len() {
        truncated = true;
    }
    json!({ "status": "changed", "truncated": truncated, "lines": lines })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diff_budget_covers_removed_rows_and_json_encoding() -> Result<(), Box<dyn std::error::Error>>
    {
        let escaped = "\\".repeat(MAX_DIFF_TEXT_BYTES);
        let removed = format!("{escaped}\n").repeat(MAX_DIFF_LINES / 2);
        let replacement = "replacement\n".repeat(1600);
        let fallback = diff_lines(&removed, &replacement);
        assert_eq!(fallback["lines"][0]["text"], escaped);
        assert!(
            fallback["lines"]
                .as_array()
                .ok_or("missing diff lines")?
                .iter()
                .any(|line| line["kind"] == "added" && line["text"] == "replacement")
        );
        let small_matrix = diff_lines("old\n", &removed);
        assert_eq!(small_matrix["lines"][0]["text"], escaped);
        for diff in [fallback, small_matrix] {
            assert_eq!(diff["truncated"], true);
            assert!(serde_json::to_vec(&diff)?.len() <= MAX_DIFF_BYTES);
            assert!(diff["lines"].as_array().ok_or("missing diff lines")?.len() <= MAX_DIFF_LINES);
        }
        Ok(())
    }

    #[test]
    fn clipped_utf8_lines_are_reported_as_truncated() -> Result<(), Box<dyn std::error::Error>> {
        let line = "é".repeat(MAX_DIFF_TEXT_BYTES);
        let diff = diff_lines("old\n", &line);
        assert_eq!(diff["truncated"], true);
        let added = diff["lines"]
            .as_array()
            .ok_or("missing diff lines")?
            .iter()
            .find(|line| line["kind"] == "added")
            .ok_or("missing added line")?;
        assert_eq!(
            added["text"],
            format!("{}…", "é".repeat(MAX_DIFF_TEXT_BYTES / 2))
        );
        Ok(())
    }
}
