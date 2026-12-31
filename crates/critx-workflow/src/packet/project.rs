//! `packet-project`: what ReGen needs of a packet (annex part J).
//!
//! `derived` holds three members, and a fourth when the packet holds a
//! glossary: `glossary` names the occurrence with the role `glossary` by
//! `{occurrence, path, sha256}`. A withheld glossary is named with
//! `withheld`, its class, and its digest only where the manifest states
//! one; its bytes are not read. A packet without a glossary has no such
//! member.
//!
//! `graph` is a `regen.graph/1` document. The mapping, and what it cannot
//! carry:
//!
//! - **Layer.** `engine`: every node is an observation that the packet
//!   manifest owns. The artifact layers were not chosen because an artifact
//!   has a length and a digest, which a withheld internal occurrence has
//!   not, and because they admit no cycle, which the relations that may
//!   cycle form.
//! - **Nodes.** One per occurrence, under the occurrence's identifier. The
//!   subject is `{kind: "engine", owner, observation, native_id}`: `owner`
//!   binds the packet format, `observation` is the manifest by its exact
//!   bytes, and `native_id` is `<kind>/<id>`, which is how the kind becomes
//!   part of the subject. `availability` is the outcome of the occurrence's
//!   `bytes` obligation: `available` for `pass`, `unavailable` for `fail`,
//!   `unknown` otherwise, which is what a withheld occurrence has. The role,
//!   the path and the disclosure class are text in the label. The length and
//!   the digest of an occurrence are not in the graph; they are in
//!   `tables.occurrences`.
//! - **Edges.** One per relation row, under the row's identifier. An edge
//!   runs from what is rested on to what rests on it: `from` is the row's
//!   target and `to` its source. The graph's relation vocabulary has six
//!   words; `derives_from` becomes `derivation` and each of the other twelve
//!   `reference`. The packet's relation name is kept in the transformation
//!   identifier `relation:<name>` and in the operation binding
//!   `critx-wire.relation/<name>`.
//! - **Not carried by the graph.** The carrier of a row and the roots,
//!   which are in `tables`; the plan, the names tables, the regions, the
//!   commitments and `extensions`, which are nowhere in `derived`. The graph's
//!   evidence entries belong to an edge and to a conversion dimension, so no
//!   obligation has one. The capability constraints of a transformation are
//!   `unknown` with the `null` binding the graph's own contract requires
//!   there; it is the one place a record of this module holds a `null`.
//!
//! An element is a node of its own, after the node of its occurrence, with
//! its own kind in `native_id`; a relation row that ends in an element is an
//! edge to that node. A graph of more than 4,096 nodes is refused
//! (`limit_exceeded`).
//!
//! **Views.** With a [`View`] the graph holds part of the whole: the
//! occurrences of the listed kinds, as written or by their base kind, and
//! with `around` only those within `hops` kept relation rows of the named
//! occurrence in either direction (an element at the end of a row stands
//! for the occurrence that holds it); with `elements` also their elements;
//! and every row of a listed relation, as written or by its base, whose two
//! ends are drawn. Nodes and edges keep the order of the whole. The record
//! states `derived.view: {selection, nodes, edges, of_nodes, of_edges}` and
//! `parameters.view`, the selection. A name that no occurrence or row of
//! the packet has, as written or as a base, is refused
//! (`view_name_unknown`), and so is an `around` occurrence the packet does
//! not have (`view_occurrence_unknown`); the place is the member of the
//! view. `tables` and `books` are whole whatever the view.
//!
//! `tables` holds the rows a report lists: `roots` (the packet's roots, in
//! the manifest's order), `occurrences` (each with its length and digest
//! where the manifest states them), `elements` (`{id, occurrence, pointer,
//! sha256, kind, kind_base?, role}`), `relations` (each row with its
//! carrier) and `omissions`, the last from the disclosure record of a
//! public packet.
//!
//! `books` holds, for each occurrence of kind `case` with the format
//! `critx.assurance-case/2` whose bytes verified, the GSN book the caller's
//! function returns for it. This crate does not build one.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use critx_wire::{
    ArtifactSet, Code, Digest, Limits, RecordRef, Refusal,
    packet::{
        self, Binder, FileState, Interpretation, Kind, Level, Occurrence, Packet, RelationName,
        RelationRow,
    },
};
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckOutcome {
    Pass,
    Fail,
    Unknown,
}
const ASSURANCE_CASE_READER: &str = "critx.assurance-case/2";
/// The format of the document under `derived.graph`.
pub const GRAPH_FORMAT: &str = "regen.graph/1";
/// Most nodes of a graph: the occurrences and the elements of a packet
/// above it are refused, not drawn in part.
pub const MAX_GRAPH_NODES: usize = 4_096;

/// Builds the GSN book of one assurance case from its identifier and its
/// verified bytes, or returns `None` when it cannot.
pub type BookBuilder<'a> = &'a dyn Fn(&str, &[u8]) -> Option<Value>;

/// What `packet-project` is asked to do.
#[derive(Clone, Copy)]
pub struct ProjectParameters<'a> {
    /// The custody ceilings of the request; they can only lower the baseline.
    pub limits: Limits,
    /// The frontend's `assurance-case-project`. Without it `books` is empty.
    pub books: Option<BookBuilder<'a>>,
    /// The part of the graph to draw; the whole graph when `None`.
    pub view: Option<&'a View>,
}

impl Default for ProjectParameters<'_> {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            books: None,
            view: None,
        }
    }
}

/// A view of the graph (annex part J, "Views of the graph"): which
/// occurrences, elements and relation rows the graph draws. `tables` and
/// `books` are whole whatever the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// The occurrences whose kind, as the manifest writes it or its base
    /// kind, is listed; every occurrence when `None`.
    pub kinds: Option<Vec<String>>,
    /// The relation rows whose name, as written or its base, is listed;
    /// every row when `None`.
    pub relations: Option<Vec<String>>,
    /// The occurrences within a number of kept rows of one occurrence.
    pub around: Option<Around>,
    /// Also the elements of the kept occurrences.
    pub elements: bool,
}

/// The occurrences within `hops` kept relation rows of `occurrence`, in
/// either direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Around {
    pub occurrence: String,
    /// 1 to [`MAX_VIEW_HOPS`].
    pub hops: u64,
}

/// Most names a view lists of kinds, and of relations.
pub const MAX_VIEW_NAMES: usize = 64;
/// Most hops of `around`.
pub const MAX_VIEW_HOPS: u64 = 8;

impl View {
    /// The selection as the record states it, in `parameters.view` and in
    /// `derived.view.selection`.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        if let Some(kinds) = &self.kinds {
            map.insert("kinds".into(), json!(kinds));
        }
        if let Some(relations) = &self.relations {
            map.insert("relations".into(), json!(relations));
        }
        if let Some(around) = &self.around {
            map.insert(
                "around".into(),
                json!({"occurrence": around.occurrence, "hops": around.hops}),
            );
        }
        map.insert("elements".into(), json!(self.elements));
        Value::Object(map)
    }
}

/// Read a view from its JSON form: a closed object `{kinds?, relations?,
/// around?: {occurrence, hops}, elements?}`, each list of 1 to 64 distinct
/// names, `hops` from 1 to 8. A defect is placed by a pointer into the view.
pub fn read_view(value: &Value) -> Result<View, Refusal> {
    let bad = |p: &str| Refusal::new(Code::MalformedInput, None, p);
    let obj = value.as_object().ok_or_else(|| bad("/view"))?;
    if let Some(k) = obj
        .keys()
        .find(|k| !matches!(k.as_str(), "kinds" | "relations" | "around" | "elements"))
    {
        return Err(bad(&format!("/{k}")));
    }
    let names = |field: &str| -> Result<_, Refusal> {
        let Some(v) = obj.get(field) else {
            return Ok(None);
        };
        let list = v.as_array().ok_or_else(|| bad(&format!("/{field}")))?;
        if !(1..=MAX_VIEW_NAMES).contains(&list.len()) {
            return Err(bad(&format!("/{field}")));
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(list.len());
        for (i, name) in list.iter().enumerate() {
            let s = name.as_str().ok_or_else(|| bad(&format!("/{field}")))?;
            critx_wire::validate_identifier(s, field)?;
            if !seen.insert(s) {
                return Err(bad(&format!("/{field}/{i}")));
            }
            out.push(s.to_owned());
        }
        Ok(Some(out))
    };
    let around = if let Some(a) = obj.get("around") {
        let m = a
            .as_object()
            .filter(|m| {
                m.keys()
                    .all(|key| matches!(key.as_str(), "occurrence" | "hops"))
            })
            .ok_or_else(|| bad("/around"))?;
        let occurrence = m
            .get("occurrence")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("/around/occurrence"))?;
        critx_wire::validate_identifier(occurrence, "/around/occurrence")?;
        Some(Around {
            occurrence: occurrence.into(),
            hops: m
                .get("hops")
                .and_then(Value::as_u64)
                .filter(|n| (1..=MAX_VIEW_HOPS).contains(n))
                .ok_or_else(|| bad("/around/hops"))?,
        })
    } else {
        None
    };
    Ok(View {
        kinds: names("kinds")?,
        relations: names("relations")?,
        around,
        elements: obj
            .get("elements")
            .map(|v| v.as_bool().ok_or_else(|| bad("/elements")))
            .transpose()?
            .unwrap_or(false),
    })
}

/// A name of a view that no occurrence or relation row of the packet has.
const VIEW_NAME_UNKNOWN: &str = "view_name_unknown";
/// An `around` occurrence the packet does not have.
const VIEW_OCCURRENCE_UNKNOWN: &str = "view_occurrence_unknown";

/// What a view keeps of the whole graph: the identifiers of the nodes, and
/// for each relation row whether it is an edge.
struct Kept {
    nodes: BTreeSet<String>,
    rows: Vec<bool>,
}

/// The selection of a view, or the code and the place of its refusal.
fn select(packet: &Packet, view: &View) -> Result<Kept, (&'static str, String)> {
    let kind_is = |occurrence: &Occurrence, name: &str| {
        occurrence.kind.as_str() == name || occurrence.kind_name.as_deref() == Some(name)
    };
    let relation_is =
        |row: &RelationRow, name: &str| row.relation.as_str() == name || row.written() == name;
    // Every name the view lists is one the packet has.
    if let Some(index) = view.kinds.iter().flatten().position(|name| {
        !packet
            .occurrences
            .iter()
            .any(|occurrence| kind_is(occurrence, name))
    }) {
        return Err((VIEW_NAME_UNKNOWN, format!(":view#/kinds/{index}")));
    }
    if let Some(index) = view
        .relations
        .iter()
        .flatten()
        .position(|name| !packet.relations.iter().any(|row| relation_is(row, name)))
    {
        return Err((VIEW_NAME_UNKNOWN, format!(":view#/relations/{index}")));
    }
    let row_kept: Vec<bool> = packet
        .relations
        .iter()
        .map(|row| {
            view.relations
                .as_ref()
                .is_none_or(|names| names.iter().any(|name| relation_is(row, name)))
        })
        .collect();
    // `around`: the occurrences within `hops` kept rows of the named one, a
    // row joining its source and its target in either direction. An element
    // at the end of a row stands for the occurrence that holds it.
    let within: Option<BTreeSet<&str>> = match &view.around {
        None => None,
        Some(around) => {
            let Some(center) = packet.occurrence(&around.occurrence) else {
                return Err((VIEW_OCCURRENCE_UNKNOWN, ":view#/around/occurrence".into()));
            };
            if !(1..=MAX_VIEW_HOPS).contains(&around.hops) {
                return Err(("out_of_bounds", ":view#/around/hops".into()));
            }
            let holder = |id: &str| packet.holder(id).map(|occurrence| occurrence.id.as_str());
            let mut reached: BTreeSet<&str> = BTreeSet::from([center.id.as_str()]);
            let mut frontier = reached.clone();
            for _ in 0..around.hops {
                let mut next = BTreeSet::new();
                for (row, _) in packet
                    .relations
                    .iter()
                    .zip(&row_kept)
                    .filter(|(_, kept)| **kept)
                {
                    let (Some(source), Some(target)) = (holder(&row.source), holder(&row.target))
                    else {
                        continue;
                    };
                    for (from, to) in [(source, target), (target, source)] {
                        if frontier.contains(from) && reached.insert(to) {
                            next.insert(to);
                        }
                    }
                }
                frontier = next;
            }
            Some(reached)
        }
    };
    let mut nodes = BTreeSet::new();
    for occurrence in &packet.occurrences {
        let by_kind = view
            .kinds
            .as_ref()
            .is_none_or(|names| names.iter().any(|name| kind_is(occurrence, name)));
        let by_place = within
            .as_ref()
            .is_none_or(|within| within.contains(occurrence.id.as_str()));
        if by_kind && by_place {
            nodes.insert(occurrence.id.clone());
            if view.elements {
                nodes.extend(occurrence.elements.iter().map(|element| element.id.clone()));
            }
        }
    }
    // A row is an edge when it is kept and both of its ends are.
    let rows = packet
        .relations
        .iter()
        .zip(row_kept)
        .map(|(row, kept)| kept && nodes.contains(&row.source) && nodes.contains(&row.target))
        .collect();
    Ok(Kept { nodes, rows })
}

impl std::fmt::Debug for ProjectParameters<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProjectParameters")
            .field("limits", &self.limits)
            .field("books", &self.books.is_some())
            .field("view", &self.view)
            .finish()
    }
}

/// An identifier of the graph: 1 to 128 bytes of `A-Z a-z 0-9 . _ : / -`
/// that start with a letter or a digit. A packet identifier may start with
/// `.`, `_` or `-`, which the graph does not admit.
fn graph_id(text: &str) -> bool {
    text.len() <= 128
        && text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
}

fn hex(digest: &Digest) -> &str {
    digest.as_str().trim_start_matches("sha256:")
}

/// A binding of the graph for a name of this revision: the name, a fixed
/// version, and the SHA-256 of the name's bytes.
fn binding(id: &str) -> Value {
    json!({"id": id, "version": "1.0.0", "sha256": hex(&Digest::from_bytes(id.as_bytes()))})
}

/// One row of `tables.occurrences`: the declaration, flat, and the outcome
/// of the `bytes` obligation.
fn occurrence_row(occurrence: &Occurrence, outcome: Option<CheckOutcome>) -> Value {
    let mut row = Map::new();
    row.insert("id".into(), json!(occurrence.id));
    // The kind as written and, beside the name of a profile, its base.
    match &occurrence.kind_name {
        Some(name) => {
            row.insert("kind".into(), json!(name));
            row.insert("kind_base".into(), json!(occurrence.kind));
        }
        None => {
            row.insert("kind".into(), json!(occurrence.kind));
        }
    }
    row.insert("role".into(), json!(occurrence.role));
    row.insert("path".into(), json!(occurrence.path));
    row.insert("disclosure".into(), json!(occurrence.disclosure));
    if let Some(bytes) = occurrence.bytes {
        row.insert("bytes".into(), json!(bytes));
    }
    if let Some(sha256) = &occurrence.sha256 {
        row.insert("sha256".into(), json!(sha256));
    }
    if let Some(format) = &occurrence.format {
        row.insert("format".into(), json!(format));
    }
    if let Some(media_type) = &occurrence.media_type {
        row.insert("media_type".into(), json!(media_type));
    }
    if let Some(withheld) = &occurrence.withheld {
        row.insert("withheld".into(), json!(withheld.class));
        if let Some(commitment) = &withheld.commitment {
            row.insert("commitment".into(), json!(commitment));
        }
    }
    match &occurrence.interpretation {
        Interpretation::Opaque => row.insert("opaque".into(), json!(true)),
        Interpretation::Reader { reader_id, .. } => row.insert("reader".into(), json!(reader_id)),
    };
    if let Some(outcome) = outcome {
        row.insert("bytes_outcome".into(), json!(outcome));
    }
    Value::Object(row)
}

/// Return what ReGen needs of the packet (`packet-project`).
///
/// The record is that of the examination at the `declared` level, with the
/// operation's own `derived`: `graph`, `books`, `tables` and, when the packet
/// holds one, `glossary`. Every
/// occurrence is one node and every relation row one edge. A projection is
/// made from the packet and its files and from nothing else: it reads no
/// opening, and a withheld occurrence is a node without content.
pub fn project(
    reference: &RecordRef,
    set: &ArtifactSet<'_>,
    parameters: &ProjectParameters<'_>,
) -> Result<Value, Refusal> {
    let entry = reference.key.as_str();
    let examined = packet::examine(
        reference,
        set,
        Level::Declared,
        &Default::default(),
        &parameters.limits,
    )?;
    let packet = &critx_wire::packet::read_bound_packet(
        reference,
        set,
        examined.profile.as_ref(),
        &parameters.limits,
    )?;
    let unrepresentable = |place: String| {
        Err(Refusal::new(
            Code::InvalidRelationship,
            Some(reference.key.clone()),
            place,
        ))
    };
    if !graph_id(&packet.id) {
        return unrepresentable("/id".into());
    }
    let owner = binding("critx-wire.packet/1");
    let observation = json!({
        "id": packet.id,
        "role": "packet-manifest",
        "media_type": "application/json",
        "profile": owner,
        "bytes": reference.byte_len,
        "sha256": reference.sha256,
        "display_name": entry.rsplit('/').next().unwrap_or(entry),
    });
    let mut nodes = Vec::with_capacity(packet.occurrences.len());
    let mut occurrence_rows = Vec::with_capacity(packet.occurrences.len());
    let mut element_rows = Vec::new();
    let mut books = Vec::new();
    for (index, occurrence) in packet.occurrences.iter().enumerate() {
        if !graph_id(&occurrence.id) {
            return unrepresentable(format!("/occurrences/{index}/id"));
        }
        let outcome = Some(match examined.files[index] {
            FileState::Verified(_) => CheckOutcome::Pass,
            FileState::Withheld => CheckOutcome::Unknown,
            _ => CheckOutcome::Fail,
        });
        let availability = match outcome {
            Some(CheckOutcome::Pass) => "available",
            Some(CheckOutcome::Fail) => "unavailable",
            _ => "unknown",
        };
        nodes.push(json!({
            "id": occurrence.id,
            "label": format!(
                "{} {} ({}, {})",
                occurrence.kind, occurrence.path, occurrence.role, occurrence.disclosure
            ),
            "availability": availability,
            "subject": {
                "kind": "engine",
                "owner": owner,
                "observation": observation,
                "native_id": format!("{}/{}", occurrence.kind, occurrence.id),
            },
        }));
        occurrence_rows.push(occurrence_row(occurrence, outcome));
        // An element is a node of its own, after its occurrence. Its
        // availability is the outcome of the occurrence's `elements`
        // obligation, which recomputes its digest.
        let recomputed = examined.elements.get(&index).map(|v| {
            if v.is_ok() {
                CheckOutcome::Pass
            } else {
                CheckOutcome::Fail
            }
        });
        for (number, element) in occurrence.elements.iter().enumerate() {
            if !graph_id(&element.id) {
                return unrepresentable(format!("/occurrences/{index}/elements/{number}/id"));
            }
            let (name, kind, role) = occurrence.element_class(element);
            nodes.push(json!({
                "id": element.id,
                "label": format!("{kind} {} ({role}, element of {})", element.id, occurrence.id),
                "availability": match recomputed {
                    Some(CheckOutcome::Pass) => "available",
                    Some(CheckOutcome::Fail) => "unavailable",
                    _ => "unknown",
                },
                "subject": {
                    "kind": "engine",
                    "owner": owner,
                    "observation": observation,
                    "native_id": format!("{kind}/{}", element.id),
                },
            }));
            // The kind as written and, beside the name of a profile, its base.
            let written = name.unwrap_or(kind.as_str());
            let mut row = json!({
                "id": element.id,
                "occurrence": occurrence.id,
                "pointer": element.pointer,
                "sha256": element.sha256,
                "kind": written,
                "role": role,
            });
            if written != kind.as_str() {
                row["kind_base"] = json!(kind);
            }
            element_rows.push(row);
        }
        if occurrence.kind == Kind::Case
            && occurrence.format.as_deref() == Some(ASSURANCE_CASE_READER)
            && let (Some(build), Some(bytes)) = (parameters.books, examined.files[index].bytes())
            && let Some(book) = build(&occurrence.id, bytes)
        {
            books.push(json!({"occurrence": occurrence.id, "book": book}));
        }
    }
    // The graph's contract requires this member, and requires it to be null
    // for a constraint that is not available.
    let undeclared = json!({
        "availability": "unknown",
        "binding": Value::Null,
        "detail": "not declared by the packet",
    });
    let mut edges = Vec::with_capacity(packet.relations.len());
    for (index, row) in packet.relations.iter().enumerate() {
        if !graph_id(&row.id) {
            return unrepresentable(format!("/relations/{index}/id"));
        }
        // An edge of the graph joins two of its nodes.
        if packet.holder(&row.source).is_none() || packet.holder(&row.target).is_none() {
            return unrepresentable(format!("/relations/{index}"));
        }
        let relation = if row.relation == RelationName::DerivesFrom {
            "derivation"
        } else {
            "reference"
        };
        edges.push(json!({
            "id": row.id,
            "relation": relation,
            "from": row.target,
            "from_port": "target",
            "to": row.source,
            "to_port": "source",
            "prerequisites": [],
            "transformation": {
                "id": format!("relation:{}", row.relation),
                "operation": binding(&format!("critx-wire.relation/{}", row.relation)),
                "profile": owner,
                "resources": [],
                "declared_losses": [],
                "inverse": undeclared,
                "comparator": undeclared,
                "qualification": undeclared,
            },
            "evidence": [],
        }));
    }
    // A view draws a part of the whole graph: the nodes it keeps and the
    // rows whose two ends it keeps, in the order of the whole.
    let whole = (nodes.len(), edges.len());
    if let Some(view) = parameters.view {
        let kept = match select(packet, view) {
            Ok(kept) => kept,
            Err((code, place)) => return unrepresentable(format!("{place}: {code}")),
        };
        nodes.retain(|node| {
            node["id"]
                .as_str()
                .is_some_and(|id| kept.nodes.contains(id))
        });
        edges = edges
            .into_iter()
            .zip(&kept.rows)
            .filter_map(|(edge, kept)| kept.then_some(edge))
            .collect();
    }
    // A graph holds at most 4,096 nodes.
    if nodes.len() > MAX_GRAPH_NODES {
        return Err(Refusal::new(
            Code::Limit,
            Some(reference.key.clone()),
            "/occurrences",
        ));
    }
    let drawn = (nodes.len(), edges.len());
    let graph = json!({
        "format": GRAPH_FORMAT,
        "id": packet.id,
        "title": format!("Packet {}", packet.id),
        "layer": "engine",
        "nodes": nodes,
        "edges": edges,
    });
    // The omissions a public packet's disclosure record lists.
    let mut omissions = Vec::new();
    for (occ, state) in packet.occurrences.iter().zip(&examined.files) {
        if occ.format.as_deref() == Some(packet::DISCLOSURE_FORMAT)
            && let Some(bytes) = state.bytes()
        {
            let Binder::Disclosure(record) = critx_wire::read_binder(
                packet::DISCLOSURE_FORMAT,
                bytes,
                None,
                &parameters.limits,
            )?
            else {
                continue;
            };
            if let Some(rows) = record.to_value()["omissions"].as_array() {
                omissions.extend_from_slice(rows);
            }
        }
    }
    let mut derived = Map::new();
    derived.insert("graph".into(), graph);
    derived.insert("books".into(), Value::Array(books));
    // The glossary the terms of the packet's names refer to, for ReGen to
    // read from the packet's root. What the manifest declares, nothing more.
    if let Some(index) = examined.glossary {
        let occurrence = &packet.occurrences[index];
        let mut named = Map::new();
        named.insert("occurrence".into(), json!(occurrence.id));
        named.insert("path".into(), json!(occurrence.path));
        if let Some(sha256) = &occurrence.sha256 {
            named.insert("sha256".into(), json!(sha256));
        }
        if let Some(withheld) = &occurrence.withheld {
            named.insert("withheld".into(), json!(withheld.class));
        }
        derived.insert("glossary".into(), Value::Object(named));
    }
    if let Some(view) = parameters.view {
        let selection = view.to_value();
        derived.insert(
            "view".into(),
            json!({
                "selection": selection,
                "nodes": drawn.0,
                "edges": drawn.1,
                "of_nodes": whole.0,
                "of_edges": whole.1,
            }),
        );
    }
    derived.insert(
        "tables".into(),
        json!({
            "roots": packet.roots,
            "occurrences": occurrence_rows,
            "elements": element_rows,
            "relations": packet.relations.iter().map(RelationRow::declaration).collect::<Vec<_>>(),
            "omissions": omissions,
        }),
    );
    Ok(Value::Object(derived))
}
