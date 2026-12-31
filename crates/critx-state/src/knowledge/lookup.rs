//! Ordered recall over explicitly admitted stores. No discovery, history or disclosure.
use super::{
    Access, HeldExternal, KnowledgeBackend, KnowledgeStore, Selection, attachment_binding, scope,
};
use crate::{
    Error, Result,
    governance::{AuthenticatedPrincipal, Governance},
    records::{Action, Attachment, AttachmentMode, Body, Head, MAX_ENTITIES, id, text},
};
use critx_wire::{Digest, canonical_json_bytes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The host supplies each store's own governance and consumer ceiling. Order is
/// strongest first; store IDs must be unique even across governing missions.
#[derive(Debug)]
pub struct Layer<'a, B> {
    pub store: &'a KnowledgeStore<B>,
    pub attachment: &'a Attachment,
    pub ceiling: &'a Attachment,
    pub governance: &'a Governance,
    pub actor: &'a AuthenticatedPrincipal,
    pub held: &'a HeldExternal,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    Inspect {
        entry: String,
    },
    Search {
        literal: String,
        limit: usize,
        cursor: Option<Cursor>,
    },
}

/// A restartable position, not a capability. Each page rechecks all layers.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    offset: usize,
    view: Digest,
}

#[derive(Debug, Serialize)]
pub struct Source {
    pub store: String,
    pub mission: String,
    pub required: bool,
    pub mode: AttachmentMode,
    pub current: Option<Head>,
    pub selected: Option<Head>,
    #[serde(flatten)]
    pub access: Access<usize>,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub store: String,
    pub entry: String,
    pub revision: u64,
    pub digest: Digest,
    pub title: String,
    /// A higher-priority visible entry, even when its text did not match.
    pub shadowed_by: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub layers: Vec<Source>,
    pub held: bool,
    pub hits: Vec<Hit>,
    /// Only the first inspect hit supplies content. Search returns metadata.
    pub content: Option<String>,
    pub next: Option<Cursor>,
}

#[derive(Default)]
struct Matches {
    visible: Vec<(String, Digest)>,
    hits: Vec<Hit>,
    content: Option<String>,
}

impl<B: KnowledgeBackend> Layer<'_, B> {
    fn scan(
        &self,
        selection: &Selection,
        query: &Query,
        now: u64,
        remaining: &mut usize,
    ) -> Result<Matches> {
        let mut found = Matches::default();
        for (key, digest) in &selection.snapshot().active {
            if !self.attachment.allowed_entries.contains(key)
                || matches!(query, Query::Inspect { entry } if entry != key)
            {
                continue;
            }
            *remaining = remaining.checked_sub(1).ok_or(Error::Capacity(
                "narrow the lookup to 4096 candidate entries",
            ))?;
            let entry = self.store.entry(key, digest)?;
            if !selection.visible(&entry, now) {
                continue;
            }
            if matches!(entry.body, Body::External { .. }) {
                self.governance.authorize(
                    self.actor,
                    &scope(self.governance, &self.store.store, Action::ArchiveRead),
                    now,
                )?;
            }
            let body = self.store.body(&entry, self.held)?;
            found.visible.push((key.clone(), digest.clone()));
            match query {
                Query::Search { literal, .. }
                    if !entry.title.contains(literal) && !body.contains(literal) =>
                {
                    continue;
                }
                Query::Search { .. } => (),
                Query::Inspect { .. } => found.content = Some(body),
            }
            found.hits.push(Hit {
                store: self.store.store.clone(),
                entry: entry.id,
                revision: entry.revision,
                digest: digest.clone(),
                title: entry.title,
                shadowed_by: None,
            });
        }
        Ok(found)
    }

    fn read(&self, query: &Query, now: u64, remaining: &mut usize) -> Result<(Source, Matches)> {
        let mut source = Source {
            store: self.store.store.clone(),
            mission: self.governance.mission().id.clone(),
            required: self.attachment.required,
            mode: self.attachment.mode.clone(),
            current: None,
            selected: None,
            access: Access::Empty,
        };
        let mut found = Matches::default();
        source.access =
            match self
                .store
                .selected(self.attachment, self.governance, self.actor, now)?
            {
                Access::Ready(selection) => {
                    source.selected = Some(Head {
                        revision: selection.snapshot().revision,
                        digest: match &source.mode {
                            AttachmentMode::Live => selection.head.digest.clone(),
                            AttachmentMode::Pinned { snapshot } => snapshot.clone(),
                        },
                    });
                    let result = self.scan(&selection, query, now, remaining);
                    source.current = Some(selection.head);
                    match result {
                        Ok(result) => {
                            found = result;
                            if found.hits.is_empty() {
                                Access::Empty
                            } else {
                                Access::Ready(found.hits.len())
                            }
                        }
                        Err(error) if super::missing(&error) => Access::Unavailable,
                        Err(Error::Denied | Error::Indeterminate | Error::StaleAuthorization) => {
                            Access::Denied
                        }
                        Err(error) => return Err(error),
                    }
                }
                Access::Denied => Access::Denied,
                Access::Unavailable => Access::Unavailable,
                Access::Stale => Access::Stale,
                Access::Unindexed => Access::Unindexed,
                Access::Empty => Access::Empty,
            };
        Ok((source, found))
    }
}

/// Resolve up to 32 ordered layers and 4,096 candidates. Inspect returns all
/// contenders with one body. Search pages contain 1..=200 hits in layer/ID order.
/// A required layer holds the result on access failure, not on a successful
/// scan with zero matches.
///
/// # Errors
/// Rejects invalid selections, query bounds, corrupt assets and stale cursors.
pub fn lookup<B: KnowledgeBackend>(
    layers: &[Layer<'_, B>],
    query: &Query,
    now: u64,
) -> Result<Page> {
    if !(1..=32).contains(&layers.len()) {
        return Err(Error::Invalid("select 1..=32 knowledge stores"));
    }
    let (literal, limit, cursor) = match query {
        Query::Inspect { entry } => {
            id(entry)?;
            (None, layers.len(), None)
        }
        Query::Search {
            literal,
            limit,
            cursor,
        } => {
            text(literal, 1024)?;
            if !(1..=200).contains(limit) {
                return Err(Error::Invalid("lookup page limit 1..=200"));
            }
            (Some(literal), *limit, cursor.as_ref())
        }
    };
    let mut stores = BTreeSet::new();
    for layer in layers {
        layer.attachment.constrain_to(layer.ceiling)?;
        if layer.attachment.store != layer.store.store || !stores.insert(&layer.store.store) {
            return Err(Error::Invalid("select each registered store once"));
        }
    }
    let mut page = Page {
        layers: Vec::new(),
        held: false,
        hits: Vec::new(),
        content: None,
        next: None,
    };
    let mut remaining = MAX_ENTITIES;
    let mut first = BTreeMap::new();
    let mut bindings = Vec::new();
    for layer in layers {
        let (source, mut found) = layer.read(query, now, &mut remaining)?;
        page.held |= source.access.holds_required(source.required)
            && !matches!(source.access, Access::Empty);
        if page.content.is_none() {
            page.content = found.content;
        }
        for hit in &mut found.hits {
            hit.shadowed_by = first.get(&hit.entry).cloned();
        }
        if literal.is_some() {
            bindings.push((
                attachment_binding(layer.attachment)?,
                layer.actor.principal(),
                Digest::from_bytes(&canonical_json_bytes(&found.visible)?),
            ));
        }
        for (key, _) in found.visible {
            first.entry(key).or_insert_with(|| source.store.clone());
        }
        page.hits.extend(found.hits);
        page.layers.push(source);
    }
    if page.held {
        page.hits.clear();
        page.content = None;
    }
    if cursor.is_some() || page.hits.len() > limit {
        let view = Digest::from_bytes(&canonical_json_bytes(&(literal, &page.layers, bindings))?);
        let offset = cursor.map_or(0, |c| c.offset);
        if cursor.is_some_and(|c| c.view != view || offset >= page.hits.len()) {
            return Err(Error::StaleHead);
        }
        let end = offset + limit;
        page.next = (end < page.hits.len()).then_some(Cursor { offset: end, view });
        page.hits.truncate(end);
        page.hits.drain(..offset);
    }
    Ok(page)
}
