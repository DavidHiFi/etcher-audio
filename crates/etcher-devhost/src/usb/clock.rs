// From usbip-audio 0.1.0 (https://github.com/network-audio/usbip-audio, commit 58032ab), MIT License,
// Copyright (c) 2026 Stephen von Takach. See ../../licenses/usbip-audio-MIT.txt. Changed for Etcher: `SteeredClock` in place of the plain one.

use std::sync::Mutex;
use std::time::Instant;

/// The clock isochronous transfers complete by, in nanoseconds since an arbitrary epoch.
///
/// It runs at about the rate of real time (the server sleeps for the difference), but needn't be exactly: the
/// audio streams follow it, not the system clock.
pub trait Clock: Send + Sync {
    fn now_ns(&self) -> u64;
}

/// The system's monotonic clock, run a little fast or slow on request.
pub struct SteeredClock {
    epoch: Instant,
    state: Mutex<Steer>,
}

#[derive(Clone, Copy, Default)]
struct Steer {
    /// Real and steered time when the speed last changed.
    real: u64,
    steered: u64,
    ppm: f64,
}

impl Steer {
    fn at(&self, real: u64) -> u64 {
        let passed = real.saturating_sub(self.real);
        self.steered + passed.saturating_add_signed((passed as f64 * self.ppm * 1e-6) as i64)
    }
}

impl SteeredClock {
    pub fn new() -> Self {
        Self { epoch: Instant::now(), state: Default::default() }
    }

    /// Sets the speed to real time plus `ppm` millionths, without a jump.
    pub fn steer(&self, ppm: f64) {
        let mut state = self.state.lock().unwrap();
        let real = self.epoch.elapsed().as_nanos() as u64;
        *state = Steer { real, steered: state.at(real), ppm };
    }

    pub fn ppm(&self) -> f64 {
        self.state.lock().unwrap().ppm
    }
}

impl Default for SteeredClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SteeredClock {
    fn now_ns(&self) -> u64 {
        let state = self.state.lock().unwrap();
        state.at(self.epoch.elapsed().as_nanos() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steering_changes_speed_without_a_jump() {
        let mut s = Steer { real: 1_000, steered: 5_000, ppm: 500.0 };
        assert_eq!(s.at(1_000), 5_000);
        assert_eq!(s.at(1_001_000), 5_000 + 1_000_500);
        s = Steer { real: 1_001_000, steered: s.at(1_001_000), ppm: -500.0 };
        assert_eq!(s.at(1_001_000), 1_005_500);
        assert_eq!(s.at(2_001_000), 1_005_500 + 999_500);
    }
}
