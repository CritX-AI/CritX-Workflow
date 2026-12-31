//! Save attributed judgments without changing the original subject bytes.
//!
//! Implements: DD-02. The caller selects the originals and derives requirements
//! independently of the saved review. Neither a visit nor a save judges an item.
pub mod argument;
pub mod diff;
pub mod inspection;
pub mod mcp;
#[cfg(feature = "mutate")]
pub mod mutate;
pub mod reduction;

use critx_protocol::review::{CommentTarget, Error, Review, Subject, Unit, canonical_bytes};
use critx_wire::Code;

/// An immutable saved generation. Clone its review to continue editing.
#[derive(Debug)]
pub struct Snapshot {
    review: Review,
    bytes: Vec<u8>,
}
impl Snapshot {
    #[must_use]
    pub fn review(&self) -> &Review {
        &self.review
    }
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Start another plan with the published statements and their original attribution,
/// not the judgements or decisions made against the earlier plan.
pub fn carry_remarks(review: &mut Review, prior: &Review) {
    review.remarks.clone_from(&prior.remarks);
    review.actors.clone_from(&prior.actors);
    review.origins.clone_from(&prior.origins);
    review.evidence.clone_from(&prior.evidence);
    retain_remark_context(review, &prior.units);
}

/// Keep the context named by a historical statement even when its document
/// or criterion is no longer selected. It is not a current requirement.
pub fn retain_remark_context(review: &mut Review, old_units: &[Unit]) {
    let mut needed: std::collections::BTreeSet<_> = review
        .remarks
        .iter()
        .filter_map(|r| r.unit.as_ref())
        .chain(review.judgements.iter().map(|j| &j.unit))
        .chain(review.waivers.iter().map(|w| &w.unit))
        .chain(review.observations.iter().map(|o| &o.unit))
        .collect();
    for u in &review.units {
        needed.remove(&u.id);
    }
    review
        .units
        .extend(old_units.iter().filter(|u| needed.remove(&u.id)).cloned());
    let anchors = review
        .units
        .iter()
        .map(|u| &u.anchor)
        .chain(review.remarks.iter().map(|r| &r.anchor))
        .chain(review.comments.iter().filter_map(|c| match &c.target {
            CommentTarget::Anchor(a) => Some(a),
            CommentTarget::Remark(_) => None,
        }))
        .chain(review.proposals.iter().map(|p| &p.target));
    // Prefer the last edited body to an earlier annotation on the same path.
    let bindings = review
        .edits
        .iter()
        .rev()
        .map(|e| (&e.document, &e.after))
        .chain(anchors.map(|a| (&a.document, &a.revision)));
    let mut known = review
        .subjects
        .iter()
        .chain(&review.baselines)
        .map(|s| &s.path)
        .collect::<std::collections::BTreeSet<_>>();
    let mut retained = Vec::new();
    for (path, original) in bindings {
        if known.insert(path) {
            retained.push(Subject {
                path: path.clone(),
                original: original.clone(),
            });
        }
    }
    review.baselines.extend(retained);
    for id in review
        .remarks
        .iter()
        .filter_map(|r| r.criterion.as_ref())
        .chain(review.units.iter().filter_map(|u| u.criterion.as_ref()))
    {
        if !review.scope.criteria.contains(id) {
            review.scope.criteria.push(id.clone());
        }
    }
}

/// Consume a draft or working copy and freeze the next revision.
///
/// # Errors
/// Refuses revision overflow, invalid review data or a canonical encoding failure.
pub fn save(mut review: Review) -> Result<Snapshot, Error> {
    review.revision = review
        .revision
        .checked_add(1)
        .ok_or_else(|| Error::new(Code::InvalidRelationship, None, "/revision"))?;
    let bytes = canonical_bytes(&review)?;
    Ok(Snapshot { review, bytes })
}

#[cfg(feature = "acp")]
#[path = "studio/acp.rs"]
pub mod acp;
#[cfg(feature = "render")]
#[path = "render/artifact_style.rs"]
pub mod artifact_style;
#[cfg(feature = "render")]
pub use regen_render::review as templates;
#[cfg(feature = "acp")]
#[path = "studio/presets.rs"]
pub mod presets;
#[cfg(feature = "store")]
pub mod store;
#[cfg(feature = "studio")]
pub mod studio;
