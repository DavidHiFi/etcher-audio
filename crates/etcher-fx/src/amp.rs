//! Guitar amps and speaker cabinets, modelled from circuit maths of our own choosing.

use crate::dsp::*;
use crate::Effect;

pub const MODELS: [&str; 7] = ["Clean", "Boost", "Blues", "Rock", "Lead", "Heavy", "Bass"];
pub const SPEAKERS: [&str; 5] = ["1x12", "2x12", "4x12", "4x10", "4x10 Bass"];
pub const MICS: [&str; 3] = ["Close, centre", "Close, to the side", "Far"];

/// Resistors and capacitors around the three tone knobs.
#[derive(Clone, Copy)]
struct Parts {
    r: [f64; 4],
    c: [f64; 3],
}

const AMERICAN: Parts = Parts { r: [250e3, 1e6, 25e3, 56e3], c: [250e-12, 20e-9, 20e-9] };
const BRITISH: Parts = Parts { r: [220e3, 1e6, 22e3, 33e3], c: [470e-12, 22e-9, 22e-9] };
const DEEP: Parts = Parts { r: [250e3, 1e6, 25e3, 100e3], c: [120e-12, 100e-9, 47e-9] };

struct Model {
    /// Valve stages before the tone knobs.
    stages: usize,
    /// Gain in dB with the Gain knob at 0 and at 10.
    gain: [f32; 2],
    /// Low cut before the valves and high cut between them, in Hz.
    tight: f32,
    dull: f32,
    /// How lopsided the valves clip.
    lean: f32,
    /// How hard the last stage is pushed, and how much it gives way.
    power: f32,
    sag: f32,
    parts: Parts,
    /// Evens the loudness of the models out, in dB.
    trim: f32,
}

static AMPS: [Model; 7] = [
    Model { stages: 1, gain: [-14.0, 14.0], tight: 40.0, dull: 14000.0, lean: 0.10, power: 1.0, sag: 0.1, parts: AMERICAN, trim: 5.0 },
    Model { stages: 1, gain: [-4.0, 28.0], tight: 90.0, dull: 11000.0, lean: 0.20, power: 0.8, sag: 0.2, parts: AMERICAN, trim: 1.0 },
    Model { stages: 2, gain: [-10.0, 26.0], tight: 60.0, dull: 9000.0, lean: 0.30, power: 1.2, sag: 0.5, parts: AMERICAN, trim: 0.0 },
    Model { stages: 2, gain: [-4.0, 36.0], tight: 110.0, dull: 9500.0, lean: 0.25, power: 1.3, sag: 0.35, parts: BRITISH, trim: -2.0 },
    Model { stages: 3, gain: [2.0, 44.0], tight: 140.0, dull: 8000.0, lean: 0.20, power: 1.2, sag: 0.3, parts: BRITISH, trim: -3.0 },
    Model { stages: 3, gain: [8.0, 56.0], tight: 180.0, dull: 7000.0, lean: 0.12, power: 1.0, sag: 0.15, parts: BRITISH, trim: -4.0 },
    Model { stages: 1, gain: [-10.0, 24.0], tight: 22.0, dull: 6500.0, lean: 0.25, power: 2.4, sag: 0.3, parts: DEEP, trim: 2.0 },
];

/// The three tone knobs of a valve amp as one filter, solved from the circuit
/// (Yeh and Smith, 2006). Knobs run 0 to 1.
#[derive(Clone, Copy, Default)]
struct Stack {
    b: [f64; 4],
    a: [f64; 3],
}

impl Stack {
    fn new(p: &Parts, bass: f32, mid: f32, treble: f32, rate: f32) -> Stack {
        let [r1, r2, r3, r4] = p.r;
        let [c1, c2, c3] = p.c;
        // A real bass pot is bent so most of its reach is near the top, and it
        // turns all the way off.
        let l = ((bass as f64 * 3.4).exp() - 1.0) / (3.4f64.exp() - 1.0);
        let (m, t) = (mid as f64, treble as f64);
        let ccc = c1 * c2 * c3;
        let b1 = t * c1 * r1 + m * c3 * r3 + l * (c1 * r2 + c2 * r2) + c1 * r3 + c2 * r3;
        let b2 = t * (c1 * c2 * r1 * r4 + c1 * c3 * r1 * r4) - m * m * (c1 * c3 * r3 * r3 + c2 * c3 * r3 * r3)
            + m * (c1 * c3 * r1 * r3 + c1 * c3 * r3 * r3 + c2 * c3 * r3 * r3)
            + l * (c1 * c2 * r1 * r2 + c1 * c2 * r2 * r4 + c1 * c3 * r2 * r4)
            + l * m * (c1 * c3 * r2 * r3 + c2 * c3 * r2 * r3)
            + c1 * c2 * r1 * r3 + c1 * c2 * r3 * r4 + c1 * c3 * r3 * r4;
        let b3 = l * m * ccc * (r1 * r2 * r3 + r2 * r3 * r4) - m * m * ccc * (r1 * r3 * r3 + r3 * r3 * r4)
            + m * ccc * (r1 * r3 * r3 + r3 * r3 * r4)
            + t * ccc * r1 * r3 * r4 - t * m * ccc * r1 * r3 * r4 + t * l * ccc * r1 * r2 * r4;
        let a1 = c1 * r1 + c1 * r3 + c2 * r3 + c2 * r4 + c3 * r4 + m * c3 * r3 + l * (c1 * r2 + c2 * r2);
        let a2 = m * (c1 * c3 * r1 * r3 - c2 * c3 * r3 * r4 + c1 * c3 * r3 * r3 + c2 * c3 * r3 * r3)
            + l * m * (c1 * c3 * r2 * r3 + c2 * c3 * r2 * r3)
            - m * m * (c1 * c3 * r3 * r3 + c2 * c3 * r3 * r3)
            + l * (c1 * c2 * r2 * r4 + c1 * c2 * r1 * r2 + c1 * c3 * r2 * r4 + c2 * c3 * r2 * r4)
            + c1 * c2 * r1 * r4 + c1 * c3 * r1 * r4 + c1 * c2 * r3 * r4 + c1 * c2 * r1 * r3 + c1 * c3 * r3 * r4 + c2 * c3 * r3 * r4;
        let a3 = l * m * ccc * (r1 * r2 * r3 + r2 * r3 * r4) - m * m * ccc * (r1 * r3 * r3 + r3 * r3 * r4)
            + m * ccc * (r3 * r3 * r4 + r1 * r3 * r3 - r1 * r3 * r4)
            + l * ccc * r1 * r2 * r4 + ccc * r1 * r3 * r4;
        let c = 2.0 * rate as f64;
        let (x1, x2, x3) = (b1 * c, b2 * c * c, b3 * c * c * c);
        let (y1, y2, y3) = (a1 * c, a2 * c * c, a3 * c * c * c);
        let n = 1.0 / (1.0 + y1 + y2 + y3);
        Stack {
            b: [(x1 + x2 + x3) * n, (x1 - x2 - 3.0 * x3) * n, (-x1 - x2 + 3.0 * x3) * n, (-x1 + x2 - x3) * n],
            a: [(3.0 + y1 - y2 - 3.0 * y3) * n, (3.0 - y1 - y2 + 3.0 * y3) * n, (1.0 - y1 + y2 - y3) * n],
        }
    }
}

#[derive(Clone, Copy, Default)]
struct StackS([f64; 3]);

impl StackS {
    #[inline]
    fn tick(&mut self, c: &Stack, x: f32) -> f32 {
        let x = x as f64;
        let y = c.b[0] * x + self.0[0];
        self.0[0] = c.b[1] * x - c.a[0] * y + self.0[1];
        self.0[1] = c.b[2] * x - c.a[1] * y + self.0[2];
        self.0[2] = c.b[3] * x - c.a[2] * y;
        y as f32
    }
}

/// One valve: straight for quiet sound, rounder on one side than the other.
#[inline]
fn valve(x: f32, lean: f32) -> f32 {
    if x > 0.0 {
        x / (1.0 + x * (1.0 + lean))
    } else {
        x / (1.0 - x * (1.0 - lean))
    }
}

#[derive(Clone, Copy, Default)]
struct AmpCh {
    cut: Svf,
    over: [Over; 2],
    dull: [Lp1; 3],
    dc: Dc,
    stack: StackS,
    shine: Lp1,
    sag: Env,
}

pub struct Amp {
    rate: f32,
    ch: usize,
    model: usize,
    gain: Glide,
    vol: Glide,
    presence: Glide,
    mix: Glide,
    dual: bool,
    cut: SvfC,
    dull: f32,
    stack: Stack,
    st: Vec<AmpCh>,
}

impl Amp {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        Amp { rate, ch, model: 0, gain: g, vol: g, presence: g, mix: g, dual: false, cut: SvfC::default(), dull: 0.0, stack: Stack::default(), st: vec![AmpCh::default(); ch] }
    }
}

impl Effect for Amp {
    fn set(&mut self, p: &[f32]) {
        let [model, gain, bass, mid, treble, presence, volume, dual, mix] = arr::<9>(p);
        self.model = (model.max(0.0) as usize).min(AMPS.len() - 1);
        let m = &AMPS[self.model];
        self.gain.to(amp(lerp(m.gain[0], m.gain[1], gain / 10.0)));
        self.stack = Stack::new(&m.parts, bass / 10.0, mid / 10.0, treble / 10.0, self.rate);
        self.presence.to(presence / 10.0);
        self.vol.to((volume / 5.0) * (volume / 5.0));
        self.dual = dual > 0.5;
        self.mix.to(mix / 100.0);
        self.cut = SvfC::new(m.tight, 1.414, self.rate);
        // The valves run four times faster than the session.
        self.dull = lp1_k(m.dull, self.rate * 4.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let m = &AMPS[self.model];
        let shine = lp1_k(2800.0, self.rate);
        let (up, down) = (coef(8.0, self.rate), coef(120.0, self.rate));
        let trim = amp(m.trim);
        let (dull, lean, stages) = (self.dull, m.lean, m.stages);
        let sides = if self.dual { self.ch } else { 1 };
        for frame in buf.chunks_exact_mut(self.ch) {
            let (gain, vol, pres, mix) = (self.gain.next(), self.vol.next(), self.presence.next(), self.mix.next());
            let mono = frame.iter().sum::<f32>() / self.ch as f32;
            let mut wet = 0.0;
            for (c, x) in frame.iter_mut().enumerate() {
                if c < sides {
                    let s = &mut self.st[c];
                    let v = s.cut.tick(&self.cut, if self.dual { *x } else { mono }).2;
                    let [d0, d1, d2] = &mut s.dull;
                    let v = s.over[0].run(true, v, |u| {
                        let mut u = d0.tick(dull, valve(u * gain, lean));
                        if stages > 1 {
                            u = d1.tick(dull, valve(-u * 4.0, lean));
                        }
                        if stages > 2 {
                            u = d2.tick(dull, valve(-u * 4.0, lean));
                        }
                        u
                    });
                    let v = s.stack.tick(&self.stack, s.dc.tick(v, self.rate)) * 4.0;
                    // Loud playing pulls the supply down, so the last stage softens.
                    let push = m.power * vol / (1.0 + m.sag * s.sag.tick(v.abs() * vol, up, down));
                    let v = s.over[1].run(true, v, |u| (u * push).tanh());
                    let low = s.shine.tick(shine, v);
                    wet = (low + (v - low) * (0.5 + 1.5 * pres)) * trim;
                }
                *x = lerp(*x, wet, mix);
            }
        }
    }
}

/// What a speaker box does to sound: bells, a low cut and a high cut, plus the
/// small delays between its cones.
struct Speaker {
    low: (f32, f32),
    high: f32,
    bells: [(f32, f32, f32); 3],
    /// Extra distance from the microphone to the other cones, in cm.
    cones: &'static [f32],
}

static BOXES: [Speaker; 5] = [
    Speaker { low: (95.0, 0.7), high: 4800.0, bells: [(130.0, 1.2, 3.0), (420.0, 0.9, -4.0), (2600.0, 1.4, 6.0)], cones: &[] },
    Speaker { low: (85.0, 0.65), high: 5000.0, bells: [(120.0, 1.1, 3.5), (480.0, 0.8, -3.5), (2900.0, 1.3, 5.5)], cones: &[9.0] },
    Speaker { low: (72.0, 0.6), high: 4600.0, bells: [(110.0, 1.0, 5.0), (520.0, 0.7, -4.5), (2400.0, 1.2, 5.0)], cones: &[9.0, 11.0, 17.0] },
    Speaker { low: (80.0, 0.7), high: 5600.0, bells: [(140.0, 1.1, 3.0), (600.0, 0.8, -3.0), (3300.0, 1.4, 5.0)], cones: &[7.0, 8.5, 13.0] },
    Speaker { low: (42.0, 0.6), high: 3800.0, bells: [(80.0, 0.9, 4.0), (380.0, 0.8, -5.0), (1900.0, 1.1, 4.0)], cones: &[7.0, 8.5, 13.0] },
];

struct CabCh {
    low: Svf,
    high: [Svf; 2],
    bells: [BellS; 4],
    air: Lp1,
    line: Line,
}

pub struct Cabinet {
    rate: f32,
    ch: usize,
    speaker: usize,
    mic: usize,
    low: SvfC,
    high: [SvfC; 2],
    bells: [Bell; 4],
    mix: Glide,
    dual: bool,
    level: f32,
    st: Vec<CabCh>,
}

impl Cabinet {
    pub fn new(rate: f32, ch: usize) -> Self {
        let st = (0..ch)
            .map(|_| CabCh { low: Svf::default(), high: [Svf::default(); 2], bells: [BellS::default(); 4], air: Lp1::default(), line: Line::new((rate * 0.03) as usize) })
            .collect();
        Cabinet { rate, ch, speaker: 0, mic: 0, low: SvfC::default(), high: [SvfC::default(); 2], bells: [Bell::default(); 4], mix: Glide::new(rate), dual: false, level: 1.0, st }
    }
}

/// How late sound arrives from `cm` further away.
fn late(cm: f32, rate: f32) -> f32 {
    cm / 34_300.0 * rate
}

impl Effect for Cabinet {
    fn set(&mut self, p: &[f32]) {
        let [speaker, mic, pickup, dual, output, mix] = arr::<6>(p);
        self.speaker = (speaker.max(0.0) as usize).min(BOXES.len() - 1);
        self.mic = (mic.max(0.0) as usize).min(2);
        self.dual = dual > 0.5;
        self.level = amp(output);
        self.mix.to(mix / 100.0);
        let b = &BOXES[self.speaker];
        let condenser = pickup < 0.5;
        // Off to the side loses the top; a dynamic microphone lifts the bite and drops the air.
        let high = b.high * [1.0, 0.62, 0.85][self.mic] * if condenser { 1.25 } else { 1.0 };
        self.low = SvfC::new(b.low.0 * if self.mic == 2 { 1.3 } else { 1.0 }, 1.0 / b.low.1, self.rate);
        self.high = [SvfC::new(high, 1.848, self.rate), SvfC::new(high, 0.765, self.rate)];
        for (o, (f, q, g)) in self.bells.iter_mut().zip(b.bells) {
            *o = Bell::new(f, q, g * [1.0, 0.7, 0.6][self.mic], self.rate);
        }
        self.bells[3] = if condenser { Bell::new(9000.0, 0.8, 3.0, self.rate) } else { Bell::new(4500.0, 1.2, 4.0, self.rate) };
    }

    fn process(&mut self, buf: &mut [f32]) {
        let b = &BOXES[self.speaker];
        let rate = self.rate;
        // A far microphone hears the cones as one, then the floor and a wall.
        let (cones, spill): (&[f32], f32) = match self.mic {
            0 => (b.cones, 0.22),
            1 => (b.cones, 0.38),
            _ => (&[62.0, 145.0, 260.0], 0.45),
        };
        let air = lp1_k(3500.0, rate);
        let norm = self.level / (1.0 + spill * cones.len() as f32).sqrt();
        let sides = if self.dual { self.ch } else { 1 };
        for frame in buf.chunks_exact_mut(self.ch) {
            let mix = self.mix.next();
            let mono = frame.iter().sum::<f32>() / self.ch as f32;
            let mut wet = 0.0;
            for (c, x) in frame.iter_mut().enumerate() {
                if c < sides {
                    let s = &mut self.st[c];
                    let mut v = if self.dual { *x } else { mono };
                    s.line.push(v);
                    let mut others = 0.0;
                    for (i, cm) in cones.iter().enumerate() {
                        others += s.line.read(late(*cm, rate)) * spill * (1.0 - 0.15 * i as f32);
                    }
                    v += s.air.tick(air, others);
                    v = s.low.tick(&self.low, v).2;
                    for (bs, bc) in s.bells.iter_mut().zip(&self.bells) {
                        v = bs.tick(bc, v);
                    }
                    for (hs, hc) in s.high.iter_mut().zip(&self.high) {
                        v = hs.tick(hc, v).0;
                    }
                    wet = v * norm;
                }
                *x = lerp(*x, wet, mix);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn size(s: &Stack, hz: f64, rate: f64) -> f64 {
        let w = TAU * hz / rate;
        let poly = |k: &[f64]| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in k.iter().enumerate() {
                re += v * (w * i as f64).cos();
                im -= v * (w * i as f64).sin();
            }
            re.hypot(im)
        };
        poly(&s.b) / poly(&[1.0, s.a[0], s.a[1], s.a[2]])
    }

    /// The circuit has no valve in it, so it can only ever turn sound down.
    #[test]
    fn tone_knobs_never_add_level_and_do_what_they_say() {
        for p in [&AMERICAN, &BRITISH, &DEEP] {
            let at = |b, m, t, hz| size(&Stack::new(p, b, m, t, 48_000.0), hz, 48_000.0);
            for b in [0.0, 0.5, 1.0] {
                for m in [0.0, 0.5, 1.0] {
                    for t in [0.0, 0.5, 1.0] {
                        for hz in [20.0, 80.0, 400.0, 1500.0, 6000.0, 20_000.0] {
                            let g = at(b, m, t, hz);
                            assert!(g <= 1.001, "bass {b} mid {m} treble {t} at {hz} Hz: {g}");
                        }
                    }
                }
            }
            assert!(at(1.0, 0.5, 0.5, 60.0) > 2.0 * at(0.0, 0.5, 0.5, 60.0), "bass knob");
            assert!(at(0.5, 1.0, 0.5, 500.0) > 1.3 * at(0.5, 0.0, 0.5, 500.0), "middle knob");
            assert!(at(0.5, 0.5, 1.0, 8000.0) > 2.0 * at(0.5, 0.5, 0.0, 8000.0), "treble knob");
        }
    }
}
