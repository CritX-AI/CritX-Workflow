// SPDX-License-Identifier: Apache-2.0
use super::*;
use OnOff::{Off, On};

fn temperature() -> i32 {
    let t = kani::any();
    kani::assume((-20..=60).contains(&t));
    t
}

fn previous() -> OnOff {
    if kani::any() { On } else { Off }
}

#[kani::proof]
fn limit_constructors() {
    let (lo, hi): (i32, i32) = (kani::any(), kani::any());
    let alarm = AlarmLimits::new(lo, hi).map(|p| (p.low, p.high));
    let desired = DesiredLimits::new(lo, hi).map(|p| (p.low, p.high));
    let ordered = lo <= hi;
    assert_eq!(
        alarm,
        (ordered && lo >= 35 && lo <= 39 && hi >= 36 && hi <= 40).then_some((lo, hi))
    );
    assert_eq!(
        desired,
        (ordered && (-20..=60).contains(&lo) && (-20..=60).contains(&hi)).then_some((lo, hi))
    );
}

#[kani::proof]
fn monitor_dispatch() {
    let t = temperature();
    let (lo, hi) = (temperature(), temperature());
    let prev = previous();
    assert_eq!(alarm(MonitorMode::Init, t, prev), Off);
    assert_eq!(alarm(MonitorMode::Failed, t, prev), On);
    let Some(limits) = AlarmLimits::new(lo, hi) else {
        return;
    };
    let next = alarm(MonitorMode::Normal(limits), t, prev);
    if !(lo..=hi).contains(&t) {
        assert_eq!(next, On);
    } else if t == lo {
        kani::cover!(true, "lower alarm limit");
        assert_eq!(next, prev);
    } else if t == hi {
        kani::cover!(prev == Off, "distinct upper alarm limit with previous off");
        kani::assert(next == prev, "REQ_MA_3: keep alarm at upper limit");
    } else {
        assert_eq!(next, Off);
    }
}

#[kani::proof]
fn regulator_dispatch() {
    let t = temperature();
    let (lo, hi) = (temperature(), temperature());
    let prev = previous();
    assert_eq!(heat(RegulatorMode::Init, t, prev), Off);
    assert_eq!(heat(RegulatorMode::Failed, t, prev), Off);
    let Some(limits) = DesiredLimits::new(lo, hi) else {
        return;
    };
    let next = heat(RegulatorMode::Normal(limits), t, prev);
    if (lo..=hi).contains(&t) {
        kani::cover!(lo < hi && t == lo, "lower desired limit");
        kani::cover!(lo < hi && t == hi, "upper desired limit");
        assert_eq!(next, prev);
    } else if t > hi {
        assert_eq!(next, Off);
    } else {
        assert_eq!(next, On);
    }
}
