//! Frontier of the frozen delivery graph. The provider owns leases and dispatch.
use critx_state::release::{Member, Outcome, RoundCapture};

/// Test a member against the same dependency closure at scheduling and at dispatch.
#[must_use]
pub fn eligible(round: &RoundCapture, id: &str, member: &Member, now: u64) -> bool {
    round.closure.is_none()
        && round
            .preparation
            .as_ref()
            .is_some_and(|p| p.outcome == Outcome::Prepared)
        && round.steps.get(id).is_some_and(|s| s.available(now))
        && member.needs.iter().all(|n| {
            round
                .steps
                .get(n)
                .and_then(|s| s.observed.as_ref())
                .is_some_and(|o| o.outcome.satisfies())
        })
}

/// Only acknowledged, unclaimed work whose prerequisites are observed enters a delivery frontier.
pub fn frontier(round: &RoundCapture, now: u64, covered: impl Fn(&str) -> bool) -> Vec<&str> {
    round
        .membership
        .steps
        .iter()
        .filter(|(id, member)| eligible(round, id, member, now) && covered(id))
        .map(|(id, _)| id.as_str())
        .take(64)
        .collect()
}
