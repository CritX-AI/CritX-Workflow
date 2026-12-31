//! Finite decisions shared by the planners, receipt examiner and mutation adapter.
//! The caller establishes the predicates from bounded observations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pair {
    pub conflict: bool,
    pub forward: bool,
    pub reverse: bool,
    pub shared: bool,
    pub complete: bool,
}

impl Pair {
    pub const fn tier(self) -> u8 {
        if self.conflict || (self.forward && self.reverse) {
            3
        } else if self.forward || self.reverse {
            2
        } else if self.shared || !self.complete {
            1
        } else {
            0
        }
    }
}

/// A vertex belongs to the union of pair intersections iff it has two origins.
pub(crate) const fn converges(bits: u32) -> bool {
    bits & bits.wrapping_sub(1) != 0
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Settlement {
    pub same_inputs: bool,
    pub guarded: bool,
    pub roles_passed: bool,
    pub observed_pass: bool,
    pub all_accounted: bool,
}
impl Settlement {
    pub const fn reusable(self) -> bool {
        self.same_inputs
            && self.guarded
            && self.roles_passed
            && self.observed_pass
            && self.all_accounted
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResultKind {
    Incomplete,
    IncrementalPassed,
    ReleasePassed,
}
pub(crate) const fn outcome(incremental: bool, complete: bool) -> (ResultKind, bool, bool) {
    (
        if !complete {
            ResultKind::Incomplete
        } else if incremental {
            ResultKind::IncrementalPassed
        } else {
            ResultKind::ReleasePassed
        },
        false,
        false,
    )
}

/// An absent endpoint is neutral (create or delete). Renames check both ends.
pub(crate) const fn permitted(from: Option<(bool, bool)>, to: Option<(bool, bool)>) -> bool {
    (from.is_some() || to.is_some())
        && matches!(from, None | Some((true, false)))
        && matches!(to, None | Some((true, false)))
}

#[cfg(kani)]
mod proofs {
    use super::*;
    #[kani::proof]
    fn ordered_tiers_and_convergence() {
        let p: Pair = Pair {
            conflict: kani::any(),
            forward: kani::any(),
            reverse: kani::any(),
            shared: kani::any(),
            complete: kani::any(),
        };
        let t = p.tier();
        assert_eq!(t == 3, p.conflict || p.forward && p.reverse);
        assert_eq!(t == 2, !p.conflict && (p.forward != p.reverse));
        let independent = !p.conflict && !p.forward && !p.reverse;
        assert_eq!(t == 1, independent && (p.shared || !p.complete));
        assert_eq!(t == 0, independent && !p.shared && p.complete);
        let (a, b, c, d): (bool, bool, bool, bool) = kani::any();
        let mask = u32::from(a) | (u32::from(b) << 1) | (u32::from(c) << 2) | (u32::from(d) << 3);
        assert_eq!(
            converges(mask),
            (a && b) || (a && c) || (a && d) || (b && c) || (b && d) || (c && d)
        );
        kani::cover!(t == 0);
        kani::cover!(t == 1);
        kani::cover!(t == 2 && p.forward);
        kani::cover!(t == 2 && p.reverse);
        kani::cover!(t == 3 && p.shared && p.forward);
        kani::cover!(converges(mask) && !a);
    }
    #[kani::proof]
    fn incremental_receipts_preserve_authority() {
        let incremental: bool = kani::any();
        let fallback: bool = kani::any();
        let ignored: bool = kani::any();
        let failed: bool = kani::any();
        let s = Settlement {
            same_inputs: kani::any(),
            guarded: kani::any(),
            roles_passed: kani::any(),
            observed_pass: kani::any(),
            all_accounted: !failed && (!ignored || kani::any()),
        };
        let reuse = s.reusable();
        let (status, release, domain) = outcome(incremental || fallback, reuse);
        assert!(!release && !domain);
        if incremental || fallback {
            assert!(status != ResultKind::ReleasePassed);
        }
        assert!(
            !reuse || (s.same_inputs && s.guarded && s.roles_passed && s.observed_pass && !failed)
        );
        kani::cover!(incremental && ignored && reuse);
        kani::cover!(fallback && !reuse);
    }
    #[kani::proof]
    fn mutations_check_both_endpoints() {
        let (a, b, c, d): (bool, bool, bool, bool) = kani::any();
        let src = Some((a, b));
        let dst = Some((c, d));
        assert_eq!(permitted(src, None), a && !b);
        assert_eq!(permitted(None, dst), c && !d);
        assert_eq!(permitted(src, dst), a && !b && c && !d);
        kani::cover!(permitted(src, dst));
        kani::cover!(a && c && d && !permitted(src, dst));
    }
}
