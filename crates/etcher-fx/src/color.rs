//! Drive and dirt: Saturator, Overdrive, Dynamic Tube, Redux, Erosion, Vinyl.

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

#[inline]
fn sat_curve(kind: usize, x: f32, depth: f32) -> f32 {
    match kind {
        0 => x.tanh(),
        1 => (x.clamp(-1.5, 1.5) * FRAC_PI_2 / 1.5).sin(),
        2 => {
            let v = x.clamp(-1.5, 1.5);
            v - v * v * v * 4.0 / 27.0
        }
        3 => x / (1.0 + x.abs().powi(4)).powf(0.25),
        4 => (x * FRAC_PI_2).sin(),
        5 => x.clamp(-1.0, 1.0),
        _ => lerp(x.tanh(), (x * PI * (1.0 + depth * 3.0)).sin(), depth),
    }
}

#[derive(Clone, Copy, Default)]
struct SatCh {
    over: Over,
    pre: BellS,
    post: BellS,
    dc: Dc,
}

pub struct Saturator {
    rate: f32,
    ch: usize,
    drive: Glide,
    curve: usize,
    depth: f32,
    color: Option<(Bell, Bell)>,
    clip: usize,
    dc: bool,
    hq: bool,
    out: Glide,
    mix: Glide,
    st: Vec<SatCh>,
}

impl Saturator {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        Saturator { rate, ch, drive: g, curve: 0, depth: 0.0, color: None, clip: 0, dc: false, hq: false, out: g, mix: g, st: vec![SatCh::default(); ch] }
    }
}

impl Effect for Saturator {
    fn set(&mut self, p: &[f32]) {
        let [drive, curve, depth, color, c_amt, c_freq, c_width, clip, dc, hq, out, mix] = arr::<12>(p);
        self.drive.to(amp(drive));
        self.curve = curve as usize;
        self.depth = depth / 100.0;
        self.color = (color > 0.5).then(|| {
            let q = lerp(4.0, 0.3, c_width / 100.0);
            (Bell::new(c_freq, q, c_amt, self.rate), Bell::new(c_freq, q, -c_amt, self.rate))
        });
        self.clip = clip as usize;
        self.dc = dc > 0.5;
        self.hq = hq > 0.5;
        self.out.to(amp(out));
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let (curve, depth, clip) = (self.curve, self.depth, self.clip);
        for frame in buf.chunks_exact_mut(self.ch) {
            let (drive, out, mix) = (self.drive.next(), self.out.next(), self.mix.next());
            for (x, s) in frame.iter_mut().zip(&mut self.st) {
                let mut v = *x;
                if self.dc {
                    v = s.dc.tick(v, self.rate);
                }
                if let Some((pre, _)) = &self.color {
                    v = s.pre.tick(pre, v);
                }
                v = s.over.run(self.hq, v, |u| {
                    let w = sat_curve(curve, u * drive, depth) * out;
                    let w = match clip {
                        1 => w.tanh(),
                        2 => w.clamp(-1.0, 1.0),
                        _ => w,
                    };
                    lerp(u, w, mix)
                });
                if let Some((_, post)) = &self.color {
                    v = s.post.tick(post, v);
                }
                *x = v;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct OdCh {
    band: Svf,
    tone: Svf,
    dc: Dc,
    /// Last input to the curve, and the area under the curve up to it.
    last: (f64, f64),
}

const OD_LEAN: f32 = 0.12;

#[inline]
fn od_curve(u: f64) -> f64 {
    if u > 0.0 { u.tanh() } else { 0.8 * (u * 1.25).tanh() }
}

/// Area under `od_curve` from 0 to `u`.
#[inline]
fn od_area(u: f64) -> f64 {
    let ln_cosh = |x: f64| x.abs() + (-2.0 * x.abs()).exp().ln_1p() - std::f64::consts::LN_2;
    if u > 0.0 { ln_cosh(u) } else { 0.64 * ln_cosh(u * 1.25) }
}

pub struct Overdrive {
    rate: f32,
    ch: usize,
    band: SvfC,
    tone: SvfC,
    drive: Glide,
    dyn_: f32,
    mix: Glide,
    env: Env,
    k: [f32; 2],
    st: Vec<OdCh>,
    over: Vec<Over>,
}

impl Overdrive {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        Overdrive {
            rate,
            ch,
            band: SvfC::default(),
            tone: SvfC::default(),
            drive: g,
            dyn_: 0.5,
            mix: g,
            env: Env(0.0),
            k: [coef(3.0, rate), coef(120.0, rate)],
            st: vec![OdCh::default(); ch],
            over: vec![Over::default(); ch],
        }
    }
}

impl Effect for Overdrive {
    fn set(&mut self, p: &[f32]) {
        let [freq, width, drive, tone, dynamics, mix] = arr::<6>(p);
        let half = 2f32.powf(width * 0.5);
        self.band = SvfC::new(freq, half - 1.0 / half, self.rate);
        self.drive.to(amp(drive * 0.45));
        self.tone = SvfC::new(800.0 * 20f32.powf(tone / 100.0), 1.414, self.rate);
        self.dyn_ = dynamics / 100.0;
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let [up, down] = self.k;
        let rest = OD_LEAN.tanh();
        for frame in buf.chunks_exact_mut(self.ch) {
            let e = self.env.tick(peak(frame), up, down).max(0.01);
            // Low dynamics evens out the level going in; high leaves it alone.
            let g = self.drive.next() * (0.3 / e).powf(1.0 - self.dyn_);
            let post = g.powf(-0.5).min(1.0);
            let mix = self.mix.next();
            for ((x, s), o) in frame.iter_mut().zip(&mut self.st).zip(&mut self.over) {
                let (band, tone, rate) = (&self.band, &self.tone, self.rate);
                let v = band.k * s.band.tick(band, *x).1;
                // The wet path is oversampled alone; the dry path stays exact.
                // The curve is averaged between samples, which keeps hard drive
                // from folding back (Parker et al., DAFx 2016).
                let last = &mut s.last;
                let w = o.run(true, v, |u| {
                    let u = (u * g + OD_LEAN) as f64;
                    let area = od_area(u);
                    let step = u - last.0;
                    let y = if step.abs() > 1e-5 { (area - last.1) / step } else { od_curve(0.5 * (u + last.0)) };
                    *last = (u, area);
                    y as f32 - rest
                });
                let w = s.tone.tick(tone, s.dc.tick(w, rate)).0;
                *x = lerp(*x, w * post, mix);
            }
        }
    }
}

pub struct Tube {
    rate: f32,
    ch: usize,
    kind: usize,
    drive: Glide,
    bias: Glide,
    envelope: f32,
    up: f32,
    down: f32,
    tone: Bell,
    hq: bool,
    out: Glide,
    mix: Glide,
    env: Env,
    st: Vec<(Over, BellS, Dc)>,
}

impl Tube {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        Tube {
            rate,
            ch,
            kind: 0,
            drive: g,
            bias: g,
            envelope: 0.0,
            up: 0.0,
            down: 0.0,
            tone: Bell::default(),
            hq: false,
            out: g,
            mix: g,
            env: Env(0.0),
            st: vec![Default::default(); ch],
        }
    }
}

#[inline]
fn tube_curve(kind: usize, x: f32, bias: f32) -> f32 {
    match kind {
        // Clean until the bias pushes it over.
        0 => (x * 0.6 + bias * 0.6).tanh() / 0.6 - (bias * 0.6).tanh() / 0.6,
        1 => (x + bias).tanh() - bias.tanh(),
        _ => {
            let f = |v: f32| if v > 0.0 { v / (1.0 + v) } else { 1.4 * v / (1.0 - 1.4 * v) * 0.8 };
            f(x * 1.8 + bias) - f(bias)
        }
    }
}

impl Effect for Tube {
    fn set(&mut self, p: &[f32]) {
        let [kind, drive, bias, envelope, attack, release, tone, hq, out, mix] = arr::<10>(p);
        self.kind = kind as usize;
        self.drive.to(amp(drive));
        self.bias.to(bias / 100.0 * 1.5);
        self.envelope = envelope / 100.0;
        self.up = coef(attack, self.rate);
        self.down = coef(release, self.rate);
        self.tone = Bell::new(4000.0, 0.4, tone / 100.0 * 12.0, self.rate);
        self.hq = hq > 0.5;
        self.out.to(amp(out));
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let kind = self.kind;
        for frame in buf.chunks_exact_mut(self.ch) {
            let (drive, out, mix) = (self.drive.next(), self.out.next(), self.mix.next());
            let e = self.env.tick(peak(frame) * drive, self.up, self.down).min(2.0);
            let bias = (self.bias.next() + self.envelope * e).clamp(-3.0, 3.0);
            for (x, (o, tone, dc)) in frame.iter_mut().zip(&mut self.st) {
                let y = o.run(self.hq, *x, |u| lerp(u, tube_curve(kind, u * drive, bias) * out, mix));
                let y = tone.tick(&self.tone, y);
                *x = dc.tick(y, self.rate);
            }
        }
    }
}

pub struct Redux {
    rate: f32,
    ch: usize,
    step: f32,
    jitter: f32,
    levels: f32,
    shape: f32,
    shift: f32,
    pre: Option<SvfC>,
    post: Option<SvfC>,
    mix: Glide,
    ph: f32,
    next: f32,
    noise: Noise,
    st: Vec<([Svf; 2], [Svf; 2], f32)>,
}

impl Redux {
    pub fn new(rate: f32, ch: usize) -> Self {
        Redux {
            rate,
            ch,
            step: 1.0,
            jitter: 0.0,
            levels: 32768.0,
            shape: 0.0,
            shift: 0.0,
            pre: None,
            post: None,
            mix: Glide::new(rate),
            ph: 1.0,
            next: 1.0,
            noise: Noise::new(77),
            st: vec![Default::default(); ch],
        }
    }
}

impl Effect for Redux {
    fn set(&mut self, p: &[f32]) {
        let [hz, jitter, pre, post, oct, bits, shape, shift, mix] = arr::<9>(p);
        let hz = hz.min(self.rate);
        self.step = hz / self.rate;
        self.jitter = jitter / 100.0;
        self.pre = (pre > 0.5).then(|| SvfC::new(hz * 0.45, 1.414, self.rate));
        self.post = (post > 0.5).then(|| SvfC::new((hz * 0.5 * 2f32.powf(oct)).min(self.rate * 0.45), 1.414, self.rate));
        self.levels = 2f32.powf(bits - 1.0);
        self.shape = shape / 100.0;
        self.shift = shift / 100.0;
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        // Shape spends more of the steps on quiet sound.
        let pow = 1.0 / (1.0 + self.shape * 3.0);
        for frame in buf.chunks_exact_mut(self.ch) {
            let mix = self.mix.next();
            self.ph += self.step;
            let take = self.ph >= self.next;
            if take {
                self.ph -= self.next;
                self.next = 1.0 + self.jitter * 0.9 * self.noise.next();
            }
            for (x, (pre, post, held)) in frame.iter_mut().zip(&mut self.st) {
                let mut v = *x;
                if let Some(c) = &self.pre {
                    v = pre[0].tick(c, v).0;
                    v = pre[1].tick(c, v).0;
                }
                if take {
                    let off = self.shift / self.levels;
                    let bent = (v.abs().min(1.0)).powf(pow).copysign(v) + off;
                    let q = (bent * self.levels).round() / self.levels - off;
                    *held = q.abs().powf(1.0 / pow).copysign(q);
                }
                let mut y = *held;
                if let Some(c) = &self.post {
                    y = post[0].tick(c, y).0;
                    y = post[1].tick(c, y).0;
                }
                *x = lerp(*x, y, mix);
            }
        }
    }
}

/// Middle of the short wobbling delay, in samples at 48 kHz.
const ERODE_MID: f32 = 24.0;

pub struct Erosion {
    rate: f32,
    ch: usize,
    hz: f32,
    amount: Glide,
    blend: f32,
    stereo: f32,
    band: SvfC,
    ph: f32,
    noise: [Noise; 2],
    filt: [Svf; 2],
    lines: Vec<Line>,
}

impl Erosion {
    pub fn new(rate: f32, ch: usize) -> Self {
        Erosion {
            rate,
            ch,
            hz: 1000.0,
            amount: Glide::new(rate),
            blend: 0.0,
            stereo: 0.0,
            band: SvfC::default(),
            ph: 0.0,
            noise: [Noise::new(11), Noise::new(0x9e37)],
            filt: Default::default(),
            lines: (0..ch).map(|_| Line::new((rate * 0.004) as usize)).collect(),
        }
    }
}

impl Effect for Erosion {
    fn set(&mut self, p: &[f32]) {
        let [hz, amount, blend, width, stereo] = arr::<5>(p);
        self.hz = hz;
        self.amount.to((amount / 100.0).powi(2));
        self.blend = blend / 100.0;
        self.band = SvfC::new(hz, lerp(0.05, 2.0, width / 100.0), self.rate);
        self.stereo = stereo / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let scale = self.rate / 48_000.0;
        // Narrow noise is quieter, so bring it back up to the sine's strength.
        let lift = (self.rate * 0.5 / (self.hz * self.band.k).max(1.0)).sqrt().min(40.0) * 1.2;
        for frame in buf.chunks_exact_mut(self.ch) {
            self.ph = (self.ph + self.hz / self.rate).fract();
            let depth = self.amount.next() * (ERODE_MID - 3.0);
            let mut n = [0.0f32; 2];
            for (i, n) in n.iter_mut().enumerate() {
                *n = self.band.k * self.filt[i].tick(&self.band, self.noise[i].next()).1 * lift;
            }
            for (c, (x, l)) in frame.iter_mut().zip(&mut self.lines).enumerate() {
                let side = (c & 1) as f32;
                let sine = (TAU * (self.ph + 0.25 * side * self.stereo)).sin();
                let noise = if c & 1 == 1 { lerp(n[0], n[1], self.stereo) } else { n[0] };
                let m = lerp(sine, noise, self.blend).clamp(-1.0, 1.0);
                l.push(*x);
                *x = l.read((ERODE_MID + m * depth) * scale);
            }
        }
    }
}

pub struct Vinyl {
    rate: f32,
    ch: usize,
    trace: (f32, SvfC),
    pinch: (f32, SvfC),
    hard: bool,
    wide: bool,
    per_sec: f32,
    pop_gain: f32,
    noise: Noise,
    pop: [f32; 2],
    pop_f: [Svf; 2],
    pop_c: SvfC,
    st: Vec<([Svf; 2], [Dc; 2])>,
}

impl Vinyl {
    pub fn new(rate: f32, ch: usize) -> Self {
        Vinyl {
            rate,
            ch,
            trace: (0.0, SvfC::default()),
            pinch: (0.0, SvfC::default()),
            hard: false,
            wide: true,
            per_sec: 0.0,
            pop_gain: 0.0,
            noise: Noise::new(4242),
            pop: [0.0; 2],
            pop_f: Default::default(),
            pop_c: SvfC::new(3200.0, 0.9, rate),
            st: vec![Default::default(); ch],
        }
    }
}

/// Pops per second with the density knob at 100%.
pub const POPS_MAX: f32 = 40.0;

impl Effect for Vinyl {
    fn set(&mut self, p: &[f32]) {
        let [t_drive, t_freq, t_q, p_drive, p_freq, p_q, hard, wide, density, volume] = arr::<10>(p);
        self.trace = (t_drive / 100.0, SvfC::new(t_freq, 1.0 / t_q.max(0.1), self.rate));
        self.pinch = (p_drive / 100.0, SvfC::new(p_freq, 1.0 / p_q.max(0.1), self.rate));
        self.hard = hard > 0.5;
        self.wide = wide > 0.5;
        self.per_sec = density / 100.0 * POPS_MAX;
        self.pop_gain = if volume <= -59.9 { 0.0 } else { amp(volume) };
    }

    fn process(&mut self, buf: &mut [f32]) {
        let bend = |v: f32, drive: f32, hard: bool| {
            let v = v * (1.0 + drive * 5.0);
            let sq = v * v;
            drive * if hard { sq.min(1.0) } else { sq / (1.0 + sq) }
        };
        for frame in buf.chunks_exact_mut(self.ch) {
            let mut pop = [0.0f32; 2];
            if self.per_sec > 0.0 {
                if (self.noise.next() + 1.0) * 0.5 < self.per_sec / self.rate {
                    let size = self.noise.next();
                    let lean = self.noise.next() * 0.5;
                    self.pop = [size * (1.0 - lean), size * (1.0 + lean)];
                } else {
                    self.pop = [0.0; 2];
                }
                for i in 0..2 {
                    pop[i] = self.pop_f[i].tick(&self.pop_c, self.pop[i]).1 * self.pop_gain * 6.0;
                }
            }
            for (c, (x, (f, dc))) in frame.iter_mut().zip(&mut self.st).enumerate() {
                let dry = *x;
                let t = self.trace.1.k * f[0].tick(&self.trace.1, dry).1;
                let q = self.pinch.1.k * f[1].tick(&self.pinch.1, dry).1;
                let sign = if self.wide && c & 1 == 1 { -1.0 } else { 1.0 };
                *x = dry
                    + dc[0].tick(bend(t, self.trace.0, self.hard), self.rate)
                    + sign * dc[1].tick(bend(q, self.pinch.0, self.hard), self.rate)
                    + pop[c & 1];
            }
        }
    }
}
