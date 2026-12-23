//! Pitch and voice effects: Shifter and Vocoder.

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::{PI, TAU};

const HILBERT: usize = 12;

/// All-pass coefficients for a half-band filter (Valenzuela and
/// Constantinides, 1983), turned a quarter circle to split a sound into two
/// copies 90 degrees apart.
fn hilbert_coefs() -> [f32; HILBERT] {
    use std::f64::consts::PI;
    const TRANSITION: f64 = 0.002;
    let k = ((1.0 - TRANSITION * 2.0) * PI / 4.0).tan().powi(2);
    let root = (1.0 - k * k).powf(0.25);
    let e = 0.5 * (1.0 - root) / (1.0 + root);
    let e4 = e.powi(4);
    let q = e * (1.0 + e4 * (2.0 + e4 * (15.0 + 150.0 * e4)));
    let order = (HILBERT * 2 + 1) as f64;
    std::array::from_fn(|i| {
        let c = (i + 1) as f64;
        let (mut num, mut den) = (0.0, 0.5);
        for n in 0..24 {
            let sign = if n % 2 == 0 { 1.0 } else { -1.0 };
            let m = n as f64;
            num += sign * q.powf(m * (m + 1.0)) * ((2.0 * m + 1.0) * c * PI / order).sin();
            if n > 0 {
                den += sign * q.powf(m * m) * (2.0 * m * c * PI / order).cos();
            }
        }
        let w = (num * q.powf(0.25) / den).powi(2);
        let x = ((1.0 - w * k) * (1.0 - w / k)).sqrt() / (1.0 + w);
        ((1.0 - x) / (1.0 + x)) as f32
    })
}

#[derive(Clone, Copy, Default)]
struct Hilbert {
    st: [[f32; 4]; HILBERT],
    last: f32,
}

impl Hilbert {
    #[inline]
    fn tick(&mut self, c: &[f32; HILBERT], x: f32) -> (f32, f32) {
        let mut out = [x, self.last];
        self.last = x;
        for (i, (s, c)) in self.st.iter_mut().zip(c).enumerate() {
            let v = out[i & 1];
            let y = c * (v + s[3]) - s[1];
            *s = [v, s[0], y, s[2]];
            out[i & 1] = y;
        }
        (out[0], out[1])
    }
}

struct ShiftCh {
    hil: Hilbert,
    line: Line,
    echo: Line,
    tone: Svf,
    saw: f32,
    osc: f32,
}

pub struct Shifter {
    rate: f32,
    ch: usize,
    p: [f32; 18],
    coefs: [f32; HILBERT],
    tone: SvfC,
    lfo: Lfo,
    env: Env,
    k: [f32; 2],
    len: Glide,
    mix: Glide,
    st: Vec<ShiftCh>,
}

impl Shifter {
    pub fn new(rate: f32, ch: usize) -> Self {
        let one = || ShiftCh {
            hil: Hilbert::default(),
            line: Line::new((rate * 0.25) as usize),
            echo: Line::new(rate as usize),
            tone: Svf::default(),
            saw: 0.0,
            osc: 0.0,
        };
        Shifter {
            rate,
            ch,
            p: [0.0; 18],
            coefs: hilbert_coefs(),
            tone: SvfC::default(),
            lfo: Lfo::new(),
            env: Env(0.0),
            k: [0.0; 2],
            len: Glide::new(rate),
            mix: Glide::new(rate),
            st: (0..ch).map(|_| one()).collect(),
        }
    }
}

impl Effect for Shifter {
    fn set(&mut self, p: &[f32]) {
        self.p = arr::<18>(p);
        self.tone = SvfC::new(self.p[6], 1.414, self.rate);
        self.k = [coef(self.p[15], self.rate), coef(self.p[16], self.rate)];
        self.len.to(self.p[8].clamp(1.0, 980.0) * 0.001 * self.rate);
        self.mix.to(self.p[17] / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let [mode, pitch, fine, window, hz, drive, _, echo, _, feedback, wide, wave, lfo_hz, lfo_amt, env_amt, ..] = self.p;
        let (mode, wave) = (mode as usize, wave as usize);
        let window = window * 0.001 * self.rate;
        let moving = lfo_amt != 0.0 || env_amt != 0.0;
        let still = 2f32.powf((pitch + fine / 100.0) / 12.0);
        let push = amp(drive);
        for frame in buf.chunks_exact_mut(self.ch) {
            self.lfo.advance(lfo_hz, self.rate);
            let e = self.env.tick(peak(frame), self.k[0], self.k[1]).min(1.0);
            let sway = lfo_amt / 100.0 * self.lfo.at(wave, 0.0) + env_amt / 100.0 * e;
            let (len, mix) = (self.len.next(), self.mix.next());
            for (c, (x, s)) in frame.iter_mut().zip(&mut self.st).enumerate() {
                let mut v = *x;
                if echo > 0.5 {
                    v += s.echo.read(len - 1.0) * feedback / 100.0;
                }
                let flip = if wide > 0.5 && c & 1 == 1 { -1.0 } else { 1.0 };
                let mut y = if mode == 0 {
                    let ratio = if moving || flip < 0.0 { 2f32.powf(flip * (pitch + fine / 100.0 + 12.0 * sway) / 12.0) } else { still };
                    s.line.push(v);
                    s.saw += (1.0 - ratio) / window;
                    s.saw -= s.saw.floor();
                    let other = (s.saw + 0.5).fract();
                    let w = (PI * s.saw).sin().powi(2);
                    w * s.line.read(s.saw * window + 1.0) + (1.0 - w) * s.line.read(other * window + 1.0)
                } else {
                    let f = flip * (hz + fine + 500.0 * sway);
                    s.osc += f / self.rate;
                    s.osc -= s.osc.floor();
                    let (sin, cos) = (TAU * s.osc).sin_cos();
                    if mode == 1 {
                        let (a, b) = s.hil.tick(&self.coefs, v);
                        a * cos - b * sin
                    } else {
                        let u = v * push;
                        (if drive > 0.0 { u.tanh() } else { u }) * sin
                    }
                };
                y = s.tone.tick(&self.tone, y).0;
                if echo > 0.5 {
                    s.echo.push(y.clamp(-4.0, 4.0));
                    y = s.echo.read(len);
                }
                *x = lerp(*x, y, mix);
            }
        }
    }
}

pub const VOC_MAX: usize = 40;
/// The pitch finder listens at an eighth of the session's rate.
const EIGHTH: usize = 8;
const HEAR: usize = 512;

struct PitchFinder {
    rate: f32,
    lp: [Svf; 2],
    c: SvfC,
    ring: [f32; HEAR],
    w: usize,
    n: usize,
    hz: f32,
}

impl PitchFinder {
    fn new(rate: f32) -> Self {
        PitchFinder { rate, lp: Default::default(), c: SvfC::new(900.0, 1.414, rate), ring: [0.0; HEAR], w: 0, n: 0, hz: 110.0 }
    }

    /// Returns the last pitch it was sure of.
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let v = self.lp[0].tick(&self.c, x).0;
        let v = self.lp[1].tick(&self.c, v).0;
        self.n += 1;
        if self.n.is_multiple_of(EIGHTH) {
            self.ring[self.w] = v;
            self.w = (self.w + 1) % HEAR;
            if self.n >= EIGHTH * 64 {
                self.n = 0;
                self.find();
            }
        }
        self.hz
    }

    fn find(&mut self) {
        let rate = self.rate / EIGHTH as f32;
        let (from, to) = ((rate / 600.0) as usize, ((rate / 60.0) as usize).min(HEAR / 2 - 2));
        let at = |i: usize| self.ring[(self.w + i) % HEAR];
        let span = HEAR / 2;
        let mut score = [0.0f32; HEAR / 2];
        let mut best = 0.0f32;
        for lag in from..=to {
            let (mut ab, mut aa, mut bb) = (0.0f32, 1e-9f32, 1e-9f32);
            for i in 0..span {
                let (a, b) = (at(HEAR - 1 - i), at(HEAR - 1 - i - lag));
                ab += a * b;
                aa += a * a;
                bb += b * b;
            }
            score[lag] = if aa < 1e-6 { 0.0 } else { ab / (aa * bb).sqrt() };
            best = best.max(score[lag]);
        }
        if best < 0.7 {
            return;
        }
        // The first strong peak is the note; later ones are octaves below it.
        for lag in from + 1..to {
            let (a, b, c) = (score[lag - 1], score[lag], score[lag + 1]);
            if b > best * 0.92 && b >= a && b >= c {
                let bend = a - 2.0 * b + c;
                let nudge = if bend.abs() > 1e-9 { 0.5 * (a - c) / bend } else { 0.0 };
                self.hz = rate / (lag as f32 + nudge);
                return;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct VocBand {
    hear: [Svf; 2],
    play: [Svf; 2],
    env: Env,
    level: Env,
}

pub struct Vocoder {
    rate: f32,
    ch: usize,
    p: [f32; 18],
    n: usize,
    steep: bool,
    hear: [SvfC; VOC_MAX],
    play: [SvfC; VOC_MAX],
    st: Vec<[VocBand; VOC_MAX]>,
    k: [f32; 3],
    noise: Noise,
    finder: PitchFinder,
    saw: f32,
    hiss: SvfC,
    hiss_f: Svf,
    hiss_env: [Env; 2],
    level: Glide,
    mix: Glide,
    side: Vec<f32>,
}

impl Vocoder {
    pub fn new(rate: f32, ch: usize) -> Self {
        Vocoder {
            rate,
            ch,
            p: [0.0; 18],
            n: 20,
            steep: true,
            hear: [SvfC::default(); VOC_MAX],
            play: [SvfC::default(); VOC_MAX],
            st: vec![[VocBand::default(); VOC_MAX]; ch],
            k: [0.0, 0.0, coef(30.0, rate)],
            noise: Noise::new(0xbeef),
            finder: PitchFinder::new(rate),
            saw: 0.0,
            hiss: SvfC::new(4500.0, 1.414, rate),
            hiss_f: Svf::default(),
            hiss_env: Default::default(),
            level: Glide::new(rate),
            mix: Glide::new(rate),
            side: Vec::new(),
        }
    }
}

/// Level a band counts as "normal" when depth bends its movement.
const VOC_REF: f32 = 0.05;

impl Effect for Vocoder {
    fn set(&mut self, p: &[f32]) {
        self.p = arr::<18>(p);
        let [_, _, filters, bands, low, high, width, _, _, _, _, _, attack, release, formant, _, level, mix] = self.p;
        self.steep = filters < 0.5;
        self.n = (bands as usize).clamp(4, VOC_MAX);
        let high = high.max(low * 2.0);
        let gap = (high / low).powf(1.0 / (self.n - 1) as f32);
        // Bands meet at their edges when the width is 100%. Two filters in a
        // row are narrower than one, so each is opened up to match.
        let half = gap.powf(0.5 * width / 100.0);
        let k = (half - 1.0 / half) * if self.steep { 1.554 } else { 1.0 };
        let shift = 2f32.powf(formant / 12.0);
        for i in 0..self.n {
            let f = low * gap.powi(i as i32);
            self.hear[i] = SvfC::new(f, k, self.rate);
            self.play[i] = SvfC::new(f * shift, k, self.rate);
        }
        self.k[0] = coef(attack, self.rate);
        self.k[1] = coef(release, self.rate);
        self.level.to(amp(level));
        self.mix.to(mix / 100.0);
    }

    fn set_sidechain(&mut self, buf: &[f32]) {
        self.side.clear();
        self.side.extend_from_slice(buf);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let [carrier, note, _, _, _, _, _, gate, depth, enhance, unvoiced, sens, _, _, _, stereo, _, _] = self.p;
        let carrier = carrier as usize;
        let side_on = self.side.len() == buf.len();
        let gate = amp(gate);
        let depth = depth / 100.0;
        let plain = (depth - 1.0).abs() < 1e-3;
        let bend = 2f32.powf(note / 12.0);
        let [up, down, slow] = self.k;
        for (n, frame) in buf.chunks_exact_mut(self.ch).enumerate() {
            let mono = frame.iter().sum::<f32>() / self.ch as f32;
            let white = self.noise.next();
            let tone = if carrier == 3 {
                let step = (self.finder.tick(mono) * bend / self.rate).min(0.45);
                self.saw += step;
                self.saw -= self.saw.floor();
                // Rounds the saw's corner so high notes stay clean.
                let corner = if self.saw < step {
                    let t = self.saw / step;
                    t + t - t * t - 1.0
                } else if self.saw > 1.0 - step {
                    let t = (self.saw - 1.0) / step;
                    t * t + t + t + 1.0
                } else {
                    0.0
                };
                (2.0 * self.saw - 1.0 - corner) * 0.6
            } else {
                0.0
            };
            // S and T sounds have no pitch, so noise fills in for them.
            let mut fill = 0.0;
            if unvoiced > 0.0 {
                let hi = self.hiss_f.tick(&self.hiss, mono).2;
                let h = self.hiss_env[0].tick(hi.abs(), up, slow);
                let all = self.hiss_env[1].tick(mono.abs(), up, slow);
                let share = h / (all + 1e-6);
                fill = ((share - (1.0 - sens / 100.0)) * 4.0).clamp(0.0, 1.0) * unvoiced / 100.0 * white;
            }
            let (level, mix) = (self.level.next(), self.mix.next());
            for (c, (x, st)) in frame.iter_mut().zip(&mut self.st).enumerate() {
                let voice = if stereo > 0.5 { *x } else { mono };
                let source = match carrier {
                    0 => white * 0.6,
                    1 => if side_on { self.side[n * self.ch + c] } else { 0.0 },
                    2 => voice,
                    _ => tone,
                } + fill;
                let mut y = 0.0;
                for ((b, hc), pc) in st.iter_mut().zip(&self.hear).zip(&self.play).take(self.n) {
                    let mut m = hc.k * b.hear[0].tick(hc, voice).1;
                    let mut s = pc.k * b.play[0].tick(pc, source).1;
                    if self.steep {
                        m = hc.k * b.hear[1].tick(hc, m).1;
                        s = pc.k * b.play[1].tick(pc, s).1;
                    }
                    let e = b.env.tick(m.abs(), up, down);
                    let mut g = if e < gate { 0.0 } else if plain { e } else { VOC_REF * (e / VOC_REF).max(1e-6).powf(depth) };
                    if enhance > 0.5 {
                        g *= 0.25 / (b.level.tick(s.abs(), up, slow) + 0.01);
                    }
                    y += s * g;
                }
                *x = lerp(*x, (y * level * 8.0).clamp(-4.0, 4.0), mix);
            }
        }
        self.side.clear();
    }
}
