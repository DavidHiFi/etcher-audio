//! A hundred EQ bands. Only the ones switched on cost anything.

use crate::eq::{parts, Band, Section};
use crate::measure::Tap;
use crate::Effect;
use std::sync::Arc;

pub const KIND: &str = "eq-hundred";
pub const BANDS: usize = 100;
/// Settings each band has, in the catalogue's order. The output level follows the last band.
pub const EACH: usize = 6;
pub const SHAPES: [&str; 10] = ["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"];
pub const CHANNELS: [&str; 5] = ["Stereo", "Left", "Right", "Mid", "Side"];

const CHUNK: usize = 64;
/// What a band is until something is asked of it, matching the catalogue.
const PLAIN: [f32; EACH] = [0.0, 3.0, 1000.0, 0.0, 1.0, 0.0];

type State = [[f64; 2]; 4];

/// A band as the filters want it: `b0 b1 b2 a1 a2` for each section.
#[derive(Clone, Copy)]
struct Live {
    sections: [[f64; 5]; 4],
    count: usize,
    route: u8,
}

pub struct Hundred {
    rate: f32,
    ch: usize,
    asked: Vec<[f32; EACH]>,
    bands: Vec<Live>,
    /// The bands that are on, in order.
    on: Vec<usize>,
    /// Filter memory, one per band and channel. A mid band uses the left one, a side band the right.
    memory: Vec<State>,
    lanes: Vec<[f64; CHUNK]>,
    out_t: f64,
    out_g: f64,
    tap: Arc<Tap>,
}

impl Hundred {
    pub fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            asked: vec![PLAIN; BANDS],
            bands: vec![Live { sections: [[0.0; 5]; 4], count: 0, route: 0 }; BANDS],
            on: Vec::with_capacity(BANDS),
            memory: vec![[[0.0; 2]; 4]; BANDS * ch],
            lanes: vec![[0.0; CHUNK]; ch],
            out_t: 1.0,
            out_g: 1.0,
            tap: Tap::behind(rate),
        }
    }

    fn rebuild(&mut self, n: usize, want: [f32; EACH]) {
        self.asked[n] = want;
        let [on, shape, hz, gain, q, route] = want;
        let b = &mut self.bands[n];
        let (had, came) = (b.count, b.route);
        b.count = 0;
        b.route = route.round().clamp(0.0, 4.0) as u8;
        if on < 0.5 {
            return;
        }
        let (made, count) = parts(&Band { shape: shape.round().max(0.0) as u32, hz, gain, q }, self.rate);
        for (to, s) in b.sections.iter_mut().zip(&made[..count]) {
            *to = level(s);
        }
        b.count = count;
        // Old memory would thump when a band comes on, moves to another channel or grows.
        let keep = if came == b.route { had } else { 0 };
        for m in &mut self.memory[n * self.ch..(n + 1) * self.ch] {
            m[keep.min(4)..].fill([0.0; 2]);
        }
    }
}

/// Divides a section through by its `a0`.
fn level(s: &Section) -> [f64; 5] {
    [s[0] / s[3], s[1] / s[3], s[2] / s[3], s[4] / s[3], s[5] / s[3]]
}

fn one(b: &Live, m: &mut State, x: &mut [f64]) {
    for (&[b0, b1, b2, a1, a2], z) in b.sections[..b.count].iter().zip(m) {
        let [mut z1, mut z2] = *z;
        for v in x.iter_mut() {
            let y = b0 * *v + z1;
            z1 = b1 * *v - a1 * y + z2;
            z2 = b2 * *v - a2 * y;
            *v = y;
        }
        *z = [z1, z2];
    }
}

/// Both sides in one go, which the processor does about as fast as one.
fn both(b: &Live, ml: &mut State, mr: &mut State, l: &mut [f64], r: &mut [f64]) {
    for ((&[b0, b1, b2, a1, a2], zl), zr) in b.sections[..b.count].iter().zip(ml).zip(mr) {
        let (mut z1, mut z2) = ([zl[0], zr[0]], [zl[1], zr[1]]);
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            let x = [*l, *r];
            let mut y = [0.0; 2];
            for i in 0..2 {
                y[i] = b0 * x[i] + z1[i];
                z1[i] = b1 * x[i] - a1 * y[i] + z2[i];
                z2[i] = b2 * x[i] - a2 * y[i];
            }
            [*l, *r] = y;
        }
        (*zl, *zr) = ([z1[0], z2[0]], [z1[1], z2[1]]);
    }
}

/// Left and right to middle and sides. Doing it twice, doubled, is where it started.
fn cross(l: &mut [f64], r: &mut [f64], by: f64) {
    for (l, r) in l.iter_mut().zip(r) {
        (*l, *r) = ((*l + *r) * by, (*l - *r) * by);
    }
}

impl Effect for Hundred {
    fn set(&mut self, p: &[f32]) {
        let get = |i: usize, def: f32| p.get(i).copied().filter(|v| v.is_finite()).unwrap_or(def);
        for n in 0..BANDS {
            let want = std::array::from_fn(|i| get(n * EACH + i, PLAIN[i]));
            if want != self.asked[n] {
                self.rebuild(n, want);
            }
        }
        self.on.clear();
        self.on.extend((0..BANDS).filter(|&n| self.bands[n].count > 0));
        self.out_t = 10f64.powf(get(BANDS * EACH, 0.0) as f64 / 20.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ch = self.ch;
        for block in buf.chunks_mut(CHUNK * ch) {
            let n = block.len() / ch;
            for (c, lane) in self.lanes.iter_mut().enumerate() {
                for (to, f) in lane.iter_mut().zip(block.chunks_exact(ch)) {
                    *to = f[c] as f64;
                }
            }
            let mut sane = true;
            for &i in &self.on {
                let b = &self.bands[i];
                let memory = &mut self.memory[i * ch..(i + 1) * ch];
                if let ([l, r], [ml, mr]) = (&mut self.lanes[..], &mut *memory) {
                    let (l, r) = (&mut l[..n], &mut r[..n]);
                    match b.route {
                        1 => one(b, ml, l),
                        2 => one(b, mr, r),
                        3 | 4 => {
                            cross(l, r, 0.5);
                            if b.route == 3 { one(b, ml, l) } else { one(b, mr, r) }
                            cross(l, r, 1.0);
                        }
                        _ => both(b, ml, mr, l, r),
                    }
                } else {
                    for (lane, m) in self.lanes.iter_mut().zip(memory.iter_mut()) {
                        one(b, m, &mut lane[..n]);
                    }
                }
                for z in memory.iter_mut().flat_map(|m| &mut m[..b.count]).flatten() {
                    sane &= z.abs() < 1e12;
                    if z.abs() < 1e-25 {
                        *z = 0.0;
                    }
                }
            }
            if !sane {
                self.memory.fill([[0.0; 2]; 4]);
            }
            for (i, f) in block.chunks_exact_mut(ch).enumerate() {
                self.out_g += (self.out_t - self.out_g) * 0.002;
                for (x, lane) in f.iter_mut().zip(&self.lanes) {
                    let y = lane[i] * self.out_g;
                    *x = if y.is_finite() { y.clamp(-1000.0, 1000.0) as f32 } else { 0.0 };
                }
            }
        }
        self.tap.write(buf, ch);
    }

    fn tap(&self) -> Option<Arc<Tap>> {
        Some(self.tap.clone())
    }
}
