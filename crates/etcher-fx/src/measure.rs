//! Devices that show the sound instead of changing it.
//!
//! The sound thread only copies samples into a [`Tap`]. A [`Reader`] on the
//! thread that feeds the window does the arithmetic, so looking costs the
//! sound nothing.

use crate::spectral::{Fft, C};
use crate::Effect;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;

pub const BLOCKS: [&str; 5] = ["1024", "2048", "4096", "8192", "16384"];
pub const SIDES: [&str; 3] = ["Both", "Left", "Right"];
pub const SCALES: [&str; 3] = ["Musical", "Even", "Notes"];
pub const VIEWS: [&str; 2] = ["Line", "Bars"];
pub const TUNER_VIEWS: [&str; 3] = ["Needle", "Strobe", "History"];
pub const SPELLINGS: [&str; 2] = ["Sharps", "Flats"];

/// How many points a drawn spectrum has.
pub const POINTS: usize = 192;
/// Nothing is drawn below this many dB.
pub const FLOOR: f32 = -150.0;
const LOW: f32 = 20.0;
const HIGH: f32 = 20_000.0;
/// Twice the largest block, so the writer never catches up with a reader.
/// Always a power of two.
const RING: usize = 32_768;

/// The pitch at `x` (0 left, 1 right) on a spectrum's bottom edge.
pub fn hz_at(scale: usize, x: f32) -> f32 {
    if scale == 1 { LOW + (HIGH - LOW) * x } else { LOW * (HIGH / LOW).powf(x) }
}

/// Where a pitch sits along the bottom edge.
pub fn x_of(scale: usize, hz: f32) -> f32 {
    if scale == 1 { (hz - LOW) / (HIGH - LOW) } else { (hz.max(1.0) / LOW).ln() / (HIGH / LOW).ln() }
}

/// The sound going past, written by the sound thread and read by any other.
pub struct Tap {
    rate: f32,
    tuner: bool,
    set: [AtomicU32; 5],
    ring: Box<[AtomicU64]>,
    at: AtomicUsize,
}

impl Tap {
    fn new(rate: f32, tuner: bool) -> Tap {
        Tap { rate, tuner, set: Default::default(), ring: (0..RING).map(|_| AtomicU64::new(0)).collect(), at: AtomicUsize::new(0) }
    }

    /// A small tap for an effect that shows its own sound behind its controls:
    /// 4096 frames at a time, both sides, 20 looks a second, lightly smoothed.
    pub fn behind(rate: f32) -> Arc<Tap> {
        let set = [2.0f32, 0.0, 50.0, 3.0, 0.0].map(|v| AtomicU32::new(v.to_bits()));
        Arc::new(Tap { rate, tuner: false, set, ring: (0..8192).map(|_| AtomicU64::new(0)).collect(), at: AtomicUsize::new(0) })
    }

    /// Copies a block in. Only the sound thread calls this.
    pub fn write(&self, buf: &[f32], ch: usize) {
        let last = self.ring.len() - 1;
        let mut at = self.at.load(Relaxed);
        let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
        for frame in buf.chunks_exact(ch.max(1)) {
            let (l, r) = (clean(frame[0]), clean(*frame.get(1).unwrap_or(&frame[0])));
            self.ring[at & last].store(l.to_bits() as u64 | (r.to_bits() as u64) << 32, Relaxed);
            at = at.wrapping_add(1);
        }
        self.at.store(at, Release);
    }

    fn get(&self, i: usize) -> f32 {
        f32::from_bits(self.set[i].load(Relaxed))
    }

    /// The newest `n` frames, oldest first.
    fn newest(&self, at: usize, n: usize) -> impl Iterator<Item = [f32; 2]> + '_ {
        (at.wrapping_sub(n)..at).map(|i| {
            let v = self.ring[i & (self.ring.len() - 1)].load(Relaxed);
            [f32::from_bits(v as u32), f32::from_bits((v >> 32) as u32)]
        })
    }
}

/// Spectrum and Tuner: the same tap, read in two ways.
pub struct Measure {
    tap: Arc<Tap>,
    ch: usize,
    mute: bool,
    gain: f32,
    step: f32,
}

impl Measure {
    pub fn new(rate: f32, ch: usize, tuner: bool) -> Self {
        Self { tap: Arc::new(Tap::new(rate, tuner)), ch, mute: false, gain: 1.0, step: 1.0 / (0.01 * rate).max(1.0) }
    }
}

impl Effect for Measure {
    fn set(&mut self, p: &[f32]) {
        for (a, v) in self.tap.set.iter().zip(p) {
            a.store(v.to_bits(), Relaxed);
        }
        self.mute = self.tap.tuner && p.first().is_some_and(|v| *v >= 0.5);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let mut at = self.tap.at.load(Relaxed);
        let want = if self.mute { 0.0 } else { 1.0 };
        for frame in buf.chunks_exact_mut(self.ch) {
            for v in frame.iter_mut().filter(|v| !v.is_finite()) {
                *v = 0.0;
            }
            let (l, r) = (frame[0], *frame.get(1).unwrap_or(&frame[0]));
            self.tap.ring[at % RING].store(l.to_bits() as u64 | (r.to_bits() as u64) << 32, Relaxed);
            at = at.wrapping_add(1);
            if self.gain != want {
                self.gain = if want > self.gain { (self.gain + self.step).min(1.0) } else { (self.gain - self.step).max(0.0) };
            }
            if self.gain != 1.0 {
                frame.iter_mut().for_each(|v| *v *= self.gain);
            }
        }
        self.tap.at.store(at, Release);
    }

    fn tap(&self) -> Option<Arc<Tap>> {
        Some(self.tap.clone())
    }
}

/// What a measuring device shows right now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shot {
    /// Loudness in dB at each point, left to right.
    pub curve: Vec<f32>,
    /// The loudest each point has been, while that is switched on.
    pub peaks: Vec<f32>,
    /// The loudest tone, or the note being played. 0 is none.
    pub hz: f32,
    pub db: f32,
}

/// Turns a [`Tap`] into a [`Shot`], keeping what it needs between looks.
#[derive(Default)]
pub struct Reader {
    fft: Option<Fft>,
    window: Vec<f32>,
    x: Vec<C>,
    /// Smoothed strength of every tone.
    power: Vec<f32>,
    fresh: bool,
    set: [f32; 5],
    seen: usize,
    moved: f64,
    due: f64,
    shot: Shot,
}

impl Reader {
    /// The reading at `now` seconds, worked out again only when it is due.
    pub fn read(&mut self, tap: &Tap, now: f64) -> &Shot {
        let at = tap.at.load(Acquire);
        if at != self.seen {
            (self.seen, self.moved) = (at, now);
        }
        if now < self.due {
            return &self.shot;
        }
        // A strip that stopped sends nothing: show silence, not its last moment.
        let quiet = now - self.moved > 0.15;
        if tap.tuner {
            self.due = now + 0.04;
            (self.shot.hz, self.shot.db) = if quiet { (0.0, FLOOR) } else { self.pitch(tap, at) };
        } else {
            self.spectrum(tap, at, quiet, now);
        }
        &self.shot
    }

    fn size(&mut self, n: usize) {
        if self.x.len() != n {
            self.fft = Some(Fft::new(n));
            self.x = vec![[0.0; 2]; n];
            self.window = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
            self.fresh = true;
        }
    }

    fn spectrum(&mut self, tap: &Tap, at: usize, quiet: bool, now: f64) {
        let set: [f32; 5] = std::array::from_fn(|i| tap.get(i));
        let [block, side, every, smooth, scale] = set;
        self.due = now + every.clamp(20.0, 1000.0) as f64 / 1000.0 - 0.005;
        let n = 1024 << (block as usize).min(BLOCKS.len() - 1);
        self.size(n);
        if self.set != set {
            self.set = set;
            self.fresh = true;
        }
        if self.fresh {
            self.power = vec![0.0; n / 2 + 1];
            self.shot.peaks.clear();
        }
        if quiet {
            self.x.fill([0.0; 2]);
        } else {
            for ((x, s), w) in self.x.iter_mut().zip(tap.newest(at, n)).zip(&self.window) {
                *x = [s[0] * w, s[1] * w];
            }
            self.fft.as_ref().unwrap().run(&mut self.x, false);
        }
        // Left went in as the real part and right as the imaginary one, so one
        // transform gives both. A full-scale tone reads 0 dB.
        let k = (2.0 / n as f32).powi(2);
        let a = if self.fresh { 1.0 } else { 1.0 / smooth.max(1.0) };
        for (i, p) in self.power.iter_mut().enumerate() {
            let (z, m) = (self.x[i], self.x[(n - i) % n]);
            let l = ((z[0] + m[0]).powi(2) + (z[1] - m[1]).powi(2)) * k;
            let r = ((z[1] + m[1]).powi(2) + (z[0] - m[0]).powi(2)) * k;
            let v = match side as usize { 1 => l, 2 => r, _ => (l + r) * 0.5 };
            *p += (v - *p) * a;
        }
        self.fresh = false;

        let last = n / 2;
        let power = &self.power;
        let db = |i: usize| (10.0 * power[i.min(last)].max(1e-20).log10()).max(FLOOR);
        // The true top of a tone that falls between two bins.
        let top = |i: usize| {
            let at = |i: usize| power[i.min(last)];
            let (a, b, c) = (at(i.max(1) - 1), at(i), at(i + 1));
            if b < a || b < c || b < 1e-20 { return (i as f32, db(i)) }
            // Exact for one steady tone seen through the Hann window.
            let r = (a.max(c) / b).sqrt();
            let d = ((2.0 * r - 1.0) / (r + 1.0)).clamp(0.0, 0.5);
            let w = std::f32::consts::PI * d;
            let dip = if d < 1e-3 { 1.0 } else { w.sin() / w / (1.0 - d * d) };
            (i as f32 + if c > a { d } else { -d }, db(i) - 20.0 * dip.log10())
        };
        let per = n as f32 / tap.rate;
        let scale = scale as usize;
        let step = 1.0 / (POINTS - 1) as f32;
        let curve = &mut self.shot.curve;
        curve.clear();
        curve.extend((0..POINTS).map(|i| {
            let b = |x: f32| hz_at(scale, x) * per;
            let (lo, mid, hi) = (b((i as f32 - 0.5) * step), b(i as f32 * step), b((i as f32 + 0.5) * step));
            if mid > last as f32 { return FLOOR }
            let v = if hi - lo < 1.0 {
                let k = mid.floor() as usize;
                let t = mid - k as f32;
                let (a, b, c, d) = (db(k.max(1) - 1), db(k), db(k + 1), db(k + 2));
                b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
            } else {
                (lo.ceil() as usize..=(hi.floor() as usize).min(last)).map(|i| top(i).1).fold(FLOOR, f32::max)
            };
            (v.max(FLOOR) * 10.0).round() / 10.0
        }));
        let peaks = &mut self.shot.peaks;
        if peaks.len() != POINTS {
            *peaks = curve.clone();
        }
        peaks.iter_mut().zip(curve.iter()).for_each(|(p, v)| *p = p.max(*v));
        let best = (1..last).max_by(|a, b| power[*a].total_cmp(&power[*b])).unwrap_or(1);
        let (bin, db) = top(best);
        (self.shot.hz, self.shot.db) = if db > -100.0 { (bin / per, db) } else { (0.0, FLOOR) };
    }

    /// The note being played, by lining the sound up with itself.
    fn pitch(&mut self, tap: &Tap, at: usize) -> (f32, f32) {
        let n = ((tap.rate * 0.08) as usize).next_power_of_two().min(RING / 2);
        self.size(2 * n);
        let (x, power) = (&mut self.x, &mut self.power);
        x.fill([0.0; 2]);
        for (x, s) in x.iter_mut().zip(tap.newest(at, n)) {
            x[0] = 0.5 * (s[0] + s[1]);
        }
        let mean = x[..n].iter().map(|v| v[0]).sum::<f32>() / n as f32;
        power.clear();
        power.extend(x[..n].iter_mut().map(|v| { v[0] -= mean; v[0] * v[0] }));
        let energy: f64 = power.iter().map(|v| *v as f64).sum();
        let db = 10.0 * (2.0 * energy / n as f64).max(1e-15).log10() as f32;
        if db < -65.0 {
            return (0.0, db);
        }
        let fft = self.fft.as_ref().unwrap();
        fft.run(x, false);
        x.iter_mut().for_each(|v| *v = [v[0] * v[0] + v[1] * v[1], 0.0]);
        fft.run(x, true);
        // How alike the sound is to itself `lag` samples later: 1 is the same.
        let most = n * 3 / 4;
        let mut m = 2.0 * energy;
        let like: Vec<f32> = (0..most)
            .map(|lag| {
                if lag > 0 {
                    m -= power[lag - 1] as f64 + power[n - lag] as f64;
                }
                (2.0 * x[lag][0] as f64 / (2 * n) as f64 / m.max(1e-12)) as f32
            })
            .collect();
        let Some(start) = like.iter().position(|v| *v < 0.0) else { return (0.0, db) };
        let from = start.max((tap.rate / 5000.0) as usize).max(1);
        let to = ((tap.rate / 20.0) as usize).min(most - 1);
        let tops: Vec<usize> = (from..to).filter(|&i| like[i] > 0.0 && like[i] >= like[i - 1] && like[i] > like[i + 1]).collect();
        let best = tops.iter().map(|&i| like[i]).fold(0.0, f32::max);
        let Some(&lag) = tops.iter().find(|&&i| like[i] >= best * 0.93) else { return (0.0, db) };
        if best < 0.85 {
            return (0.0, db);
        }
        // Find the same match two, four, eight... turns later: the further
        // away it is, the finer it pins the pitch down.
        let w = (lag / 32).max(1);
        let centre = |i: usize| {
            let (a, b, c) = (like[i - w], like[i], like[i + w]);
            let bend = a - 2.0 * b + c;
            i as f32 + if bend < -1e-9 { (0.5 * (a - c) / bend).clamp(-1.0, 1.0) * w as f32 } else { 0.0 }
        };
        let (mut turns, mut period) = (1.0, centre(lag.max(w)));
        while 2.0 * turns * period + 4.0 * w as f32 + 2.0 < (n / 2) as f32 {
            let guess = (2.0 * turns * period).round() as usize;
            let i = (guess - w - 1..=guess + w + 1).max_by(|a, b| like[*a].total_cmp(&like[*b])).unwrap();
            if like[i] < 0.9 * best {
                break;
            }
            turns *= 2.0;
            period = centre(i) / turns;
        }
        (tap.rate / period, db)
    }
}

/// Reads as silence on a loudness meter.
pub const QUIET: f32 = -70.0;

/// Loudness the way broadcasters and streaming sites measure it (ITU-R BS.1770):
/// the last three seconds, in LUFS. Never allocates.
#[derive(Clone, Default)]
pub struct Loudness {
    rate: u32,
    /// The two weighting filters: b0, b1, b2, a1, a2.
    coef: [[f64; 5]; 2],
    /// Filter memory for each side.
    z: [[[f64; 2]; 2]; 2],
    sum: f64,
    n: u32,
    /// Mean square of each tenth of a second.
    tenths: [f64; 30],
    at: usize,
}

impl Loudness {
    /// Takes in one block of left/right samples.
    pub fn push(&mut self, rate: u32, block: &[f32]) {
        if rate != self.rate {
            *self = Loudness { rate, coef: weighting(rate as f64), ..Default::default() };
        }
        for f in block.chunks_exact(2) {
            for (side, x) in f.iter().enumerate() {
                let mut x = *x as f64;
                for (c, z) in self.coef.iter().zip(&mut self.z[side]) {
                    let y = c[0] * x + z[0];
                    z[0] = c[1] * x - c[3] * y + z[1];
                    z[1] = c[2] * x - c[4] * y;
                    x = y;
                }
                self.sum += x * x;
            }
            self.n += 1;
            if self.n >= self.rate / 10 {
                let mean = self.sum / self.n as f64;
                // Bad samples would stick in the filters; near silence would crawl.
                let ok = mean.is_finite() && mean > 1e-20;
                if !ok {
                    self.z = Default::default();
                }
                self.tenths[self.at] = if ok { mean } else { 0.0 };
                self.at = (self.at + 1) % self.tenths.len();
                (self.sum, self.n) = (0.0, 0);
            }
        }
    }

    pub fn lufs(&self) -> f32 {
        let mean = self.tenths.iter().sum::<f64>() / self.tenths.len() as f64;
        if mean <= 0.0 { QUIET } else { ((-0.691 + 10.0 * mean.log10()) as f32).max(QUIET) }
    }
}

/// The standard's head and low-cut filters, worked out for any sample rate.
fn weighting(rate: f64) -> [[f64; 5]; 2] {
    let k = (std::f64::consts::PI * 1681.974450955533 / rate).tan();
    let (q, vh) = (0.7071752369554196, 10f64.powf(3.999843853973347 / 20.0));
    let vb = vh.powf(0.4996667741545416);
    let a = 1.0 + k / q + k * k;
    let head = [(vh + vb * k / q + k * k) / a, 2.0 * (k * k - vh) / a, (vh - vb * k / q + k * k) / a, 2.0 * (k * k - 1.0) / a, (1.0 - k / q + k * k) / a];
    let k = (std::f64::consts::PI * 38.13547087602444 / rate).tan();
    let q = 0.5003270373238773;
    let a = 1.0 + k / q + k * k;
    [head, [1.0, -2.0, 1.0, 2.0 * (k * k - 1.0) / a, (1.0 - k / q + k * k) / a]]
}
