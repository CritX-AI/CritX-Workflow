//! Compare verifier obligations in one release round. The collector verifies the
//! original run and examination before calling this comparison; neither is relabelled.
use critx_wire::{Bytes, Key, RecordRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionEvidence {
    MatchingInputs,
    ExactPlan,
}

/// Each binding identifies a complete input, or the inventory of that kind.
/// Keys identify logical inputs independently of the plan revision. An empty
/// inventory has a nonempty canonical document (e.g. `[]`); zero bytes are unknown.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Predicate,
    PropertyAndDomain,
    Population,
    TransitiveSources,
    GeneratedSources,
    LockAndSourceIdentities,
    ToolsAndReaders,
    Flags,
    Features,
    Target,
    NormativePolicy,
    RequiredCommitFreshness,
}

impl InputKind {
    pub const ALL: [Self; 12] = [
        Self::Predicate,
        Self::PropertyAndDomain,
        Self::Population,
        Self::TransitiveSources,
        Self::GeneratedSources,
        Self::LockAndSourceIdentities,
        Self::ToolsAndReaders,
        Self::Flags,
        Self::Features,
        Self::Target,
        Self::NormativePolicy,
        Self::RequiredCommitFreshness,
    ];
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Obligation {
    pub round: Key,
    pub cell: Key,
    pub plan: RecordRef,
    pub inputs: BTreeMap<InputKind, Bytes>,
}

impl Obligation {
    /// Identify a collector key qualified by this plan path instead of a stable input name.
    #[must_use]
    pub fn plan_scoped_key(&self) -> Option<InputKind> {
        self.inputs.iter().find_map(|(&kind, binding)| {
            binding
                .key
                .as_str()
                .strip_prefix(self.plan.key.as_str())
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map(|_| kind)
        })
    }
}

/// Input equality only, not a passing result. Retain the original examination,
/// outcome and run reference even when this returns true.
#[must_use]
pub fn matching_inputs(
    mode: CorrectionEvidence,
    examined: &Obligation,
    successor: &Obligation,
) -> bool {
    examined.round == successor.round
        && examined.cell == successor.cell
        && (mode == CorrectionEvidence::MatchingInputs || examined.plan == successor.plan)
        && examined.inputs.len() == InputKind::ALL.len()
        && examined
            .inputs
            .values()
            .all(|binding| binding.byte_len != 0)
        && examined.inputs == successor.inputs
        && examined.plan_scoped_key().is_none()
        && successor.plan_scoped_key().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{Result, bind};

    #[test]
    fn credit_requires_each_known_input_in_the_same_round_and_cell() -> Result<()> {
        let key = Key::parse("obligation")?;
        let original = Obligation {
            round: Key::parse("round")?,
            cell: key.clone(),
            plan: bind(Key::parse("plan.json")?, b"first", "critx.plan/1"),
            inputs: InputKind::ALL
                .into_iter()
                .map(|kind| (kind, Bytes::of(key.clone(), b"original")))
                .collect(),
        };
        for mode in [
            CorrectionEvidence::MatchingInputs,
            CorrectionEvidence::ExactPlan,
        ] {
            assert!(matching_inputs(mode, &original, &original));
            for kind in InputKind::ALL {
                let mut changed = original.clone();
                changed
                    .inputs
                    .insert(kind, Bytes::of(key.clone(), b"changed"));
                assert!(
                    !matching_inputs(mode, &original, &changed),
                    "changed {kind:?}"
                );
                changed
                    .inputs
                    .insert(kind, Bytes::of(Key::parse("other")?, b"original"));
                assert!(
                    !matching_inputs(mode, &original, &changed),
                    "moved {kind:?}"
                );
                changed.inputs.insert(kind, Bytes::of(key.clone(), b""));
                assert!(
                    !matching_inputs(mode, &original, &changed),
                    "empty successor {kind:?}"
                );
                assert!(
                    !matching_inputs(mode, &changed, &original),
                    "empty original {kind:?}"
                );
                assert!(
                    !matching_inputs(mode, &changed, &changed),
                    "both empty {kind:?}"
                );
                changed.inputs.remove(&kind);
                assert!(
                    !matching_inputs(mode, &original, &changed),
                    "absent {kind:?}"
                );
                assert!(
                    !matching_inputs(mode, &changed, &changed),
                    "unknown {kind:?}"
                );
            }
            let mut successor = original.clone();
            successor.cell = Key::parse("other-cell")?;
            assert!(!matching_inputs(mode, &original, &successor));
            successor.cell.clone_from(&original.cell);
            successor.round = Key::parse("other-round")?;
            assert!(!matching_inputs(mode, &original, &successor));
            successor.round.clone_from(&original.round);
            successor.plan = bind(Key::parse("plan-2.json")?, b"second", "critx.plan/1");
            assert_eq!(
                matching_inputs(mode, &original, &successor),
                mode == CorrectionEvidence::MatchingInputs
            );
            successor.inputs.insert(
                InputKind::Flags,
                Bytes::of(successor.plan.key.clone(), b"original"),
            );
            assert_eq!(successor.plan_scoped_key(), Some(InputKind::Flags));
            assert!(
                !matching_inputs(mode, &original, &successor),
                "successor plan path is not a stable logical Flags key"
            );
        }
        Ok(())
    }
}
