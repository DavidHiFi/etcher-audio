//! One device's sound: between Windows' USB transfers and the ring.

use crate::ring::{Reader, Ring, Writer, CHANNELS};
use crate::steer::Steering;
use crate::usb::uac2::Uac2Streams;
use crate::usb::{Clock, SteeredClock};
use crate::Kind;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};

enum Side {
    Playback(Writer),
    Recording(Reader),
}

pub struct Sound {
    pub ring: Arc<Ring>,
    pub clock: Arc<SteeredClock>,
    /// Windows holds the device.
    pub attached: AtomicBool,
    /// A program plays into it or records from it.
    pub running: AtomicBool,
    // the USB threads of one device take turns, so this lock is never waited for
    side: Mutex<(Side, Vec<f32>)>,
    steering: Mutex<Steering>,
}

impl Sound {
    pub fn new(id: &str, kind: Kind) -> windows::core::Result<Arc<Sound>> {
        let ring = Arc::new(Ring::create(id, kind)?);
        let side = match kind {
            Kind::Playback => Side::Playback(Writer::new(ring.clone())),
            Kind::Recording => Side::Recording(Reader::new(ring.clone())),
        };
        Ok(Arc::new(Sound {
            ring,
            clock: Arc::new(SteeredClock::new()),
            attached: false.into(),
            running: false.into(),
            side: Mutex::new((side, Vec::with_capacity(4096 * CHANNELS))),
            steering: Mutex::new(Steering::new(kind == Kind::Playback)),
        }))
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub fn steer(&self, seconds: f64) {
        let ppm = self.steering.lock().unwrap().step(self.ring.take_slack(), self.ring.counters().margin, seconds);
        self.clock.steer(ppm);
    }
}

/// 24-bit USB samples sit in the top of an `i32`. An `f32` holds every one of them exactly.
pub fn to_float(sample: i32) -> f32 {
    sample as f32 / 2_147_483_648.0
}

pub fn from_float(sample: f32) -> i32 {
    // a NaN becomes 0
    ((sample * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32) << 8
}

impl Uac2Streams for Sound {
    fn playback(&self, _frame: u64, samples: &[i32]) {
        let (side, floats) = &mut *self.side.lock().unwrap();
        if let Side::Playback(writer) = side {
            floats.clear();
            floats.extend(samples.iter().map(|&s| to_float(s)));
            writer.write(floats);
        }
    }

    fn capture(&self, _frame: u64, samples: &mut [i32]) {
        let (side, floats) = &mut *self.side.lock().unwrap();
        if let Side::Recording(reader) = side {
            floats.resize(samples.len(), 0.0);
            reader.read(floats);
            for (out, &s) in samples.iter_mut().zip(&*floats) {
                *out = from_float(s);
            }
        }
    }

    fn running(&self, _capture: bool, running: bool) {
        self.running.store(running, Release);
        match &mut self.side.lock().unwrap().0 {
            Side::Playback(writer) if running => writer.start(),
            Side::Playback(writer) => writer.stop(),
            // sound that waited while nothing recorded is old
            Side::Recording(reader) if running => *reader = Reader::new(self.ring.clone()),
            Side::Recording(_) => {}
        }
    }

    fn attached(&self, attached: bool) {
        self.attached.store(attached, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_24_bit_sample_survives_the_trip() {
        for n in (-8_388_608..=8_388_607).step_by(7).chain([-1, 0, 1, 8_388_607]) {
            assert_eq!(from_float(to_float(n << 8)), n << 8);
        }
        assert_eq!(from_float(2.0), 8_388_607 << 8);
        assert_eq!(from_float(-2.0), i32::MIN);
        assert_eq!(from_float(f32::NAN), 0);
    }
}
