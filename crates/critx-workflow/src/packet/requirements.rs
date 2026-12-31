//! The two requirements adapters of `packet-adapt`: ReGen's requirements
//! view as elements and relation rows (the import rule of the dossier,
//! `formats/import/RULE.md`), and a packet as ReGen's requirements view
//! (its export rule, `formats/export/VIEW.md`). The members of each
//! adapter's input and output are stated at its function.

use serde_json::{Map, Value, json};

use super::adapt::relation_row;
use critx_wire::{
    ArtifactSet, Bytes, Code, Digest, Key, Limits, RecordRef, Refusal,
    packet::{Kind, MAX_ELEMENTS, RelationName, element_digests, relation_permits},
    parse_bounded_json, validate_identifier,
};
/// The member names of the objects of a JSON document, in document order.
/// The crate's JSON values keep members sorted; the two rules say "in the
/// view's order".
enum Ordered {
    Object(Vec<(String, Ordered)>),
    Other,
}

impl Ordered {
    fn get(&self, name: &str) -> Option<&Self> {
        match self {
            Self::Object(members) => members
                .iter()
                .find(|(member, _)| member == name)
                .map(|(_, value)| value),
            Self::Other => None,
        }
    }

    fn members(&self) -> &[(String, Ordered)] {
        match self {
            Self::Object(v) => v,
            Self::Other => &[],
        }
    }
    fn names(&self) -> Vec<&str> {
        match self {
            Self::Object(members) => members.iter().map(|(name, _)| name.as_str()).collect(),
            Self::Other => Vec::new(),
        }
    }
}

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Ordered;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON value")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Ordered, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry::<String, Ordered>()? {
                    members.push(member);
                }
                Ok(Ordered::Object(members))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut items: A,
            ) -> Result<Ordered, A::Error> {
                while items.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(Ordered::Other)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
            fn visit_str<E>(self, _: &str) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
            fn visit_unit<E>(self) -> Result<Ordered, E> {
                Ok(Ordered::Other)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

fn refuse(code: &'static str, place: String) -> Refusal {
    Refusal::new(Code::MalformedInput, None, format!("{place}: {code}"))
}
/// `regen-requirements`.
///
/// Input members: `view` (the key of ReGen's JSON view, `{items, links}`),
/// `occurrence` (the identifier of the occurrence that holds the view, the
/// rule's `PREFIX`), `kinds?` (an object from an item type to a core kind,
/// for a type the rule does not know).
///
/// Output members: `occurrence` (`id`, `path`, `bytes`, `sha256`,
/// `elements[]` of `{id, pointer, sha256, kind?}`, `frame_sha256`),
/// `relations[]` (rows `{id, carrier, source, relation, target}`),
/// `link_types` (per link type its relation and the number of links),
/// `not_carried.format_members_of_links` and
/// `part_d.rows_outside_the_kind_table` (the rows whose ends, by the kinds
/// of their elements, the kind table of annex part D does not admit; a
/// packet that holds one is refused).
///
/// The element of an item is named `PREFIX.KEY`, every character of the key
/// outside the identifier alphabet replaced by one `_`. Its kind is from
/// the item's type: `requirement` and `requirement def` are `requirement`,
/// `verification` and `verification def` are `evidence`, `part` and `part
/// def` are `source`; another type is refused unless `kinds` names it.
pub fn regen_requirements(
    original: &Bytes,
    prefix: &str,
    named_kinds: &[(String, Kind)],
    set: &ArtifactSet<'_>,
) -> Result<Value, Refusal> {
    validate_identifier(prefix, "occurrence")?;
    let bytes = set.bind_bytes(original)?;
    let view_key = original.key.as_str();
    let view = parse_bounded_json(bytes, Default::default())?;
    let order: Ordered =
        serde_json::from_slice(&bytes).map_err(|_| refuse("not_json", view_key.to_owned()))?;
    // A place in the view: its key and a pointer into it.
    let refuse =
        |code: &'static str, pointer: String| refuse(code, format!("{view_key}#{pointer}"));
    let name_of = |item: &str| -> String {
        let mapped: String = item
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        format!("{prefix}.{mapped}")
    };
    let items = view.get("items").and_then(Value::as_object);
    let mut elements: Vec<(String, String)> = Vec::new();
    let mut kinds: Vec<Kind> = Vec::new();
    let mut names = std::collections::BTreeMap::new();
    let mut ids = std::collections::BTreeMap::new();
    if items.is_none_or(|m| m.is_empty() || m.len() > MAX_ELEMENTS) {
        return Err(refuse("out_of_bounds", "/items".into()));
    }
    for item in order.get("items").map(Ordered::names).unwrap_or_default() {
        if item.is_empty() {
            return Err(refuse("item_identifier", "/items/".into()));
        }
        let name = name_of(item);
        let pointer = format!("/items/{}", item.replace('~', "~0").replace('/', "~1"));
        if name.len() > 128 {
            return Err(refuse("identifier_length", pointer));
        }
        // A collision names both keys.
        if let Some(first) = ids.insert(name.clone(), elements.len()) {
            let both = format!("{} and {pointer}", elements[first].1);
            return Err(refuse("identifier_collision", both));
        }
        let item_type = items
            .and_then(|items| items.get(item))
            .and_then(|item| item.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let kind = match item_type {
            "requirement" | "requirement def" => Kind::Requirement,
            "verification" | "verification def" => Kind::Evidence,
            "part" | "part def" => Kind::Source,
            other => named_kinds
                .iter()
                .find(|(name, _)| name == other)
                .map(|(_, kind)| *kind)
                .ok_or_else(|| refuse("item_type", pointer.clone()))?,
        };
        names.insert(item, (name.clone(), kind));
        elements.push((name, pointer));
        kinds.push(kind);
    }
    if elements.is_empty() || elements.len() > MAX_ELEMENTS {
        return Err(refuse("out_of_bounds", "/items".into()));
    }
    let pairs: Vec<(&str, &str)> = elements
        .iter()
        .map(|(id, pointer)| (id.as_str(), pointer.as_str()))
        .collect();
    let (digests, frame) = element_digests(&view, &pairs)
        .map_err(|index| refuse("element_unresolved", format!("/items#{index}")))?;
    let rows: Vec<Value> = elements
        .iter()
        .zip(&digests)
        .zip(&kinds)
        .map(|(((id, pointer), sha256), kind)| {
            let mut row = json!({"id": id, "pointer": pointer, "sha256": sha256});
            // The occurrence that holds the view is of kind `requirement`;
            // an element of another kind says so.
            if *kind != Kind::Requirement {
                row["kind"] = json!(kind);
            }
            row
        })
        .collect();
    // One row per link `/links/TYPE/SOURCE/TARGET`, in the view's order.
    let named = |item: &str| names.get(item).map(|(name, k)| (name.as_str(), *k));
    let mut outside = Vec::new();
    let mut relations = Vec::new();
    let mut link_types = Map::new();
    let mut format_members = 0_u64;
    if let Some(links) = order.get("links") {
        for (link_type, by_source) in links.members() {
            let link_type = link_type.as_str();
            let relation = match link_type {
                "verifies" => "verifies",
                "satisfies" => "satisfies",
                "derives" => "derives_from",
                "refines" => "refines",
                "dependency" => "depends_on",
                _ => return Err(refuse("link_type", format!("/links/{link_type}"))),
            };
            let mut ordinal = 0_u64;
            for (source, targets) in by_source.members() {
                for (target, _) in targets.members() {
                    if relations.len() >= critx_wire::packet::MAX_RELATIONS {
                        return Err(refuse("out_of_bounds", "/links".into()));
                    }
                    let place = format!("/links/{link_type}/{source}/{target}");
                    let (Some((from, from_kind)), Some((to, to_kind))) =
                        (named(source), named(target))
                    else {
                        return Err(refuse("link_end", place));
                    };
                    let link = view
                        .get("links")
                        .and_then(|links| links.get(link_type))
                        .and_then(|sources| sources.get(source))
                        .and_then(|targets| targets.get(target))
                        .and_then(Value::as_object);
                    if link.is_some_and(|link| link.contains_key("condition")) {
                        return Err(refuse("link_condition", place));
                    }
                    format_members += link.map_or(0, |link| link.len() as u64);
                    ordinal += 1;
                    let id = format!("{prefix}.{relation}.{ordinal}");
                    if !RelationName::parse(relation)
                        .is_some_and(|name| relation_permits(name, from_kind, to_kind))
                    {
                        outside.push(id.clone());
                    }
                    relations.push(relation_row(id, &prefix, from, relation, to));
                }
            }
            link_types.insert(
                link_type.to_owned(),
                json!({"relation": relation, "links": ordinal}),
            );
        }
    }
    let mut derived = Map::new();
    derived.insert(
        "occurrence".into(),
        json!({
            "id": prefix,
            "path": view_key,
            "bytes": bytes.len(),
            "sha256": Digest::from_bytes(&bytes),
            "elements": rows,
            "frame_sha256": frame,
        }),
    );
    derived.insert("relations".into(), Value::Array(relations));
    derived.insert("link_types".into(), Value::Object(link_types));
    derived.insert(
        "not_carried".into(),
        json!({"format_members_of_links": format_members}),
    );
    derived.insert(
        "part_d".into(),
        json!({"rows_outside_the_kind_table": outside}),
    );
    Ok(Value::Object(derived))
}

/// A JSON string as ReGen's writer spells it.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The link types of the view, in the order that breaks a tie.
const LINK_TYPES: [&str; 14] = [
    "supersedes",
    "derives_from",
    "refines",
    "projects",
    "satisfies",
    "verifies",
    "supported_by",
    "reviews",
    "signs",
    "decides",
    "binds",
    "explains",
    "depends_on",
    "carried_by",
];

/// `requirements-view`.
///
/// Input members: `packet` (the key of the manifest), `profile?` (the key
/// of the profile's bytes, when the packet uses names of a profile). No
/// file the manifest names is opened.
///
/// Output members: `view` (the view as its exact text: compact JSON, the
/// members in the order of the rule, one final line feed; the order is
/// part of it, so it is a string and not a JSON value), `bytes` and
/// `sha256` of that text, `items`, `links` (one per relation row) and
/// `carried_by` (the links from a source to a carrier that differs).
///
/// An item has the type of its occurrence's core kind; an element has the
/// type of its occurrence, or of its own kind when it states one. Refused: an entry of `roots`, `plan` or
/// `profile` that names no occurrence (`reference`); a relation end that
/// is no item, or a carrier that is no occurrence (`relation_end`); a
/// second row with the same base relation, source and target
/// (`duplicate_link`).
pub fn requirements_view(
    reference: &RecordRef,
    set: &ArtifactSet<'_>,
    profile: Option<&critx_wire::packet::VocabularyProfile>,
) -> Result<Value, Refusal> {
    let packet_key = reference.key.as_str();
    let packet =
        critx_wire::packet::read_bound_packet(reference, set, profile, &Limits::default())?;
    // The outline: each occurrence, followed at once by its elements.
    let mut outline: Vec<&str> = Vec::new();
    let mut items = Vec::new();
    let flag = |holds: bool, name: &str| holds.then(|| format!("{}:true", quoted(name)));
    let text = |name: &str, value: Option<&str>| {
        value.map(|value| format!("{}:{}", quoted(name), quoted(value)))
    };
    for occurrence in &packet.occurrences {
        let withheld = occurrence.withheld.as_ref();
        let attributes: Vec<String> = [
            text("role", Some(&occurrence.role)),
            text("path", Some(&occurrence.path)),
            occurrence.bytes.map(|bytes| format!("\"bytes\":{bytes}")),
            text("sha256", occurrence.sha256.as_ref().map(Digest::as_str)),
            text("disclosure", Some(occurrence.disclosure.as_str())),
            text("format", occurrence.format.as_deref()),
            text("media_type", occurrence.media_type.as_deref()),
            text("reader", occurrence.reader_id()),
            flag(occurrence.is_opaque(), "opaque"),
            text("withheld", withheld.map(|withheld| withheld.class.as_str())),
            text(
                "commitment",
                withheld
                    .and_then(|withheld| withheld.commitment.as_ref())
                    .map(Digest::as_str),
            ),
            text(
                "frame_sha256",
                occurrence.frame_sha256.as_ref().map(Digest::as_str),
            ),
            text("kind", occurrence.kind_name.as_deref()),
            flag(packet.roots.contains(&occurrence.id), "root"),
            flag(packet.plan.as_ref() == Some(&occurrence.id), "plan"),
            flag(packet.profile.as_ref() == Some(&occurrence.id), "profile"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let kind = quoted(occurrence.kind.as_str());
        outline.push(&occurrence.id);
        items.push(format!(
            "{}:{{\"type\":{kind},\"attributes\":{{{}}}}}",
            quoted(&occurrence.id),
            attributes.join(",")
        ));
        for element in &occurrence.elements {
            // An element that states its own kind has that kind's type.
            let kind = element
                .kind
                .map_or_else(|| kind.clone(), |kind| quoted(kind.as_str()));
            outline.push(&element.id);
            items.push(format!(
                "{}:{{\"type\":{kind},\"attributes\":{{\"element_of\":{},\"pointer\":{},\"sha256\":{}}}}}",
                quoted(&element.id),
                quoted(&occurrence.id),
                quoted(&element.pointer),
                quoted(element.sha256.as_str())
            ));
        }
    }
    let position = |id: &str| outline.iter().position(|item| *item == id);
    for (place, id) in packet
        .roots
        .iter()
        .map(|root| ("/roots", root))
        .chain(packet.plan.iter().map(|plan| ("/plan", plan)))
        .chain(packet.profile.iter().map(|profile| ("/profile", profile)))
    {
        if packet.occurrence(id).is_none() {
            return Err(refuse("reference", format!("{packet_key}#{place}")));
        }
    }
    // One link per relation row under its base relation, then one
    // `carried_by` per pair of a source and a carrier that differ.
    let mut links: Vec<(&str, usize, &str)> = Vec::new();
    for (index, row) in packet.relations.iter().enumerate() {
        let place = format!("{packet_key}#/relations/{index}");
        let (Some(source), Some(_), Some(_)) = (
            position(&row.source),
            position(&row.target),
            packet.occurrence(&row.carrier),
        ) else {
            return Err(refuse("relation_end", place));
        };
        let link = (row.relation.as_str(), source, row.target.as_str());
        if links.contains(&link) {
            return Err(refuse("duplicate_link", place));
        }
        links.push(link);
    }
    let rows = links.len();
    for row in &packet.relations {
        if row.source != row.carrier
            && let Some(source) = position(&row.source)
        {
            let link = ("carried_by", source, row.carrier.as_str());
            if !links.contains(&link) {
                links.push(link);
            }
        }
    }
    // Link types by the outline position of their earliest source, then by
    // the fixed order; sources in outline order; targets in row order.
    let rank = |name: &str| {
        LINK_TYPES
            .iter()
            .position(|known| *known == name)
            .unwrap_or(LINK_TYPES.len())
    };
    let earliest = |name: &str| {
        links
            .iter()
            .filter(|link| link.0 == name)
            .map(|link| link.1)
            .min()
    };
    let mut types: Vec<&str> = Vec::new();
    for (name, _, _) in &links {
        if !types.contains(name) {
            types.push(name);
        }
    }
    types.sort_by_key(|name| (earliest(name), rank(name)));
    let mut link_text = Vec::new();
    for name in &types {
        let mut sources: Vec<usize> = links
            .iter()
            .filter(|link| link.0 == *name)
            .map(|link| link.1)
            .collect();
        sources.sort_unstable();
        sources.dedup();
        let per_source: Vec<String> = sources
            .iter()
            .map(|source| {
                let targets: Vec<String> = links
                    .iter()
                    .filter(|link| link.0 == *name && link.1 == *source)
                    .map(|link| format!("{}:{{}}", quoted(link.2)))
                    .collect();
                format!("{}:{{{}}}", quoted(outline[*source]), targets.join(","))
            })
            .collect();
        link_text.push(format!("{}:{{{}}}", quoted(name), per_source.join(",")));
    }
    let nodes: Vec<String> = outline
        .iter()
        .map(|item| format!("{{\"item\":{}}}", quoted(item)))
        .collect();
    let mut view = format!("{{\"items\":{{{}}}", items.join(","));
    if rows > 0 {
        view.push_str(&format!(",\"links\":{{{}}}", link_text.join(",")));
    }
    view.push_str(&format!(
        ",\"documents\":[{{\"id\":{},\"title\":{},\"outline\":[{}]}}]}}\n",
        quoted(&format!("packet.{}", packet.id)),
        quoted(&format!("Packet {}", packet.id)),
        nodes.join(",")
    ));
    let mut derived = Map::new();
    derived.insert("bytes".into(), json!(view.len()));
    derived.insert("sha256".into(), json!(Digest::from_bytes(view.as_bytes())));
    derived.insert("items".into(), json!(outline.len()));
    derived.insert("links".into(), json!(rows));
    derived.insert("carried_by".into(), json!(links.len() - rows));
    derived.insert("view".into(), json!(view));
    Ok(Value::Object(derived))
}
