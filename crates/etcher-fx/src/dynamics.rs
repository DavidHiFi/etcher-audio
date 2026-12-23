//! Level and band effects: Multiband Dynamics, Glue, Drum Buss, EQ Three, Auto Pan.

use crate::dsp::*;
use crate::Effect;

/// dB to add for a level `l` against a line `t`. `side` is 1 above, -1 below.
#[inline]
fn curve(l: f32, t: f32, ratio: f32, side: f32, knee: f32) -> f32 {
    let over = (l - t) * side;
    let slope = 1.0 / ratio - 1.0;
    let past = if knee > 0.0 && over.abs() < knee * 0.5 {
        let e = over + knee * 0.5;
        e * e / (2.0 * knee)
    } else {
        over.max(0.0)
    };
    past * slope * side
}

#[derive(Clone, Copy, Default)]
struct Band {
    above: f32,
    above_r: f32,
    below: f32,
    below_r: f32,
    input: f32,
    output: f32,
    up: f32,
    down: f32,
    on: bool,
    solo: bool,
}

pub struct Multiband {
    rate: f32,
    ch: usize,
    bands: [Band; 3],
    lo: SplitC,
    hi: SplitC,
    st: Vec<Bands3>,
    sc_st: Vec<Bands3>,
    env: [Env; 3],
    gain: [Glide; 6],
    amount: f32,
    knee: f32,
    rms: bool,
    out: Glide,
    side: Vec<f32>,
    red: f32,
}

/// The most a quiet band can be lifted, so silence never turns into hiss.
const LIFT_MAX: f32 = 36.0;

impl Multiband {
    pub fn new(rate: f32, ch: usize) -> Self {
        Multiband {
            rate,
            ch,
            bands: Default::default(),
            lo: SplitC::default(),
            hi: SplitC::default(),
            st: vec![Bands3::default(); ch],
            sc_st: vec![Bands3::default(); ch],
            env: [Env(0.0); 3],
            gain: [Glide::new(rate); 6],
            amount: 1.0,
            knee: 0.0,
            rms: false,
            out: Glide::new(rate),
            side: Vec::new(),
            red: 0.0,
        }
    }
}

impl Effect for Multiband {
    fn set(&mut self, p: &[f32]) {
        let [amount, time, knee, rms, out, lo, hi] = arr::<7>(p);
        self.amount = amount / 100.0;
        self.knee = if knee > 0.5 { 6.0 } else { 0.0 };
        self.rms = rms > 0.5;
        self.out.to(amp(out));
        self.lo = SplitC::new(lo.min(hi * 0.8), false, self.rate);
        self.hi = SplitC::new(hi, false, self.rate);
        for (i, b) in self.bands.iter_mut().enumerate() {
            let [on, solo, input, above, above_r, below, below_r, attack, release, output] = arr::<10>(p.get(7 + i * 10..).unwrap_or(&[]));
            let t = (time / 100.0).max(0.01);
            *b = Band {
                above,
                above_r: above_r.max(0.05),
                below: below.min(above),
                below_r: below_r.max(0.05),
                input: amp(input),
                output: amp(output),
                up: coef(attack * t, self.rate),
                down: coef(release * t, self.rate),
                on: on > 0.5,
                solo: solo > 0.5,
            };
            self.gain[i].to(b.input);
            self.gain[i + 3].to(b.output);
        }
    }

    fn set_sidechain(&mut self, buf: &[f32]) {
        self.side.clear();
        self.side.extend_from_slice(buf);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let any_solo = self.bands.iter().any(|b| b.solo);
        let side_on = self.side.len() == buf.len();
        self.red = 0.0;
        for (n, frame) in buf.chunks_exact_mut(self.ch).enumerate() {
            let mut split = [[0.0f32; 3]; 8];
            let mut level = [0.0f32; 3];
            for (c, x) in frame.iter().enumerate().take(8) {
                split[c] = self.st[c].tick(&self.lo, &self.hi, *x);
                let heard = if side_on { self.sc_st[c].tick(&self.lo, &self.hi, self.side[n * self.ch + c]) } else { split[c] };
                for (l, h) in level.iter_mut().zip(heard) {
                    *l = l.max(h.abs());
                }
            }
            let mut g = [0.0f32; 3];
            for (i, b) in self.bands.iter().enumerate() {
                let input = self.gain[i].next();
                let output = self.gain[i + 3].next();
                let lin = level[i] * input;
                let e = self.env[i].tick(if self.rms { lin * lin } else { lin }, b.up, b.down);
                let l = if self.rms { to_db(e.max(0.0).sqrt()) + 3.01 } else { to_db(e) };
                let mut d = 0.0;
                if b.on {
                    d = curve(l, b.above, b.above_r, 1.0, self.knee) + curve(l, b.below, b.below_r, -1.0, self.knee);
                    // Below -70 dB the lift fades out, reaching nothing at -90.
                    if d > 0.0 {
                        d *= ((l + 90.0) / 20.0).clamp(0.0, 1.0);
                    }
                    d = (d * self.amount).clamp(-90.0, LIFT_MAX);
                }
                self.red = self.red.max(-d);
                g[i] = if any_solo && !b.solo { 0.0 } else { amp(d) * input * output };
            }
            let out = self.out.next();
            for (x, s) in frame.iter_mut().zip(&split) {
                *x = (s[0] * g[0] + s[1] * g[1] + s[2] * g[2]) * out;
            }
        }
        self.side.clear();
    }

    fn reduction(&self) -> f32 {
        self.red
    }
}

const GLUE_ATTACK: [f32; 7] = [0.01, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0];
const GLUE_RELEASE: [f32; 6] = [100.0, 200.0, 400.0, 600.0, 800.0, 1200.0];
const GLUE_RATIO: [f32; 3] = [2.0, 4.0, 10.0];
/// -0.5 dBFS.
pub const GLUE_CEIL: f32 = 0.944_06;

pub struct Glue {
    rate: f32,
    ch: usize,
    thr: f32,
    ratio: f32,
    range: f32,
    up: f32,
    down: f32,
    slow_up: f32,
    slow_down: f32,
    auto: bool,
    clip: bool,
    fast: Env,
    slow: Env,
    makeup: Glide,
    mix: Glide,
    hp: SvfC,
    hp_on: bool,
    hps: Vec<Svf>,
    over: Vec<Over>,
    side: Vec<f32>,
    red: f32,
}

impl Glue {
    pub fn new(rate: f32, ch: usize) -> Self {
        Glue {
            rate,
            ch,
            thr: 0.0,
            ratio: 2.0,
            range: 60.0,
            up: 0.0,
            down: 0.0,
            slow_up: coef(300.0, rate),
            slow_down: coef(1500.0, rate),
            auto: false,
            clip: false,
            fast: Env(0.0),
            slow: Env(0.0),
            makeup: Glide::new(rate),
            mix: Glide::new(rate),
            hp: SvfC::default(),
            hp_on: false,
            hps: vec![Svf::default(); ch],
            over: vec![Over::default(); ch],
            side: Vec::new(),
            red: 0.0,
        }
    }
}

#[inline]
fn glue_clip(x: f32) -> f32 {
    let knee = 0.6 * GLUE_CEIL;
    let a = x.abs();
    if a <= knee {
        x
    } else {
        let room = GLUE_CEIL - knee;
        (knee + room * ((a - knee) / room).tanh()).copysign(x)
    }
}

impl Effect for Glue {
    fn set(&mut self, p: &[f32]) {
        let [thr, ratio, attack, release, range, makeup, clip, hp, mix] = arr::<9>(p);
        self.thr = thr;
        self.ratio = GLUE_RATIO[(ratio as usize).min(2)];
        self.up = coef(GLUE_ATTACK[(attack as usize).min(6)], self.rate);
        self.auto = release as usize >= 6;
        self.down = coef(if self.auto { 120.0 } else { GLUE_RELEASE[release as usize] }, self.rate);
        self.range = range.abs();
        self.makeup.to(amp(makeup));
        self.clip = clip > 0.5;
        self.hp_on = hp > 20.5;
        self.hp = SvfC::new(hp, std::f32::consts::SQRT_2, self.rate);
        self.mix.to(mix / 100.0);
    }

    fn set_sidechain(&mut self, buf: &[f32]) {
        self.side.clear();
        self.side.extend_from_slice(buf);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let side_on = self.side.len() == buf.len();
        self.red = 0.0;
        for (n, frame) in buf.chunks_exact_mut(self.ch).enumerate() {
            let mut lvl = 0.0f32;
            for c in 0..self.ch {
                let mut h = if side_on { self.side[n * self.ch + c] } else { frame[c] };
                if self.hp_on {
                    h = self.hps[c].tick(&self.hp, h).2;
                }
                lvl = lvl.max(h.abs());
            }
            let want = (-curve(to_db(lvl), self.thr, self.ratio, 1.0, 4.0)).min(self.range);
            let mut red = self.fast.tick(want, self.up, self.down);
            if self.auto {
                red = red.max(self.slow.tick(want, self.slow_up, self.slow_down));
            }
            self.red = self.red.max(red);
            let g = amp(-red) * self.makeup.next();
            let mix = self.mix.next();
            for (x, o) in frame.iter_mut().zip(&mut self.over) {
                let y = lerp(*x, *x * g, mix);
                *x = if self.clip { o.run(false, y, glue_clip).clamp(-GLUE_CEIL, GLUE_CEIL) } else { y };
            }
        }
        self.side.clear();
    }

    fn reduction(&self) -> f32 {
        self.red
    }
}

pub struct DrumBuss {
    rate: f32,
    ch: usize,
    trim: Glide,
    comp: bool,
    comp_env: Env,
    drive: Glide,
    kind: usize,
    crunch: Glide,
    damp: SvfC,
    trans: f32,
    boom: Glide,
    boom_c: SvfC,
    low_c: SvfC,
    mid_c: SvfC,
    mix: Glide,
    out: Glide,
    fast: Env,
    slow: Env,
    st: Vec<DrumCh>,
    k: [f32; 6],
    red: f32,
}

#[derive(Clone, Copy, Default)]
struct DrumCh {
    over: Over,
    mid: Svf,
    damp: Svf,
    low: Svf,
    boom: Svf,
}

impl DrumBuss {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        DrumBuss {
            rate,
            ch,
            trim: g,
            comp: false,
            comp_env: Env(0.0),
            drive: g,
            kind: 0,
            crunch: g,
            damp: SvfC::default(),
            trans: 0.0,
            boom: g,
            boom_c: SvfC::default(),
            low_c: SvfC::new(150.0, 1.4, rate),
            mid_c: SvfC::new(1500.0, 1.0, rate),
            mix: g,
            out: g,
            fast: Env(0.0),
            slow: Env(0.0),
            st: vec![DrumCh::default(); ch],
            k: [coef(5.0, rate), coef(80.0, rate), coef(0.3, rate), coef(40.0, rate), coef(25.0, rate), coef(40.0, rate)],
            red: 0.0,
        }
    }
}

impl Effect for DrumBuss {
    fn set(&mut self, p: &[f32]) {
        let [trim, comp, kind, drive, crunch, damp, trans, boom, freq, decay, mix, out] = arr::<12>(p);
        self.trim.to(amp(trim));
        self.comp = comp > 0.5;
        self.kind = kind as usize;
        self.drive.to(drive / 100.0);
        self.crunch.to(crunch / 100.0);
        self.damp = SvfC::new(damp, 1.414, self.rate);
        self.trans = trans / 100.0;
        self.boom.to(boom / 100.0);
        // Ring time to filter width: T60 = 6.91 Q / (pi f).
        let q = std::f32::consts::PI * freq * (decay * 0.001).max(0.02) / 6.91;
        self.boom_c = SvfC::new(freq, 1.0 / q.max(0.5), self.rate);
        self.mix.to(mix / 100.0);
        self.out.to(amp(out));
    }

    fn process(&mut self, buf: &mut [f32]) {
        let [cu, cd, fu, fd, su, sd] = self.k;
        let kind = self.kind;
        self.red = 0.0;
        for frame in buf.chunks_exact_mut(self.ch) {
            let trim = self.trim.next();
            let (drive, crunch, boom) = (self.drive.next(), self.crunch.next(), self.boom.next());
            let (mix, out) = (self.mix.next(), self.out.next());
            let lvl = peak(frame) * trim;
            let mut g = trim;
            if self.comp {
                let d = curve(to_db(self.comp_env.tick(lvl, cu, cd)), -18.0, 3.0, 1.0, 6.0);
                self.red = self.red.max(-d);
                g *= amp(d + 5.0);
            }
            let (f, s) = (self.fast.tick(lvl, fu, fd), self.slow.tick(lvl, su, sd));
            let hit = (to_db(f + 1e-4) - to_db(s + 1e-4)).clamp(0.0, 15.0);
            g *= amp(hit * self.trans);
            let pre = 1.0 + drive * [6.0, 14.0, 30.0][kind.min(2)];
            let post = pre.powf(-0.6);
            for (x, st) in frame.iter_mut().zip(&mut self.st) {
                let dry = *x;
                let v = dry * g;
                let ring = self.boom_c.k * st.boom.tick(&self.boom_c, st.low.tick(&self.low_c, v).0).1;
                let mut y = st.over.run(false, v, |u| {
                    let u = u * pre;
                    post * match kind {
                        0 => u / (1.0 + u * u).sqrt(),
                        1 => u.tanh(),
                        _ => u.clamp(-1.0, 1.0),
                    }
                });
                if drive < 1e-4 {
                    y = v;
                }
                let grit = st.mid.tick(&self.mid_c, y).2;
                y += crunch * ((grit * 6.0).tanh() * 0.35);
                y = st.damp.tick(&self.damp, y).0 + ring * boom * 3.0;
                *x = lerp(dry, y, mix) * out;
            }
        }
    }

    fn reduction(&self) -> f32 {
        self.red
    }
}

pub struct EqThree {
    rate: f32,
    ch: usize,
    lo: SplitC,
    hi: SplitC,
    g: [Glide; 3],
    st: Vec<Bands3>,
}

impl EqThree {
    pub fn new(rate: f32, ch: usize) -> Self {
        EqThree { rate, ch, lo: SplitC::default(), hi: SplitC::default(), g: [Glide::new(rate); 3], st: vec![Bands3::default(); ch] }
    }
}

impl Effect for EqThree {
    fn set(&mut self, p: &[f32]) {
        let [low, mid, high, low_on, mid_on, high_on, lo, hi, slope] = arr::<9>(p);
        for (g, (db, on)) in self.g.iter_mut().zip([(low, low_on), (mid, mid_on), (high, high_on)]) {
            g.to(if on < 0.5 || db <= -59.9 { 0.0 } else { amp(db) });
        }
        self.lo = SplitC::new(lo.min(hi * 0.8), slope > 0.5, self.rate);
        self.hi = SplitC::new(hi, slope > 0.5, self.rate);
    }

    fn process(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(self.ch) {
            let g = [self.g[0].next(), self.g[1].next(), self.g[2].next()];
            for (x, s) in frame.iter_mut().zip(&mut self.st) {
                let b = s.tick(&self.lo, &self.hi, *x);
                *x = b[0] * g[0] + b[1] * g[1] + b[2] * g[2];
            }
        }
    }
}

pub struct AutoPan {
    rate: f32,
    ch: usize,
    mode: usize,
    wave: usize,
    hz: f32,
    sync: Option<f32>,
    amount: Glide,
    phase: f32,
    shape: f32,
    invert: f32,
    lfo: Lfo,
    split: SplitC,
    st: Vec<Split>,
    ease: [Lp1; 4],
    ease_k: f32,
}

impl AutoPan {
    pub fn new(rate: f32, ch: usize) -> Self {
        AutoPan {
            rate,
            ch,
            mode: 0,
            wave: 0,
            hz: 1.0,
            sync: None,
            amount: Glide::new(rate),
            phase: 0.0,
            shape: 0.0,
            invert: 1.0,
            lfo: Lfo::new(),
            split: SplitC::new(600.0, false, rate),
            st: vec![Split::default(); ch],
            ease: [Lp1::default(); 4],
            ease_k: coef(0.7, rate),
        }
    }
}

impl Effect for AutoPan {
    fn set(&mut self, p: &[f32]) {
        let [mode, amount, wave, hz, sync, steps, phase, shape, invert] = arr::<9>(p);
        self.mode = mode as usize;
        self.amount.to(amount / 100.0);
        self.wave = wave as usize;
        self.hz = hz;
        self.sync = (sync > 0.5).then_some(steps.max(1.0));
        self.phase = phase / 360.0;
        self.shape = shape / 100.0;
        self.invert = if invert > 0.5 { -1.0 } else { 1.0 };
    }

    fn process(&mut self, buf: &mut [f32]) {
        let hz = self.sync.map_or(self.hz, |n| 1000.0 / sixteenths_ms(n));
        // Shape squares the wave off towards an on-off chop.
        let push = 1.0 + 15.0 * self.shape * self.shape;
        let norm = push.tanh();
        for frame in buf.chunks_exact_mut(self.ch) {
            self.lfo.advance(hz, self.rate);
            let amount = self.amount.next();
            let mut turn = [0.0f32; 2];
            for (s, t) in turn.iter_mut().enumerate() {
                let raw = self.lfo.at(self.wave, self.phase * s as f32);
                let w = lerp(raw, (raw * push).tanh() / norm, self.shape.min(1.0)) * self.invert;
                *t = self.ease[s].tick(self.ease_k, w);
            }
            for (c, (x, s)) in frame.iter_mut().zip(&mut self.st).enumerate() {
                let w = turn[c & 1];
                *x = match self.mode {
                    // Equal-power move: both sides at -3 dB in the middle.
                    0 => {
                        let pos = (turn[0] * amount + 1.0) * std::f32::consts::FRAC_PI_4;
                        let g = if c & 1 == 0 { pos.cos() } else { pos.sin() };
                        *x * lerp(1.0, g * std::f32::consts::SQRT_2, amount.min(1.0))
                    }
                    1 => *x * (1.0 - amount * (0.5 - 0.5 * w)),
                    _ => {
                        let (lo, hi) = s.tick(&self.split, *x);
                        lo * (1.0 - amount * (0.5 - 0.5 * w)) + hi * (1.0 - amount * (0.5 + 0.5 * w))
                    }
                };
            }
        }
    }
}
