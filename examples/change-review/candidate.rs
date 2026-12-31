// SPDX-License-Identifier: Apache-2.0
#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnOff {
    Off,
    On,
}

#[derive(Clone, Copy, Debug)]
pub struct AlarmLimits {
    low: i32,
    high: i32,
}

impl AlarmLimits {
    /// Ordered whole-degree Celsius limits for normal monitoring.
    pub fn new(low: i32, high: i32) -> Option<Self> {
        ((35..=39).contains(&low) && (36..=40).contains(&high) && low <= high)
            .then_some(Self { low, high })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DesiredLimits {
    low: i32,
    high: i32,
}

impl DesiredLimits {
    /// Ordered whole-degree Celsius limits within the temperature invariant.
    pub fn new(low: i32, high: i32) -> Option<Self> {
        (-20 <= low && low <= high && high <= 60).then_some(Self { low, high })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum MonitorMode {
    Init,
    Normal(AlarmLimits),
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub enum RegulatorMode {
    Init,
    Normal(DesiredLimits),
    Failed,
}

/// One monitor dispatch. Feed its output back as `previous` on the next call.
pub fn alarm(mode: MonitorMode, sample: i32, previous: OnOff) -> OnOff {
    match mode {
        MonitorMode::Init => OnOff::Off,
        MonitorMode::Failed => OnOff::On,
        MonitorMode::Normal(AlarmLimits { low, high }) => {
            if sample < low || sample > high {
                OnOff::On
            } else if sample == low || sample == high {
                previous
            } else {
                OnOff::Off
            }
        }
    }
}

/// One regulator dispatch. Its previous command is the heater's, not the alarm's.
pub fn heat(mode: RegulatorMode, sample: i32, previous: OnOff) -> OnOff {
    match mode {
        RegulatorMode::Init | RegulatorMode::Failed => OnOff::Off,
        RegulatorMode::Normal(DesiredLimits { low, high }) => {
            if sample < low {
                OnOff::On
            } else if sample > high {
                OnOff::Off
            } else {
                previous
            }
        }
    }
}

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests;
