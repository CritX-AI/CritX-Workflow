//! Actual assertion predicates shared by dossier validation and bounded proofs.

use serde::Deserialize;
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClaimKind {
    DesignGoal,
    Hypothesis,
    Observed,
    Formal,
}

impl ClaimKind {
    pub(crate) fn is_intention(self) -> bool {
        matches!(self, Self::DesignGoal | Self::Hypothesis)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EvidenceKind {
    Research,
    Design,
    Observed,
    Formal,
    Synthetic,
    Review,
}

/// Classify one declared support resource; called before aggregation by the checker.
pub(crate) fn assertion_support_compatible(
    kind: ClaimKind,
    evidence: EvidenceKind,
    same_subject: bool,
) -> bool {
    match kind {
        ClaimKind::DesignGoal | ClaimKind::Hypothesis => true,
        ClaimKind::Observed => same_subject && evidence == EvidenceKind::Observed,
        ClaimKind::Formal => same_subject && evidence == EvidenceKind::Formal,
    }
}

/// Finite, pure admission policy used by the assurance checker. Intentions
/// remain admissible without support; assertions need support and no unresolved
/// contrary relation.  Byte binding and type checks happen before this policy.
pub(crate) fn assertion_admission_policy(
    kind: ClaimKind,
    has_required_support: bool,
    has_unresolved_counterevidence: bool,
) -> bool {
    match kind {
        ClaimKind::DesignGoal | ClaimKind::Hypothesis => true,
        ClaimKind::Observed | ClaimKind::Formal => {
            has_required_support && !has_unresolved_counterevidence
        }
    }
}

#[cfg(kani)]
#[kani::proof]
fn assertion_admission_boundary() {
    let kind_code: u8 = kani::any();
    kani::assume(kind_code < 4);
    let has_evidence: bool = kani::any();
    let same_subject: bool = kani::any();
    let evidence_code: u8 = kani::any();
    kani::assume(evidence_code < 6);
    let evidence = match evidence_code {
        0 => EvidenceKind::Research,
        1 => EvidenceKind::Design,
        2 => EvidenceKind::Observed,
        3 => EvidenceKind::Formal,
        4 => EvidenceKind::Synthetic,
        _ => EvidenceKind::Review,
    };
    let has_unresolved_counterevidence: bool = kani::any();
    let kind = match kind_code {
        0 => ClaimKind::DesignGoal,
        1 => ClaimKind::Hypothesis,
        2 => ClaimKind::Observed,
        _ => ClaimKind::Formal,
    };
    let has_support = has_evidence && assertion_support_compatible(kind, evidence, same_subject);
    let admitted = assertion_admission_policy(kind, has_support, has_unresolved_counterevidence);
    if kind_code < 2 {
        assert!(admitted, "intentions must not require asserted evidence");
    } else {
        assert!(!admitted || has_support, "assertions require typed support");
        assert!(
            !admitted || !has_unresolved_counterevidence,
            "contrary evidence blocks assertions"
        );
        assert!(
            admitted || !has_support || has_unresolved_counterevidence,
            "sufficient declared support is admitted"
        );
        assert!(
            !admitted || same_subject,
            "assertion support must match the declared subject"
        );
        assert!(
            !admitted
                || (kind_code == 2 && evidence_code == 2)
                || (kind_code == 3 && evidence_code == 3),
            "research, synthetic data and review must not promote an observed or formal assertion"
        );
    }
}
