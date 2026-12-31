// SPDX-License-Identifier: Apache-2.0
use super::*;
use OnOff::{Off, On};

fn monitor() -> MonitorMode {
    MonitorMode::Normal(AlarmLimits::new(35, 39).expect("ordered alarm limits"))
}

fn regulator(lo: i32, hi: i32) -> RegulatorMode {
    RegulatorMode::Normal(DesiredLimits::new(lo, hi).expect("ordered desired limits"))
}

#[test]
fn req_ma_1() {
    assert_eq!(alarm(MonitorMode::Init, 60, On), Off);
}

#[test]
fn req_ma_2() {
    for t in [-20, 34, 40, 60] {
        assert_eq!(alarm(monitor(), t, Off), On);
    }
}

#[test]
fn req_ma_3() {
    for previous in [Off, On] {
        assert_eq!(alarm(monitor(), 35, previous), previous);
        assert_eq!(alarm(monitor(), 39, previous), previous);
    }
}

#[test]
fn req_ma_4() {
    for t in [36, 38] {
        assert_eq!(alarm(monitor(), t, On), Off);
    }
}

#[test]
fn req_ma_5() {
    assert_eq!(alarm(MonitorMode::Failed, 37, Off), On);
}

#[test]
fn req_mhs_1() {
    assert_eq!(heat(RegulatorMode::Init, -20, On), Off);
}

#[test]
fn req_mhs_2() {
    assert_eq!(heat(regulator(35, 39), 34, Off), On);
}

#[test]
fn req_mhs_3() {
    assert_eq!(heat(regulator(35, 39), 40, On), Off);
}

#[test]
fn req_mhs_4() {
    for previous in [Off, On] {
        for t in [35, 37, 39] {
            assert_eq!(heat(regulator(35, 39), t, previous), previous);
        }
        assert_eq!(heat(regulator(37, 37), 37, previous), previous);
    }
}

#[test]
fn req_mhs_5() {
    assert_eq!(heat(RegulatorMode::Failed, 34, On), Off);
}
