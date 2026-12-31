//! Validate author intent before resolving checkouts, operator bindings or public observations.
use crate::release_description::{Refusal, ReleaseDescription};
use critx_wire::{
    JsonLimits, Key, RecordRef, Sha256Hex, WireError, canonical_value_bytes, parse_bounded_json,
    sha256_hex,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

type Result<T, E = Refusal> = std::result::Result<T, E>;
type Names<'a> = BTreeSet<&'a str>;
mod kinds;
mod ordering;
use kinds::{KINDS, Kind};

// Keep the refusal and the repair together wherever the same rule is checked.
type Rule = (&'static str, &'static str);
const UNKNOWN: Rule = (
    "unknown_member",
    "Remove this member from the closed record.",
);
const MISSING: Rule = ("missing_member", "Supply this required member.");
const NAME: Rule = (
    "logical_name",
    "Use ASCII letters, digits, dot, underscore or hyphen; start with a letter or digit.",
);
const UNIT: Rule = ("unknown_unit", "Name a declared unit.");
const SOURCE: Rule = ("unknown_source", "Name a declared source.");
const TRAIN: Rule = (
    "train_version",
    "Fix the train format to critx.release-train/1 or critx.release-train/2 and use that exact reader.",
);
const NAME_LIMIT: Rule = ("name_bytes", "Shorten this name to at most 128 bytes.");
const KEY: Rule = (
    "logical_key",
    "Use a relative key of ASCII letters, digits, dots, underscores or hyphens separated by /; omit empty, option-like, . and .. segments.",
);
const DUPLICATE: Rule = ("duplicate_name", "List each name once.");

fn refusal(pointer: String, (code, next): Rule) -> Refusal {
    Refusal {
        code,
        pointer,
        next,
        detail: String::new(),
    }
}

/// A borrowed value carries its location through nested closed shapes and relations.
struct Node<'a> {
    v: &'a Value,
    at: String,
}
impl<'a> Node<'a> {
    fn error(&self, rule: Rule) -> Refusal {
        refusal(self.at.clone(), rule)
    }
    fn path(&self, key: &str) -> String {
        format!("{}/{}", self.at, key.replace('~', "~0").replace('/', "~1"))
    }
    fn member(&self, key: &str) -> Result<Self> {
        let at = self.path(key);
        match self.v.get(key) {
            Some(v) => Ok(Self { v, at }),
            None => Err(refusal(at, MISSING)),
        }
    }
    fn object(&self) -> Result<&'a Map<String, Value>> {
        self.v
            .as_object()
            .ok_or_else(|| self.error(("object", "Supply a JSON object.")))
    }
    fn closed(&self, fields: &[&str]) -> Result<()> {
        if let Some(key) = self
            .object()?
            .keys()
            .find(|k| !fields.contains(&k.as_str()))
        {
            return Err(refusal(self.path(key), UNKNOWN));
        }
        Ok(())
    }
    fn named(&self) -> Result<impl Iterator<Item = Result<(&'a str, Self)>> + '_> {
        self.named_by(name)
    }
    fn named_by(
        &self,
        valid: fn(&str) -> bool,
    ) -> Result<impl Iterator<Item = Result<(&'a str, Self)>> + '_> {
        Ok(self.object()?.iter().map(move |(key, v)| {
            let item = Self {
                v,
                at: self.path(key),
            };
            if key.len() > 128 {
                return Err(item.error(NAME_LIMIT));
            }
            if !valid(key) {
                return Err(item.error(NAME));
            }
            Ok((key.as_str(), item))
        }))
    }
    fn rows(&self) -> Result<impl Iterator<Item = Self> + '_> {
        Ok(self
            .v
            .as_array()
            .ok_or_else(|| self.error(("array", "Supply a JSON array.")))?
            .iter()
            .enumerate()
            .map(|(i, v)| Self {
                v,
                at: format!("{}/{i}", self.at),
            }))
    }
    fn text(&self) -> Result<&'a str> {
        self.v
            .as_str()
            .ok_or_else(|| self.error(("text", "Supply a JSON string.")))
    }
    fn name(&self) -> Result<&'a str> {
        self.name_by(name)
    }
    fn name_by(&self, valid: fn(&str) -> bool) -> Result<&'a str> {
        self.text().and_then(|s| {
            if s.len() > 128 {
                return Err(self.error(NAME_LIMIT));
            }
            if valid(s) {
                Ok(s)
            } else {
                Err(self.error(NAME))
            }
        })
    }
    fn key(&self) -> Result<&'a str> {
        let s = self.text()?;
        if Key::parse(s).is_err() || !s.split('/').all(segment) {
            return Err(self.error(KEY));
        }
        Ok(s)
    }
    fn one(&self, values: &[&str], rule: Rule) -> Result<&'a str> {
        self.v
            .as_str()
            .filter(|s| values.contains(s))
            .ok_or_else(|| self.error(rule))
    }
    fn names(&self) -> Result<Names<'a>> {
        self.names_by(name)
    }
    fn names_by(&self, valid: fn(&str) -> bool) -> Result<Names<'a>> {
        let mut names = Names::new();
        for row in self.rows()? {
            if !names.insert(row.name_by(valid)?) {
                return Err(row.error(DUPLICATE));
            }
        }
        Ok(names)
    }
    fn declared(&self, names: &Names<'_>, rule: Rule) -> Result<&'a str> {
        let s = self.name()?;
        if !names.contains(s) {
            return Err(self.error(rule));
        }
        Ok(s)
    }
    fn digest(&self) -> Result<()> {
        if Sha256Hex::parse(self.text()?).is_err() {
            return Err(self.error(("digest", "Supply 64 lowercase SHA-256 hex digits.")));
        }
        Ok(())
    }
}
fn segment(s: &str) -> bool {
    !s.is_empty()
        && !matches!(s, "." | "..")
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn name(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) && segment(s)
}
fn unit_name(s: &str) -> bool {
    name(s)
        || s.split_once('@').is_some_and(|(local, domain)| {
            name(local)
                && domain.contains('.')
                && domain
                    .split('.')
                    .all(|label| name(label) && !label.contains('_') && !label.ends_with('-'))
        })
}
struct Destination<'a> {
    target: &'a str,
    coordinate: &'a str,
    audience: &'a str,
}
struct Declarations<'a> {
    sources: Names<'a>,
    units: BTreeMap<&'a str, &'a str>,
    destinations: BTreeMap<&'a str, Destination<'a>>,
    authorities: Names<'a>,
}
fn units<'a>(node: &Node<'a>, sources: &Names<'_>) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut result = BTreeMap::new();
    for row in node.named_by(unit_name)? {
        let (id, unit) = row?;
        unit.closed(&["repo", "kind", "path", "uses", "bytes"])?;
        let repo = unit.member("repo")?.declared(sources, SOURCE)?;
        unit.member("kind")?.one(
            &["manifest", "policy", "compatibility", "artifact"],
            (
                "unit_kind",
                "Choose manifest, policy, compatibility or artifact.",
            ),
        )?;
        if id.contains('@') && unit.v.get("kind").and_then(Value::as_str) != Some("compatibility") {
            return Err(unit.error((
                "qualified_unit",
                "Use a qualified unit ID only for a compatibility selector.",
            )));
        }
        unit.member("path")?.key()?;
        let uses = unit.member("uses")?;
        if uses.names()?.is_empty() {
            return Err(uses.error(("empty_uses", "List the intended uses of this unit.")));
        }
        for usage in uses.rows()? {
            usage.one(
                &["tested", "delivered", "uploaded"],
                ("unit_use", "Choose tested, delivered or uploaded."),
            )?;
        }
        if unit.v.get("bytes").is_some() {
            let b = unit.member("bytes")?;
            b.closed(&["key", "byte_len", "sha256"])?;
            b.member("key")?.key()?;
            let len = b.member("byte_len")?;
            if len.v.as_u64().is_none() {
                return Err(len.error(("byte_length", "Supply the nonnegative byte length.")));
            }
            b.member("sha256")?.digest()?;
        }
        result.insert(id, repo);
    }
    Ok(result)
}
fn declarations<'a>(root: &Node<'a>) -> Result<Declarations<'a>> {
    let sources = root.member("sources")?.names()?;
    if sources.is_empty() {
        return Err(refusal(
            root.path("sources"),
            ("empty_sources", "List the repositories to pin."),
        ));
    }
    let units = units(&root.member("units")?, &sources)?;
    let mut destinations = BTreeMap::new();
    for row in root.member("destinations")?.named()? {
        let (id, d) = row?;
        d.closed(&["target", "coordinate", "audience"])?;
        let binding = d.member("target")?;
        let target = binding.name()?;
        if target.contains('.') {
            return Err(binding.error((
                "target_name",
                "Name a logical target without dots, not a host address.",
            )));
        }
        destinations.insert(
            id,
            Destination {
                target,
                coordinate: d.member("coordinate")?.key()?,
                audience: d.member("audience")?.name()?,
            },
        );
    }
    let mut authorities = Names::new();
    for row in root.member("authorities")?.named()? {
        let (id, a) = row?;
        a.closed(&["role"])?;
        a.member("role")?.name()?;
        authorities.insert(id);
    }
    Ok(Declarations {
        sources,
        units,
        destinations,
        authorities,
    })
}
fn obligations(root: &Node<'_>, d: &Declarations<'_>) -> Result<()> {
    if root.v.get("policy").is_some() {
        let policy = root.member("policy")?;
        policy.closed(&["source", "path", "locks"])?;
        policy.member("source")?.declared(&d.sources, SOURCE)?;
        policy.member("path")?.key()?;
        for row in policy.member("locks")?.named()? {
            let (repo, lock) = row?;
            if !d.sources.contains(repo) {
                return Err(lock.error(SOURCE));
            }
            lock.key()?;
        }
    }
    for row in root.member("checks")?.named()? {
        let (_, check) = row?;
        check.closed(&[
            "suite",
            "target",
            "features",
            "units",
            "predicate",
            "freshness",
        ])?;
        for key in ["suite", "target", "predicate"] {
            check.member(key)?.name()?;
        }
        check.member("features")?.names()?;
        let population = check.member("units")?;
        if population.names_by(unit_name)?.is_empty() {
            return Err(
                population.error(("empty_population", "List the units this check exercises."))
            );
        }
        for unit in population.rows()? {
            if !d.units.contains_key(unit.text()?) {
                return Err(unit.error(UNIT));
            }
        }
        check.member("freshness")?.one(
            &["commit", "inputs"],
            ("freshness", "Choose commit or inputs."),
        )?;
    }
    Ok(())
}

struct Step<'a> {
    id: &'a str,
    kind: &'static Kind,
    subject: &'a str,
    repo: &'a str,
    selector: &'static str,
    node: Node<'a>,
}
struct Graph<'a> {
    steps: BTreeMap<&'a str, Step<'a>>,
    outputs: BTreeMap<&'a str, &'a str>,
}
fn step<'a>(node: Node<'a>, d: &Declarations<'a>) -> Result<Step<'a>> {
    node.closed(&[
        "id",
        "kind",
        "needs",
        "inputs",
        "outputs",
        "params",
        "destination",
        "authority",
    ])?;
    let id = node.member("id")?.name()?;
    let k = node.member("kind")?;
    let kind = KINDS
        .iter()
        .find(|knd| k.v.as_str() == Some(knd.name))
        .ok_or_else(|| k.error(("step_kind", "Choose an installed step kind.")))?;
    let params = node.member("params")?;
    let selector = kind.params.select(&params)?;
    let field = params.member(selector)?;
    let (subject, repo) = if selector == "source" {
        let source = field.declared(&d.sources, SOURCE)?;
        (source, source)
    } else {
        let unit = field.name_by(unit_name)?;
        (unit, *d.units.get(unit).ok_or_else(|| field.error(UNIT))?)
    };
    Ok(Step {
        id,
        kind,
        subject,
        repo,
        selector,
        node,
    })
}
const WRITER: Rule = (
    "coordinate_writer",
    "Use one writer or one lifecycle pair on the same destination and authority, with the opener in the closer's needs.",
);

fn lifecycle_pair(first: &Step<'_>, second: &Step<'_>) -> bool {
    use kinds::Coordinate::{Closes, Opens};
    let (open, close) = match (first.kind.coordinate, second.kind.coordinate) {
        (Some(Opens(a)), Some(Closes(b))) if a == b => (first, second),
        (Some(Closes(a)), Some(Opens(b))) if a == b => (second, first),
        _ => return false,
    };
    open.node.v.get("destination") == close.node.v.get("destination")
        && open.node.v.get("authority") == close.node.v.get("authority")
        && close
            .node
            .v
            .get("needs")
            .and_then(Value::as_array)
            .is_some_and(|needs| needs.iter().any(|n| n.as_str() == Some(open.id)))
}

fn writes<'a>(s: &Step<'a>, d: &Declarations<'a>) -> Result<Option<(&'a str, &'a str)>> {
    for (field, missing, extra) in [
        (
            "destination",
            (
                "write_destination",
                "Name the declared destination for this write.",
            ),
            (
                "read_destination",
                "Remove destination from this read or preparation step.",
            ),
        ),
        (
            "authority",
            (
                "write_authority",
                "Name the declared authority for this write.",
            ),
            (
                "read_authority",
                "Remove authority from this read or preparation step.",
            ),
        ),
    ] {
        if s.kind.coordinate.is_some() != s.node.v.get(field).is_some() {
            return Err(refusal(
                s.node.path(field),
                if s.kind.coordinate.is_some() {
                    missing
                } else {
                    extra
                },
            ));
        }
    }
    if s.kind.coordinate.is_some() {
        let dest = s.node.member("destination")?;
        let target = d
            .destinations
            .get(dest.name()?)
            .ok_or_else(|| dest.error(("unknown_destination", "Name a declared destination.")))?;
        s.node.member("authority")?.declared(
            &d.authorities,
            ("unknown_authority", "Name a declared authority."),
        )?;
        return Ok(Some((target.target, target.coordinate)));
    }
    Ok(None)
}
fn graph<'a>(node: &Node<'a>, d: &Declarations<'a>) -> Result<Graph<'a>> {
    let mut steps = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    // None marks an already paired coordinate. The authored array may list the closer first.
    let mut writers = BTreeMap::new();
    for row in node.rows()? {
        let s = step(row, d)?;
        if steps.contains_key(s.id) {
            return Err(refusal(
                s.node.path("id"),
                ("duplicate_step", "Give this step a unique identifier."),
            ));
        }
        if let Some(key) = writes(&s, d)? {
            match writers.entry(key) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(Some(s.id));
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if !slot
                        .get()
                        .and_then(|id| steps.get(id))
                        .is_some_and(|prior| lifecycle_pair(prior, &s))
                    {
                        return Err(refusal(s.node.path("destination"), WRITER));
                    }
                    slot.insert(None);
                }
            }
        }
        for output in s.node.member("outputs")?.rows()? {
            let key = output.key()?;
            if outputs.insert(key, s.id).is_some() || d.units.contains_key(key) {
                return Err(output.error((
                    "output_writer",
                    "Use a unique output key distinct from the unit keys.",
                )));
            }
        }
        steps.insert(s.id, s);
    }
    for step in writers.values().flatten().filter_map(|id| steps.get(id)) {
        if matches!(step.kind.coordinate, Some(kinds::Coordinate::Closes(_))) {
            return Err(refusal(step.node.path("destination"), WRITER));
        }
    }
    Ok(Graph { steps, outputs })
}
fn batches(root: &Node<'_>, g: &Graph<'_>) -> Result<()> {
    let mut assigned = Names::new();
    for row in root.member("batches")?.named()? {
        let (_, batch) = row?;
        batch.closed(&["steps", "corrections"])?;
        let members = batch.member("steps")?;
        let ids = members.names()?;
        if ids.is_empty() {
            return Err(members.error((
                "empty_batch",
                "List at least one write step or remove this batch.",
            )));
        }
        for n in members.rows()? {
            let id = n.name()?;
            let s = g
                .steps
                .get(id)
                .ok_or_else(|| n.error(("batch_step", "Name a declared step in this batch.")))?;
            if s.kind.coordinate.is_none() {
                return Err(n.error(("batch_read", "List only external writes in a batch.")));
            }
            if !assigned.insert(id) {
                return Err(n.error((
                    "batch_overlap",
                    "Place this step in only one suggested batch.",
                )));
            }
        }
        if batch.v.get("corrections").is_none() {
            continue;
        }
        let corrections = batch.member("corrections")?;
        if corrections.v.as_array().is_some_and(Vec::is_empty) {
            return Err(corrections.error((
                "empty_corrections",
                "Omit corrections when no changes are listed.",
            )));
        }
        let mut clauses = BTreeSet::new();
        for clause in corrections.rows()? {
            clause.closed(&["step", "change"])?;
            let n = clause.member("step")?;
            let id = n.name()?;
            let s = g.steps.get(id).ok_or_else(|| {
                n.error((
                    "correction_step",
                    "Name the write step this correction covers.",
                ))
            })?;
            n.declared(
                &ids,
                (
                    "correction_batch",
                    "Name a step in this correction's own batch.",
                ),
            )?;
            let change = clause.member("change")?.one(
                s.kind.changes,
                (
                    "correction_change",
                    "Choose a listed same-version change for this kind of write.",
                ),
            )?;
            if !clauses.insert((id, change)) {
                return Err(clause.error((
                    "duplicate_correction",
                    "List each step and change pair once.",
                )));
            }
        }
    }
    Ok(())
}
fn probes(root: &Node<'_>, d: &Declarations<'_>, g: &Graph<'_>) -> Result<()> {
    for row in root.member("validation")?.named()? {
        let (_, probe) = row?;
        probe.closed(&["needs", "destination", "reader", "sha256", "predicate"])?;
        probe.member("needs")?.names()?;
        for n in probe.member("needs")?.rows()? {
            if !g.steps.contains_key(n.name()?) {
                return Err(n.error((
                    "probe_need",
                    "Name a declared prerequisite step for this probe.",
                )));
            }
        }
        let dest = probe.member("destination")?;
        let target = d.destinations.get(dest.name()?).ok_or_else(|| {
            dest.error((
                "probe_destination",
                "Name the declared destination to probe.",
            ))
        })?;
        let reader = probe.member("reader")?;
        if reader.name()? != target.audience {
            return Err(reader.error((
                "probe_reader",
                "Name the audience declared for this destination.",
            )));
        }
        match (probe.v.get("sha256"), probe.v.get("predicate")) {
            (Some(_), None) => probe.member("sha256")?.digest()?,
            (None, Some(_)) => {
                probe.member("predicate")?.name()?;
            }
            _ => {
                return Err(probe.error((
                    "probe_expectation",
                    "Supply exactly one expected sha256 or predicate.",
                )));
            }
        }
    }
    Ok(())
}
fn parse_error(error: WireError) -> Refusal {
    match error {
        WireError::JsonLimitExceeded {
            limit: "json/max_bytes",
            ..
        } => refusal(
            String::new(),
            (
                "description_bytes",
                "Reduce the description to at most 1 MiB.",
            ),
        ),
        WireError::JsonLimitExceeded {
            limit: "json/max_string_bytes",
            node_pointer,
            ..
        } => refusal(
            node_pointer.unwrap_or_default(),
            (
                "string_bytes",
                "Shorten this string or member name to at most 1024 bytes.",
            ),
        ),
        WireError::DuplicateJsonKey { pointer, .. } => refusal(
            pointer,
            (
                "duplicate_member",
                "Keep only one value for this JSON member.",
            ),
        ),
        other => {
            let mut r = refusal(
                String::new(),
                ("json", "Fix the JSON syntax at the reported position."),
            );
            r.detail = other.to_string();
            r
        }
    }
}

fn canonical_refusal() -> Refusal {
    refusal(
        String::new(),
        (
            "canonical",
            "Supply a canonically representable JSON record.",
        ),
    )
}

// All arrays in this closed format are sets. Validate in author order for pointers.
fn normalize(value: &mut Value) {
    match value {
        Value::Object(map) => map.values_mut().for_each(normalize),
        Value::Array(rows) => {
            rows.iter_mut().for_each(normalize);
            rows.sort_unstable_by(|a, b| sort_key(a).cmp(&sort_key(b)));
        }
        _ => {}
    }
}
fn sort_key(v: &Value) -> (Option<&str>, Option<&str>) {
    (
        v.as_str().or_else(|| {
            v.get("id")
                .or_else(|| v.get("step"))
                .and_then(Value::as_str)
        }),
        v.get("change").and_then(Value::as_str),
    )
}

impl ReleaseDescription {
    /// Freeze intent without reading a checkout, choosing a transport or running a probe.
    /// # Errors
    /// Returns the first malformed member or inconsistent relationship.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut intent = parse_bounded_json(
            bytes,
            JsonLimits {
                max_bytes: 1024 * 1024,
                max_string_bytes: 1024,
                ..JsonLimits::default()
            },
        )
        .map_err(parse_error)?;
        let root = Node {
            v: &intent,
            at: String::new(),
        };
        root.closed(&[
            "format",
            "id",
            "version",
            "sources",
            "units",
            "policy",
            "checks",
            "correction_evidence",
            "destinations",
            "authorities",
            "steps",
            "batches",
            "validation",
            "train",
        ])?;
        root.member("format")?.one(
            &[Self::FORMAT],
            ("format", "Use critx.release-description/1."),
        )?;
        for (field, code) in [
            ("steps", "steps_limit"),
            ("units", "units_limit"),
            ("destinations", "destinations_limit"),
            ("checks", "checks_limit"),
            ("batches", "batches_limit"),
        ] {
            let node = root.member(field)?;
            if node
                .v
                .as_array()
                .map(Vec::len)
                .or_else(|| node.v.as_object().map(Map::len))
                .is_some_and(|n| n > 4096)
            {
                return Err(node.error((code, "List at most 4096 entries in this member.")));
            }
        }
        root.member("id")?.name()?;
        root.member("version")?.name()?;
        root.member("correction_evidence")?.one(
            &["matching_inputs", "exact_plan"],
            (
                "correction_evidence",
                "Choose matching_inputs or exact_plan.",
            ),
        )?;
        if intent.get("train").is_some() {
            let t = root.member("train")?;
            t.closed(&["key", "format"])?;
            t.member("key")?.key()?;
            if t.v.get("format").is_none() {
                return Err(t.error(TRAIN));
            }
            t.member("format")?
                .one(&["critx.release-train/1", "critx.release-train/2"], TRAIN)?;
        }
        let d = declarations(&root)?;
        obligations(&root, &d)?;
        let g = graph(&root.member("steps")?, &d)?;
        let (needs, derived) = ordering::dependencies(&g, &d)?;
        batches(&root, &g)?;
        probes(&root, &d, &g)?;
        normalize(&mut intent);
        let canonical = canonical_value_bytes(&intent)
            .ok()
            .ok_or_else(canonical_refusal)?;
        let digest = sha256_hex(&canonical);
        Ok(Self {
            intent,
            canonical,
            digest,
            needs,
            derived,
        })
    }

    /// Match a later byte-bound train reference to the fixed output key and format.
    /// # Errors
    /// A train is missing, unexpected, or has the wrong format or key. Its bytes are not examined.
    pub fn check_train(&self, reference: Option<&RecordRef>) -> Result<()> {
        match (self.intent.get("train"), reference) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err(refusal(
                String::new(),
                (
                    "unexpected_train",
                    "Add train or supply no train reference.",
                ),
            )),
            (Some(_), None) => Err(refusal(
                "/train".into(),
                (
                    "missing_train",
                    "Supply the record reference named by train.",
                ),
            )),
            (Some(t), Some(r)) if t.get("format").and_then(Value::as_str) == Some(&r.format) => {
                if t.get("key").and_then(Value::as_str) == Some(r.key.as_str()) {
                    Ok(())
                } else {
                    Err(refusal(
                        "/train/key".into(),
                        (
                            "train_key",
                            "Use the train output key fixed by the description.",
                        ),
                    ))
                }
            }
            _ => Err(refusal("/train/format".into(), TRAIN)),
        }
    }
}

#[cfg(test)]
mod tests;
