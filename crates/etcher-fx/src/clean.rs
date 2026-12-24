//! Voice Cleaner: learns the steady noise behind a voice and takes it away.
//!
//! The quietest each tone has been lately is taken as noise, since a voice
//! always leaves gaps and a fan does not. Both sides share one set of gains, so
//! the picture never moves.

use crate::dsp::*;
use crate::spectral::{Fft, C};
use crate::Effect;
use std::f32::consts::{SQRT_2, TAU};

pub const DETAIL: [&str; 3] = ["Fast (512)", "Balanced (1024)", "Fine (2048)"];

const BIGGEST: usize = 2048;
/// The lowest levels are kept for this many slices of the learning time.
const PARTS: usize = 8;
/// The lowest of a wobbling level sits about this far under its average.
const UNDER: f32 = 2.0;
/// Quieter than any real recording: the track is not playing.
const NOTHING: f32 = 1e-6;

struct Pair {
    input: Vec<C>,
    /// The sound as it came in, before the rumble filter.
    plain: Vec<C>,
    out: Vec<C>,
    work: Vec<C>,
}

pub struct Cleaner {
    rate: f32,
    ch: usize,
    ffts: Vec<Fft>,
    size: usize,
    window: Vec<f32>,
    pos: usize,
    pairs: Vec<Pair>,
    rumble: Option<SvfC>,
    rumble_s: Vec<Svf>,

    amount: f32,
    strength: f32,
    pauses: f32,
    ess: f32,
    learn_s: f32,
    learning: bool,
    listen: Glide,
    out: Glide,
    mix: Glide,

    /// Loudest sample since the last slice.
    peak: f32,
    /// Slices of nothing in a row.
    quiet: u32,
    /// Seconds of sound learned from, up to one.
    heard: f32,
    part: usize,
    part_s: f32,
    power: Vec<f32>,
    level: Vec<f32>,
    lows: Vec<f32>,
    noise: Vec<f32>,
    /// The noise as it was before the track went quiet.
    before: Vec<f32>,
    /// What the last slice let through, for a steady hand.
    last: Vec<f32>,
    gain: Vec<f32>,
    voice: f32,
    hiss: f32,
}

impl Cleaner {
    pub fn new(rate: f32, ch: usize) -> Self {
        let bins = BIGGEST / 2 + 1;
        let g = Glide::new(rate);
        let c = || vec![[0.0; 2]; BIGGEST];
        let z = || vec![0.0; bins];
        let mut me = Cleaner {
            rate,
            ch,
            ffts: [512, 1024, BIGGEST].map(Fft::new).into(),
            size: 9,
            window: vec![0.0; BIGGEST],
            pos: 0,
            pairs: (0..ch.div_ceil(2)).map(|_| Pair { input: c(), plain: c(), out: c(), work: c() }).collect(),
            rumble: None,
            rumble_s: vec![Svf::default(); ch],
            amount: 1.0,
            strength: 1.0,
            pauses: 0.0,
            ess: 0.0,
            learn_s: 2.0,
            learning: true,
            listen: g,
            out: g,
            mix: g,
            peak: 0.0,
            quiet: 0,
            heard: 0.0,
            part: 0,
            part_s: 0.0,
            power: z(),
            level: z(),
            lows: vec![f32::INFINITY; bins * PARTS],
            noise: z(),
            before: z(),
            last: z(),
            gain: z(),
            voice: 1.0,
            hiss: 0.0,
        };
        me.resize(1);
        me
    }

    fn resize(&mut self, size: usize) {
        if size == self.size {
            return;
        }
        self.size = size;
        let n = self.ffts[size].size();
        for (i, w) in self.window[..n].iter_mut().enumerate() {
            // Hann going in and coming out adds up to 1.5 with four overlaps.
            *w = (0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()) * (1.0f32 / 1.5).sqrt();
        }
        for p in &mut self.pairs {
            for b in [&mut p.input, &mut p.plain, &mut p.out] {
                b.fill([0.0; 2]);
            }
        }
        self.lows.fill(f32::INFINITY);
        for b in [&mut self.level, &mut self.noise, &mut self.before, &mut self.last] {
            b.fill(0.0);
        }
        (self.pos, self.peak, self.quiet, self.heard) = (0, 0.0, 0, 0.0);
        (self.part, self.part_s, self.voice, self.hiss) = (0, 0.0, 1.0, 0.0);
    }

    /// Follow the lowest level each tone has had lately.
    fn learn(&mut self, bins: usize, hop_s: f32) {
        let silent = self.peak < NOTHING;
        self.peak = 0.0;
        if !self.learning {
            return;
        }
        if silent {
            if self.quiet == 0 {
                self.before.copy_from_slice(&self.noise);
            }
            self.quiet = self.quiet.saturating_add(1);
        } else {
            if self.quiet as f32 * hop_s > 1.5 && self.heard >= 1.0 {
                // The track was stopped, so the room is as it was.
                for k in 0..bins {
                    self.level[k] = self.before[k] / UNDER;
                    for part in self.lows.chunks_exact_mut(BIGGEST / 2 + 1) {
                        part[k] = self.before[k] / UNDER;
                    }
                }
            }
            self.quiet = 0;
            self.heard = (self.heard + hop_s).min(1.0);
        }
        self.part_s += hop_s;
        let turn = self.part_s >= self.learn_s / PARTS as f32;
        if turn {
            self.part_s = 0.0;
            self.part = (self.part + 1) % PARTS;
        }
        // Nothing at all counts at once, so a voice with its gaps already cut
        // out is never mistaken for noise.
        let slow = if silent { 0.0 } else { coef(80.0, 1.0 / hop_s) };
        let wide = BIGGEST / 2 + 1;
        for k in 0..bins {
            let p = self.power[k];
            self.level[k] = p + (self.level[k] - p) * slow;
            let here = &mut self.lows[self.part * wide + k];
            *here = if turn { self.level[k] } else { here.min(self.level[k]) };
        }
        self.noise[..bins].copy_from_slice(&self.lows[..bins]);
        for part in self.lows.chunks_exact(wide).skip(1) {
            for (n, l) in self.noise[..bins].iter_mut().zip(part) {
                *n = n.min(*l);
            }
        }
        self.noise[..bins].iter_mut().for_each(|n| *n *= UNDER);
    }

    fn slice(&mut self) {
        let fft = &self.ffts[self.size];
        let n = fft.size();
        let (hop, bins) = (n / 4, n / 2 + 1);
        let hop_s = hop as f32 / self.rate;
        self.power[..bins].fill(0.0);
        for p in &mut self.pairs {
            for i in 0..n {
                let (x, w) = (p.input[(self.pos + i) & (n - 1)], self.window[i]);
                p.work[i] = [x[0] * w, x[1] * w];
            }
            // Left and right travel together as the two halves of one number.
            fft.run(&mut p.work, false);
            for k in 0..bins {
                let (a, b) = (p.work[k], p.work[(n - k) & (n - 1)]);
                self.power[k] += a[0] * a[0] + a[1] * a[1] + b[0] * b[0] + b[1] * b[1];
            }
        }
        self.learn(bins, hop_s);
        let fft = &self.ffts[self.size];

        // Nothing is cut until there has been enough sound to judge by.
        let trust = ((self.heard - 0.5) * 2.0).clamp(0.0, 1.0);
        let bin = |hz: f32| ((hz * n as f32 / self.rate) as usize).clamp(1, bins - 1);
        let (mut all, mut kept) = (1e-20f32, 0.0f32);
        let speech = bin(100.0)..bin(4000.0);
        for k in 0..bins {
            let p = self.power[k];
            let over = (p / (self.noise[k] * self.strength * trust + 1e-20)).min(1e6);
            // Mostly the last slice's answer: this is what stops the leftover
            // noise from twinkling.
            let clear = 0.98 * self.last[k] + 0.02 * (over - 1.0).max(0.0);
            let g = clear / (1.0 + clear);
            self.last[k] = g * g * over;
            if speech.contains(&k) {
                all += p;
                kept += g * g * p;
            }
            self.gain[k] = g.max(self.amount);
        }

        let talking = ((kept / all - 0.1) / 0.3).clamp(0.0, 1.0);
        let slow = coef(if talking > self.voice { 5.0 } else { 200.0 }, 1.0 / hop_s);
        self.voice = talking + (self.voice - talking) * slow;
        let hush = amp(-self.pauses * (1.0 - self.voice));

        let sum = |r: std::ops::Range<usize>| self.power[r].iter().sum::<f32>() + 1e-12;
        let sharp = 10.0 * (sum(bin(5000.0)..bin(12_000.0)) / sum(bin(300.0)..bin(5000.0))).log10();
        let ess = (sharp + 6.0).clamp(0.0, self.ess);
        self.hiss = ess + (self.hiss - ess) * coef(if ess > self.hiss { 2.0 } else { 60.0 }, 1.0 / hop_s);
        let (from, to, soft) = (bin(4000.0), bin(5500.0), amp(-self.hiss));
        for k in 0..bins {
            let up = ((k as f32 - from as f32) / (to - from).max(1) as f32).clamp(0.0, 1.0);
            self.gain[k] *= hush * lerp(1.0, soft, up);
        }

        for p in &mut self.pairs {
            for k in 0..n {
                let g = self.gain[k.min(n - k)];
                p.work[k] = [p.work[k][0] * g, p.work[k][1] * g];
            }
            fft.run(&mut p.work, true);
            for i in 0..n {
                let (o, w) = (&mut p.out[(self.pos + i) & (n - 1)], self.window[i] / n as f32);
                *o = [o[0] + p.work[i][0] * w, o[1] + p.work[i][1] * w];
            }
        }
    }
}

impl Effect for Cleaner {
    fn set(&mut self, p: &[f32]) {
        let [amount, strength, pauses, learning, learn_s, rumble, ess, detail, listen, output, mix] = arr::<11>(p);
        self.resize((detail.max(0.0) as usize).min(DETAIL.len() - 1));
        self.amount = amp(-amount);
        self.strength = ((strength - 50.0) / 25.0).exp2();
        self.pauses = pauses;
        self.learning = learning > 0.5;
        self.learn_s = learn_s.max(0.2);
        self.rumble = (rumble > 20.0).then(|| SvfC::new(rumble, SQRT_2, self.rate));
        self.ess = ess.max(0.0);
        self.listen.to(if listen > 0.5 { 1.0 } else { 0.0 });
        self.out.to(amp(output));
        self.mix.to(mix / 100.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let n = self.ffts[self.size].size();
        for frame in buf.chunks_exact_mut(self.ch) {
            let (listen, out, mix) = (self.listen.next(), self.out.next(), self.mix.next());
            for (c, x) in frame.iter_mut().enumerate() {
                let (p, s) = (&mut self.pairs[c / 2], c & 1);
                let low = match &self.rumble {
                    Some(k) => self.rumble_s[c].tick(k, *x).2,
                    None => *x,
                };
                self.peak = self.peak.max(x.abs());
                let whole = std::mem::replace(&mut p.input[self.pos][s], low);
                let dry = std::mem::replace(&mut p.plain[self.pos][s], *x);
                let clean = std::mem::take(&mut p.out[self.pos][s]);
                *x = lerp(dry, lerp(clean, whole - clean, listen) * out, mix);
            }
            self.pos = (self.pos + 1) & (n - 1);
            if self.pos % (n / 4) == 0 {
                self.slice();
            }
        }
    }

    fn latency_samples(&self) -> u32 {
        self.ffts[self.size].size() as u32
    }
}
