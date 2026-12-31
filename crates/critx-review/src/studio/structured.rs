//! Optional reading views of retained subjects. Source remains the annotation target.
use super::{
    BTreeMap, Bytes, Key, Result, Session, Value, argument, diagram, documents::Document, json,
};

/// Workflow supplies the case semantics. Lookups are restricted to reviewed originals.
pub trait CaseReader: std::fmt::Debug + Send + Sync {
    /// # Errors
    /// Refuses malformed cases. Missing bindings remain visible in the reading view.
    fn inspect(
        &self,
        path: &Key,
        bytes: &[u8],
        lookup: &dyn Fn(&Key) -> Option<Bytes>,
    ) -> Result<argument::ArgumentView>;
    /// # Errors
    /// Refuses an invalid descriptor. Only digest-matched members supply links.
    fn members(
        &self,
        path: &Key,
        bytes: &[u8],
        lookup: &dyn Fn(&Key) -> Option<Vec<u8>>,
    ) -> Result<Value>;
}

pub(super) struct Neighbors {
    pub sha256: super::Sha256Hex,
    pub links: Vec<(String, String)>,
}

impl Session {
    pub(super) fn neighbors(&self, subject: &super::Subject) -> Option<&[(String, String)]> {
        self.neighbors
            .get(&subject.path)
            .filter(|n| n.sha256 == subject.original.sha256)
            .map(|n| n.links.as_slice())
    }

    pub(super) fn enrich(
        &self,
        row: &mut Value,
        file: &Document,
        bytes: &[u8],
        files: &BTreeMap<Key, Document>,
    ) {
        let key = &file.subject.path;
        if let Some(links) = self
            .neighbors(&file.subject)
            .filter(|_| file.status != "deleted")
        {
            row["neighbors"] = json!(links);
        }
        if !row.get("kind").is_some_and(|v| v == "code") {
            return;
        }
        let name = key
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let suffix = name.rsplit_once('.').map_or("", |(_, ext)| ext);
        let data = match suffix {
            "svg" if bytes.len() <= 4 << 20 => json!({"kind":"svg"}),
            "csv" | "tsv" => {
                let delimiter = if suffix == "csv" { ',' } else { '\t' };
                table(bytes, delimiter).unwrap_or_else(|| {
                    json!({"error":"Check quoting and column counts. Table previews support up to 4 MiB and 128 columns."})
                })
            }
            _ => {
                let Some(record) = record(bytes) else { return };
                match record.get("format").and_then(Value::as_str) {
                    Some("critx.assurance-case/2") => {
                        if self.argument.is_none()
                            && let Some(host) = &self.reader
                        {
                            let lookup = |k: &Key| {
                                files
                                    .get(k)
                                    .filter(|f| f.status != "deleted")
                                    .map(|f| f.subject.original.clone())
                            };
                            row["argument"] = argument::render(host.inspect(key, bytes, &lookup));
                        }
                        return;
                    }
                    Some("critx.assurance-set/1") => {
                        let Some(host) = &self.reader else { return };
                        let lookup = |k: &Key| {
                            let doc = files.get(k).filter(|f| {
                                f.status != "deleted" && f.subject.original.byte_len <= 1 << 20
                            })?;
                            self.store.original(&doc.subject.original).ok()
                        };
                        match host.members(key, bytes, &lookup) {
                            Ok(set) => json!({"kind":"record","data":set}),
                            Err(e) => json!({"error":e.message}),
                        }
                    }
                    Some("regen.diagram/1") => match diagram::subject(bytes) {
                        Ok(html) => json!({"kind":"diagram","html":html}),
                        Err(e) => json!({"error":e.message}),
                    },
                    _ => json!({"kind":"record","data":record}),
                }
            }
        };
        row["preview"] = data;
    }
}

fn record(bytes: &[u8]) -> Option<Value> {
    let limits = critx_wire::JsonLimits {
        max_bytes: 16 << 20,
        max_depth: 48,
        max_nodes: 524_288,
        ..Default::default()
    };
    if !matches!(
        bytes.iter().find(|c| !c.is_ascii_whitespace()),
        Some(b'{' | b'[')
    ) {
        return None;
    }
    critx_wire::parse_bounded_json(bytes, limits).ok()
}

// Decode quoted fields including escaped quotes and embedded newlines. Validate
// the entire rectangular table even though the view keeps only its first 200 rows.
fn table(bytes: &[u8], delimiter: char) -> Option<Value> {
    if bytes.is_empty() || bytes.len() > 4 << 20 {
        return None;
    }
    let mut chars = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}')
        .chars()
        .peekable();
    let mut rows = Vec::new();
    let mut count = 0usize;
    let mut width = None;
    while chars.peek().is_some() {
        let mut row = Vec::new();
        loop {
            if row.len() >= 128 {
                return None;
            }
            let mut field = String::new();
            if chars.next_if_eq(&'"').is_some() {
                loop {
                    let c = chars.next()?;
                    if c == '"' && chars.next_if_eq(&'"').is_none() {
                        break;
                    }
                    field.push(c);
                }
            } else {
                while let Some(c) = chars.next_if(|&c| c != delimiter && !matches!(c, '\r' | '\n'))
                {
                    if c == '"' {
                        return None;
                    }
                    field.push(c);
                }
            }
            row.push(field);
            match chars.next() {
                Some(c) if c == delimiter => (),
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                    break;
                }
                Some('\n') | None => break,
                _ => return None,
            }
        }
        if *width.get_or_insert(row.len()) != row.len() {
            return None;
        }
        if count <= 200 {
            rows.push(row);
        }
        count += 1;
    }
    (count > 0).then(|| json!({"kind":"table","rows":rows,"count":count.saturating_sub(1)}))
}
