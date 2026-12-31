//! Reading copies only. Keep the download and all measurement inputs untouched.
use regen_render::syntax::{self, Class, Language};
use std::fmt::Write as _;

pub(super) fn shell(source: &str) -> String {
    syntax::highlight(Language::Shell, source).unwrap_or_else(|| syntax::escape(source))
}

// Take one contiguous prefix so that a long line cannot splice unrelated tokens
// together. Even one span per character stays below ReGen's span and byte caps.
pub(super) fn excerpt(path: &str, content: &str) -> String {
    let source: String = content
        .split_inclusive('\n')
        .take(28)
        .flat_map(str::chars)
        .take(28 * 120)
        .collect();
    let extension = path
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();
    let mut html = String::new();
    match extension.as_str() {
        "rst" => rst(&source, &mut html),
        "sysml" => sysml(&source, &mut html),
        "csv" => table(&source, ',', &mut html),
        "tsv" => table(&source, '\t', &mut html),
        ext => {
            let language = match ext {
                "reqif" | "xml" => Some(Language::Html),
                _ => Language::from_info(ext),
            };
            return language
                .and_then(|lang| syntax::highlight(lang, &source))
                .unwrap_or_else(|| syntax::escape(&source));
        }
    }
    html
}

fn token(out: &mut String, class: Class, text: &str) {
    let _ = write!(
        out,
        r#"<span class="{}">{}</span>"#,
        class.name(),
        syntax::escape(text)
    );
}

fn adornment(line: &str) -> bool {
    let line = line.trim();
    let mut chars = line.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    line.len() >= 3 && "=~^-*+#\"".contains(first) && chars.all(|c| c == first)
}

fn rst(source: &str, out: &mut String) {
    let mut lines = source.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let body = line.trim_start();
        out.push_str(&syntax::escape(line.split_at(line.len() - body.len()).0));
        if body.is_empty() {
            continue;
        }
        if adornment(body) || lines.peek().is_some_and(|next| adornment(next)) {
            token(out, Class::Section, body);
        } else if let Some(rest) = body.strip_prefix(".. ") {
            let name = rest.split(char::is_whitespace).next().unwrap_or_default();
            if name.ends_with("::") {
                let (directive, tail) = body.split_at(3 + name.len());
                token(out, Class::Kw, directive);
                inline(tail, out);
            } else {
                token(out, Class::Comment, body);
            }
        } else if let Some((field, value)) = body.strip_prefix(':').and_then(|s| s.split_once(':'))
            && (value.is_empty() || value.starts_with(char::is_whitespace))
            && !field.contains(char::is_whitespace)
        {
            let (key, value) = body.split_at(field.len() + 2);
            token(out, Class::Key, key);
            inline(value, out);
        } else {
            inline(body, out);
        }
    }
}

fn inline(mut text: &str, out: &mut String) {
    while let Some(start) = text.find([':', '`']) {
        let (plain, rest) = text.split_at(start);
        out.push_str(&syntax::escape(plain));
        if let Some((role, value)) = rest.strip_prefix(':').and_then(|s| s.split_once(':'))
            && value.starts_with('`')
            && !role.is_empty()
            && role.chars().all(|c| c.is_alphanumeric() || c == '-')
        {
            let (key, tail) = rest.split_at(role.len() + 2);
            token(out, Class::Kw, key);
            text = tail;
        } else if rest.starts_with('`') {
            let delimiter = if rest.starts_with("``") { "``" } else { "`" };
            let tail = rest.split_at(delimiter.len()).1;
            let end = tail
                .find(delimiter)
                .map_or(rest.len(), |n| n + 2 * delimiter.len());
            let (literal, tail) = rest.split_at(end);
            token(out, Class::Str, literal);
            text = tail;
        } else {
            out.push(':');
            text = rest.split_at(1).1;
        }
    }
    out.push_str(&syntax::escape(text));
}

fn sysml(mut text: &str, out: &mut String) {
    while let Some(c) = text.chars().next() {
        let (class, len) = if text.starts_with("//") {
            (Class::Comment, text.find('\n').unwrap_or(text.len()))
        } else if let Some(body) = text.strip_prefix("/*") {
            (
                Class::Comment,
                body.find("*/").map_or(text.len(), |n| n + 4),
            )
        } else if matches!(c, '"' | '\'') {
            let mut chars = text.chars().skip(1);
            let mut len = 1;
            while let Some(ch) = chars.next() {
                len += ch.len_utf8();
                if ch == c {
                    break;
                }
                if ch == '\\' {
                    len += chars.next().map_or(0, char::len_utf8);
                }
            }
            (if c == '"' { Class::Str } else { Class::Type }, len)
        } else if c.is_alphabetic() || c == '_' {
            let len = text
                .find(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .unwrap_or(text.len());
            let (word, tail) = text.split_at(len);
            match word {
                "package" | "part" | "port" | "requirement" | "attribute" | "subject" | "doc"
                | "satisfy" | "verify" | "in" | "out" | "ref" | "def" | "import" | "private"
                | "public" => token(out, Class::Kw, word),
                _ => out.push_str(&syntax::escape(word)),
            }
            text = tail;
            continue;
        } else if c.is_ascii_digit() {
            let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
            let mut len = digits(text);
            if let Some(fraction) = text.split_at(len).1.strip_prefix('.')
                && fraction.starts_with(|ch: char| ch.is_ascii_digit())
            {
                len += 1 + digits(fraction);
            }
            (Class::Num, len)
        } else if c.is_whitespace() {
            out.push(c);
            text = text.split_at(c.len_utf8()).1;
            continue;
        } else {
            (Class::Punct, c.len_utf8())
        };
        let (lexeme, tail) = text.split_at(len);
        token(out, class, lexeme);
        text = tail;
    }
}

fn table(source: &str, delimiter: char, out: &mut String) {
    let mut header = true;
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in source.char_indices().chain([(source.len(), '\0')]) {
        if c == '"' {
            // Doubled quotes toggle twice, keeping embedded delimiters in the field.
            quoted = !quoted;
        }
        if i < source.len() && (quoted || (c != delimiter && c != '\n')) {
            continue;
        }
        let (field, rest) = source.split_at(start).1.split_at(i - start);
        if !field.is_empty() {
            if header {
                token(out, Class::Key, field);
            } else if field.starts_with('"') {
                token(out, Class::Str, field);
            } else if field.trim().parse::<f64>().is_ok_and(f64::is_finite) {
                token(out, Class::Num, field);
            } else {
                out.push_str(&syntax::escape(field));
            }
        }
        if c == delimiter {
            token(out, Class::Punct, rest.split_at(1).0);
        } else if c == '\n' {
            out.push(c);
            header = false;
        }
        start = i + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_escape_once_and_preserve_every_character() {
        let examples: &[(&str, &str, &[&str])] = &[
            (
                "needs.rst",
                "Needs\n===\n.. req:: Gate\n  :id: A\n  :links: :need:`A` ``<script>&\"``\n.. note\n",
                &["section", "kw", "key", "str", "comment"],
            ),
            (
                "model.sysml",
                "package Δ { // line\n part def P { doc /* <script>& */ attribute v = \"\\\"\"; in x = 1.5; }}",
                &["kw", "comment", "str", "num", "punct"],
            ),
            (
                "exchange.reqif",
                "<!-- <script> --><tag attr=\"&amp;\">A &amp; B</tag>",
                &["comment", "tag", "attr"],
            ),
            (
                "table.csv",
                "id,content\r\n1,\"<script>,&\"\"\nλ\"\r\n",
                &["key", "punct", "num", "str"],
            ),
            (
                "table.tsv",
                "id\tcontent\n-2\t\"<script>&\"\n",
                &["key", "punct", "num", "str"],
            ),
        ];
        for &(path, source, classes) in examples {
            let html = excerpt(path, source);
            for class in classes {
                assert!(
                    html.contains(&format!("class=\"tk-{class}\"")),
                    "{path}: {html}"
                );
            }
            let escaped: String = html
                .split('<')
                .map(|s| s.split_once('>').map_or(s, |(_, text)| text))
                .collect();
            assert_eq!(escaped, syntax::escape(source), "{path}");
            assert!(
                !html.contains("<script>") && html.contains("&quot;") && html.contains("&amp;")
            );
        }
    }
}
