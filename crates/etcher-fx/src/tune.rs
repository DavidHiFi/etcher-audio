//! Auto Shift: finds the sung note, pulls it onto a scale and moves it,
//! leaving the voice's own character alone unless asked.
//!
//! Pitch is found by normalised autocorrelation (McLeod and Wyvill, 2005) and
//! moved by overlapping one-period grains (PSOLA, Moulines and Charpentier, 1990).

use crate::dsp::*;
use crate::Effect;
use std::f32::consts::{PI, TAU};

pub const SCALES: [&str; 10] = [
    "Every note", "Major", "Minor", "Harmonic minor", "Melodic minor", "Major pentatonic", "Minor pentatonic", "Dorian", "Mixolydian", "Blues",
];
const STEPS: [&[i32]; 10] = [
    &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    &[0, 2, 4, 5, 7, 9, 11],
    &[0, 2, 3, 5, 7, 8, 10],
    &[0, 2, 3, 5, 7, 8, 11],
    &[0, 2, 3, 5, 7, 9, 11],
    &[0, 2, 4, 7, 9],
    &[0, 3, 5, 7, 10],
    &[0, 2, 3, 5, 7, 9, 10],
    &[0, 2, 4, 5, 7, 9, 10],
    &[0, 3, 5, 6, 7, 10],
];
pub const ROOTS: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
pub const RANGES: [&str; 3] = ["High", "Middle", "Low"];
/// Lowest note each range can follow. Lower notes need more delay.
const LOWEST: [f32; 3] = [130.0, 80.0, 50.0];
const HIGHEST: f32 = 1200.0;

/// The scale note closest to `note` (both in MIDI numbers).
fn nearest(note: f32, root: i32, scale: usize) -> f32 {
    let base = note.round() as i32;
    let on = |n: i32| STEPS[scale].contains(&(n - root).rem_euclid(12));
    (base - 6..=base + 6)
        .filter(|n| on(*n))
        .map(|n| n as f32)
        .min_by(|a, b| (a - note).abs().total_cmp(&(b - note).abs()))
        .unwrap_or(note)
}

const DECIM: usize = 4;
const HOP: usize = 512;

/// Listens at a quarter of the rate, then sharpens the answer at the full rate.
struct Tracker {
    rate: f32,
    lp: [Svf; 2],
    c: SvfC,
    slow: Vec<f32>,
    full: Vec<f32>,
    n: usize,
    /// Period in samples, or `None` when there is no clear note.
    period: Option<f32>,
    longest: usize,
}

fn match_at(x: &[f32], lag: usize, span: usize) -> f32 {
    let n = x.len();
    let (a, b) = (&x[n - span..], &x[n - span - lag..n - lag]);
    let (mut ab, mut e) = (0.0f32, 1e-9f32);
    for (a, b) in a.iter().zip(b) {
        ab += a * b;
        e += a * a + b * b;
    }
    2.0 * ab / e
}

fn crest(a: f32, b: f32, c: f32) -> f32 {
    let bend = a - 2.0 * b + c;
    if bend.abs() > 1e-9 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) } else { 0.0 }
}

impl Tracker {
    fn new(rate: f32) -> Self {
        let most = (rate / LOWEST[2]) as usize + 16;
        Tracker {
            rate,
            lp: Default::default(),
            c: SvfC::new(1800.0, 1.414, rate),
            slow: vec![0.0; most * 3 / DECIM + HOP / DECIM],
            full: vec![0.0; most * 3 + HOP],
            n: 0,
            period: None,
            longest: most,
        }
    }

    fn set_lowest(&mut self, hz: f32) {
        self.longest = (self.rate / hz) as usize;
    }

    #[inline]
    fn tick(&mut self, x: f32) {
        let v = self.lp[0].tick(&self.c, x).0;
        let v = self.lp[1].tick(&self.c, v).0;
        let (f, s) = (self.full.len(), self.slow.len());
        self.full[f - HOP + self.n] = v;
        if self.n % DECIM == 0 {
            self.slow[s - HOP / DECIM + self.n / DECIM] = v;
        }
        self.n += 1;
        if self.n == HOP {
            self.n = 0;
            self.find();
            self.full.copy_within(HOP.., 0);
            self.slow.copy_within(HOP / DECIM.., 0);
        }
    }

    fn find(&mut self) {
        self.period = None;
        let span = self.longest * 3 / 2 / DECIM;
        let heard = &self.slow[self.slow.len() - span..];
        if heard.iter().map(|v| v * v).sum::<f32>() / (span as f32) < 1e-7 {
            return;
        }
        let (from, to) = ((self.rate / HIGHEST) as usize / DECIM, self.longest / DECIM);
        let mut score = [0.0f32; 1024];
        let to = to.min(score.len() - 2);
        let mut best = 0.0f32;
        // Skip the slope down from lag 0: it is loud but it is not a note.
        let mut dipped = false;
        for lag in from.max(2) - 1..=to + 1 {
            let s = match_at(&self.slow, lag, span);
            dipped |= s < 0.5;
            score[lag] = if dipped { s } else { 0.0 };
            best = best.max(score[lag]);
        }
        if best < 0.8 {
            return;
        }
        for lag in from.max(2)..=to {
            let (a, b, c) = (score[lag - 1], score[lag], score[lag + 1]);
            if b > best * 0.93 && b >= a && b >= c {
                let near = ((lag as f32 + crest(a, b, c)) * DECIM as f32).round() as usize;
                let wide = (near * 2).clamp(256, self.longest * 3 / 2);
                let mut top = (0, f32::MIN);
                let mut fine = [0.0f32; 15];
                for (i, f) in fine.iter_mut().enumerate() {
                    *f = match_at(&self.full, near + i - 7, wide);
                    if *f > top.1 && i > 0 && i < 14 {
                        top = (i, *f);
                    }
                }
                let i = top.0;
                self.period = Some((near + i - 7) as f32 + crest(fine[i - 1], fine[i], fine[i + 1]));
                return;
            }
        }
    }
}

pub struct AutoShift {
    rate: f32,
    ch: usize,
    p: [f32; 14],
    track: Tracker,
    input: Vec<Line>,
    out: Vec<Vec<f32>>,
    now: usize,
    /// Next grain and the piece of input it copies, counted from now.
    epoch: f32,
    mark: f32,
    left: f32,
    /// Longest grain half and the total delay, in samples.
    reach: f32,
    delay: f32,
    pull: f32,
    since: f32,
    sway: f32,
    gain: Glide,
    mix: Glide,
}

impl AutoShift {
    pub fn new(rate: f32, ch: usize) -> Self {
        let most = (rate / LOWEST[2]).ceil() as usize;
        AutoShift {
            rate,
            ch,
            p: [0.0; 14],
            track: Tracker::new(rate),
            input: (0..ch).map(|_| Line::new(most * 5)).collect(),
            out: vec![vec![0.0; (most * 3).next_power_of_two()]; ch],
            now: 0,
            epoch: 0.0,
            mark: 0.0,
            left: rate * 0.005,
            reach: 0.0,
            delay: 0.0,
            pull: 0.0,
            since: 0.0,
            sway: 0.0,
            gain: Glide::new(rate),
            mix: Glide::new(rate),
        }
    }

    /// Lay down one grain and work out where the next one goes.
    fn grain(&mut self) {
        let [correct, root, scale, smooth, shift, fine, formant, follow, vib, vib_hz, vib_in, ..] = self.p;
        let neutral = correct == 0.0 && shift == 0.0 && fine == 0.0 && vib == 0.0;
        let period = self.track.period.map(|p| p.min(self.reach));
        let long = period.unwrap_or(self.rate * 0.005);
        let mut move_st = 0.0;
        if period.is_some() && !neutral {
            let note = 69.0 + 12.0 * (self.rate / long / 440.0).log2();
            let want = (nearest(note, root as i32, (scale as usize).min(STEPS.len() - 1)) - note) * correct / 100.0;
            self.pull = want + (self.pull - want) * coef(smooth, self.rate / long);
            let fade = (self.since / (vib_in * 0.001 * self.rate).max(1.0)).min(1.0);
            move_st = self.pull + shift + fine / 100.0 + vib / 100.0 * fade * (TAU * self.sway).sin();
        } else {
            self.pull = 0.0;
            self.since = 0.0;
        }
        let gap = (long / 2f32.powf(move_st / 12.0)).max(8.0);
        self.since += gap;
        self.sway = (self.sway + vib_hz * gap / self.rate).fract();
        let speed = 2f32.powf(((formant * 0.12 + follow / 100.0 * move_st) / 12.0).clamp(-1.0, 1.0));
        let right = (long / speed).min(self.reach);
        let level = (gap / right).min(1.0);

        let from = (self.epoch - self.left).ceil().max(0.0) as i32;
        let to = (self.epoch + right).floor() as i32;
        let mask = self.out[0].len() - 1;
        for i in from..=to {
            let u = i as f32 - self.epoch;
            let half = if u < 0.0 { self.left } else { right };
            let w = level * (0.5 + 0.5 * (PI * u / half).cos());
            let back = -(self.mark + u * speed);
            for (line, out) in self.input.iter().zip(&mut self.out) {
                out[(self.now + i as usize) & mask] += w * line.read(back);
            }
        }
        self.left = right;
        self.epoch += gap;
        let aim = self.epoch - self.delay;
        if period.is_none() || neutral {
            self.mark = aim;
        } else {
            // Whole periods only, so each grain lines up with the last.
            self.mark += long * ((aim - self.mark) / long).round();
        }
    }
}

impl Effect for AutoShift {
    fn set(&mut self, p: &[f32]) {
        self.p = arr::<14>(p);
        let low = LOWEST[(self.p[11] as usize).min(2)];
        let reach = (self.rate / low).ceil();
        if reach != self.reach {
            self.reach = reach;
            self.delay = (reach * 2.5).ceil() + 2.0;
            self.track.set_lowest(low);
            self.epoch = reach;
            self.mark = reach - self.delay;
            self.left = self.left.min(reach);
            self.out.iter_mut().for_each(|o| o.fill(0.0));
        }
        self.gain.to(amp(self.p[12]));
        self.mix.to(self.p[13] / 100.0);
    }

    fn latency_samples(&self) -> u32 {
        self.delay as u32
    }

    fn process(&mut self, buf: &mut [f32]) {
        let mask = self.out[0].len() - 1;
        for frame in buf.chunks_exact_mut(self.ch) {
            let (gain, mix) = (self.gain.next(), self.mix.next());
            self.now = self.now.wrapping_add(1);
            self.epoch -= 1.0;
            self.mark -= 1.0;
            for (x, line) in frame.iter().zip(&mut self.input) {
                line.push(*x);
            }
            self.track.tick(frame.iter().sum::<f32>() / self.ch as f32);
            while self.epoch <= self.reach {
                self.grain();
            }
            for ((x, line), out) in frame.iter_mut().zip(&self.input).zip(&mut self.out) {
                let wet = std::mem::take(&mut out[self.now & mask]);
                *x = lerp(line.read(self.delay), wet * gain, mix);
            }
        }
    }
}
