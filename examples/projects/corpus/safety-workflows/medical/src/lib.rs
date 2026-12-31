#![no_std]
#![forbid(unsafe_code)]
//! Synthetic acquisition metadata gate, not a clinical image-quality algorithm.
//! Hardware must inhibit exposure independently; this gate only suppresses data.

pub const MAX_AGE_US: u64 = 2_000;
pub const FRAME_SAMPLES: u16 = 256;
pub const MAX_SATURATED_SAMPLES: u16 = 4;

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub scan_id: u64,
    pub epoch: u32,
    pub sequence: u32,
    pub captured_us: u64,
    pub sample_count: u16,
    pub saturated_samples: u16,
    pub transport_crc_ok: bool,
    pub interlock_closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Latched,
    Identity,
    Sequence,
    Time,
    FrameShape,
    Saturation,
    Transport,
    Interlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    AcceptFrame,
    AbortAndSuppress(Rejection),
}

pub struct QualityGate {
    scan_id: u64,
    epoch: u32,
    next_sequence: u32,
    previous_capture_us: Option<u64>,
    latched: bool,
}

impl QualityGate {
    /// Only a separate, reviewed acquisition-start transaction may create a gate.
    /// The runtime must not construct a new gate to recover an in-progress scan.
    pub const fn new(scan_id: u64, epoch: u32) -> Self {
        Self {
            scan_id,
            epoch,
            next_sequence: 0,
            previous_capture_us: None,
            latched: false,
        }
    }

    fn reject(&mut self, reason: Rejection) -> Decision {
        self.latched = true;
        Decision::AbortAndSuppress(reason)
    }

    pub fn check(&mut self, frame: Frame, now_us: u64) -> Decision {
        if self.latched {
            return Decision::AbortAndSuppress(Rejection::Latched);
        }
        if frame.scan_id != self.scan_id || frame.epoch != self.epoch {
            return self.reject(Rejection::Identity);
        }
        if frame.sequence != self.next_sequence {
            return self.reject(Rejection::Sequence);
        }
        let age = match now_us.checked_sub(frame.captured_us) {
            Some(value) => value,
            None => return self.reject(Rejection::Time),
        };
        if age > MAX_AGE_US {
            return self.reject(Rejection::Time);
        }
        if let Some(previous) = self.previous_capture_us {
            if frame.captured_us <= previous {
                return self.reject(Rejection::Time);
            }
        }
        if frame.sample_count != FRAME_SAMPLES
            || frame.saturated_samples > frame.sample_count
        {
            return self.reject(Rejection::FrameShape);
        }
        if frame.saturated_samples > MAX_SATURATED_SAMPLES {
            return self.reject(Rejection::Saturation);
        }
        if !frame.transport_crc_ok {
            return self.reject(Rejection::Transport);
        }
        if !frame.interlock_closed {
            return self.reject(Rejection::Interlock);
        }
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.previous_capture_us = Some(frame.captured_us);
        Decision::AcceptFrame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame() -> Frame {
        Frame { scan_id: 42, epoch: 7, sequence: 0, captured_us: 10_000,
            sample_count: FRAME_SAMPLES, saturated_samples: 0,
            transport_crc_ok: true, interlock_closed: true }
    }
    fn gate() -> QualityGate { QualityGate::new(42, 7) }
    #[test]
    fn age_boundary() {
        assert_eq!(gate().check(frame(), 12_000), Decision::AcceptFrame);
        assert_eq!(gate().check(frame(), 12_001), Decision::AbortAndSuppress(Rejection::Time));
        assert_eq!(gate().check(frame(), 9_999), Decision::AbortAndSuppress(Rejection::Time));
    }
    #[test]
    fn identity_and_epoch() {
        let mut f = frame(); f.scan_id = 43;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::Identity));
        f = frame(); f.epoch = 8;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::Identity));
    }
    #[test]
    fn repeated_frame() {
        let mut g = gate();
        assert_eq!(g.check(frame(), 10_000), Decision::AcceptFrame);
        assert_eq!(g.check(frame(), 10_001), Decision::AbortAndSuppress(Rejection::Sequence));
    }
    #[test]
    fn monotonic_capture() {
        let mut g = gate(); assert_eq!(g.check(frame(), 10_000), Decision::AcceptFrame);
        let mut f = frame(); f.sequence = 1;
        assert_eq!(g.check(f, 10_001), Decision::AbortAndSuppress(Rejection::Time));
    }
    #[test]
    fn sequence_wrap() {
        let mut g = gate(); g.next_sequence = u32::MAX;
        let mut f = frame(); f.sequence = u32::MAX;
        assert_eq!(g.check(f, 10_000), Decision::AcceptFrame);
        f.sequence = 0; f.captured_us += 1;
        assert_eq!(g.check(f, 10_001), Decision::AcceptFrame);
    }
    #[test]
    fn frame_shape_and_saturation() {
        let mut f = frame(); f.sample_count = 255;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::FrameShape));
        f = frame(); f.saturated_samples = 257;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::FrameShape));
        f = frame(); f.saturated_samples = 4;
        assert_eq!(gate().check(f, 10_000), Decision::AcceptFrame);
        f.saturated_samples = 5;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::Saturation));
    }
    #[test]
    fn transport_and_interlock() {
        let mut f = frame(); f.transport_crc_ok = false;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::Transport));
        f = frame(); f.interlock_closed = false;
        assert_eq!(gate().check(f, 10_000), Decision::AbortAndSuppress(Rejection::Interlock));
    }
    #[test]
    fn failure_is_latched() {
        let mut g = gate(); let mut f = frame(); f.transport_crc_ok = false;
        assert_eq!(g.check(f, 10_000), Decision::AbortAndSuppress(Rejection::Transport));
        assert_eq!(g.check(frame(), 10_000), Decision::AbortAndSuppress(Rejection::Latched));
    }
    #[test]
    fn integer_extremes() {
        let mut f = frame(); f.captured_us = u64::MAX;
        assert_eq!(gate().check(f, u64::MAX), Decision::AcceptFrame);
        f.captured_us = 0;
        assert_eq!(gate().check(f, u64::MAX), Decision::AbortAndSuppress(Rejection::Time));
    }
}
