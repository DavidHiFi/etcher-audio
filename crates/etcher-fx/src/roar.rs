//! Roar: three stages of distortion with filters, routings, movers and feedback.

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::FRAC_PI_2;

pub const ROUTES: [&str; 7] = ["Single", "Serial", "Parallel", "Three bands", "Middle and sides", "Feedback", "Delay"];
pub const SHAPES: [&str; 12] = [
    "Soft sine", "Digital clip", "Bit crusher", "Diode clipper", "Tube preamp", "Half wave", "Full wave", "Polynomial", "Fractal", "Tri fold", "Noise injection", "Shards",
];
pub const FILTERS: [&str; 10] = ["Off", "Low pass", "Band pass", "High pass", "Notch", "Peak", "Morph", "Comb", "Resampling", "Notch + low pass"];
pub const TIMES: [&str; 3] = ["Time", "Sixteenths", "Note"];
pub const TARGETS: [&str; 12] = [
    "Nothing", "Drive", "Amount 1", "Amount 2", "Amount 3", "Filter 1", "Filter 2", "Filter 3", "Bias (all)", "Feedback", "Blend", "Volume",
];

/// Settings each stage has.
const PER: usize = 8;
/// Main, stages, feedback, squeeze, two waves, level follower, random, output.
const SETTINGS: usize = 9 + 3 * PER + 7 + 2 + 8 + 4 + 3 + 2;
/// Settings are worked out again this often, in samples.
const STEP: usize = 16;

#[inline]
fn fold(x: f32) -> f32 {
    1.0 - 4.0 * ((x * 0.25 + 0.25).rem_euclid(1.0) - 0.5).abs()
}

/// `a` is the stage's amount, 0 to 1; `r` a random number for the noisy ones.
#[inline]
fn shape(kind: usize, x: f32, a: f32, r: f32) -> f32 {
    let c = x.clamp(-1.0, 1.0);
    match kind {
        0 => (c * FRAC_PI_2).sin(),
        1 => c,
        2 => {
            let n = 2f32.powf(lerp(11.0, 1.0, a));
            (c * n).round() / n
        }
        3 => x.signum() * (1.0 - (-x.abs()).exp()),
        4 => if x > 0.0 { x.tanh() } else { 0.7 * (x / 0.7).tanh() },
        5 => x.max(0.0).tanh(),
        6 => x.abs().tanh(),
        7 => lerp(c, 4.0 * c * c * c - 3.0 * c, a),
        8 => (fold(x) + 0.5 * fold(2.0 * x) + 0.25 * fold(4.0 * x)) / 1.75,
        9 => fold(x),
        10 => (x + r * x.abs().min(4.0) * 0.8).tanh(),
        _ => {
            let cell = (x.abs() * 3.0).floor() as i32;
            let v = x.tanh();
            if cell & 1 == 1 { -0.7 * v } else { v }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Stage {
    shape: usize,
    amount: f32,
    bias: f32,
    filter: usize,
    freq: f32,
    res: f32,
    pre: bool,
    level: f32,
}

/// A stage's settings as they are for the next few samples.
#[derive(Clone, Copy, Default)]
struct Live {
    gain: f32,
    amount: f32,
    /// How much shaped sound replaces the plain sound. Amount 0 is untouched.
    blend: f32,
    bias: f32,
    c: SvfC,
    c2: SvfC,
    res: f32,
    late: f32,
    hold: f32,
}

struct StageCh {
    over: Over,
    dc: Dc,
    f: [Svf; 2],
    comb: Line,
    hold: f32,
    count: f32,
}

impl StageCh {
    #[inline]
    fn filter(&mut self, kind: usize, l: &Live, x: f32) -> f32 {
        match kind {
            0 => x,
            7 => {
                let y = x + self.comb.read(l.late) * l.res * 0.95;
                self.comb.push(y);
                y * (1.0 - 0.5 * l.res)
            }
            8 => {
                self.count += 1.0;
                if self.count >= l.hold {
                    self.count -= l.hold.max(1.0);
                    self.hold = x;
                }
                self.hold
            }
            _ => {
                let (lo, band, hi) = self.f[0].tick(&l.c, x);
                match kind {
                    1 => lo,
                    2 => l.c.k * band,
                    3 => hi,
                    4 => lo + hi,
                    5 => x + band * l.res * 2.0,
                    // Sweeps from low pass through band pass to high pass.
                    6 => {
                        let m = l.res * 2.0;
                        if m < 1.0 { lerp(lo, l.c.k * band, m) } else { lerp(l.c.k * band, hi, m - 1.0) }
                    }
                    _ => self.f[1].tick(&l.c2, lo + hi).0,
                }
            }
        }
    }

    #[inline]
    fn run(&mut self, s: &Stage, l: &Live, hq: bool, rate: f32, r: f32, x: f32) -> f32 {
        let x = if s.pre { self.filter(s.filter, l, x) } else { x };
        let y = self.over.run(hq, x, |u| lerp(u, shape(s.shape, u * l.gain + l.bias, l.amount, r), l.blend));
        let y = self.dc.tick(y, rate);
        let y = if s.pre { y } else { self.filter(s.filter, l, y) };
        y * s.level
    }
}

#[derive(Clone, Copy, Default)]
struct Mover {
    wave: usize,
    hz: f32,
    target: usize,
    amount: f32,
}

struct Side {
    stages: [StageCh; 3],
    bands: Bands3,
    /// Keeps the plain sound in step with the bands and the oversampler.
    tilt: Lp1,
    back: Line,
    fb: Svf,
    dry: Over,
}

pub struct Roar {
    rate: f32,
    ch: usize,
    drive: f32,
    tone: (f32, f32),
    hq: bool,
    route: usize,
    blend: f32,
    split: [SplitC; 2],
    stage: [Stage; 3],
    live: [Live; 3],
    fb: (f32, f32, bool),
    fb_time: Glide,
    fb_c: SvfC,
    comp: f32,
    comp_cut: bool,
    env: Env,
    cut: Lp1,
    red: f32,
    movers: [Mover; 2],
    lfo: [Lfo; 2],
    follow: (f32, f32, usize, f32),
    follower: Env,
    hiss: Mover,
    hiss_at: Lfo,
    out: Glide,
    drive_g: Glide,
    fb_g: Glide,
    blend_g: Glide,
    mix: Glide,
    base: (f32, f32),
    noise: Noise,
    count: usize,
    side: Vec<Side>,
}

impl Roar {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        let stage = || StageCh { over: Over::default(), dc: Dc::default(), f: [Svf::default(); 2], comb: Line::new((rate / 20.0) as usize), hold: 0.0, count: 0.0 };
        let side = (0..ch)
            .map(|_| Side { stages: [stage(), stage(), stage()], bands: Bands3::default(), tilt: Lp1::default(), back: Line::new((rate * 2.0) as usize), fb: Svf::default(), dry: Over::default() })
            .collect();
        Roar {
            rate, ch, drive: 0.0, tone: (0.0, 0.0), hq: false, route: 0, blend: 0.5, split: [SplitC::default(); 2], stage: [Stage::default(); 3], live: [Live::default(); 3],
            fb: (0.0, 0.0, false), fb_time: g, fb_c: SvfC::default(), comp: 0.0, comp_cut: false, env: Env::default(), cut: Lp1::default(), red: 0.0,
            movers: [Mover::default(); 2], lfo: [Lfo::new(), Lfo::new()], follow: (0.0, 0.0, 0, 0.0), follower: Env::default(), hiss: Mover::default(), hiss_at: Lfo::new(),
            out: g, drive_g: g, fb_g: g, blend_g: g, mix: g, base: (0.0, 0.0), noise: Noise::new(0x0a11), count: 0, side,
        }
    }

    /// Work out where every moving setting is right now.
    fn aim(&mut self) {
        let mut push = [0.0f32; TARGETS.len()];
        for (m, l) in self.movers.iter().zip(&self.lfo) {
            push[m.target] += l.at(m.wave, 0.0) * m.amount;
        }
        push[self.follow.2] += (self.follower.0 * 2.0).min(1.0) * self.follow.3;
        push[self.hiss.target] += self.hiss_at.at(self.hiss.wave, 0.0) * self.hiss.amount;
        push[0] = 0.0;
        self.drive_g.to(amp(self.drive + push[1] * 24.0));
        self.fb_g.to((self.fb.0 + push[9]).clamp(0.0, 1.0));
        self.blend_g.to((self.blend + push[10]).clamp(0.0, 1.0));
        self.out.to(amp(self.base.0 + push[11] * 24.0));
        let nyq = self.rate * 0.45;
        for (i, (s, l)) in self.stage.iter().zip(&mut self.live).enumerate() {
            let a = (s.amount + push[2 + i]).clamp(0.0, 1.0);
            let f = (s.freq * 2f32.powf(push[5 + i] * 5.0)).clamp(20.0, nyq);
            let k = 1.0 / lerp(0.707, 12.0, s.res * s.res);
            *l = Live {
                gain: amp(a * 36.0),
                amount: a,
                blend: (a * 8.0).min(1.0),
                bias: (s.bias + push[8]).clamp(-1.0, 1.0) * 0.8,
                c: SvfC::new(f, if s.filter == 6 { 1.0 } else { k }, self.rate),
                c2: SvfC::new((f * 2.5).min(nyq), 1.2, self.rate),
                res: s.res,
                late: (self.rate / f - 1.0).max(0.0),
                hold: (self.rate / f).max(1.0),
            };
        }
    }
}

impl Effect for Roar {
    fn set(&mut self, p: &[f32]) {
        let v = arr::<SETTINGS>(p);
        self.drive = v[0];
        // Tilt: positive lifts the top and drops the bottom around the pivot.
        self.tone = (v[1] / 100.0 * 12.0, lp1_k(v[2].max(20.0), self.rate));
        self.hq = v[3] > 0.5;
        self.route = v[4].max(0.0) as usize;
        self.blend = v[5] / 100.0;
        let low = v[6].max(20.0);
        self.split = [SplitC::new(low, false, self.rate), SplitC::new(v[7].max(low * 1.5), false, self.rate)];
        let wide = v[8]; // width of the feedback band, in octaves
        for (i, s) in self.stage.iter_mut().enumerate() {
            let q = &v[9 + i * PER..9 + (i + 1) * PER];
            *s = Stage {
                shape: q[0].max(0.0) as usize, amount: q[1] / 100.0, bias: q[2] / 100.0, filter: q[3].max(0.0) as usize,
                freq: q[4], res: q[5] / 100.0, pre: q[6] > 0.5, level: amp(q[7]),
            };
        }
        let f = &v[9 + 3 * PER..];
        let ms = match f[1] as usize {
            0 => f[2],
            1 => sixteenths_ms(f[3].max(1.0)),
            _ => 1000.0 / (440.0 * 2f32.powf((f[4] - 69.0) / 12.0)),
        };
        self.fb = (f[0] / 100.0, 0.0, f[6] > 0.5);
        self.fb_time.to((ms * 0.001 * self.rate - 1.0).clamp(0.0, self.rate * 1.9));
        self.fb_c = SvfC::new(f[5].max(20.0), wide.max(0.2), self.rate);
        self.comp = f[7] / 100.0;
        self.comp_cut = f[8] > 0.5;
        let m = &f[9..];
        for (i, o) in self.movers.iter_mut().enumerate() {
            let q = &m[i * 4..];
            *o = Mover { wave: q[0].max(0.0) as usize, hz: q[1], target: (q[2].max(0.0) as usize).min(TARGETS.len() - 1), amount: q[3] / 100.0 };
        }
        let e = &m[8..];
        self.follow = (coef(e[0], self.rate), coef(e[1], self.rate), (e[2].max(0.0) as usize).min(TARGETS.len() - 1), e[3] / 100.0);
        self.hiss = Mover { wave: 6, hz: e[4], target: (e[5].max(0.0) as usize).min(TARGETS.len() - 1), amount: e[6] / 100.0 };
        self.base = (e[7], 0.0);
        self.mix.to(e[8] / 100.0);
        self.aim();
    }

    fn process(&mut self, buf: &mut [f32]) {
        let rate = self.rate;
        let (tone_lo, tone_hi) = (amp(-self.tone.0), amp(self.tone.0));
        let cut_k = lp1_k(150.0, rate);
        let (up, down) = (coef(5.0, rate), coef(120.0, rate));
        let floor = -36.0 * self.comp;
        let turn = if self.fb.2 { -1.0 } else { 1.0 };
        let loops = matches!(self.route, 5 | 6);
        for frame in buf.chunks_exact_mut(self.ch) {
            for (m, l) in self.movers.iter().zip(&mut self.lfo) {
                l.advance(m.hz, rate);
            }
            self.hiss_at.advance(self.hiss.hz, rate);
            self.follower.tick(peak(frame), self.follow.0, self.follow.1);
            if self.count == 0 {
                self.aim();
                self.count = STEP;
            }
            self.count -= 1;
            let (drive, fb, blend, mix) = (self.drive_g.next(), self.fb_g.next(), self.blend_g.next(), self.mix.next());
            let (late, out) = (self.fb_time.next(), self.out.next());
            let r = self.noise.next();
            let ms = self.route == 4 && self.ch >= 2;
            let mut x = [0.0f32; 2];
            let mut wet = [0.0f32; 2];
            if ms {
                x = [0.5 * (frame[0] + frame[1]), 0.5 * (frame[0] - frame[1])];
            }
            let mut top = 0.0f32;
            for c in 0..self.ch {
                let sd = &mut self.side[c];
                let v = if ms && c < 2 { x[c] } else { frame[c] };
                let back = sd.fb.tick(&self.fb_c, sd.back.read(late)).1 * self.fb_c.k;
                let v = v * drive;
                let lo = sd.tilt.tick(self.tone.1, v);
                let mut v = lo * tone_lo + (v - lo) * tone_hi;
                // Two routings give the returning sound its own stage.
                if !loops {
                    v += back * fb * turn;
                }
                let (st, lv, hq) = (&self.stage, &self.live, self.hq);
                let [a, b, d] = &mut sd.stages;
                let y = match self.route {
                    0 => a.run(&st[0], &lv[0], hq, rate, r, v),
                    1 => {
                        let v = a.run(&st[0], &lv[0], hq, rate, r, v);
                        b.run(&st[1], &lv[1], hq, rate, r, v)
                    }
                    2 => lerp(a.run(&st[0], &lv[0], hq, rate, r, v), b.run(&st[1], &lv[1], hq, rate, r, v), blend),
                    3 => {
                        let [l, m, h] = sd.bands.tick(&self.split[0], &self.split[1], v);
                        a.run(&st[0], &lv[0], hq, rate, r, l) + b.run(&st[1], &lv[1], hq, rate, r, m) + d.run(&st[2], &lv[2], hq, rate, r, h)
                    }
                    4 if ms && c == 1 => b.run(&st[1], &lv[1], hq, rate, r, v),
                    5 => {
                        let f = b.run(&st[1], &lv[1], hq, rate, r, back * fb * turn);
                        a.run(&st[0], &lv[0], hq, rate, r, v + f)
                    }
                    6 => {
                        // Only the repeats are shaped by the second stage.
                        let f = b.run(&st[1], &lv[1], hq, rate, r, back * turn);
                        let v = a.run(&st[0], &lv[0], hq, rate, r, v);
                        sd.back.push((v + f * fb).clamp(-2.0, 2.0));
                        lerp(v, v + f, blend * 2.0)
                    }
                    _ => a.run(&st[0], &lv[0], hq, rate, r, v),
                };
                if self.route != 6 {
                    // The loop can never run away: what goes round is held to full scale.
                    sd.back.push(1.2 * (y / 1.2).tanh());
                }
                top = top.max(y.abs());
                if c < 2 {
                    wet[c] = y;
                } else {
                    frame[c] = lerp(frame[c], y * out, mix);
                }
            }
            let heard = if self.comp_cut { (top - self.cut.tick(cut_k, top)).abs() } else { top };
            let over = (to_db(self.env.tick(heard, up, down)) - floor).max(0.0);
            self.red = if self.comp > 0.0 { -over * 0.75 } else { 0.0 };
            // Half of what the squeeze takes away comes back as level.
            let g = amp(self.red - floor * 0.375) * out;
            if ms {
                wet = [wet[0] + wet[1], wet[0] - wet[1]];
            }
            for c in 0..self.ch.min(2) {
                let dry = self.side[c].dry.run(self.hq, frame[c], |u| u);
                frame[c] = lerp(dry, wet[c] * g, mix);
            }
        }
    }

    fn reduction(&self) -> f32 {
        self.red
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_stays_within_full_scale() {
        for k in 0..SHAPES.len() {
            for i in -400..=400 {
                let x = i as f32 * 0.05;
                for a in [0.0, 0.5, 1.0] {
                    let y = shape(k, x, a, 0.9);
                    assert!(y.is_finite() && y.abs() <= 1.001, "{} at {x}: {y}", SHAPES[k]);
                }
            }
        }
        assert!((fold(0.3) - 0.3).abs() < 1e-6 && (fold(1.4) - 0.6).abs() < 1e-5);
    }
}
