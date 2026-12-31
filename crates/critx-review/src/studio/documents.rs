//! The navigator indexes bindings, not file bodies. A switch reads only the selected originals.
use super::{
    BTreeMap, Bytes, Draft, Key, Originals, Result, Review, Span, Store, Subject, Target, Unit,
    Value, error, json,
};

pub(super) fn selection_changed(selected: &Review, saved: &Review) -> bool {
    selected.baselines != saved.baselines
        || selected.scope.subjects != saved.scope.subjects
        || selected
            .subjects
            .iter()
            .map(|s| &s.path)
            .ne(saved.subjects.iter().map(|s| &s.path))
        || selected
            .subjects
            .iter()
            .zip(&saved.subjects)
            .any(|(new, old)| {
                new.original != old.original && !saved.edits.iter().any(|e| e.document == old.path)
            })
}

// Keep the authenticated history and any unsaved edits on retained files. A new
// selection changes requirements, never the provenance of earlier statements.
pub(super) fn refresh(
    store: &mut Store,
    current: &mut Review,
    mut selected: Review,
    bodies: &BTreeMap<Key, Vec<u8>>,
) -> Result<()> {
    let edited = current
        .edits
        .iter()
        .map(|e| &e.document)
        .collect::<std::collections::BTreeSet<_>>();
    for file in &mut selected.subjects {
        if edited.contains(&file.path)
            && let Some(local) = current.subjects.iter().find(|s| s.path == file.path)
        {
            file.original.clone_from(&local.original);
        }
    }
    current.subjects = selected.subjects;
    current.baselines = selected.baselines;
    current.scope = selected.scope;
    let prior = std::mem::replace(&mut current.units, selected.units);
    crate::retain_remark_context(current, &prior);
    let objects = current
        .subjects
        .iter()
        .chain(&current.baselines)
        .filter_map(|s| Some((&s.original, bodies.get(&s.original.key)?.as_slice())))
        .collect::<Vec<_>>();
    store
        .record_action(current, "Updated package selection", &objects)
        .map_err(error)
}

pub(super) enum Content<'a> {
    Markdown(&'a str),
    Code(&'a str),
    Binary(&'static str),
}

pub(super) fn content<'a>(path: &Key, bytes: &'a [u8]) -> Content<'a> {
    let name = path
        .as_str()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    let media = match ext {
        "woff" | "woff2" | "ttf" | "otf" => "Font",
        "png" | "jpg" | "jpeg" | "ico" | "gif" | "webp" | "avif" => "Image",
        "wasm" => "WebAssembly",
        "zip" | "tar" | "gz" | "xz" | "zst" | "bz2" | "7z" => "Archive",
        _ if name.contains(".tar.") => "Archive",
        _ => {
            return match std::str::from_utf8(bytes) {
                Ok(text) if matches!(ext, "md" | "markdown") => Content::Markdown(text),
                Ok(text) => Content::Code(text),
                Err(_) => Content::Binary("Binary data"),
            };
        }
    };
    Content::Binary(media)
}

fn group(path: &str) -> &str {
    let Some((top, rest)) = path.split_once('/') else {
        return "Root";
    };
    if top == "crates"
        && let Some((_, tail)) = rest.split_once('/')
    {
        return path.strip_suffix(tail).unwrap_or(top).trim_end_matches('/');
    }
    top
}

pub(super) struct Document {
    pub subject: Subject,
    baseline: Option<Bytes>,
    pub status: &'static str,
    unjudged: usize,
    pub remarks: usize,
    changes: Vec<(bool, Span)>,
}

impl Document {
    pub fn index(review: &Review, units: &[(Unit, bool)]) -> BTreeMap<Key, Self> {
        let mut files = BTreeMap::new();
        for sub in &review.subjects {
            files.insert(
                sub.path.clone(),
                Self {
                    subject: sub.clone(),
                    baseline: None,
                    status: "added",
                    unjudged: 0,
                    remarks: 0,
                    changes: Vec::new(),
                },
            );
        }
        for old in &review.baselines {
            if let Some(file) = files.get_mut(&old.path) {
                file.status = if file.subject.original.sha256 == old.original.sha256 {
                    "unchanged"
                } else {
                    "modified"
                };
                file.baseline = Some(old.original.clone());
            } else {
                files.insert(
                    old.path.clone(),
                    Self {
                        subject: old.clone(),
                        baseline: None,
                        status: "deleted",
                        unjudged: 0,
                        remarks: 0,
                        changes: Vec::new(),
                    },
                );
            }
        }
        for (u, judged) in units {
            if let Some(file) = files.get_mut(&u.subject) {
                file.unjudged += usize::from(!judged);
                if file.status == "modified"
                    && let Target::Span { span } = &u.anchor.target
                {
                    let added = u.anchor.revision == file.subject.original;
                    if !file
                        .changes
                        .last()
                        .is_some_and(|(side, prior)| *side == added && prior == span)
                    {
                        file.changes.push((added, span.clone()));
                    }
                }
            }
        }
        for note in &review.remarks {
            if let Some(file) = files.get_mut(&note.anchor.document) {
                file.remarks += 1;
            }
        }
        files
    }

    pub fn summary(&self, bytes: &[u8]) -> Value {
        let sub = &self.subject;
        let kind = match content(&sub.path, bytes) {
            Content::Markdown(_) => "markdown",
            Content::Code(_) => "code",
            Content::Binary(_) => "binary",
        };
        json!({"path":sub.path,"group":group(sub.path.as_str()),"kind":kind,"status":self.status,
            "bytes":sub.original.byte_len,"sha256":sub.original.sha256,"editable":self.status != "deleted" && kind != "binary",
            "remark_count":self.remarks,"unjudged_count":self.unjudged})
    }

    pub fn previous(&self) -> Option<&Bytes> {
        self.baseline.as_ref().filter(|_| self.status == "modified")
    }

    pub fn populate(&self, row: &mut Value, draft: &Draft<'_>, bytes: &[u8], old: Option<&[u8]>) {
        let mut blocks = draft.view();
        if let Content::Binary(media) = content(&self.subject.path, bytes)
            && let Some(block) = blocks.first_mut()
        {
            block["text"] = json!(format!(
                "{media}\n{} bytes\nSHA-256: {}\n{}",
                bytes.len(),
                self.subject.original.sha256,
                self.status
            ));
            block["media"] = json!(media);
        }
        if row.get("kind").is_some_and(|k| k == "code") {
            super::source::highlight(self.subject.path.as_str(), &mut blocks);
        }
        row["blocks"] = Value::Array(blocks);
        if let Some(prior) = old
            && row.get("kind").is_some_and(|k| k != "binary")
        {
            row["hunks"] = super::source::hunks(&self.changes, bytes, prior);
        }
    }

    pub fn baseline<'a>(&self, originals: &'a Originals) -> Result<Option<&'a [u8]>> {
        self.previous().map(|b| originals.body(&b.key)).transpose()
    }
}

#[derive(Default)]
pub(super) struct Index {
    pub revision: Option<u64>,
    pub files: BTreeMap<Key, Document>,
}
