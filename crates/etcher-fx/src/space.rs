//! Echoes and ringing bodies: Filter Delay, Grain Delay, Resonators, Corpus.

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::{FRAC_PI_4, PI, SQRT_2, TAU};

/// Longest echo, in seconds. Synced times longer than this stop here.
const ECHO_MAX: f32 = 5.0;

/// Soft ceiling for ringing effects: untouched below 0.6, never past 1.
#[inline]
fn hold(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.6 {
        x
    } else {
        (0.6 + 0.4 * ((a - 0.6) / 0.4).tanh()).copysign(x)
    }
}

fn echo_len(sync: f32, steps: f32, ms: f32, rate: f32) -> f32 {
    let ms = if sync > 0.5 { sixteenths_ms(steps) } else { ms };
    (ms * 0.001).clamp(0.001, ECHO_MAX) * rate
}

struct Tap {
    p: [f32; 10],
    filter: SvfC,
    pan: [f32; 2],
    len: Glide,
    vol: Glide,
    line: Line,
    st: Svf,
}

pub struct FilterDelay {
    rate: f32,
    ch: usize,
    taps: Vec<Tap>,
    dry: Glide,
}

impl FilterDelay {
    pub fn new(rate: f32, ch: usize) -> Self {
        let tap = || Tap {
            p: [0.0; 10],
            filter: SvfC::default(),
            pan: [1.0; 2],
            len: Glide::new(rate),
            vol: Glide::new(rate),
            line: Line::new((rate * ECHO_MAX) as usize),
            st: Svf::default(),
        };
        FilterDelay { rate, ch, taps: (0..3).map(|_| tap()).collect(), dry: Glide::new(rate) }
    }
}

impl Effect for FilterDelay {
    fn set(&mut self, p: &[f32]) {
        for (i, t) in self.taps.iter_mut().enumerate() {
            t.p = arr::<10>(p.get(i * 10..).unwrap_or(&[]));
            let [on, _, freq, width, _, _, _, _, pan, vol] = t.p;
            let half = 2f32.powf(width * 0.5);
            t.filter = SvfC::new(freq, half - 1.0 / half, self.rate);
            let turn = (pan / 100.0 + 1.0) * FRAC_PI_4;
            t.pan = [turn.cos() * SQRT_2, turn.sin() * SQRT_2];
            t.vol.to(if on > 0.5 { amp(vol) } else { 0.0 });
        }
        self.dry.to(p.get(30).map_or(1.0, |d| if *d <= -59.9 { 0.0 } else { amp(*d) }));
    }

    fn process(&mut self, buf: &mut [f32]) {
        for t in &mut self.taps {
            t.len.to(echo_len(t.p[4], t.p[5], t.p[6], self.rate));
        }
        for frame in buf.chunks_exact_mut(self.ch) {
            let l = frame[0];
            let r = if self.ch > 1 { frame[1] } else { l };
            let feed = [l, 0.5 * (l + r), r];
            let mut wet = [0.0f32; 2];
            for (t, x) in self.taps.iter_mut().zip(feed) {
                let mut y = t.line.read(t.len.next() - 1.0);
                if t.p[1] > 0.5 {
                    y = t.filter.k * t.st.tick(&t.filter, y).1;
                }
                t.line.push(x + y * t.p[7] / 100.0);
                let v = y * t.vol.next();
                wet[0] += v * t.pan[0];
                wet[1] += v * t.pan[1];
            }
            let dry = self.dry.next();
            if self.ch == 1 {
                frame[0] = l * dry + 0.5 * (wet[0] + wet[1]);
            } else {
                frame[0] = l * dry + wet[0];
                frame[1] = r * dry + wet[1];
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Grain {
    at: f32,
    delay: f32,
    ratio: f32,
}

pub struct GrainDelay {
    rate: f32,
    ch: usize,
    p: [f32; 9],
    grains: [Grain; 2],
    noise: Noise,
    lines: Vec<Line>,
    mix: Glide,
}

impl GrainDelay {
    pub fn new(rate: f32, ch: usize) -> Self {
        // Room for the echo, the spray and the run-up of a slow, high grain.
        let max = (rate * (ECHO_MAX + 5.0)) as usize;
        GrainDelay {
            rate,
            ch,
            p: [0.0; 9],
            grains: [Grain { at: 1.0, ..Default::default() }, Grain { at: 0.5, ..Default::default() }],
            noise: Noise::new(0xace1),
            lines: (0..ch).map(|_| Line::new(max)).collect(),
            mix: Glide::new(rate),
        }
    }
}

impl Effect for GrainDelay {
    fn set(&mut self, p: &[f32]) {
        self.p = arr::<9>(p);
        self.mix.to(self.p[8] / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let [sync, steps, ms, spray, freq, pitch, random, feedback, _] = self.p;
        let base = echo_len(sync, steps, ms, self.rate);
        let step = freq.max(0.5) / self.rate;
        let feedback = feedback / 100.0;
        for frame in buf.chunks_exact_mut(self.ch) {
            let mut win = [0.0f32; 2];
            for (g, w) in self.grains.iter_mut().zip(&mut win) {
                g.at += step;
                if g.at >= 1.0 {
                    g.at -= 1.0;
                    g.ratio = 2f32.powf((pitch + random * self.noise.next()) / 12.0);
                    let late = spray * 0.001 * self.rate * 0.5 * (self.noise.next() + 1.0);
                    // A raised grain reads faster than time passes, so it
                    // starts further back and never overtakes the input.
                    g.delay = base + late + (g.ratio - 1.0).max(0.0) / step;
                }
                *w = (PI * g.at).sin().powi(2);
                if g.ratio == 0.0 {
                    *w = 0.0;
                }
            }
            let mix = self.mix.next();
            for (x, line) in frame.iter_mut().zip(&mut self.lines) {
                let y = win[0] * line.read(self.grains[0].delay - 1.0) + win[1] * line.read(self.grains[1].delay - 1.0);
                line.push(hold(*x * 0.6 + y * 0.6 * feedback) / 0.6);
                *x = lerp(*x, y, mix);
            }
            for g in &mut self.grains {
                g.delay += 1.0 - g.ratio;
            }
        }
    }
}

struct Comb {
    line: Line,
    lp: Lp1,
}

#[derive(Clone, Copy, Default)]
struct CombSet {
    len: f32,
    fb: f32,
    gain: f32,
}

pub struct Resonators {
    rate: f32,
    ch: usize,
    filter: Option<(usize, SvfC)>,
    fst: [Svf; 2],
    set: [CombSet; 5],
    dull: f32,
    /// The first resonator has one string per side; the rest have one each.
    combs: Vec<Comb>,
    width: f32,
    mix: Glide,
}

impl Resonators {
    pub fn new(rate: f32, ch: usize) -> Self {
        Resonators {
            rate,
            ch,
            filter: None,
            fst: Default::default(),
            set: Default::default(),
            dull: 0.0,
            combs: (0..6).map(|_| Comb { line: Line::new((rate / 6.0) as usize), lp: Lp1::default() }).collect(),
            width: 1.0,
            mix: Glide::new(rate),
        }
    }
}

impl Comb {
    #[inline]
    fn tick(&mut self, s: &CombSet, dull: f32, x: f32) -> f32 {
        let back = self.lp.tick(dull, self.line.read(s.len - 1.0));
        let y = x + s.fb * back;
        self.line.push(y);
        y * s.gain
    }
}

impl Effect for Resonators {
    fn set(&mut self, p: &[f32]) {
        let [f_on, f_type, f_freq, mode, decay, constant, color, width, mix] = arr::<9>(p);
        self.filter = (f_on > 0.5).then(|| (f_type as usize, SvfC::new(f_freq, 1.414, self.rate)));
        self.dull = lp1_k(200.0 * 100f32.powf(color / 100.0), self.rate);
        if color > 99.9 {
            self.dull = 0.0;
        }
        self.width = width / 100.0;
        self.mix.to(mix / 100.0);
        let odd = mode > 0.5;
        let mut root = 60.0;
        for (i, s) in self.set.iter_mut().enumerate() {
            let [on, note, fine, gain] = arr::<4>(p.get(9 + i * 4..).unwrap_or(&[]));
            if i == 0 {
                root = note;
            }
            let key = if i == 0 { note } else { root + note } + fine / 100.0;
            // Mode B flips the loop, which rings an octave lower, odd tones only.
            let hz = 440.0 * 2f32.powf((key - 69.0) / 12.0);
            let ring = if odd { hz * 0.5 } else { hz };
            let w = TAU * ring / self.rate;
            let lag = (self.dull * w.sin()).atan2(1.0 - self.dull * w.cos()) / w;
            let period = self.rate / hz;
            let held = if constant > 0.5 { period } else { self.rate / 261.63 };
            let fb = 10f32.powf(-3.0 * held / (decay * 0.001 * self.rate).max(1.0)).min(0.9998);
            *s = CombSet {
                len: (period - lag).max(2.0),
                fb: if odd { -fb } else { fb },
                gain: if on > 0.5 { amp(gain) * (1.0 - fb).sqrt() } else { 0.0 },
            };
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(self.ch) {
            let mut inp = [frame[0], if self.ch > 1 { frame[1] } else { frame[0] }];
            if let Some((kind, c)) = &self.filter {
                for (x, s) in inp.iter_mut().zip(&mut self.fst) {
                    let (lo, band, hi) = s.tick(c, *x);
                    *x = [lo, band * c.k, hi, lo + hi][(*kind).min(3)];
                }
            }
            let mut out = [0.0f32; 2];
            for (i, comb) in self.combs.iter_mut().enumerate() {
                let side = i & 1;
                let y = comb.tick(&self.set[i.div_ceil(2).max(i.saturating_sub(1))], self.dull, inp[side]);
                out[side] += y * (0.5 + 0.5 * self.width);
                out[1 - side] += y * (0.5 - 0.5 * self.width);
            }
            let mix = self.mix.next();
            if self.ch == 1 {
                frame[0] = lerp(frame[0], hold(0.5 * (out[0] + out[1])), mix);
            } else {
                frame[0] = lerp(frame[0], hold(out[0]), mix);
                frame[1] = lerp(frame[1], hold(out[1]), mix);
            }
        }
    }
}

const MODES: usize = 24;
/// How often a moving pitch is worked out again, in samples.
const CORPUS_STEP: usize = 32;
/// Circular drum skin: Bessel zeros over the first one.
const SKIN: [f32; MODES] = [
    1.0, 1.593, 2.136, 2.296, 2.653, 2.917, 3.156, 3.5, 3.6, 3.652, 4.06, 4.154, 4.23, 4.601, 4.61, 4.832, 4.903, 5.084, 5.131, 5.412, 5.54, 5.553, 5.65,
    5.977,
];

fn body(kind: usize, opening: f32, plate: f32) -> [f32; MODES] {
    let mut r = [1.0f32; MODES];
    // A free bar's bending modes. Past the third they are (n + 1/2) pi.
    let bar = |n: usize| {
        let b = [4.730_04, 7.853_2, 10.995_61].get(n).copied().unwrap_or((n as f32 + 1.5) * PI);
        (b / 4.730_04).powi(2)
    };
    match kind {
        4 => {
            let mut all = [0.0f32; 64];
            for (i, v) in all.iter_mut().enumerate() {
                let (m, n) = ((i % 8 + 1) as f32, (i / 8 + 1) as f32 * plate);
                *v = (m * m + n * n) / (1.0 + plate * plate);
            }
            all.sort_unstable_by(f32::total_cmp);
            r.copy_from_slice(&all[..MODES]);
        }
        3 => r = SKIN,
        _ => {
            for (n, v) in r.iter_mut().enumerate() {
                let h = n as f32 + 1.0;
                *v = match kind {
                    0 => bar(n),
                    // A marimba bar is carved so its overtones land on 4 and 10.
                    1 => [1.0, 4.0, 10.0].get(n).copied().unwrap_or(10.0 * bar(n) / bar(2)),
                    5 => (2.0 * h - 1.0 + opening) / (1.0 + opening),
                    _ => h,
                };
            }
        }
    }
    r
}

pub struct Corpus {
    rate: f32,
    ch: usize,
    p: [f32; 19],
    ratios: [f32; MODES],
    gains: [[f32; MODES]; 2],
    c: [[SvfC; MODES]; 2],
    live: [usize; 2],
    st: Vec<[Svf; MODES]>,
    lfo: Lfo,
    count: usize,
    cut: [SvfC; 2],
    cuts: Vec<[Svf; 2]>,
    level: Glide,
    mix: Glide,
}

impl Corpus {
    pub fn new(rate: f32, ch: usize) -> Self {
        Corpus {
            rate,
            ch,
            p: [0.0; 19],
            ratios: [1.0; MODES],
            gains: [[0.0; MODES]; 2],
            c: Default::default(),
            live: [0; 2],
            st: vec![Default::default(); ch],
            lfo: Lfo::new(),
            count: 0,
            cut: Default::default(),
            cuts: vec![Default::default(); ch],
            level: Glide::new(rate),
            mix: Glide::new(rate),
        }
    }

    fn tune(&mut self) {
        let [_, _, hz, fine, decay, material, _, _, _, _, _, _, _, spread, wave, _, sway, _, _] = self.p;
        let bend = self.lfo.at(wave as usize, 0.0) * sway;
        for side in 0..2 {
            let lean = if side == 0 { -0.5 } else { 0.5 } * spread;
            let base = hz * 2f32.powf((fine + lean) / 1200.0 + bend / 12.0);
            self.live[side] = 0;
            for (n, r) in self.ratios.iter().enumerate() {
                let f = base * r;
                if f > self.rate * 0.45 {
                    break;
                }
                let t60 = (decay * 0.001 * r.powf(-material / 100.0)).clamp(0.005, 30.0);
                self.c[side][n] = SvfC::new(f, 2.2 / (f * t60), self.rate);
                self.live[side] = n + 1;
            }
        }
    }
}

impl Effect for Corpus {
    fn set(&mut self, p: &[f32]) {
        self.p = arr::<19>(p);
        let [kind, quality, _, _, _, _, bright, inharm, opening, plate, hit, pos_l, pos_r, _, _, _, _, level, mix] = self.p;
        self.ratios = body(kind as usize, opening / 100.0, plate);
        let modes = [6, 12, MODES][(quality as usize).min(2)];
        for (n, r) in self.ratios.iter_mut().enumerate() {
            let h = n as f32 + 1.0;
            let tilt = r.powf(bright / 100.0 - 0.5);
            for (side, pos) in [pos_l, pos_r].into_iter().enumerate() {
                let touch = |at: f32| (h * PI * (0.02 + at / 100.0 * 0.48)).sin();
                self.gains[side][n] = if n < modes { touch(hit) * touch(pos) * tilt } else { 0.0 };
            }
            *r = r.powf(1.0 + inharm / 100.0);
        }
        let [low, high] = arr::<2>(p.get(19..).unwrap_or(&[]));
        self.cut = [SvfC::new(low, SQRT_2, self.rate), SvfC::new(high, SQRT_2, self.rate)];
        self.level.to(amp(level));
        self.mix.to(mix / 100.0);
        self.tune();
    }

    fn process(&mut self, buf: &mut [f32]) {
        let sway = self.p[16] != 0.0;
        for frame in buf.chunks_exact_mut(self.ch) {
            if sway {
                self.lfo.advance(self.p[15], self.rate);
                self.count += 1;
                if self.count >= CORPUS_STEP {
                    self.count = 0;
                    self.tune();
                }
            }
            let (level, mix) = (self.level.next(), self.mix.next());
            for (i, ((x, st), cuts)) in frame.iter_mut().zip(&mut self.st).zip(&mut self.cuts).enumerate() {
                let side = i & 1;
                let mut y = 0.0;
                for ((s, c), g) in st.iter_mut().zip(&self.c[side]).zip(&self.gains[side]).take(self.live[side]) {
                    y += s.tick(c, *x).1 * c.k.sqrt() * g;
                }
                y = cuts[0].tick(&self.cut[0], y).2;
                y = cuts[1].tick(&self.cut[1], y).0;
                *x = lerp(*x, hold(y * level), mix);
            }
        }
    }
}
