//! Display placement is local to a version; a projection through an edit cannot change the review record.
use super::*;
use critx_protocol::review::locate::{SubjectIndex, charge};
use std::ops::Range;

pub(super) struct Originals(pub(super) BTreeMap<Key, Vec<u8>>);
impl Originals {
    pub fn load(r: &Review, s: &Store) -> Result<Self> {
        let mut bodies = BTreeMap::new();
        let mut total = 0u64;
        let limit = Limits::default().artifacts;
        let refs = store::bindings(r).map_err(error)?;
        if refs.len() > limit.max_files {
            return Err(invalid("Review exceeds max_files"));
        }
        for (key, (b, required)) in refs {
            total = total
                .checked_add(b.byte_len)
                .filter(|v| *v <= limit.max_total_bytes)
                .ok_or_else(|| invalid("Review exceeds max_total_bytes"))?;
            if b.byte_len > limit.max_file_bytes {
                return Err(invalid("Original exceeds max_file_bytes"));
            }
            if let Some(body) = store::present(s.original(&b), required).map_err(error)? {
                bodies.insert(key, body);
            }
        }
        Ok(Self(bodies))
    }
    pub fn body(&self, key: &Key) -> Result<&[u8]> {
        self.0
            .get(key)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("Missing original: {key}")))
    }
    pub fn placement<'a>(&'a self, r: &'a Review, criteria: &[String]) -> Result<Placement<'a>> {
        let set = ArtifactSet::new(
            &self
                .0
                .iter()
                .map(|(k, b)| critx_wire::SealedArtifact {
                    key: k.as_str(),
                    bytes: b,
                })
                .collect::<Vec<_>>(),
            Limits::default().artifacts,
        )
        .map_err(error)?;
        let req = derive_requirements((&r.subjects, &set), Some((&r.baselines, &set)), criteria)
            .map_err(error)?;
        let coverage = check(r, &set, &req).map_err(error)?;
        let index: BTreeMap<_, _> = self
            .0
            .iter()
            .map(|(k, b)| (k, SubjectIndex::new(b)))
            .collect();
        let mut budget = LOCATION_BUDGET;
        let mut edits = BTreeMap::<_, Vec<_>>::new();
        // Only witnessed edits project a display span. Track chronology when a branch returns to old bytes.
        for (i, e) in r
            .edits
            .iter()
            .enumerate()
            .filter(|(_, e)| coverage.checked_edits.contains(e.id.as_str()))
        {
            let mut changes = Vec::new();
            for p in &e.replacements {
                if let Location::Exact(range) = index[&e.before.key]
                    .locate(&p.target, true, &mut budget)
                    .map_err(error)?
                {
                    changes.push((range, p.replacement.len()));
                }
            }
            changes.sort_by_key(|(r, _)| r.start);
            edits
                .entry((&e.document, &e.before.key))
                .or_default()
                .push((i, &e.id, &e.after.key, changes));
        }
        let closed = closed_remarks(&coverage, |a, b| {
            a.text == b.text
                && a.kind == b.kind
                && a.criterion == b.criterion
                && a.anchor == b.anchor
        });
        Ok(Placement {
            checked_edits: coverage.checked_edits,
            closed,
            current: coverage.current,
            index,
            edits,
            budget,
            units: req
                .units
                .into_iter()
                .filter(|u| u.judge)
                .map(|u| {
                    let judged = !coverage.unjudged.contains_key(&u.unit.id);
                    (u.unit, judged)
                })
                .collect(),
            unjudged: coverage.unjudged.len(),
        })
    }
}
#[derive(serde::Serialize)]
pub(super) struct Position {
    pub target: String,
    pub section: Option<String>,
    pub last: String,
    pub span: Range<usize>,
    pub original: Range<usize>,
    pub changed_by: Option<String>,
}
type Step<'a> = (usize, &'a String, &'a Key, Vec<(Range<usize>, usize)>);
pub(super) struct Placement<'a> {
    index: BTreeMap<&'a Key, SubjectIndex<'a>>,
    edits: BTreeMap<(&'a Key, &'a Key), Vec<Step<'a>>>,
    budget: usize,
    pub units: Vec<(Unit, bool)>,
    pub unjudged: usize,
    pub checked_edits: std::collections::BTreeSet<&'a str>,
    pub closed: std::collections::BTreeSet<&'a str>,
    pub current: BTreeMap<(&'a str, &'a str), &'a Judgement>,
}
/// Across an outside version only transport a passage in the unchanged prefix or suffix.
/// If both imply different places (repeated text), neither is evidence of the location.
fn unchanged_range(before: &[u8], after: &[u8], r: Range<usize>) -> Option<Range<usize>> {
    let prefix = after.get(..r.end) == before.get(..r.end);
    let tail = before.len().checked_sub(r.start)?;
    let suffix = after
        .len()
        .checked_sub(tail)
        .filter(|&i| after[i..] == before[r.start..]);
    match (prefix, suffix) {
        (true, Some(i)) if i != r.start => None,
        (true, _) => Some(r),
        (false, Some(i)) => Some(i..i + r.len()),
        _ => None,
    }
}
impl Placement<'_> {
    pub fn restore_candidate(&self, p: &Proposal, sub: &Subject) -> Option<Replacement> {
        let original = self.index[&p.target.revision.key].bytes();
        let Location::Exact(old) = locate(&p.target, original) else {
            return None;
        };
        let now = unchanged_range(original, self.index[&sub.original.key].bytes(), old)?;
        let (Suggestion::Replacement(text) | Suggestion::Insertion(text)) = &p.suggestion else {
            return None;
        };
        Some(Replacement {
            target: Target::Span {
                span: Span {
                    start: now.start as u64,
                    end: now.end as u64,
                },
            },
            replacement: text.clone(),
        })
    }
    pub fn applied(
        &mut self,
        r: &Review,
        sub: &Subject,
        action: &Action,
    ) -> Option<(bool, Option<Replacement>)> {
        let Action::Apply { edit, proposal } = action else {
            return None;
        };
        let e = r.edits.iter().find(|e| &e.id == edit)?;
        let p = r.proposals.iter().find(|p| &p.id == proposal)?;
        let present = self.applied_span(r, sub, e, p).is_ok();
        Some((
            present,
            if present {
                None
            } else {
                self.restore_candidate(p, sub)
            },
        ))
    }
    /// Locate one applied replacement, not the whole remark or its batch siblings.
    pub fn applied_span(
        &mut self,
        r: &Review,
        sub: &Subject,
        edit: &Edit,
        proposal: &Proposal,
    ) -> Result<(Range<usize>, Range<usize>)> {
        let changed = || {
            StudioError::invalid(
                "revert_changed",
                "The applied passage has changed since this edit. No text was reverted.",
            )
        };
        let Location::Exact(original) = self.index[&edit.before.key]
            .locate(&proposal.target.target, true, &mut self.budget)
            .map_err(error)?
        else {
            return Err(changed());
        };
        let mut span = original.clone();
        let at = r
            .edits
            .iter()
            .position(|e| e.id == edit.id)
            .ok_or_else(changed)?;
        let mut key = &edit.before.key;
        for (i, e) in r
            .edits
            .iter()
            .enumerate()
            .skip(at)
            .filter(|(_, e)| e.document == sub.path)
        {
            if &e.before.key != key {
                span = unchanged_range(
                    self.index[key].bytes(),
                    self.index[&e.before.key].bytes(),
                    span,
                )
                .ok_or_else(changed)?;
            }
            let (_, _, next, changes) = self
                .edits
                .get(&(&sub.path, key))
                .and_then(|steps| steps.iter().find(|s| s.0 == i))
                .ok_or_else(changed)?;
            let mut delta = 0isize;
            let mut len = span.len();
            for (range, n) in changes {
                if i == at && *range == original {
                    len = *n;
                } else if range.end <= span.start
                    && !(range.is_empty() && range.start == span.start && span.is_empty())
                {
                    delta += *n as isize - range.len() as isize;
                } else if range.start < span.end || range.start == span.start {
                    return Err(changed());
                }
            }
            let start = span.start.checked_add_signed(delta).ok_or_else(changed)?;
            span = start..start.checked_add(len).ok_or_else(changed)?;
            key = next;
        }
        if key != &sub.original.key {
            span = unchanged_range(
                self.index[key].bytes(),
                self.index[&sub.original.key].bytes(),
                span,
            )
            .ok_or_else(changed)?;
        }
        Ok((original, span))
    }
    pub fn position(
        &mut self,
        a: &Anchor,
        sub: &Subject,
        d: &Draft<'_>,
    ) -> Result<Option<Position>> {
        let Location::Exact(mut span) = self.index[&a.revision.key]
            .locate(&a.target, true, &mut self.budget)
            .map_err(error)?
        else {
            return Ok(None);
        };
        let original = span.clone();
        let mut changed_by = None;
        let mut key = &a.revision.key;
        let mut first = 0;
        while key != &sub.original.key {
            let Some(steps) = self.edits.get(&(&a.document, key)) else {
                return Ok(None);
            };
            let Some((i, id, next, changes)) =
                steps.get(steps.partition_point(|(i, _, _, _)| *i < first))
            else {
                return Ok(None);
            };
            let mut delta = 0isize;
            let mut end_delta = 0isize;
            for (range, n) in changes {
                charge(&mut self.budget, 1).map_err(error)?;
                if range.end <= span.start {
                    delta += *n as isize - range.len() as isize;
                    end_delta += *n as isize - range.len() as isize;
                } else if range.start < span.end {
                    if range.start <= span.start && span.end <= range.end {
                        span = range.clone();
                    } else if !(span.start <= range.start && range.end <= span.end) {
                        return Ok(None);
                    }
                    end_delta += *n as isize - range.len() as isize;
                    changed_by = Some((*id).clone());
                }
            }
            span = span
                .start
                .checked_add_signed(delta)
                .ok_or_else(|| invalid("Invalid shifted anchor"))?
                ..span
                    .end
                    .checked_add_signed(end_delta)
                    .ok_or_else(|| invalid("Invalid shifted anchor"))?;
            key = next;
            first = i + 1;
        }
        let whole = span.start == 0 && span.end as u64 == sub.original.byte_len;
        Ok(d.position(&span).map(|(id, sec, last)| Position {
            target: if whole
                && (matches!(&a.target, Target::Element { id, .. } if id == "document")
                    || id == "b1" && matches!(a.target, Target::Span { .. }))
            {
                "document".into()
            } else if id.starts_with('c')
                && matches!(&a.target, Target::Element { id, .. } if id.starts_with('s'))
            {
                format!("s{}-{}", span.start, span.end)
            } else {
                id.into()
            },
            section: sec.map(str::to_owned),
            last: last.into(),
            span,
            original,
            changed_by,
        }))
    }
}
