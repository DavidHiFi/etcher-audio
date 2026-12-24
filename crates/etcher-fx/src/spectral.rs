//! Spectral Resonator and Spectral Time.

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::TAU;

pub const MODS: [&str; 4] = ["None", "Chorus", "Wander", "Grains"];
pub const VOICES: [&str; 4] = ["1", "2", "4", "8"];
pub const SIZES: [&str; 4] = ["Fast (512)", "Balanced (1024)", "Fine (2048)", "Finest (4096)"];
pub const FREEZES: [&str; 3] = ["Off", "Hold", "Refresh"];

/// Most ringing points at once, over every voice.
const MOST: usize = 512;
/// The ringing points move this often, in samples.
const STEP: usize = 64;

/// Ringing points: each is a spinning number that fades. Kept as flat lists so
/// the computer can work on eight at a time.
struct Bank {
    re: Vec<f32>,
    im: Vec<f32>,
}

pub struct Resonator {
    rate: f32,
    ch: usize,
    n: usize,
    voices: usize,
    moves: usize,
    depth: f32,
    speed: f32,
    /// Per point: pitch, fade per sample, gain, and its turn per sample.
    hz: Vec<f32>,
    fade: Vec<f32>,
    gain: Vec<f32>,
    c: Vec<f32>,
    s: Vec<f32>,
    amp: Vec<f32>,
    want: Vec<f32>,
    ph: Vec<f32>,
    lfo: f32,
    noise: Noise,
    count: usize,
    send: Glide,
    out: Glide,
    mix: Glide,
    bank: Vec<Bank>,
}

impl Resonator {
    pub fn new(rate: f32, ch: usize) -> Self {
        let g = Glide::new(rate);
        let z = || vec![0.0; MOST];
        let mut noise = Noise::new(0x7e50);
        let ph = (0..MOST).map(|_| noise.next()).collect();
        Resonator {
            rate, ch, n: 0, voices: 1, moves: 0, depth: 0.0, speed: 1.0, hz: z(), fade: z(), gain: z(), c: z(), s: z(), amp: vec![1.0; MOST], want: vec![1.0; MOST], ph,
            lfo: 0.0, noise, count: 0, send: g, out: g, mix: g, bank: (0..ch).map(|_| Bank { re: z(), im: z() }).collect(),
        }
    }

    fn aim(&mut self) {
        self.lfo = (self.lfo + self.speed * STEP as f32 / self.rate).fract();
        let k = coef(1000.0 / self.speed.max(0.05), self.rate / STEP as f32);
        for i in 0..self.n {
            let cents = match self.moves {
                1 => (TAU * (self.lfo + (i % self.voices) as f32 / self.voices as f32 + (i / self.voices) as f32 * 0.07)).sin() * 25.0,
                2 => {
                    // A lazy random walk that always drifts home.
                    self.ph[i] = (self.ph[i] * k + self.noise.next() * (1.0 - k * k).sqrt()).clamp(-1.5, 1.5);
                    self.ph[i] * 60.0
                }
                _ => 0.0,
            } * self.depth;
            let w = TAU * (self.hz[i] * 2f32.powf(cents / 1200.0) / self.rate).min(0.49);
            self.c[i] = w.cos() * self.fade[i];
            self.s[i] = w.sin() * self.fade[i];
            if self.moves == 3 {
                if self.noise.next().abs() < self.speed * STEP as f32 / self.rate * 4.0 {
                    self.want[i] = if self.noise.next() > 0.0 { 1.0 } else { 1.0 - self.depth };
                }
            } else {
                self.want[i] = 1.0;
            }
            self.amp[i] += (self.want[i] - self.amp[i]) * 0.25;
        }
    }
}

impl Effect for Resonator {
    fn set(&mut self, p: &[f32]) {
        let [freq, harmonics, stretch, decay, hf, lf, voices, detune, moves, depth, speed, send, output, mix] = arr::<14>(p);
        self.voices = 1 << (voices.clamp(0.0, 3.0) as usize);
        self.moves = moves.max(0.0) as usize;
        self.depth = depth / 100.0;
        self.speed = speed;
        let (hf, lf) = (hf / 100.0, lf / 100.0);
        let was = self.n;
        self.n = 0;
        for h in 0..harmonics.max(1.0) as usize {
            // Stretch pulls the overtones apart or squashes them together.
            let f = freq * (1.0 + h as f32 * (1.0 + stretch / 100.0));
            if f >= self.rate * 0.45 || self.n + self.voices > MOST {
                break;
            }
            let secs = decay * 0.001 / (1.0 + hf * hf * 20.0 * (f / 1000.0)) / (1.0 + lf * lf * 20.0 * (200.0 / f));
            let r = (-6.91 / (secs.max(0.002) * self.rate)).exp();
            for v in 0..self.voices {
                let off = if self.voices == 1 { 0.0 } else { v as f32 / (self.voices - 1) as f32 * 2.0 - 1.0 };
                let i = self.n;
                self.hz[i] = f * 2f32.powf(off * detune / 1200.0);
                self.fade[i] = r;
                // Long rings build up, so they take less in.
                self.gain[i] = (1.0 - r).powf(0.75) * 2.0 / (self.voices as f32).sqrt();
                self.n += 1;
            }
        }
        for b in &mut self.bank {
            for i in self.n..was {
                (b.re[i], b.im[i]) = (0.0, 0.0);
            }
        }
        self.send.to(amp(send) * if send <= -60.0 { 0.0 } else { 1.0 });
        self.out.to(amp(output));
        self.mix.to(mix / 100.0);
        self.aim();
    }

    fn process(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(self.ch) {
            if self.count == 0 {
                self.aim();
                self.count = STEP;
            }
            self.count -= 1;
            let (send, out, mix) = (self.send.next(), self.out.next(), self.mix.next());
            let n = self.n;
            for (x, b) in frame.iter_mut().zip(&mut self.bank) {
                let dc = 1e-20; // keeps a dying ring from getting slow to work out
                let v = *x * send + dc;
                let mut sum = [0.0f32; 8];
                let (c, s, g, a) = (&self.c[..n], &self.s[..n], &self.gain[..n], &self.amp[..n]);
                let (re, im) = (&mut b.re[..n], &mut b.im[..n]);
                for i in 0..n {
                    let (r0, i0) = (re[i], im[i]);
                    re[i] = r0 * c[i] - i0 * s[i] + v * g[i];
                    im[i] = r0 * s[i] + i0 * c[i];
                    sum[i & 7] += re[i] * a[i];
                }
                *x = lerp(*x, sum.iter().sum::<f32>() * out, mix);
            }
        }
    }
}

pub(crate) type C = [f32; 2];

#[inline]
fn mul(a: C, b: C) -> C {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

/// A plain in-place Fourier transform for one size.
pub(crate) struct Fft {
    n: usize,
    turn: Vec<C>,
    swap: Vec<u32>,
}

impl Fft {
    pub fn new(n: usize) -> Fft {
        let bits = n.trailing_zeros();
        Fft {
            n,
            turn: (0..n / 2).map(|i| { let a = -std::f64::consts::TAU * i as f64 / n as f64; [a.cos() as f32, a.sin() as f32] }).collect(),
            swap: (0..n as u32).map(|i| i.reverse_bits() >> (32 - bits)).collect(),
        }
    }

    pub fn size(&self) -> usize {
        self.n
    }

    /// Forwards, or backwards without the 1/n.
    pub fn run(&self, x: &mut [C], back: bool) {
        for i in 0..self.n {
            let j = self.swap[i] as usize;
            if i < j {
                x.swap(i, j);
            }
        }
        let flip = if back { -1.0 } else { 1.0 };
        let mut half = 1;
        while half < self.n {
            let hop = self.n / (2 * half);
            for block in x[..self.n].chunks_exact_mut(2 * half) {
                let (a, b) = block.split_at_mut(half);
                for (k, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let t = self.turn[k * hop];
                    let v = mul(*b, [t[0], t[1] * flip]);
                    let u = *a;
                    *a = [u[0] + v[0], u[1] + v[1]];
                    *b = [u[0] - v[0], u[1] - v[1]];
                }
            }
            half *= 2;
        }
    }
}

/// One held moment: the strength of every tone and how fast each one spins.
struct Held {
    x: Vec<C>,
    spin: Vec<C>,
    level: f32,
    to: f32,
}

struct TimeCh {
    input: Vec<f32>,
    out: Vec<f32>,
    last: Vec<C>,
    held: [Held; 2],
    /// Past spectra, one after another, for the per-tone delays.
    past: Vec<C>,
}

/// Longest delay in seconds.
const LONGEST: f32 = 2.0;
const BIGGEST: usize = 4096;

pub struct SpectralTime {
    rate: f32,
    ch: usize,
    ffts: Vec<Fft>,
    size: usize,
    window: Vec<f32>,
    pos: usize,
    frame: usize,
    frames: usize,
    freeze: usize,
    every: f32,
    since: f32,
    fade: [f32; 2],
    delay_on: bool,
    time: f32,
    feedback: f32,
    shift: f32,
    tilt: f32,
    spray: f32,
    mask: f32,
    blend: f32,
    dice: Vec<f32>,
    out: Glide,
    mix: Glide,
    work: Vec<C>,
    side: Vec<TimeCh>,
}

impl SpectralTime {
    pub fn new(rate: f32, ch: usize) -> Self {
        let bins = BIGGEST / 2 + 1;
        // Enough past spectra for the longest delay at any size, with its spread.
        let room = [512usize, 1024, 2048, 4096].iter().map(|n| Self::frames(rate, *n) * (n / 2 + 1)).max().unwrap();
        let mut noise = Noise::new(0xd1ce);
        let held = || Held { x: vec![[0.0; 2]; bins], spin: vec![[1.0, 0.0]; bins], level: 0.0, to: 0.0 };
        let g = Glide::new(rate);
        let mut me = SpectralTime {
            rate, ch, ffts: [512, 1024, 2048, 4096].map(Fft::new).into(), size: 9, window: vec![0.0; BIGGEST], pos: 0, frame: 0, frames: 1, freeze: 0, every: 500.0, since: 0.0,
            fade: [1.0; 2], delay_on: true, time: 0.0, feedback: 0.0, shift: 0.0, tilt: 0.0, spray: 0.0, mask: 0.0, blend: 0.0, dice: (0..bins).map(|_| noise.next()).collect(), out: g, mix: g,
            work: vec![[0.0; 2]; BIGGEST],
            side: (0..ch).map(|_| TimeCh { input: vec![0.0; BIGGEST], out: vec![0.0; BIGGEST], last: vec![[0.0; 2]; bins], held: [held(), held()], past: vec![[0.0; 2]; room] }).collect(),
        };
        me.resize(2);
        me
    }

    fn frames(rate: f32, n: usize) -> usize {
        (LONGEST * 1.5 * rate / (n / 4) as f32) as usize + 4
    }

    fn resize(&mut self, size: usize) {
        if size == self.size {
            return;
        }
        self.size = size;
        let n = self.ffts[size].n;
        for (i, w) in self.window[..n].iter_mut().enumerate() {
            // Hann going in and coming out adds up to 1.5 with four overlaps.
            *w = (0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()) * (1.0f32 / 1.5).sqrt();
        }
        self.frames = Self::frames(self.rate, n);
        (self.pos, self.frame, self.since) = (0, 0, 0.0);
        for s in &mut self.side {
            s.input.fill(0.0);
            s.out.fill(0.0);
            s.last.fill([0.0; 2]);
            s.past.fill([0.0; 2]);
            for h in &mut s.held {
                (h.level, h.to) = (0.0, 0.0);
            }
        }
    }

    /// Work on one windowed slice of every channel.
    fn slice(&mut self) {
        let fft = &self.ffts[self.size];
        let (n, hop, bins) = (fft.n, fft.n / 4, fft.n / 2 + 1);
        let hop_ms = hop as f32 / self.rate * 1000.0;
        // When does the held moment change?
        let mut grab = false;
        if self.freeze > 0 {
            if self.since < 0.0 {
                grab = true;
                self.since = 0.0;
            }
            self.since += hop_ms;
            if self.freeze == 2 && self.since >= self.every {
                grab = true;
                self.since = 0.0;
            }
        }
        let shift = (self.shift * n as f32 / self.rate).round() as i32;
        // A quarter turn per hop per moved tone keeps shifted sound smooth.
        let quarter = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]][(shift as i64 * self.frame as i64).rem_euclid(4) as usize];
        for s in &mut self.side {
            for i in 0..n {
                self.work[i] = [s.input[(self.pos + i) & (n - 1)] * self.window[i], 0.0];
            }
            fft.run(&mut self.work, false);
            if grab {
                s.held.swap(0, 1);
                s.held[1].to = 0.0;
                let h = &mut s.held[0];
                (h.level, h.to) = (0.0, 1.0);
                for k in 0..bins {
                    let (x, l) = (self.work[k], s.last[k]);
                    let d = mul(x, [l[0], -l[1]]);
                    let size = d[0].hypot(d[1]);
                    h.x[k] = x;
                    h.spin[k] = if size > 1e-18 { [d[0] / size, d[1] / size] } else { [1.0, 0.0] };
                }
            } else if self.freeze == 0 {
                s.held.iter_mut().for_each(|h| h.to = 0.0);
            }
            s.last[..bins].copy_from_slice(&self.work[..bins]);
            // The live sound steps aside as the held one comes in, and stays out
            // while one held moment is swapped for the next.
            let through = if self.freeze > 0 && s.held[1].level > 0.0 { 0.0 } else { (1.0 - s.held[0].level - s.held[1].level).max(0.0) };
            for x in &mut self.work[..bins] {
                *x = [x[0] * through, x[1] * through];
            }
            for h in &mut s.held {
                let ms = if h.to > 0.5 { self.fade[0] } else { self.fade[1] };
                let step = hop_ms / ms.max(hop_ms);
                h.level = if h.to > h.level { (h.level + step).min(h.to) } else { (h.level - step).max(h.to) };
                if h.level <= 0.0 {
                    continue;
                }
                for k in 0..bins {
                    self.work[k][0] += h.x[k][0] * h.level;
                    self.work[k][1] += h.x[k][1] * h.level;
                    h.x[k] = mul(h.x[k], h.spin[k]);
                }
            }
            if self.delay_on {
                let at = self.frame % self.frames;
                let far = (self.frames - 1) as f32;
                let base = self.time / hop_ms;
                for k in 0..bins {
                    let place = k as f32 / bins as f32 * 2.0 - 1.0;
                    // Tilt makes the top arrive later than the bottom, or the other way round.
                    let d = (base * (1.0 + self.tilt * place * 0.5) + self.spray * self.dice[k].abs() / hop_ms).round().clamp(1.0, far) as usize;
                    let from = (at + self.frames - d) % self.frames;
                    let j = k as i32 - shift;
                    let echo = if j >= 0 && (j as usize) < bins { mul(s.past[from * bins + j as usize], quarter) } else { [0.0; 2] };
                    let x = self.work[k];
                    // What goes round is held down so a shifted loop cannot build up for ever.
                    s.past[at * bins + k] = [x[0] + echo[0] * self.feedback, x[1] + echo[1] * self.feedback];
                    // Mask lets some tones through as they are, and echoes the rest.
                    let hidden = (self.dice[bins - 1 - k] * 0.5 + 0.5) < self.mask;
                    let w = if hidden { 0.0 } else { self.blend };
                    self.work[k] = [lerp(x[0], echo[0], w), lerp(x[1], echo[1], w)];
                }
            }
            for k in 1..n / 2 {
                self.work[n - k] = [self.work[k][0], -self.work[k][1]];
            }
            self.work[0][1] = 0.0;
            self.work[n / 2][1] = 0.0;
            fft.run(&mut self.work, true);
            for i in 0..n {
                s.out[(self.pos + i) & (n - 1)] += self.work[i][0] * self.window[i] / n as f32;
            }
        }
        self.frame += 1;
    }
}

impl Effect for SpectralTime {
    fn set(&mut self, p: &[f32]) {
        let [freeze, every, fade_in, fade_out, delay, time, feedback, shift, tilt, spray, mask, blend, size, output, mix] = arr::<15>(p);
        self.resize((size.max(0.0) as usize).min(3));
        let freeze = freeze.max(0.0) as usize;
        if freeze > 0 && self.freeze == 0 {
            self.since = -1.0;
        }
        self.freeze = freeze;
        self.every = every;
        self.fade = [fade_in, fade_out];
        self.delay_on = delay > 0.5;
        self.time = time;
        self.feedback = feedback / 100.0;
        self.shift = shift;
        self.tilt = tilt / 100.0;
        self.spray = spray;
        self.mask = mask / 100.0;
        self.blend = blend / 100.0;
        self.out.to(amp(output));
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let n = self.ffts[self.size].n;
        for frame in 0..buf.len() / self.ch {
            let (out, mix) = (self.out.next(), self.mix.next());
            for (x, s) in buf[frame * self.ch..].iter_mut().zip(&mut self.side) {
                // The oldest sample leaves as the newest comes in, so plain sound is late by the same amount.
                let dry = std::mem::replace(&mut s.input[self.pos], *x);
                let wet = std::mem::take(&mut s.out[self.pos]);
                *x = lerp(dry, wet * out, mix);
            }
            self.pos = (self.pos + 1) & (n - 1);
            if self.pos % (n / 4) == 0 {
                self.slice();
            }
        }
    }

    fn latency_samples(&self) -> u32 {
        self.ffts[self.size].n as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transform_goes_there_and_back() {
        let f = Fft::new(1024);
        let mut noise = Noise::new(9);
        let x: Vec<C> = (0..1024).map(|_| [noise.next(), 0.0]).collect();
        let mut y = x.clone();
        f.run(&mut y, false);
        f.run(&mut y, true);
        for (a, b) in x.iter().zip(&y) {
            assert!((a[0] - b[0] / 1024.0).abs() < 1e-5);
        }
    }
}
