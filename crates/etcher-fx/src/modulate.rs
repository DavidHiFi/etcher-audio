//! Devices that move other devices' settings: LFO, Envelope Follower, Shaper.
//!
//! The sound passes through untouched. Each block they publish one number from
//! 0 to 1, and the chain puts it on the settings they are pointed at.

use crate::dsp::{amp, arr, coef, sixteenths_ms, Lfo, Noise};
use crate::Effect;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

pub const LENGTHS: [&str; 9] = ["1/32", "1/16", "1/8", "1/4", "1/2", "1 bar", "2 bars", "4 bars", "8 bars"];
const SIXTEENTHS: [f32; 9] = [0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0];
pub const JOINS: [&str; 3] = ["Straight", "Curved", "Steps"];
/// How many points the Shaper's curve has.
pub const NODES: usize = 8;
/// The Follower's longest delay.
const DELAY_MS: f32 = 500.0;

/// What a device is putting out right now. Written by the sound thread.
pub struct Drive {
    value: AtomicU32,
    phase: AtomicU32,
}

impl Default for Drive {
    fn default() -> Self {
        Drive { value: AtomicU32::new(f32::NAN.to_bits()), phase: AtomicU32::new(0) }
    }
}

impl Drive {
    /// 0 to 1, or not a number before the first block has gone through.
    pub fn value(&self) -> f32 {
        f32::from_bits(self.value.load(Relaxed))
    }
    /// How far through its cycle it is, 0 to 1.
    pub fn phase(&self) -> f32 {
        f32::from_bits(self.phase.load(Relaxed))
    }
    fn put(&self, value: f32, phase: f32) {
        self.value.store(value.clamp(0.0, 1.0).to_bits(), Relaxed);
        self.phase.store(phase.to_bits(), Relaxed);
    }
}

/// Cycles per second from the "In time", "Speed" and "Length" settings.
fn speed(sync: f32, hz: f32, length: f32) -> f32 {
    if sync >= 0.5 {
        1000.0 / sixteenths_ms(SIXTEENTHS[(length as usize).min(SIXTEENTHS.len() - 1)])
    } else {
        hz
    }
}

/// One-pole smoothing that takes a whole block at a time.
#[derive(Default)]
struct Smooth(Option<f32>);

impl Smooth {
    fn next(&mut self, to: f32, ms: f32, block_rate: f32) -> f32 {
        let k = coef(ms, block_rate);
        let y = self.0.map_or(to, |y| to + (y - to) * k);
        self.0 = Some(y);
        y
    }
}

pub struct Wave {
    rate: f32,
    ch: usize,
    p: [f32; 9],
    lfo: Lfo,
    /// The same phase the wave has, kept for the picture.
    ph: f64,
    noise: Noise,
    smooth: Smooth,
    out: Arc<Drive>,
}

impl Wave {
    pub fn new(rate: f32, ch: usize) -> Self {
        Wave { rate, ch, p: [0.0; 9], lfo: Lfo::new(), ph: 0.0, noise: Noise::new(0x1f0), smooth: Smooth::default(), out: Arc::default() }
    }
}

impl Effect for Wave {
    fn set(&mut self, p: &[f32]) {
        self.p = arr(p);
    }
    fn process(&mut self, buf: &mut [f32]) {
        let n = (buf.len() / self.ch) as f32;
        if n == 0.0 {
            return;
        }
        let [shape, sync, hz, length, depth, offset, phase, jitter, smooth] = self.p;
        let hz = speed(sync, hz, length);
        self.lfo.advance(hz * n, self.rate);
        self.ph = (self.ph + f64::from(hz * n / self.rate)).fract();
        let wave = self.lfo.at(shape as usize, phase / 360.0) + self.noise.next() * jitter * 0.01;
        let v = 0.5 + 0.5 * wave * depth * 0.01 + offset * 0.01;
        let v = self.smooth.next(v.clamp(0.0, 1.0), smooth, self.rate / n);
        self.out.put(v, (self.ph as f32 + phase / 360.0).fract());
    }
    fn drive(&self) -> Option<Arc<Drive>> {
        Some(self.out.clone())
    }
}

pub struct Follower {
    rate: f32,
    ch: usize,
    gain: f32,
    up: f32,
    down: f32,
    wait: usize,
    env: f32,
    late: Vec<f32>,
    at: usize,
    out: Arc<Drive>,
}

impl Follower {
    pub fn new(rate: f32, ch: usize) -> Self {
        let late = vec![0.0; (DELAY_MS * 0.001 * rate) as usize + 1];
        Follower { rate, ch, gain: 1.0, up: 0.0, down: 0.0, wait: 0, env: 0.0, late, at: 0, out: Arc::default() }
    }
}

impl Effect for Follower {
    fn set(&mut self, p: &[f32]) {
        let [gain, rise, fall, delay] = arr(p);
        self.gain = amp(gain);
        self.up = coef(rise, self.rate);
        self.down = coef(fall, self.rate);
        self.wait = ((delay * 0.001 * self.rate) as usize).min(self.late.len() - 1);
    }
    fn process(&mut self, buf: &mut [f32]) {
        let n = self.late.len();
        for f in buf.chunks(self.ch) {
            let x = f.iter().fold(0f32, |m, v| m.max(v.abs())) * self.gain;
            let x = if x.is_finite() { x.min(1.0) } else { 0.0 };
            self.env = x + (self.env - x) * if x > self.env { self.up } else { self.down };
            self.at = (self.at + 1) % n;
            self.late[self.at] = self.env;
        }
        self.out.put(self.late[(self.at + n - self.wait) % n], 0.0);
    }
    fn drive(&self) -> Option<Arc<Drive>> {
        Some(self.out.clone())
    }
}

/// Where a moved setting stands: `at` runs from 0 at `from` to 1 at `to`.
/// Settings with a wide range, such as a filter's tone, move evenly by ear.
pub fn between(min: f32, max: f32, from: f32, to: f32, at: f32) -> f32 {
    if min > 0.0 && max / min >= 50.0 && from > 0.0 && to > 0.0 {
        from * (to / from).powf(at)
    } else {
        from + (to - from) * at
    }
}

/// The Shaper's curve at `x` of its cycle. It passes through every point and
/// runs from the last one back to the first.
pub fn curve(nodes: &[f32; NODES], join: usize, x: f32) -> f32 {
    let t = x.rem_euclid(1.0) * NODES as f32;
    let i = (t as usize).min(NODES - 1);
    let (a, b, f) = (nodes[i], nodes[(i + 1) % NODES], t - i as f32);
    match join {
        0 => a + (b - a) * f,
        1 => a + (b - a) * f * f * (3.0 - 2.0 * f),
        _ => a,
    }
}

pub struct Shaper {
    rate: f32,
    ch: usize,
    p: [f32; 5],
    nodes: [f32; NODES],
    ph: f64,
    smooth: Smooth,
    out: Arc<Drive>,
}

impl Shaper {
    pub fn new(rate: f32, ch: usize) -> Self {
        Shaper { rate, ch, p: [0.0; 5], nodes: [0.0; NODES], ph: 0.0, smooth: Smooth::default(), out: Arc::default() }
    }
}

impl Effect for Shaper {
    fn set(&mut self, p: &[f32]) {
        self.p = arr(p);
        self.nodes = arr::<NODES>(p.get(5..).unwrap_or(&[])).map(|v| v * 0.01);
    }
    fn process(&mut self, buf: &mut [f32]) {
        let n = (buf.len() / self.ch) as f32;
        if n == 0.0 {
            return;
        }
        let [sync, hz, length, join, smooth] = self.p;
        self.ph = (self.ph + f64::from(speed(sync, hz, length) * n / self.rate)).fract();
        let v = curve(&self.nodes, join as usize, self.ph as f32);
        let v = self.smooth.next(v, smooth, self.rate / n);
        self.out.put(v, self.ph as f32);
    }
    fn drive(&self) -> Option<Arc<Drive>> {
        Some(self.out.clone())
    }
}
