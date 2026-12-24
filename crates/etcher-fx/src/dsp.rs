//! Shared building blocks: filters, crossovers, delay lines, oversampling.

use std::f32::consts::{PI, SQRT_2, TAU};
use std::sync::atomic::{AtomicU32, Ordering};

static TEMPO: AtomicU32 = AtomicU32::new(120);

pub fn set_tempo_bpm(bpm: u32) {
    TEMPO.store(bpm.clamp(20, 999), Ordering::Relaxed);
}

pub fn tempo_bpm() -> f32 {
    TEMPO.load(Ordering::Relaxed) as f32
}

/// Length of `n` sixteenth notes at the current tempo.
pub fn sixteenths_ms(n: f32) -> f32 {
    n * 15_000.0 / tempo_bpm()
}

pub fn amp(db: f32) -> f32 {
    10f32.powf(db * 0.05)
}

pub fn to_db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// One-pole coefficient that covers 63% of a step in `ms`.
pub fn coef(ms: f32, rate: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1000.0 / (ms * rate)).exp()
    }
}

/// The settings as a fixed array. Missing ones read as 0.
pub fn arr<const N: usize>(p: &[f32]) -> [f32; N] {
    let mut out = [0.0; N];
    for (o, v) in out.iter_mut().zip(p) {
        *o = *v;
    }
    out
}

/// A value that glides to its target so a moved knob never clicks.
#[derive(Clone, Copy)]
pub struct Glide {
    y: f32,
    to: f32,
    k: f32,
    fresh: bool,
}

impl Glide {
    pub fn new(rate: f32) -> Self {
        Glide { y: 0.0, to: 0.0, k: coef(8.0, rate), fresh: true }
    }
    pub fn to(&mut self, v: f32) {
        self.to = v;
        if self.fresh {
            self.y = v;
            self.fresh = false;
        }
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.y = self.to + (self.y - self.to) * self.k;
        self.y
    }
}

/// Coefficients of a zero-delay state-variable filter (Zavalishin's form).
#[derive(Clone, Copy, Default)]
pub struct SvfC {
    a1: f32,
    a2: f32,
    a3: f32,
    pub k: f32,
}

impl SvfC {
    /// `k` is 1/Q.
    pub fn new(freq: f32, k: f32, rate: f32) -> Self {
        let g = (PI * (freq / rate).clamp(1e-5, 0.49)).tan();
        let a1 = 1.0 / (1.0 + g * (g + k));
        SvfC { a1, a2: g * a1, a3: g * g * a1, k }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Svf {
    s1: f32,
    s2: f32,
}

impl Svf {
    /// Returns (low, band, high). `low + k * band + high` is the input.
    #[inline]
    pub fn tick(&mut self, c: &SvfC, x: f32) -> (f32, f32, f32) {
        let v3 = x - self.s2;
        let v1 = c.a1 * self.s1 + c.a2 * v3;
        let v2 = self.s2 + c.a2 * self.s1 + c.a3 * v3;
        self.s1 = 2.0 * v1 - self.s1;
        self.s2 = 2.0 * v2 - self.s2;
        (v2, v1, x - c.k * v1 - v2)
    }
}

const BW4: [f32; 2] = [1.847_759_1, 0.765_366_9];

/// Linkwitz-Riley split whose two halves add back to a flat response.
#[derive(Clone, Copy, Default)]
pub struct Split {
    lo: [Svf; 4],
    hi: [Svf; 4],
}

#[derive(Clone, Copy, Default)]
pub struct SplitC {
    c: [SvfC; 4],
    n: usize,
}

impl SplitC {
    pub fn new(freq: f32, steep: bool, rate: f32) -> Self {
        let ks = if steep { [BW4[0], BW4[1], BW4[0], BW4[1]] } else { [SQRT_2; 4] };
        SplitC { c: ks.map(|k| SvfC::new(freq, k, rate)), n: if steep { 4 } else { 2 } }
    }
}

impl Split {
    #[inline]
    pub fn tick(&mut self, c: &SplitC, x: f32) -> (f32, f32) {
        let (mut lo, mut hi) = (x, x);
        for i in 0..c.n {
            lo = self.lo[i].tick(&c.c[i], lo).0;
            hi = self.hi[i].tick(&c.c[i], hi).2;
        }
        (lo, hi)
    }
    /// The phase turn the split adds, with no split. Keeps other bands in step.
    #[inline]
    pub fn turn(&mut self, c: &SplitC, x: f32) -> f32 {
        let mut y = x;
        for i in 0..c.n / 2 {
            let band = self.lo[i].tick(&c.c[i], y).1;
            y -= 2.0 * c.c[i].k * band;
        }
        y
    }
}

/// Three bands that sum flat when nothing is changed.
#[derive(Clone, Copy, Default)]
pub struct Bands3 {
    a: Split,
    b: Split,
    ap: Split,
}

impl Bands3 {
    #[inline]
    pub fn tick(&mut self, lo_c: &SplitC, hi_c: &SplitC, x: f32) -> [f32; 3] {
        let (low, rest) = self.a.tick(lo_c, x);
        let (mid, high) = self.b.tick(hi_c, rest);
        [self.ap.turn(hi_c, low), mid, high]
    }
}

/// RBJ bell. The same bell with the opposite gain undoes it exactly.
#[derive(Clone, Copy, Default)]
pub struct Bell {
    b: [f32; 3],
    a: [f32; 2],
}

impl Bell {
    pub fn new(freq: f32, q: f32, db: f32, rate: f32) -> Self {
        let w = TAU * (freq / rate).clamp(1e-5, 0.49);
        let g = 10f32.powf(db / 40.0);
        let al = w.sin() / (2.0 * q.max(0.05));
        let n = 1.0 / (1.0 + al / g);
        let c = -2.0 * w.cos() * n;
        Bell { b: [(1.0 + al * g) * n, c, (1.0 - al * g) * n], a: [c, (1.0 - al / g) * n] }
    }
}

#[derive(Clone, Copy, Default)]
pub struct BellS([f32; 2]);

impl BellS {
    #[inline]
    pub fn tick(&mut self, c: &Bell, x: f32) -> f32 {
        let y = c.b[0] * x + self.0[0];
        self.0[0] = c.b[1] * x - c.a[0] * y + self.0[1];
        self.0[1] = c.b[2] * x - c.a[1] * y;
        y
    }
}

/// Removes the constant offset lopsided distortion leaves behind.
#[derive(Clone, Copy, Default)]
pub struct Dc {
    x: f32,
    y: f32,
}

impl Dc {
    #[inline]
    pub fn tick(&mut self, x: f32, rate: f32) -> f32 {
        self.y = x - self.x + self.y * (1.0 - TAU * 5.0 / rate);
        self.x = x;
        self.y
    }
}

/// One-pole low-pass.
#[derive(Clone, Copy, Default)]
pub struct Lp1(f32);

impl Lp1 {
    #[inline]
    pub fn tick(&mut self, k: f32, x: f32) -> f32 {
        self.0 = x + (self.0 - x) * k;
        self.0
    }
}

pub fn lp1_k(freq: f32, rate: f32) -> f32 {
    (-TAU * freq / rate).exp()
}

pub struct Line {
    buf: Vec<f32>,
    w: usize,
}

impl Line {
    pub fn new(max: usize) -> Self {
        Line { buf: vec![0.0; (max + 8).next_power_of_two()], w: 0 }
    }
    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }
    #[inline]
    pub fn push(&mut self, x: f32) {
        self.w = (self.w + 1) & (self.buf.len() - 1);
        self.buf[self.w] = x;
    }
    /// The sample pushed `d` pushes before the newest, Hermite smoothed.
    #[inline]
    pub fn read(&self, d: f32) -> f32 {
        let m = self.buf.len() - 1;
        let d = d.clamp(0.0, (self.buf.len() - 4) as f32);
        let i = d as usize;
        let t = d - i as f32;
        let at = |n: usize| self.buf[(self.w.wrapping_sub(n)) & m];
        if t == 0.0 {
            return at(i);
        }
        let x1 = at(i);
        let x0 = if i == 0 { x1 } else { at(i - 1) };
        let (x2, x3) = (at(i + 1), at(i + 2));
        let c1 = 0.5 * (x2 - x0);
        let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
        let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
        ((c3 * t + c2) * t + c1) * t + x1
    }
}

pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Noise(seed | 1)
    }
    /// -1 to 1.
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

pub const WAVES: [&str; 7] = ["Sine", "Triangle", "Ramp up", "Ramp down", "Square", "Random steps", "Wander"];

/// A slow wave for moving settings, -1 to 1, with a phase offset per side.
pub struct Lfo {
    ph: f32,
    noise: Noise,
    step: [f32; 3],
}

impl Lfo {
    pub fn new() -> Self {
        Lfo { ph: 0.0, noise: Noise::new(0x5eed), step: [0.0; 3] }
    }
    #[inline]
    pub fn advance(&mut self, hz: f32, rate: f32) {
        self.ph += hz / rate;
        if self.ph >= 1.0 {
            self.ph -= self.ph.floor();
            self.step = [self.step[1], self.step[2], self.noise.next()];
        }
    }
    #[inline]
    pub fn at(&self, wave: usize, offset: f32) -> f32 {
        let raw = self.ph + offset;
        let p = raw - raw.floor();
        let i = usize::from(raw >= 1.0);
        match wave {
            0 => (TAU * p).sin(),
            1 => 1.0 - 4.0 * ((p + 0.25).fract() - 0.5).abs(),
            2 => 2.0 * p - 1.0,
            3 => 1.0 - 2.0 * p,
            4 => if p < 0.5 { 1.0 } else { -1.0 },
            5 => self.step[i],
            _ => lerp(self.step[i], self.step[i + 1], 0.5 - 0.5 * (PI * p).cos()),
        }
    }
}

const HB_A: [f32; 6] = [0.036_681_502, 0.274_631_76, 0.561_098_97, 0.769_741_83, 0.892_260_8, 0.962_094_55];
const HB_B: [f32; 6] = [0.136_547_62, 0.423_138_62, 0.677_540_05, 0.839_889_6, 0.931_541_96, 0.987_816_37];

#[derive(Clone, Copy, Default)]
struct Half {
    a: [[f32; 2]; 6],
    b: [[f32; 2]; 6],
}

#[inline]
fn allpass(st: &mut [[f32; 2]; 6], c: &[f32; 6], mut x: f32) -> f32 {
    for (s, c) in st.iter_mut().zip(c) {
        let y = c * (x - s[1]) + s[0];
        *s = [x, y];
        x = y;
    }
    x
}

/// Runs a curve at twice (or four times) the rate so its overtones do not
/// fold back as harsh tones. Mix dry sound inside the curve, not outside.
#[derive(Clone, Copy, Default)]
pub struct Over {
    up: [Half; 2],
    down: [Half; 2],
}

impl Over {
    #[inline]
    fn two(up: &mut Half, down: &mut Half, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let first = f(allpass(&mut up.a, &HB_A, x));
        let second = f(allpass(&mut up.b, &HB_B, x));
        0.5 * (allpass(&mut down.a, &HB_A, second) + allpass(&mut down.b, &HB_B, first))
    }
    #[inline]
    pub fn run(&mut self, hq: bool, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let [u0, u1] = &mut self.up;
        let [d0, d1] = &mut self.down;
        if hq {
            Self::two(u0, d0, x, |v| Self::two(u1, d1, v, &mut f))
        } else {
            Self::two(u0, d0, x, f)
        }
    }
}

/// Peak of one frame across every channel.
#[inline]
pub fn peak(frame: &[f32]) -> f32 {
    frame.iter().fold(0.0, |m, x| m.max(x.abs()))
}

/// Attack and release follower.
#[derive(Clone, Copy, Default)]
pub struct Env(pub f32);

impl Env {
    #[inline]
    pub fn tick(&mut self, x: f32, up: f32, down: f32) -> f32 {
        let k = if x > self.0 { up } else { down };
        self.0 = x + (self.0 - x) * k;
        self.0
    }
}
