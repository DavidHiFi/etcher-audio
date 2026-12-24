//! A reverb with two halves: a recorded space and one that is worked out live.
//! Run them one into the other, side by side, or on their own.

use crate::convolve::Convolver;
use crate::dsp::{amp, arr, lp1_k, sixteenths_ms, Bell, BellS, Glide, Lfo, Line, Lp1, Split, SplitC, Svf, SvfC};
use crate::Effect;
use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2, TAU};

pub const ROUTINGS: [&str; 4] = ["One into the other", "Side by side", "Live only", "Recorded only"];
pub const ALGORITHMS: [&str; 5] = ["Dark hall", "Quartz", "Shimmer", "Tides", "Prism"];
pub const VINTAGE: [&str; 5] = ["Off", "Subtle", "Old", "Older", "Extreme"];
pub const EDGES: [&str; 2] = ["Cut", "Shelf"];

/// The longest wait before the reverb, in seconds.
const WAIT: f32 = 2.0;

/// Moves in a straight line and lands exactly.
#[derive(Clone, Copy, Default)]
struct Slew {
    now: f32,
    to: f32,
}

impl Slew {
    fn snap(&mut self) {
        self.now = self.to;
    }
    #[inline]
    fn next(&mut self, step: f32) -> f32 {
        self.now += (self.to - self.now).clamp(-step, step);
        self.now
    }
}

/// Smears a sound without colouring it.
struct Smear {
    buf: Vec<f32>,
    at: usize,
}

impl Smear {
    fn new(len: usize) -> Smear {
        Smear { buf: vec![0.0; len.max(1)], at: 0 }
    }
    #[inline]
    fn tick(&mut self, x: f32, g: f32) -> f32 {
        let old = self.buf[self.at];
        let v = x - g * old;
        self.buf[self.at] = v;
        self.at = (self.at + 1) % self.buf.len();
        old + g * v
    }
}

/// Raises or lowers the pitch with two overlapping reads.
struct Bend {
    line: Line,
    width: f32,
    ph: f32,
}

impl Bend {
    fn new(rate: f32) -> Bend {
        let width = 0.06 * rate;
        Bend { line: Line::new(width as usize + 8), width, ph: 0.0 }
    }
    #[inline]
    fn tick(&mut self, x: f32, ratio: f32) -> f32 {
        self.line.push(x);
        self.ph += (1.0 - ratio) / self.width;
        self.ph -= self.ph.floor();
        let other = (self.ph + 0.5).fract();
        let near = 1.0 - (2.0 * self.ph - 1.0).abs();
        self.line.read(self.ph * self.width) * near + self.line.read(other * self.width) * (1.0 - near)
    }
}

const LINES: usize = 8;
const LENGTHS_MS: [f32; LINES] = [31.3, 37.1, 41.9, 47.3, 53.9, 61.1, 67.7, 75.1];
const SMEARS_MS: [[f32; 4]; 2] = [[4.77, 3.59, 12.73, 9.31], [5.01, 3.77, 12.11, 9.67]];
const EARLY_MS: [[f32; 6]; 2] = [[7.1, 13.7, 19.3, 29.9, 41.3, 53.7], [8.3, 11.9, 22.1, 31.7, 38.9, 57.1]];
const EARLY_GAIN: [f32; 6] = [0.62, -0.5, 0.42, 0.33, -0.25, 0.18];
const BIGGEST: f32 = 3.0;

struct Voicing {
    size: f32,
    top: f32,
    smears: usize,
    sway: f32,
}

const VOICINGS: [Voicing; 5] = [
    Voicing { size: 1.0, top: 0.5, smears: 4, sway: 1.0 },
    Voicing { size: 1.4, top: 1.6, smears: 2, sway: 0.5 },
    Voicing { size: 1.2, top: 1.0, smears: 4, sway: 1.0 },
    Voicing { size: 1.0, top: 1.0, smears: 4, sway: 1.4 },
    Voicing { size: 0.55, top: 1.3, smears: 4, sway: 0.0 },
];

/// The half that is worked out live: eight echoes feeding each other.
struct Tank {
    rate: f32,
    lines: Vec<Line>,
    len: [Slew; LINES],
    /// How much of the highs and of the lows each trip keeps.
    keep: [f32; LINES],
    keep_low: [f32; LINES],
    to_keep: [f32; LINES],
    to_low: [f32; LINES],
    level: f32,
    lows: [Lp1; LINES],
    tops: [Lp1; LINES],
    low_k: f32,
    top_k: f32,
    turn: [[f32; 2]; LINES],
    spin: [[f32; 2]; LINES],
    sway: Slew,
    hold: Slew,
    smears: [Vec<Smear>; 2],
    smear_n: usize,
    smear_g: f32,
    early: [Line; 2],
    early_at: [[f32; 6]; 2],
    bends: Vec<Bend>,
    shimmer: Slew,
    ratio: f32,
    still: u32,
}

impl Tank {
    fn new(rate: f32) -> Tank {
        let len = |ms: f32| (ms * 0.001 * rate) as usize;
        Tank {
            rate,
            lines: LENGTHS_MS.iter().map(|ms| Line::new(len(ms * 1.4 * BIGGEST + 6.0) + 8)).collect(),
            len: Default::default(),
            keep: [0.0; LINES],
            keep_low: [0.0; LINES],
            to_keep: [0.0; LINES],
            to_low: [0.0; LINES],
            level: 0.0,
            lows: Default::default(),
            tops: Default::default(),
            low_k: 0.0,
            top_k: 0.0,
            turn: std::array::from_fn(|i| {
                let a = TAU * i as f32 / LINES as f32;
                [a.cos(), a.sin()]
            }),
            spin: std::array::from_fn(|i| {
                let a = TAU * (0.31 + 0.083 * i as f32) / rate;
                [a.cos(), a.sin()]
            }),
            sway: Slew::default(),
            hold: Slew::default(),
            smears: SMEARS_MS.map(|s| s.iter().map(|ms| Smear::new(len(*ms))).collect()),
            smear_n: 4,
            smear_g: 0.0,
            early: [0, 1].map(|_| Line::new(len(58.0 * 1.4 * BIGGEST) + 8)),
            early_at: [[1.0; 6]; 2],
            bends: (0..4).map(|_| Bend::new(rate)).collect(),
            shimmer: Slew::default(),
            ratio: 1.0,
            still: u32::MAX,
        }
    }

    fn snap(&mut self) {
        self.len.iter_mut().for_each(Slew::snap);
        self.sway.snap();
        self.hold.snap();
        self.shimmer.snap();
        self.keep = self.to_keep;
        self.keep_low = self.to_low;
    }

    /// Forgets what is ringing, without asking for new memory.
    fn clear(&mut self) {
        self.lines.iter_mut().chain(&mut self.early).for_each(Line::clear);
        self.bends.iter_mut().for_each(|b| b.line.clear());
        self.smears.iter_mut().flatten().for_each(|s| s.buf.fill(0.0));
        self.lows = Default::default();
        self.tops = Default::default();
        self.snap();
    }

    /// Gives back the first bounces and the tail, each left and right.
    #[inline]
    fn tick(&mut self, x: [f32; 2], gate: f32) -> ([f32; 2], [f32; 2]) {
        // Once it has rung out it rests until something comes in.
        if x[0].abs().max(x[1].abs()) * gate < 1e-9 {
            if self.still > self.rate as u32 {
                return ([0.0; 2], [0.0; 2]);
            }
        } else {
            self.still = 0;
        }
        let mut near = [0.0; 2];
        let mut into = [0.0; 2];
        for c in 0..2 {
            self.early[c].push(x[c] * gate);
            for (at, g) in self.early_at[c].iter().zip(EARLY_GAIN) {
                near[c] += self.early[c].read(*at) * g;
            }
            let mut v = x[c] * gate * self.level;
            for s in &mut self.smears[c][..self.smear_n] {
                v = s.tick(v, self.smear_g);
            }
            into[c] = v;
        }

        let hold = self.hold.next(20.0 / self.rate);
        let sway = self.sway.next(0.002) * (1.0 - hold);
        let shimmer = self.shimmer.next(20.0 / self.rate) * (1.0 - hold);
        let mut v = [0.0f32; LINES];
        for i in 0..LINES {
            let ([c, s], [dc, ds]) = (self.turn[i], self.spin[i]);
            self.turn[i] = [c * dc - s * ds, c * ds + s * dc];
            v[i] = self.lines[i].read(self.len[i].next(0.4) - 1.0 + sway * (1.0 + s));
        }
        let far = [v[0] - v[2] + v[4] - v[6], v[1] - v[3] + v[5] - v[7]];
        let loud = v.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        self.still = if loud > 1e-7 { 0 } else { self.still.saturating_add(1) };

        for i in 0..LINES {
            self.keep[i] += (self.to_keep[i] - self.keep[i]) * 0.002;
            self.keep_low[i] += (self.to_low[i] - self.keep_low[i]) * 0.002;
            let low = self.lows[i].tick(self.low_k, v[i]);
            let mut y = self.tops[i].tick(self.top_k, low * self.keep_low[i] + (v[i] - low) * self.keep[i]);
            if i < 4 && shimmer > 0.0 {
                y += (self.bends[i].tick(y, self.ratio) - y) * shimmer;
            }
            v[i] = y + (v[i] - y) * hold;
        }
        // Mixes every line into every other and keeps the energy the same.
        for gap in [1, 2, 4] {
            for i in 0..LINES {
                if i & gap == 0 {
                    let (a, b) = (v[i], v[i + gap]);
                    v[i] = (a + b) * FRAC_1_SQRT_2;
                    v[i + gap] = (a - b) * FRAC_1_SQRT_2;
                }
            }
        }
        for (i, line) in self.lines.iter_mut().enumerate() {
            let mut y = v[i] + into[i & 1] * if i & 2 == 0 { 1.0 } else { -1.0 };
            // Only ever reached when a held sound keeps being added to.
            if y.abs() > 4.0 {
                y = y.signum() * (4.0 + (y.abs() - 4.0).tanh());
            } else if y.abs() < 1e-15 {
                y = 0.0;
            }
            line.push(y);
        }
        (near, far)
    }
}

/// The two outer bands and two bells.
#[derive(Clone, Copy)]
struct Tone {
    low_cut: bool,
    low: SvfC,
    low_k: f32,
    low_g: f32,
    bells: [Bell; 2],
    high_cut: bool,
    high: SvfC,
    high_k: f32,
    high_g: f32,
}

#[derive(Clone, Copy, Default)]
struct ToneS {
    cuts: [Svf; 2],
    shelves: [Lp1; 2],
    bells: [BellS; 2],
}

impl ToneS {
    #[inline]
    fn tick(&mut self, t: &Tone, mut x: f32) -> f32 {
        if t.low_cut {
            x = self.cuts[0].tick(&t.low, x).2;
        } else {
            x += self.shelves[0].tick(t.low_k, x) * (t.low_g - 1.0);
        }
        for (s, b) in self.bells.iter_mut().zip(&t.bells) {
            x = s.tick(b, x);
        }
        if t.high_cut {
            self.cuts[1].tick(&t.high, x).0
        } else {
            x + (x - self.shelves[1].tick(t.high_k, x)) * (t.high_g - 1.0)
        }
    }
}

/// The wait before the reverb. A new length fades in rather than sliding.
struct Wait {
    lines: [Line; 2],
    from: f32,
    to: f32,
    fade: f32,
}

impl Wait {
    #[inline]
    fn tick(&mut self, x: [f32; 2], feedback: f32, step: f32) -> [f32; 2] {
        self.fade = (self.fade + step).min(1.0);
        [0, 1].map(|c| {
            let line = &mut self.lines[c];
            let read = |d: f32| if d < 1.0 { x[c] } else { line.read(d - 1.0) };
            let mut y = read(self.to);
            if self.fade < 1.0 {
                let old = read(self.from);
                y = old + (y - old) * self.fade;
            }
            let back = if self.to < 1.0 { 0.0 } else { y * feedback };
            line.push(x[c] + back);
            y
        })
    }
    fn aim(&mut self, d: f32, now: bool) {
        if now {
            (self.from, self.to, self.fade) = (d, d, 1.0);
        } else if d != self.to && self.fade >= 1.0 {
            (self.from, self.to, self.fade) = (self.to, d, 0.0);
        }
    }
}

pub struct Hybrid {
    rate: f32,
    ch: usize,
    /// False until the first block, so early settings land at once.
    begun: bool,
    file: String,
    file_waiting: bool,
    room: Convolver,
    room_wanted: bool,
    room_on: bool,
    tank: Tank,
    tank_on: bool,
    wait: Wait,
    wait_ms: f32,
    wait_sync: bool,
    wait_steps: f32,
    feedback: Glide,
    send: Glide,
    series: Glide,
    room_gain: Glide,
    tank_gain: Glide,
    near: Glide,
    far: Glide,
    gate: Glide,
    tide: Glide,
    tide_hz: f32,
    tide_wave: usize,
    tide_phase: f32,
    tide_lfo: Lfo,
    tide_c: [SvfC; 2],
    tide_s: [Svf; 2],
    tide_n: u32,
    tone_on: bool,
    tone_first: bool,
    tone: Tone,
    tone_s: [ToneS; 2],
    /// Hold rate against the session's, and steps per unit.
    crush: Option<[f32; 2]>,
    crush_ph: f32,
    crush_now: [f32; 2],
    mono: bool,
    mono_c: SplitC,
    mono_s: [Split; 2],
    width: Glide,
    mix: Glide,
}

impl Hybrid {
    pub fn new(rate: f32, ch: usize) -> Hybrid {
        let g = Glide::new(rate);
        let flat = SvfC::new(1000.0, SQRT_2, rate);
        let bell = Bell::new(1000.0, 1.0, 0.0, rate);
        Hybrid {
            rate,
            ch,
            begun: false,
            file: String::with_capacity(1024),
            file_waiting: false,
            room: Convolver::new(rate),
            room_wanted: false,
            room_on: false,
            tank: Tank::new(rate),
            tank_on: false,
            wait: Wait { lines: [0, 1].map(|_| Line::new((WAIT * rate) as usize + 8)), from: 0.0, to: 0.0, fade: 1.0 },
            wait_ms: 0.0,
            wait_sync: false,
            wait_steps: 1.0,
            feedback: g,
            send: g,
            series: g,
            room_gain: g,
            tank_gain: g,
            near: g,
            far: g,
            gate: g,
            tide: g,
            tide_hz: 0.0,
            tide_wave: 0,
            tide_phase: 0.0,
            tide_lfo: Lfo::new(),
            tide_c: [flat; 2],
            tide_s: Default::default(),
            tide_n: 0,
            tone_on: false,
            tone_first: false,
            tone: Tone { low_cut: false, low: flat, low_k: 0.0, low_g: 1.0, bells: [bell; 2], high_cut: false, high: flat, high_k: 0.0, high_g: 1.0 },
            tone_s: Default::default(),
            crush: None,
            crush_ph: 0.0,
            crush_now: [0.0; 2],
            mono: false,
            mono_c: SplitC::new(120.0, true, rate),
            mono_s: Default::default(),
            width: g,
            mix: g,
        }
    }

    fn aim_wait(&mut self) {
        let ms = if self.wait_sync { sixteenths_ms(self.wait_steps) } else { self.wait_ms };
        let d = (ms * 0.001).clamp(0.0, WAIT) * self.rate;
        self.wait.aim(d.round(), !self.begun);
    }

    fn send_file(&mut self) {
        if self.file_waiting {
            self.file_waiting = !self.room.order().file(&self.file);
        }
    }

    #[inline]
    fn tides(&mut self, x: [f32; 2], amount: f32) -> [f32; 2] {
        self.tide_lfo.advance(self.tide_hz, self.rate);
        if self.tide_n == 0 {
            for c in 0..2 {
                let at = self.tide_lfo.at(self.tide_wave, c as f32 * self.tide_phase);
                let hz = 900.0 * (2.8 * at).exp2();
                self.tide_c[c] = SvfC::new(hz.min(0.45 * self.rate), 0.8, self.rate);
            }
        }
        self.tide_n = (self.tide_n + 1) % 16;
        [0, 1].map(|c| x[c] + (self.tide_s[c].tick(&self.tide_c[c], x[c]).0 - x[c]) * amount)
    }
}

impl Effect for Hybrid {
    fn set(&mut self, p: &[f32]) {
        let [routing, send, wait, sync, steps, feedback, room, attack, room_decay, room_size, rest @ ..] = arr::<46>(p);
        let [alg, decay, size, damp, smear, sway, bass, bass_hz, distance, rest @ ..] = rest;
        let [shimmer, shimmer_st, tide, tide_hz, tide_wave, tide_phase, freeze, freeze_in, blend, rest @ ..] = rest;
        let [tone, tone_first, low_kind, low_hz, low_db, b1_hz, b1_db, b1_q, b2_hz, b2_db, b2_q, rest @ ..] = rest;
        let [high_kind, high_hz, high_db, vintage, mono, width, mix] = rest;
        let rate = self.rate;
        let hz = |f: f32| f.clamp(20.0, 0.45 * rate);

        let routing = routing as usize;
        let blend = (blend * 0.01).clamp(0.0, 1.0);
        self.series.to(if routing == 0 { 1.0 } else { 0.0 });
        let (r, t) = match routing {
            2 => (0.0, 1.0),
            3 => (1.0, 0.0),
            _ => ((1.0 - blend).sqrt(), blend.sqrt()),
        };
        self.room_gain.to(r);
        self.tank_gain.to(t);
        self.send.to(amp(send));
        self.wait_ms = wait;
        self.wait_sync = sync >= 0.5;
        self.wait_steps = steps.max(1.0);
        self.feedback.to((feedback * 0.01).clamp(0.0, 0.95));
        self.aim_wait();

        self.room_wanted = routing != 2;
        if self.room_wanted {
            self.room.order().want([room, attack, room_decay, room_size]);
        }

        let alg = (alg as usize).min(VOICINGS.len() - 1);
        let voice = &VOICINGS[alg];
        let size = (size * 0.01).clamp(0.1, BIGGEST) * voice.size;
        let decay = decay.max(0.05);
        let low_decay = decay * bass.clamp(0.1, 4.0);
        let mut mean = 0.0;
        for (i, ms) in LENGTHS_MS.iter().enumerate() {
            let len = (ms * 0.001 * rate * size).round().max(4.0);
            let keep = |s: f32| 10f32.powf(-3.0 * len / (s * rate));
            self.tank.len[i].to = len;
            self.tank.to_keep[i] = keep(decay);
            self.tank.to_low[i] = keep(low_decay);
            mean += keep(decay) / LINES as f32;
        }
        self.tank.level = 0.5 * (1.0 - mean * mean).max(0.0).sqrt();
        self.tank.low_k = lp1_k(hz(bass_hz), rate);
        // None at all has to mean none, or the highs still die early.
        let damp = damp.clamp(0.0, 100.0);
        let top = lp1_k(hz(18_000.0 * voice.top * (-0.055 * damp).exp2()), rate);
        self.tank.top_k = top * (damp * 0.1).min(1.0);
        self.tank.smear_n = voice.smears;
        self.tank.smear_g = smear.clamp(0.0, 100.0) * 0.0072;
        self.tank.sway.to = sway.clamp(0.0, 100.0) * 0.01 * voice.sway * 0.0012 * rate;
        self.tank.shimmer.to = if alg == 2 { (shimmer * 0.01).clamp(0.0, 1.0) } else { 0.0 };
        self.tank.ratio = (shimmer_st / 12.0).exp2();
        for (at, ms) in self.tank.early_at.iter_mut().zip(EARLY_MS) {
            *at = ms.map(|ms| (ms * 0.001 * rate * size).round());
        }
        let hold = freeze >= 0.5;
        self.tank.hold.to = if hold { 1.0 } else { 0.0 };
        self.gate.to(if hold && freeze_in < 0.5 { 0.0 } else { 1.0 });
        if !self.begun {
            self.tank.snap();
        }
        let distance = (distance * 0.01).clamp(0.0, 1.0);
        self.near.to((1.0 - distance).sqrt());
        self.far.to(distance.sqrt());

        self.tide.to(if alg == 3 { (tide * 0.01).clamp(0.0, 1.0) } else { 0.0 });
        self.tide_hz = tide_hz.clamp(0.0, 50.0);
        self.tide_wave = tide_wave as usize;
        self.tide_phase = (tide_phase / 360.0).clamp(0.0, 1.0);

        self.tone_on = tone >= 0.5;
        self.tone_first = tone_first >= 0.5;
        self.tone = Tone {
            low_cut: low_kind < 0.5,
            low: SvfC::new(hz(low_hz), SQRT_2, rate),
            low_k: lp1_k(hz(low_hz), rate),
            low_g: amp(low_db),
            bells: [Bell::new(hz(b1_hz), b1_q.max(0.1), b1_db, rate), Bell::new(hz(b2_hz), b2_q.max(0.1), b2_db, rate)],
            high_cut: high_kind < 0.5,
            high: SvfC::new(hz(high_hz), SQRT_2, rate),
            high_k: lp1_k(hz(high_hz), rate),
            high_g: amp(high_db),
        };
        self.crush = match vintage as usize {
            1 => Some([32_000.0, 32_768.0]),
            2 => Some([22_050.0, 4096.0]),
            3 => Some([12_000.0, 1024.0]),
            4 => Some([6000.0, 128.0]),
            _ => None,
        }
        .map(|[hz, steps]| [(hz / rate).min(1.0), steps]);
        self.mono = mono >= 0.5;
        self.width.to((width * 0.01).clamp(0.0, 2.0));
        self.mix.to((mix * 0.01).clamp(0.0, 1.0));
    }

    fn load(&mut self, file: &str) {
        if self.file != file {
            self.file.clear();
            self.file.push_str(file);
            self.file_waiting = true;
            self.send_file();
        }
    }

    fn warming(&self) -> bool {
        self.room_wanted && self.room.warming()
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.begun = true;
        self.send_file();
        self.room.poll();
        self.aim_wait();
        let fade = 1.0 / (0.02 * self.rate);
        for frame in buf.chunks_exact_mut(self.ch) {
            let dry = [frame[0], if self.ch > 1 { frame[1] } else { frame[0] }];
            let send = self.send.next();
            let feedback = self.feedback.next();
            let x = self.wait.tick(dry.map(|v| v * send), feedback, fade);

            let (series, rg, tg) = (self.series.next(), self.room_gain.next(), self.tank_gain.next());
            let room_on = rg > 1e-4 || (series > 1e-4 && tg > 1e-4);
            if room_on && !self.room_on {
                self.room.stop();
            }
            self.room_on = room_on;
            let room = if room_on { self.room.tick(x) } else { [0.0; 2] };

            let tank_on = tg > 1e-4;
            if tank_on && !self.tank_on && self.tank.still <= self.rate as u32 {
                self.tank.clear();
            }
            self.tank_on = tank_on;
            let (gate, near, far) = (self.gate.next(), self.near.next(), self.far.next());
            let mut live = [0.0; 2];
            if tank_on {
                let mut into = [0, 1].map(|c| x[c] + (room[c] - x[c]) * series);
                if self.tone_on && self.tone_first {
                    into = [0, 1].map(|c| self.tone_s[c].tick(&self.tone, into[c]));
                }
                let (a, b) = self.tank.tick(into, gate);
                live = [0, 1].map(|c| a[c] * near + b[c] * far);
            }
            let tide = self.tide.next();
            if tide > 1e-4 {
                live = self.tides(live, tide);
            }

            let mut wet = [0, 1].map(|c| room[c] * rg + live[c] * tg);
            if let Some([hz, steps]) = self.crush {
                self.crush_ph += hz;
                if self.crush_ph >= 1.0 {
                    self.crush_ph -= 1.0;
                    self.crush_now = wet.map(|v| (v * steps).round() / steps);
                }
                wet = self.crush_now;
            }
            if self.tone_on && !self.tone_first {
                wet = [0, 1].map(|c| self.tone_s[c].tick(&self.tone, wet[c]));
            }
            let width = self.width.next();
            let (mid, side) = (0.5 * (wet[0] + wet[1]), 0.5 * (wet[0] - wet[1]) * width);
            wet = [mid + side, mid - side];
            if self.mono {
                let [l, r] = [0, 1].map(|c| self.mono_s[c].tick(&self.mono_c, wet[c]));
                let low = 0.5 * (l.0 + r.0);
                wet = [low + l.1, low + r.1];
            }

            let mix = self.mix.next();
            if self.ch == 1 {
                wet[0] = 0.5 * (wet[0] + wet[1]);
            }
            for (v, w) in frame.iter_mut().zip(wet) {
                *v += (w - *v) * mix;
            }
        }
    }
}
