use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub struct PublishedRoutes {
    pub issues: Vec<Value>,
    pub witnesses: Vec<Value>,
}

/// The host owns publication: it can hold the work lock across validation, export
/// and journaling. Cache acknowledgement follows a successful handoff.
pub trait SaveSink: Send + Sync + std::fmt::Debug {
    fn journaled(&self) -> bool {
        false
    }
    /// Missing route evidence on the host's published review, not the working draft.
    ///
    /// # Errors
    /// Returns the host error when the publication cannot be examined.
    fn published_route_issues(&self, _review: &Review) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }
    /// # Errors
    /// Reports an unreadable publication or invalid host route selection.
    fn published_routes(&self, review: &Review) -> Result<PublishedRoutes> {
        Ok(PublishedRoutes {
            issues: self.published_route_issues(review)?,
            witnesses: Vec::new(),
        })
    }
    /// A label only for decisions lacking a verified receipt; not a source of credit.
    fn claimed_via(
        &self,
        _review: &Review,
        _decision: &Disposition,
    ) -> Result<Option<&'static str>> {
        Ok(None)
    }
    /// Select the predecessor before recovery or export. A journaling host supplies
    /// authenticated bytes here instead of selecting a workspace file by its name.
    fn predecessor(
        &self,
        root: &std::path::Path,
        candidate: &Review,
        _cached_save: Option<u64>,
    ) -> Result<Option<Review>> {
        store::newest_record(root, &candidate.work_id, &candidate.id).map_err(error)
    }
    /// Read an earlier journal-indexed revision when a save acknowledgement was interrupted.
    fn publication(&self, _candidate: &Review, _revision: u64) -> Result<Option<Review>> {
        Ok(None)
    }
    /// Identify a completed export by the pending save's digest, never just its file name.
    fn exported(
        &self,
        _candidate: &Review,
        _revision: u64,
        _digest: &str,
    ) -> Result<Option<Review>> {
        Ok(None)
    }
    /// May retain a session mark on an unchanged act acknowledged before this process started.
    fn recognized(&self, _review: &Review, _act: &LocalAct<'_>) -> Result<bool> {
        Ok(false)
    }
    /// Keep an exact live act recoverable after reopen without publishing it.
    fn pending(
        &self,
        _review: &Review,
        _actor: &Actor,
        _act: Option<&LocalAct<'_>>,
        _decisions: &[&Disposition],
    ) -> Result<()> {
        Ok(())
    }
    /// Only generated IDs changed. Transfer existing pending receipts, not actor claims.
    fn rekeyed(&self, _before: &Review, _after: &Review) -> Result<()> {
        Ok(())
    }
    fn publish(
        &self,
        binding: &RecordRef,
        snapshot: &Snapshot,
        actor: &Actor,
        acts: &[LocalAct<'_>],
        decisions: &[&Disposition],
        originals: &BTreeMap<Key, Vec<u8>>,
        export: &mut dyn FnMut() -> Result<PathBuf>,
    ) -> Result<PathBuf>;
}

pub(super) fn predecessor(
    sink: Option<&dyn SaveSink>,
    root: &std::path::Path,
    candidate: &Review,
    cached_save: Option<u64>,
) -> Result<Option<Review>> {
    match sink {
        Some(s) => s.predecessor(root, candidate, cached_save),
        None => store::newest_record(root, &candidate.work_id, &candidate.id).map_err(error),
    }
}

/// Work and plan are in the snapshot; basis is the origin's `local-session` member.
#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub enum LocalAct<'a> {
    Judgement {
        origin: &'a Origin,
        judgement: &'a Judgement,
    },
    Waiver {
        origin: &'a Origin,
        waiver: &'a Waiver,
    },
}
impl LocalAct<'_> {
    pub(super) fn digest(&self) -> Result<Sha256Hex> {
        Ok(critx_wire::sha256_hex(
            &critx_wire::canonical_json_bytes(self).map_err(error)?,
        ))
    }
}

/// An exact waiver gets a person origin of its own; the waiver shape remains
/// unchanged. Never infer a session act from the waiver's actor label.
pub fn waiver_run(w: &Waiver) -> Result<String> {
    Ok(format!(
        "studio-waiver-{}",
        critx_wire::sha256_hex(&critx_wire::canonical_json_bytes(w).map_err(error)?)
    ))
}

pub(super) fn acts<'a>(r: &'a Review, actor: &Actor) -> Result<Vec<LocalAct<'a>>> {
    let origins: BTreeMap<_, _> = r
        .origins
        .iter()
        .filter(|o| o.session.is_some() && o.actor == actor.id)
        .map(|o| (o.id.as_str(), o))
        .collect();
    let mut acts: Vec<_> = r
        .judgements
        .iter()
        .filter_map(|j| {
            Some(LocalAct::Judgement {
                origin: *origins.get(j.origin.as_str())?,
                judgement: j,
            })
        })
        .collect();
    for w in r.waivers.iter().filter(|w| w.actor == actor.id) {
        let run = waiver_run(w)?;
        if let Some(&origin) = origins.values().find(|o| o.run_id == run) {
            acts.push(LocalAct::Waiver { origin, waiver: w });
        }
    }
    Ok(acts)
}

impl Session {
    // Only acts performed through this live application can acquire new host
    // receipts. Cache recovery, workspace files and matching user labels cannot.
    pub(super) fn mark_for_sink(&self, r: &mut Review) -> Result<()> {
        let Some(sink) = &self.sink else {
            return Ok(());
        };
        let mut keep = BTreeSet::new();
        let mut omit = BTreeSet::new();
        for actor in r.actors.iter().filter(|a| a.kind == ActorKind::Person) {
            for act in acts(r, actor)? {
                let id = match act {
                    LocalAct::Judgement { origin, .. } | LocalAct::Waiver { origin, .. } => {
                        &origin.id
                    }
                };
                if (actor == &self.actor && self.performed.contains(&act.digest()?))
                    || sink.recognized(r, &act)?
                {
                    keep.insert(id.clone());
                } else {
                    omit.insert(id.clone());
                }
            }
        }
        for o in &mut r.origins {
            if !keep.contains(&o.id) || omit.contains(&o.id) {
                o.session = None;
            }
        }
        Ok(())
    }
}
