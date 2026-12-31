use super::{Node, Result, Rule};

// A signature selects exactly one scoped member. Extra typed fields can use the
// same node readers as the enclosing description, without changing step().
pub(super) struct Params {
    selectors: &'static [&'static str],
    fields: &'static [Parameter],
    repair: Rule,
}
struct Parameter {
    name: &'static str,
    required: bool,
    validate: fn(&Node<'_>) -> Result<()>,
}
impl Params {
    pub(super) fn select(&self, params: &Node<'_>) -> Result<&'static str> {
        let map = params.object()?;
        let mut selected = self
            .selectors
            .iter()
            .copied()
            .filter(|k| map.contains_key(*k));
        let selector = selected.next().ok_or_else(|| params.error(self.repair))?;
        if selected.next().is_some() {
            return Err(params.error(self.repair));
        }
        for key in map.keys() {
            if key != selector && !self.fields.iter().any(|f| f.name == key) {
                return Err(params.member(key)?.error(
                    if matches!(key.as_str(), "source" | "unit") {
                        self.repair
                    } else {
                        super::UNKNOWN
                    },
                ));
            }
        }
        for f in self.fields {
            if f.required || map.contains_key(f.name) {
                (f.validate)(&params.member(f.name)?)?;
            }
        }
        Ok(selector)
    }
}
const SOURCE: Params = Params {
    selectors: &["source"],
    fields: &[],
    repair: (
        "params_source",
        "Set params.source to a declared source; omit params.unit.",
    ),
};
const UNIT: Params = Params {
    selectors: &["unit"],
    fields: &[],
    repair: (
        "params_unit",
        "Set params.unit to a declared unit; omit params.source.",
    ),
};
const EITHER: Params = Params {
    selectors: &["source", "unit"],
    fields: &[],
    repair: (
        "params_selector",
        "Set exactly one of params.source and params.unit.",
    ),
};

pub(super) struct Kind {
    pub name: &'static str,
    pub params: Params,
    pub coordinate: Option<Coordinate>,
    pub after: &'static [&'static str],
    pub after_if_present: &'static [&'static str],
    pub changes: &'static [&'static str],
}
// All destinations currently use the closed logical-key grammar. Adapters can
// narrow it per write kind; provider readback order belongs to resolution.
#[derive(Clone, Copy)]
pub(super) enum Coordinate {
    RelativeKey,
    Opens(&'static str),
    Closes(&'static str),
}
const WRITE: Option<Coordinate> = Some(Coordinate::RelativeKey);
const READ: Option<Coordinate> = None;
const fn kind(
    name: &'static str,
    params: Params,
    coordinate: Option<Coordinate>,
    after: &'static [&'static str],
    after_if_present: &'static [&'static str],
    changes: &'static [&'static str],
) -> Kind {
    Kind {
        name,
        params,
        coordinate,
        after,
        after_if_present,
        changes,
    }
}
// A slash separates alternatives for one requirement. A unit-scoped
// predecessor of a unit step matches that unit, otherwise match the source.
// A unit-only requirement prefixed with '?' does not apply to a source selector.
pub(super) const KINDS: &[Kind] = &[
    kind("history.project", SOURCE, READ, &[], &[], &[]),
    kind("history.scan", SOURCE, READ, &["history.project"], &[], &[]),
    kind(
        "git.push",
        SOURCE,
        WRITE,
        &["history.scan"],
        &["repo.create"],
        &["reviewed_forward_fix"],
    ),
    kind(
        "git.tag",
        SOURCE,
        WRITE,
        &["history.scan", "ci.observe"],
        &[],
        &["tag_corrected_revision"],
    ),
    kind(
        "history.replace",
        SOURCE,
        WRITE,
        &["history.scan"],
        &[],
        &[],
    ),
    kind("ref.delete", SOURCE, WRITE, &["release.verify"], &[], &[]),
    kind("repo.create", SOURCE, WRITE, &["history.scan"], &[], &[]),
    kind(
        "visibility.set",
        EITHER,
        WRITE,
        &["history.scan"],
        &["repo.create", "?image.push"],
        &[],
    ),
    kind("build", UNIT, READ, &["history.project"], &[], &[]),
    kind(
        "ci.observe",
        SOURCE,
        READ,
        &[],
        &["git.push/history.replace/ci.dispatch"],
        &[],
    ),
    kind(
        "ci.dispatch",
        SOURCE,
        WRITE,
        &[],
        &["git.push/history.replace"],
        &[],
    ),
    kind(
        "transfer.create",
        SOURCE,
        Some(Coordinate::Opens("transfer")),
        &[],
        &[],
        &[],
    ),
    kind(
        "transfer.upload",
        SOURCE,
        WRITE,
        &["transfer.create"],
        &[],
        &[],
    ),
    kind(
        "transfer.delete",
        SOURCE,
        Some(Coordinate::Closes("transfer")),
        &[],
        &[],
        &[],
    ),
    kind("hosted.release", SOURCE, WRITE, &["git.tag"], &[], &[]),
    kind("github.release", SOURCE, WRITE, &["git.tag"], &[], &[]),
    kind(
        "asset.upload",
        UNIT,
        WRITE,
        &["git.tag"],
        &["github.release"],
        &["rebuild_unpublished"],
    ),
    kind(
        "image.push",
        UNIT,
        WRITE,
        &["git.tag"],
        &[],
        &["rebuild_unpublished"],
    ),
    kind("lock.resolve", UNIT, READ, &[], &[], &[]),
    kind(
        "crate.upload",
        UNIT,
        WRITE,
        &["git.tag", "lock.resolve"],
        &[],
        &["rebuild_unpublished"],
    ),
    kind("worker.deploy", UNIT, WRITE, &[], &[], &[]),
    kind("access.set", UNIT, WRITE, &[], &["worker.deploy"], &[]),
    kind("release.verify", UNIT, READ, &[], &[], &[]),
];
impl Kind {
    pub(super) fn unit_only(&self) -> bool {
        self.params.selectors == ["unit"]
    }
}
