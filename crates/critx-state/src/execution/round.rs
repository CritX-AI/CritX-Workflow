//! Frozen, caller-selected lifecycle originals, grouped by citing view. Not authority.
use super::{Admission, Dispatch};
use crate::{
    Error, Result,
    ledger::OperationRecord,
    runtime::{ArtifactBinding, MAX_ARTIFACTS},
};
use critx_protocol::{BindingViews, ViewId};
use critx_wire::{ArtifactSet, Bytes, Digest, Key, Limits, RecordRef, SealedArtifact};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

/// Supply just the lifecycle closure, not a checkout or the installed registry.
#[derive(Debug, Default)]
pub struct RoundInputs {
    pub sets: BTreeMap<ViewId, BTreeMap<Key, Arc<[u8]>>>,
    pub other_verdicts: Vec<RecordRef>,
    pub other_plans: Vec<RecordRef>,
    pub other_decisions: Vec<RecordRef>,
}
impl RoundInputs {
    pub fn views(&self, limits: &Limits) -> Result<BindingViews<'_>> {
        let mut sets = BTreeMap::new();
        let mut count = 0usize;
        let mut total = 0u64;
        if self.sets.len() > MAX_ARTIFACTS {
            return Err(Error::Capacity("round views"));
        }
        for (v, rows) in &self.sets {
            count = count
                .checked_add(rows.len())
                .filter(|n| *n <= MAX_ARTIFACTS)
                .ok_or(Error::Capacity("round inputs"))?;
            for b in rows.values() {
                total = total
                    .checked_add(b.len() as u64)
                    .filter(|n| *n <= limits.artifacts.max_total_bytes)
                    .ok_or(Error::Capacity("round input bytes"))?;
            }
            let items: Vec<_> = rows
                .iter()
                .map(|(k, b)| SealedArtifact {
                    key: k.as_str(),
                    bytes: b,
                })
                .collect();
            sets.insert(v.clone(), ArtifactSet::new(&items, limits.artifacts)?);
        }
        Ok(BindingViews {
            sets,
            other_verdicts: self.other_verdicts.clone(),
            other_plans: self.other_plans.clone(),
            other_decisions: self.other_decisions.clone(),
        })
    }
}
#[derive(Serialize, Deserialize)]
#[serde(remote = "ViewId")]
enum View {
    Baseline(Key),
    Attempt(Key),
    AttemptInputs(Key),
    Delivery,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rows {
    #[serde(with = "View")]
    view: ViewId,
    files: Vec<Bytes>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal<'a> {
    format: std::borrow::Cow<'a, str>,
    plan: ArtifactBinding,
    dispatch: std::borrow::Cow<'a, Dispatch>,
    sets: Vec<Rows>,
    other_verdicts: Vec<RecordRef>,
    other_plans: Vec<RecordRef>,
    other_decisions: Vec<RecordRef>,
}
impl Admission {
    pub(super) fn journal(
        plan: &ArtifactBinding,
        spec: &Dispatch,
        originals: &RoundInputs,
    ) -> Result<(Vec<u8>, Vec<ArtifactBinding>)> {
        let sets: Vec<_> = originals
            .sets
            .iter()
            .map(|(view, rows)| Rows {
                view: view.clone(),
                files: rows.iter().map(|(k, b)| Bytes::of(k.clone(), b)).collect(),
            })
            .collect();
        let objects = sets
            .iter()
            .flat_map(|v| v.files.iter().map(ArtifactBinding::raw_bytes))
            .collect();
        let bytes = critx_wire::canonical_json_bytes(&Journal {
            format: crate::records::DISPATCH_SCHEMA_ID.into(),
            plan: plan.clone(),
            dispatch: std::borrow::Cow::Borrowed(spec),
            sets,
            other_verdicts: originals.other_verdicts.clone(),
            other_plans: originals.other_plans.clone(),
            other_decisions: originals.other_decisions.clone(),
        })?;
        crate::records::validate_state_payload(crate::records::StateRecordKind::Dispatch, &bytes)?;
        Ok((bytes, objects))
    }
    /// Read only from the original ledger's object store; validate all views again.
    pub fn reopen(
        op: &OperationRecord,
        mut read: impl FnMut(&Digest) -> Result<Vec<u8>>,
        limits: &Limits,
    ) -> Result<Self> {
        let bytes = read(&op.dispatch)?;
        RetainedDispatch::read(op, &bytes, limits)?
            .reopen(|r| read(&r.sha256.to_artifact_digest()).map(Arc::from))
    }
}

/// Verified dispatch and bounded input references, before fetching the bodies.
#[derive(Debug)]
pub struct RetainedDispatch<'a> {
    original: Option<&'a OperationRecord>,
    digest: Digest,
    limits: &'a Limits,
    journal: Journal<'static>,
}
impl<'a> RetainedDispatch<'a> {
    pub fn read(op: &'a OperationRecord, bytes: &[u8], limits: &'a Limits) -> Result<Self> {
        if Digest::from_bytes(bytes) != op.dispatch {
            return Err(Error::Invalid("dispatch digest"));
        }
        Self::parse(Some(op), bytes, limits)
    }
    /// A host-supplied dispatch candidate has no durable authority. Compilation and effect admission remain separate.
    pub fn candidate(bytes: &[u8], limits: &'a Limits) -> Result<Self> {
        Self::parse(None, bytes, limits)
    }
    fn parse(
        original: Option<&'a OperationRecord>,
        bytes: &[u8],
        limits: &'a Limits,
    ) -> Result<Self> {
        let value = critx_wire::parse_bounded_json(bytes, crate::records::limits())?;
        crate::native_shape::dispatch_record(&value).map_err(crate::records::StateError::Schema)?;
        let journal: Journal<'_> =
            serde_json::from_value(value).map_err(crate::records::StateError::from)?;
        if original.is_some_and(|op| journal.plan != op.plan) {
            return Err(Error::Invalid("dispatch plan"));
        }
        let mut count = 0;
        let mut total = 0u64;
        for rows in &journal.sets {
            for r in &rows.files {
                count += 1;
                total = total
                    .checked_add(r.byte_len)
                    .filter(|n| *n <= limits.artifacts.max_total_bytes)
                    .ok_or(Error::Capacity("round input bytes"))?;
                if count > MAX_ARTIFACTS || r.byte_len > limits.artifacts.max_file_bytes {
                    return Err(Error::Capacity("round inputs"));
                }
            }
        }
        Ok(Self {
            original,
            digest: Digest::from_bytes(bytes),
            limits,
            journal,
        })
    }
    pub fn inputs(&self) -> impl Iterator<Item = &Bytes> {
        self.journal.sets.iter().flat_map(|rows| &rows.files)
    }
    pub fn reopen(self, mut read: impl FnMut(&Bytes) -> Result<Arc<[u8]>>) -> Result<Admission> {
        let Self {
            original,
            digest,
            limits,
            journal,
        } = self;
        let mut originals = RoundInputs {
            other_verdicts: journal.other_verdicts,
            other_plans: journal.other_plans,
            other_decisions: journal.other_decisions,
            ..Default::default()
        };
        for rows in journal.sets {
            let mut files = BTreeMap::new();
            for r in rows.files {
                let b = read(&r)?;
                if Bytes::of(r.key.clone(), &b) != r || files.insert(r.key, b).is_some() {
                    return Err(Error::Invalid("round input binding"));
                }
            }
            if originals.sets.insert(rows.view, files).is_some() {
                return Err(Error::Invalid("duplicate round view"));
            }
        }
        let a = Admission::read(
            &Key::parse(&journal.plan.id)?,
            originals,
            limits,
            journal.dispatch.into_owned(),
        )?;
        if a.intent() != &digest
            || a.binding() != &journal.plan
            || original.is_some_and(|op| a.inputs() != op.retained_inputs)
        {
            return Err(Error::Invalid("original admission mismatch"));
        }
        Ok(a)
    }
}
