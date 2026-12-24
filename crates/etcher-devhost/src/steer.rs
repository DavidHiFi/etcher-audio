//! Keeps a device's USB clock in step with the engine's, so its ring neither runs dry nor fills up.

const LIMIT_PPM: f64 = 500.0;
/// The part that is remembered between streams: how far apart the two clocks run.
const LEARNED_LIMIT_PPM: f64 = 300.0;
/// Critically damped: 1 ppm moves the level by 0.048 frames a second.
const PER_FRAME: f64 = 2.0;
const PER_FRAME_SECOND: f64 = 0.048;

pub struct Steering {
    /// +1 where a faster host clock fills the ring (it writes), -1 where it empties it.
    sign: f64,
    learned: f64,
}

impl Steering {
    pub fn new(host_writes: bool) -> Steering {
        Steering { sign: if host_writes { 1.0 } else { -1.0 }, learned: 0.0 }
    }

    /// The clock's new speed in ppm, from the least slack of the last `seconds`; `None` when nothing runs.
    pub fn step(&mut self, slack: Option<i32>, margin: u32, seconds: f64) -> f64 {
        let Some(slack) = slack else { return self.sign * self.learned };
        let short = margin as f64 - slack as f64;
        let ppm = short * PER_FRAME + self.learned;
        // while the speed is at its limit, learning on would only overshoot later
        if ppm.abs() < LIMIT_PPM || (ppm > 0.0) != (short > 0.0) {
            self.learned = (self.learned + short * PER_FRAME_SECOND * seconds).clamp(-LEARNED_LIMIT_PPM, LEARNED_LIMIT_PPM);
        }
        self.sign * ppm.clamp(-LIMIT_PPM, LIMIT_PPM)
    }
}
